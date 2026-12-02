//! The library surface the desktop shell uses: start on a port, learn which port was
//! chosen, talk to the API, shut down. Only the public API of the crate is used.
//!
//! Every server here gets its own empty data directory and runs without background
//! jobs, so nothing reads real accounts or touches the network beyond loopback.

use seeagents::{DEFAULT_PORT, ServerError, ServerOptions, Settings};
use std::path::PathBuf;

fn temp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("seeagents-embed-{tag}-{}", std::process::id()))
}

fn options(data_dir: &std::path::Path) -> ServerOptions {
    ServerOptions {
        port: 0,
        data_dir: Some(data_dir.to_path_buf()),
        background_tasks: false,
        log_to_file: false,
        log_to_stdout: false,
        ..ServerOptions::default()
    }
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

#[test]
fn defaults_are_local_only_on_port_4747_with_fallback() {
    let defaults = ServerOptions::default();
    assert_eq!(DEFAULT_PORT, 4747);
    assert_eq!(defaults.port, DEFAULT_PORT);
    assert!(defaults.bind.is_loopback());
    assert!(defaults.port_fallback && defaults.background_tasks);
    assert!(Settings::default().validate().is_ok());
}

#[tokio::test]
async fn shell_can_start_query_and_stop_the_server() {
    let dir = temp_dir("lifecycle");
    let server = seeagents::run(options(&dir)).await.expect("starts");
    let (port, url) = (server.port(), server.url());
    assert_ne!(port, 0);
    assert_eq!(url, format!("http://127.0.0.1:{port}"));
    assert_eq!(server.data_dir(), dir.as_path());

    let http = http();
    let health: serde_json::Value = http
        .get(format!("{url}/api/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["app"], "seeagents");
    assert_eq!(health["port"].as_u64(), Some(u64::from(port)));

    // Settings written through the API are in the data directory the shell chose.
    let saved = http
        .patch(format!("{url}/api/settings"))
        .header("X-SeeAgents", "1")
        // The shell's windows sign in with this token; other OS users do not have it.
        .bearer_auth(server.api_token())
        .json(&serde_json::json!({ "trayIcon": "face" }))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), 200);
    let stored = std::fs::read_to_string(dir.join("store.json")).unwrap();
    assert!(stored.contains("\"trayIcon\": \"face\""));

    tokio::time::timeout(std::time::Duration::from_secs(2), server.shutdown())
        .await
        .expect("idle embedded server should stop within two seconds");
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .open(dir.join("server.lock"))
        .unwrap();
    lock.try_lock().expect("shutdown released the writer lock");
    drop(lock);
    assert!(http.get(format!("{url}/api/health")).send().await.is_err());
    assert!(!dir.join("server.json").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn stalled_http_clients_release_the_directory_after_the_drain_deadline() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = temp_dir("stalled-http");
    let web = dir.join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::File::create(web.join("index.html"))
        .unwrap()
        .set_len(64 * 1024 * 1024)
        .unwrap();
    let server = seeagents::run(ServerOptions {
        static_dir: Some(web),
        ..options(&dir)
    })
    .await
    .unwrap();
    // Leave both connections open: one client stops sending its request body,
    // the other stops reading a response much larger than the socket buffer.
    let mut clients = Vec::new();
    for (request, expected) in [
        (
            "POST /api/auth/exchange HTTP/1.1\r\nContent-Type: application/json\r\nX-SeeAgents: 1\r\nContent-Length: 64\r\nExpect: 100-continue",
            b"HTTP/1.1 100",
        ),
        ("GET /index.html HTTP/1.1", b"HTTP/1.1 200"),
    ] {
        let mut socket = tokio::net::TcpStream::connect(server.addr()).await.unwrap();
        socket
            .write_all(format!("{request}\r\nHost: {}\r\n\r\n", server.addr()).as_bytes())
            .await
            .unwrap();
        let mut status = [0; 12];
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            socket.read_exact(&mut status),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(&status, expected);
        clients.push(socket);
    }
    tokio::time::timeout(std::time::Duration::from_secs(3), server.shutdown())
        .await
        .expect("stalled clients kept the server alive");
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .open(dir.join("server.lock"))
        .unwrap();
    lock.try_lock()
        .expect("stalled clients kept the writer lock");
    drop((lock, clients));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn second_instance_on_the_same_port_gets_a_free_one() {
    let dir_a = temp_dir("first");
    let dir_b = temp_dir("second");
    let first = seeagents::run(options(&dir_a)).await.unwrap();

    let second = seeagents::run(ServerOptions {
        port: first.port(),
        ..options(&dir_b)
    })
    .await
    .unwrap();
    assert_ne!(second.port(), first.port());

    let refused = seeagents::run(ServerOptions {
        port: first.port(),
        port_fallback: false,
        ..options(&dir_b)
    })
    .await;
    assert!(matches!(refused, Err(ServerError::Bind { port, .. }) if port == first.port()));

    // Each instance only answers to its own address (Host allow-list is per port).
    let cross = http()
        .get(format!("{}/api/health", second.url()))
        .header("Host", format!("127.0.0.1:{}", first.port()))
        .send()
        .await
        .unwrap();
    assert_eq!(cross.status(), 403);

    first.shutdown().await;
    second.shutdown().await;
    let _ = std::fs::remove_dir_all(dir_a);
    let _ = std::fs::remove_dir_all(dir_b);
}

#[tokio::test]
async fn quit_without_a_shell_is_refused_and_the_server_keeps_running() {
    let dir = temp_dir("quit");
    let server = seeagents::run(options(&dir)).await.expect("starts");
    let url = server.url();
    let http = http();

    // Guarded like every other state-changing route.
    let bare = http
        .post(format!("{url}/api/app/quit"))
        .send()
        .await
        .unwrap();
    assert_eq!(bare.status(), 403);

    let anon = http
        .post(format!("{url}/api/app/quit"))
        .header("X-SeeAgents", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(anon.status(), 401);

    let reply: serde_json::Value = http
        .post(format!("{url}/api/app/quit"))
        .header("X-SeeAgents", "1")
        .bearer_auth(server.api_token())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reply["ok"], false);
    assert!(!seeagents::desktop::shell_attached());

    let health = http.get(format!("{url}/api/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}
