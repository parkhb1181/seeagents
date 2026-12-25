//! Previews against a real little dev server, everything on loopback.

use super::*;
use axum::{
    Json, Router,
    extract::ws::{Message, WebSocketUpgrade},
    routing::{any, get},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const PHONE: &str = "p_one";
const SOON: Duration = Duration::from_secs(5);

/// A dev server that tells what it was asked. Aborted with the returned task.
async fn dev_server() -> (u16, Task) {
    let mut held = Vec::new();
    let listener = loop {
        let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
        if !PORTS.contains(&listener.local_addr().unwrap().port()) {
            break listener;
        }
        held.push(listener);
    };
    let port = listener.local_addr().unwrap().port();
    let echo = |request: Request<Body>| async move {
        let (parts, body) = request.into_parts();
        let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        let headers: Vec<(String, String)> = parts
            .headers
            .iter()
            .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into()))
            .collect();
        Json(json!({
            "method": parts.method.as_str(), "uri": parts.uri.to_string(),
            "headers": headers, "body": String::from_utf8_lossy(&body),
        }))
    };
    let app = Router::new()
        .route(
            "/stream",
            get(|| async {
                // One event now, and then nothing: the answer never ends.
                let first = futures_util::stream::iter([Ok::<_, Infallible>("data: one\n\n")]);
                Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(
                        first.chain(futures_util::stream::pending()),
                    ))
                    .unwrap()
            }),
        )
        .route(
            "/ws",
            any(|ws: WebSocketUpgrade| async {
                ws.on_upgrade(|mut socket| async move {
                    while let Some(Ok(message)) = socket.recv().await {
                        if matches!(message, Message::Text(_))
                            && socket.send(message).await.is_err()
                        {
                            return;
                        }
                    }
                })
            }),
        )
        .route(
            "/redirect",
            get(|headers: HeaderMap| async move {
                let to = headers["x-to"].clone();
                (StatusCode::FOUND, [(header::LOCATION, to)])
            }),
        )
        .route(
            "/cookies",
            get(|| async {
                let mut response = "ok".into_response();
                for cookie in [
                    "sid=1; Domain=localhost; Path=/; HttpOnly",
                    "seeagents_preview_48100=stolen; Path=/",
                    "=seeagents_preview_48100=stolen",
                ] {
                    response
                        .headers_mut()
                        .append(header::SET_COOKIE, HeaderValue::from_static(cookie));
                }
                response
            }),
        )
        .fallback(echo);
    let task = Task(tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    }));
    (port, task)
}

/// Phone access that is on, with one phone, and previews on loopback.
async fn remote() -> Arc<Remote> {
    let remote = Remote::in_memory();
    remote.start_pairing_on(LOOPBACK).await.unwrap();
    remote.add_phone(PHONE, None);
    *remote.previews.fixed.lock().unwrap() = vec![(Kind::Lan, LOOPBACK)];
    remote
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

fn address(remote: &Remote, port: u16) -> String {
    let views = remote.previews.views();
    let view = views.iter().find(|v| v.port == port).expect("allowed");
    view.addresses[0].address.clone()
}

/// What a browser that opened a phone's link has.
struct Browser {
    base: String,
    cookie: String,
    http: reqwest::Client,
}

impl Browser {
    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.request(reqwest::Method::GET, path)
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.base))
            .header("cookie", &self.cookie)
    }

    async fn status(&self, path: &str) -> u16 {
        self.get(path).send().await.unwrap().status().as_u16()
    }

    async fn socket(
        &self,
        cookie: Option<&str>,
    ) -> Option<tokio_tungstenite::WebSocketStream<TcpStream>> {
        let address = self.base.trim_start_matches("http://");
        let mut request = format!("ws://{address}/ws").into_client_request().unwrap();
        request
            .headers_mut()
            .insert("origin", self.base.parse().unwrap());
        if let Some(cookie) = cookie {
            request
                .headers_mut()
                .insert("cookie", cookie.parse().unwrap());
        }
        let stream = TcpStream::connect(address).await.unwrap();
        tokio_tungstenite::client_async(request, stream)
            .await
            .ok()
            .map(|(socket, _)| socket)
    }
}

async fn spend(remote: &Remote, port: u16, ticket: &str, to: &str) -> reqwest::Response {
    http()
        .get(format!("http://{}{OPEN_PATH}", address(remote, port)))
        .query(&[("ticket", ticket), ("to", to)])
        .send()
        .await
        .unwrap()
}

async fn browser(remote: &Remote, device: &str, port: u16) -> Browser {
    let (ticket, _) = remote.previews.ticket(device, port).unwrap();
    let response = spend(remote, port, &ticket, "/").await;
    assert_eq!(response.status(), 303);
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    Browser {
        base: format!("http://{}", address(remote, port)),
        cookie: cookie.split(';').next().unwrap().to_owned(),
        http: http(),
    }
}

async fn open_dev_server() -> (Arc<Remote>, u16, Task, Browser) {
    let remote = remote().await;
    let (port, server) = dev_server().await;
    allow(&remote, port, 1).await.unwrap();
    let browser = browser(&remote, PHONE, port).await;
    (remote, port, server, browser)
}

/// The dev server saw this request header.
fn seen<'a>(echo: &'a Value, name: &str) -> Vec<&'a str> {
    let headers = echo["headers"].as_array().unwrap();
    headers
        .iter()
        .filter(|h| h[0] == name)
        .map(|h| h[1].as_str().unwrap())
        .collect()
}

/// A request as written, for what an HTTP client would not send.
async fn raw(address: &str, request: &str) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = timeout(SOON, stream.read_to_end(&mut answer)).await;
    String::from_utf8_lossy(&answer).into_owned()
}

/// The stream and the WebSocket of `browser` both work, and end when `cut` runs.
async fn cuts(browser: &Browser, cut: impl AsyncFnOnce()) {
    let mut socket = browser.socket(Some(&browser.cookie)).await.unwrap();
    socket
        .send(tungstenite::Message::text("hello"))
        .await
        .unwrap();
    let echoed = timeout(SOON, socket.next()).await.unwrap();
    assert_eq!(echoed.unwrap().unwrap().to_text().unwrap(), "hello");
    let mut stream = browser.get("/stream").send().await.unwrap();
    // Sent on as it is written, though the answer never ends.
    let first = timeout(SOON, stream.chunk()).await.unwrap().unwrap();
    assert_eq!(first.unwrap(), "data: one\n\n");
    cut().await;
    let ended = timeout(SOON, socket.next()).await.expect("socket is cut");
    assert!(!matches!(ended, Some(Ok(_))), "{ended:?}");
    let ended = timeout(SOON, stream.chunk()).await.expect("stream is cut");
    assert!(!matches!(ended, Ok(Some(_))), "{ended:?}");
}

#[tokio::test]
async fn nothing_is_open_by_default_or_after_a_restart() {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let start = || {
        let remote = Remote::new(&dir);
        *remote.previews.fixed.lock().unwrap() = vec![(Kind::Lan, LOOPBACK)];
        remote
    };
    let first = start();
    assert!(first.previews.views().is_empty());
    first.start_pairing_on(LOOPBACK).await.unwrap();
    first.add_phone(PHONE, None);
    let (port, _server) = dev_server().await;
    allow(&first, port, 24).await.unwrap();
    let address = address(&first, port);
    assert!(
        !std::fs::read_to_string(dir.join("remote.json"))
            .unwrap()
            .contains("preview")
    );
    first.shutdown();
    drop(first);
    timeout(SOON, async {
        while TcpStream::connect(&address).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("closed with the server");

    let again = start();
    assert!(again.previews.views().is_empty());
    assert_eq!(
        again.previews.ticket(PHONE, port).unwrap_err(),
        PreviewError::NotAllowed
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn allowing_needs_phone_access_a_phone_and_a_known_time() {
    let remote = Remote::in_memory();
    assert_eq!(allow(&remote, 4801, 1).await, Err(PreviewError::PhoneOff));
    remote.start_pairing_on(LOOPBACK).await.unwrap();
    assert_eq!(allow(&remote, 4801, 1).await, Err(PreviewError::NoPhone));
    remote.add_phone(PHONE, None);
    for (port, hours) in [(0, 1), (4801, 0), (4801, 2), (4801, 25)] {
        assert_eq!(
            allow(&remote, port, hours).await,
            Err(PreviewError::BadRequest)
        );
    }
    // Without an address it stays allowed and says so.
    allow(&remote, 4801, 8).await.unwrap();
    let seen = overview(&remote).await;
    assert!(seen.phone_access && seen.phones == 1 && seen.kinds.is_empty());
    assert!(seen.previews[0].addresses.is_empty());
    assert!(remote.previews.awaits_address());
    let left = seen.previews[0].ends_at - Utc::now();
    assert!(left > chrono::Duration::minutes(479) && left <= chrono::Duration::hours(8));
    // An address shows up, and goes again.
    *remote.previews.fixed.lock().unwrap() = vec![(Kind::Lan, LOOPBACK)];
    refresh(&remote).await;
    let first = address(&remote, 4801);
    remote.previews.fixed.lock().unwrap().clear();
    refresh(&remote).await;
    assert!(remote.previews.awaits_address());
    // Allowed again: one preview, with the new end.
    allow(&remote, 4801, 1).await.unwrap();
    let views = remote.previews.views();
    assert_eq!(views.len(), 1);
    assert!(views[0].ends_at - Utc::now() <= chrono::Duration::hours(1));
    assert!(first.starts_with("127.0.0.1:481"));
    // At most ten.
    for port in 4802..4802 + MAX_PREVIEWS as u16 - 1 {
        allow(&remote, port, 1).await.unwrap();
    }
    assert_eq!(allow(&remote, 5000, 1).await, Err(PreviewError::TooMany));
    assert!(remote.previews.end(4802) && !remote.previews.end(4802));
    allow(&remote, 5000, 1).await.unwrap();
}

#[tokio::test]
async fn a_phone_reads_the_list_and_gets_a_ticket_but_allows_nothing() {
    let remote = remote().await;
    let (port, _server) = dev_server().await;
    let ticket = |port: Value| {
        remote.phone_call(
            PHONE,
            "POST",
            "/api/phone/previews/ticket",
            json!({ "port": port }),
        )
    };
    assert_eq!(ticket(json!(port)).await.0, 404);
    for (method, path) in [
        ("GET", "/api/previews"),
        ("POST", "/api/previews"),
        ("DELETE", "/api/previews/4801"),
        ("POST", "/api/phone/previews"),
    ] {
        let (status, _) = remote
            .phone_call(PHONE, method, path, json!({ "port": port, "hours": 1 }))
            .await;
        assert_eq!(status, 403, "{method} {path}");
    }
    assert!(remote.previews.views().is_empty());

    allow(&remote, port, 1).await.unwrap();
    let (status, list) = remote
        .phone_call(PHONE, "GET", "/api/phone/previews", Value::Null)
        .await;
    assert_eq!(status, 200);
    let one = list["previews"][0].as_object().unwrap();
    // No command, folder or pid.
    assert_eq!(
        one.keys().collect::<Vec<_>>(),
        ["addresses", "ends_at", "port"]
    );
    assert_eq!(one["addresses"][0]["kind"], "lan");
    let (status, got) = ticket(json!(port)).await;
    assert_eq!(status, 200);
    assert_eq!(got["port"], port);
    let opened = spend(&remote, port, got["ticket"].as_str().unwrap(), "/a?b=1#c").await;
    assert_eq!(opened.status(), 303);
    for bad in [json!(null), json!("x"), json!(70000), json!(-1)] {
        assert_eq!(ticket(bad).await.0, 400);
    }
}

#[tokio::test]
async fn a_ticket_works_once_for_a_minute_and_for_its_port() {
    let remote = remote().await;
    let (port, _server) = dev_server().await;
    let (other, _other_server) = dev_server().await;
    allow(&remote, port, 1).await.unwrap();
    allow(&remote, other, 1).await.unwrap();
    assert_ne!(address(&remote, port), address(&remote, other));

    let (ticket, _) = remote.previews.ticket(PHONE, port).unwrap();
    // On the other port it means nothing, and is not spent there.
    assert_eq!(spend(&remote, other, &ticket, "/").await.status(), 403);
    let first = spend(&remote, port, &ticket, "/x?y=1#z").await;
    assert_eq!(first.status(), 303);
    assert_eq!(
        first.headers()["location"].to_str().unwrap(),
        format!("http://{}/x?y=1#z", address(&remote, port))
    );
    assert_eq!(first.headers()["referrer-policy"], "no-referrer");
    assert_eq!(first.headers()["cache-control"], "no-store");
    let cookie = first.headers()["set-cookie"].to_str().unwrap().to_owned();
    let at = address(&remote, port);
    let preview_port = at.rsplit(':').next().unwrap();
    assert!(cookie.starts_with(&format!("seeagents_preview_{preview_port}=")));
    assert!(cookie.ends_with("; Path=/; HttpOnly; SameSite=Lax"));
    let again = spend(&remote, port, &ticket, "/").await;
    assert_eq!(again.status(), 403, "single use");
    assert!(again.headers().get("set-cookie").is_none());
    // The same browser loads the link again: it is in already.
    let pair = cookie.split(';').next().unwrap();
    let reload = http()
        .get(format!("http://{at}{OPEN_PATH}?ticket={ticket}&to=/x"))
        .header("cookie", pair)
        .send()
        .await
        .unwrap();
    assert_eq!(reload.status(), 303);

    // Too old, made up, none.
    let (old, _) = remote.previews.ticket(PHONE, port).unwrap();
    for preview in remote.previews.lock().open.values_mut() {
        for t in &mut preview.tickets {
            t.expires = Instant::now();
        }
    }
    for ticket in [&*old, "made-up", ""] {
        assert_eq!(spend(&remote, port, ticket, "/").await.status(), 403);
    }
    // Only hashes are kept, and not without end.
    for _ in 0..20 {
        remote.previews.ticket(PHONE, port).unwrap();
    }
    let (kept, _) = remote.previews.ticket(PHONE, port).unwrap();
    let inner = remote.previews.lock();
    let tickets = &inner.open[&port].tickets;
    assert_eq!(tickets.len(), MAX_PER_DEVICE);
    assert!(tickets.iter().any(|t| t.hash == digest(&kept)));
}

#[tokio::test]
async fn to_never_leaves_the_origin() {
    let origin = "http://192.168.0.10:48101";
    for bad in [
        "",
        "x",
        "//evil.example",
        "/\\evil.example",
        "\\\\evil.example",
        "http://evil.example",
        "/\t/evil.example",
        "/a\r\nSet-Cookie: x=1",
        "/a\0",
    ] {
        assert_eq!(destination(origin, bad), None, "{bad:?}");
    }
    for (to, path) in [
        ("/", "/"),
        ("/a/b?c=1&d=%20#e", "/a/b?c=1&d=%20#e"),
        ("/@evil.example", "/@evil.example"),
        // A path, though a browser would read it as a host if it stood alone.
        ("/.//evil.example", "//evil.example"),
        ("/한글", "/%ED%95%9C%EA%B8%80"),
    ] {
        assert_eq!(
            destination(origin, to).unwrap().to_str().unwrap(),
            format!("{origin}{path}")
        );
    }
    let remote = remote().await;
    let (port, _server) = dev_server().await;
    allow(&remote, port, 1).await.unwrap();
    let (ticket, _) = remote.previews.ticket(PHONE, port).unwrap();
    let refused = spend(&remote, port, &ticket, "//evil.example").await;
    assert_eq!(refused.status(), 403);
    assert!(refused.headers().get("location").is_none());
}

#[tokio::test]
async fn pages_subpaths_and_bodies_go_to_the_dev_server() {
    let (_remote, port, _server, browser) = open_dev_server().await;
    let echo: Value = browser
        .request(reqwest::Method::PUT, "/a/b%20c?x=1&y=%2F")
        .header("origin", &browser.base)
        .header("referer", format!("{}/from?q=1", browser.base))
        .body("a body")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(echo["method"], "PUT");
    assert_eq!(echo["uri"], "/a/b%20c?x=1&y=%2F");
    assert_eq!(echo["body"], "a body");
    assert_eq!(seen(&echo, "host"), [format!("localhost:{port}")]);
    assert_eq!(seen(&echo, "origin"), [format!("http://localhost:{port}")]);
    assert_eq!(
        seen(&echo, "referer"),
        [format!("http://localhost:{port}/from?q=1")]
    );
}

#[tokio::test]
async fn nothing_of_seeagents_reaches_the_dev_server() {
    let (_remote, _port, _server, browser) = open_dev_server().await;
    let secret = browser.cookie.split_once('=').unwrap().1;
    let echo: Value = browser
        .get("/")
        .header(
            "cookie",
            "theme=dark; SeeAgents_Preview_48199=other; =seeagents_preview_1=x",
        )
        .header("x-seeagents", "1")
        .header("x-seeagents-token", "secret")
        .header("x-forwarded-host", "evil.example")
        .header("forwarded", "host=evil.example")
        .header("referer", format!("{}{OPEN_PATH}?ticket=abc", browser.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(seen(&echo, "cookie"), ["theme=dark"]);
    let text = echo.to_string().to_ascii_lowercase();
    assert!(
        !text.contains("seeagents") && !text.contains("evil"),
        "{text}"
    );
    assert!(!text.contains(&secret.to_ascii_lowercase()));
    let foreign: Value = browser
        .get("/")
        .header("referer", "https://relay.example/x")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(seen(&foreign, "referer").is_empty());

    // Nor does the page set a cookie that looks like ours.
    let response = browser.get("/cookies").send().await.unwrap();
    let set: Vec<_> = response.headers().get_all("set-cookie").iter().collect();
    assert_eq!(set, ["sid=1; Path=/; HttpOnly"]);
}

#[tokio::test]
async fn the_target_is_the_allowed_port_whatever_the_request_says() {
    let (_remote, port, _server, browser) = open_dev_server().await;
    let (elsewhere, _other) = dev_server().await;
    let at = browser.base.trim_start_matches("http://");
    let cookie = &browser.cookie;
    let answer = raw(
        at,
        &format!(
            "GET http://127.0.0.1:{elsewhere}/x HTTP/1.1\r\nHost: {at}\r\nCookie: {cookie}\r\n\
             X-Forwarded-Host: 127.0.0.1:{elsewhere}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains(&format!("localhost:{port}")));
    assert!(!answer.contains(&elsewhere.to_string()));
    for request in [
        format!(
            "CONNECT 127.0.0.1:{elsewhere} HTTP/1.1\r\nHost: {at}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
        format!("TRACE / HTTP/1.1\r\nHost: {at}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"),
    ] {
        let answer = raw(at, &request).await;
        assert!(answer.starts_with("HTTP/1.1 405"), "{answer}");
    }
}

#[tokio::test]
async fn redirects_are_handed_to_the_browser() {
    let (_remote, port, _server, browser) = open_dev_server().await;
    let (elsewhere, _other) = dev_server().await;
    for (from, to) in [
        (format!("http://localhost:{port}/a?b=1#c"), "/a?b=1#c"),
        (format!("http://127.0.0.1:{port}"), "/"),
        (format!("HTTP://[::1]:{port}/x"), "/x"),
        (format!("//localhost:{port}/x"), "/x"),
        (
            format!("http://localhost:{port}//evil.example"),
            "/.//evil.example",
        ),
        ("/login".to_owned(), "/login"),
        ("next".to_owned(), "next"),
        ("https://example.org/".to_owned(), "https://example.org/"),
    ] {
        let response = browser
            .get("/redirect")
            .header("x-to", &from)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 302, "not followed: {from}");
        assert_eq!(response.headers()["location"], to, "{from}");
    }
    // Another local port stays as it is: it is not this preview.
    let other = format!("http://localhost:{elsewhere}/");
    assert_eq!(
        location(&HeaderValue::from_str(&other).unwrap(), port),
        None
    );
}

#[tokio::test]
async fn every_request_is_checked() {
    let (remote, _port, _server, browser) = open_dev_server().await;
    let at = browser.base.trim_start_matches("http://");
    let own_port = at.rsplit(':').next().unwrap();
    assert_eq!(browser.status("/").await, 200);
    // DNS rebinding, or the right address with another name.
    for host in [
        "evil.example",
        &format!("localhost:{own_port}"),
        "127.0.0.1",
    ] {
        let refused = browser.get("/").header("host", host).send().await;
        assert_eq!(refused.unwrap().status(), 403, "{host}");
    }
    let twice = format!(
        "GET / HTTP/1.1\r\nHost: {at}\r\nHost: evil.example\r\nCookie: {}\r\nConnection: close\r\n\r\n",
        browser.cookie
    );
    assert!(!raw(at, &twice).await.starts_with("HTTP/1.1 200"));
    // No cookie, or a wrong one: a page that says what to do, with nothing of the server.
    for cookie in [
        String::new(),
        format!("seeagents_preview_{own_port}=x"),
        browser.cookie.replace(own_port, "1"),
    ] {
        let response = http()
            .get(&browser.base)
            .header("cookie", cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
        let policy = response.headers()["content-security-policy"].to_str();
        assert!(policy.unwrap().starts_with("default-src 'none'"));
        assert!(response.text().await.unwrap().contains("SeeAgents"));
    }
    // A page of another origin, also one on this address, and an unknown one.
    for origin in ["https://evil.example", "null", "http://127.0.0.1:48199"] {
        let refused = browser
            .request(reqwest::Method::POST, "/")
            .header("origin", origin)
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), 403, "{origin}");
    }
    let worker = browser.get("/sw.js").header("service-worker", "script");
    assert_eq!(worker.send().await.unwrap().status(), 403);
    // A WebSocket needs the cookie as well.
    assert!(browser.socket(None).await.is_none());
    drop(remote);
}

#[tokio::test]
async fn peers_outside_the_network_are_refused() {
    let remote = remote().await;
    let (port, _server) = dev_server().await;
    // A tailnet address serves tailnet peers only, and loopback is none.
    *remote.previews.fixed.lock().unwrap() = vec![(Kind::Tailnet, LOOPBACK)];
    allow(&remote, port, 1).await.unwrap();
    let (ticket, _) = remote.previews.ticket(PHONE, port).unwrap();
    let url = format!(
        "http://{}{OPEN_PATH}?ticket={ticket}",
        address(&remote, port)
    );
    assert!(http().get(url).send().await.is_err());

    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    for good in ["100.64.0.1", "100.127.255.254", "fd7a:115c:a1e0::1"] {
        assert!(Kind::Tailnet.allows_peer(ip(good)), "{good}");
        assert!(usable(Kind::Tailnet, ip(good)));
    }
    for bad in [
        "100.63.0.1",
        "100.128.0.1",
        "192.168.0.2",
        "fd7a::1",
        "8.8.8.8",
    ] {
        assert!(!Kind::Tailnet.allows_peer(ip(bad)), "{bad}");
    }
    assert!(Kind::Lan.allows_peer(ip("192.168.0.2")));
    assert!(!Kind::Lan.allows_peer(ip("100.64.0.1")) && !Kind::Lan.allows_peer(ip("8.8.8.8")));
    for never in ["127.0.0.1", "::1", "0.0.0.0", "::", "::ffff:127.0.0.1"] {
        for kind in [Kind::Lan, Kind::Tailnet] {
            assert!(!usable(kind, ip(never)), "{never}");
        }
    }
}

#[test]
fn the_tailscale_address_is_that_of_its_interface() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let on = |name: &str, ips: &[&str]| {
        let ips = ips.iter().map(|s| ip(s)).collect::<Vec<_>>();
        (name.to_owned(), ips)
    };
    let mac = [
        on("en0", &["100.64.0.9", "192.168.0.10"]),
        on("utun3", &["10.8.0.2"]),
        on("utun5", &["fe80::1", "fd7a:115c:a1e0::5", "100.70.1.2"]),
    ];
    assert_eq!(tailnet_address(&mac, true), Some(ip("100.70.1.2")));
    // A carrier's own 100.64.0.0/10 is not Tailscale.
    assert_eq!(tailnet_address(&mac[..2], true), None);
    assert_eq!(tailnet_address(&mac, false), None);
    let six = [on("Tailscale", &["fd7a:115c:a1e0::5"])];
    assert_eq!(tailnet_address(&six, false), Some(ip("fd7a:115c:a1e0::5")));
    let linux = [on("tailscale0", &["100.70.1.2"])];
    assert_eq!(tailnet_address(&linux, false), Some(ip("100.70.1.2")));
}

#[tokio::test]
async fn running_out_cuts_streams_and_sockets() {
    let (remote, port, _server, browser) = open_dev_server().await;
    let at = address(&remote, port);
    cuts(&browser, async || {
        // The time is changed as by allowing it again.
        allow_for(&remote, port, Duration::from_millis(50))
            .await
            .unwrap();
        // The timer looks every few seconds; a request sees it at once.
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(remote.previews.views().is_empty());
        assert!(remote.previews.ticket(PHONE, port).is_err());
    })
    .await;
    assert!(TcpStream::connect(&at).await.is_err(), "closed");
}

#[tokio::test]
async fn a_short_time_ends_by_itself() {
    let remote = remote().await;
    allow_for(&remote, 4801, Duration::from_millis(200))
        .await
        .unwrap();
    let at = address(&remote, 4801);
    timeout(Duration::from_secs(2), async {
        // Windows takes seconds to say that a port is closed, an open one answers at once.
        let open = || timeout(Duration::from_millis(500), TcpStream::connect(&at));
        while matches!(open().await, Ok(Ok(_))) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("closed when the time is over");
}

#[tokio::test]
async fn ending_or_turning_phone_access_off_cuts_everything() {
    let (remote, port, _server, browser) = open_dev_server().await;
    cuts(&browser, async || assert!(remote.previews.end(port))).await;
    assert!(browser.get("/").send().await.is_err());

    let (remote, _, _server, browser) = open_dev_server().await;
    cuts(&browser, async || remote.disable().unwrap()).await;
    assert!(remote.previews.views().is_empty());

    // Plain HTTP on the Wi-Fi off: that address closes, the port stays allowed.
    let (remote, port, _server, browser) = open_dev_server().await;
    cuts(&browser, async || {
        remote.set_lan_http(false).await.unwrap();
    })
    .await;
    refresh(&remote).await;
    let views = remote.previews.views();
    assert_eq!((views[0].port, views[0].addresses.len()), (port, 0));
}

#[tokio::test]
async fn removing_a_phone_cuts_its_own_only() {
    let (remote, port, _server, first) = open_dev_server().await;
    remote.add_phone("p_two", None);
    let second = browser(&remote, "p_two", port).await;
    let (unspent, _) = remote.previews.ticket(PHONE, port).unwrap();
    let mut other = second.socket(Some(&second.cookie)).await.unwrap();
    cuts(&first, async || {
        assert_eq!(remote.revoke(PHONE), Ok(true));
    })
    .await;
    assert_eq!(first.status("/").await, 403);
    assert_eq!(spend(&remote, port, &unspent, "/").await.status(), 403);
    assert_eq!(second.status("/").await, 200);
    other
        .send(tungstenite::Message::text("still"))
        .await
        .unwrap();
    let echoed = timeout(SOON, other.next()).await.unwrap();
    assert_eq!(echoed.unwrap().unwrap().to_text().unwrap(), "still");
    // A ticket made in the same moment as the removal does not help.
    let (late, _) = remote.previews.ticket(PHONE, port).unwrap();
    assert_eq!(spend(&remote, port, &late, "/").await.status(), 403);
}

#[tokio::test]
async fn seeagents_own_ports_and_agents_are_refused_also_later() {
    let (remote, port, _server, browser) = open_dev_server().await;
    remote.set_api(SocketAddr::new(LOOPBACK, 4790));
    let phone_listener: SocketAddr = remote.status().address.unwrap().parse().unwrap();
    remote.previews.agents.lock().unwrap().push(4802);
    for own in [4790, 4748, phone_listener.port(), 48100, 48199, 4802] {
        assert_eq!(
            allow(&remote, own, 1).await,
            Err(PreviewError::PortRefused),
            "{own}"
        );
    }
    assert_eq!(browser.status("/").await, 200);
    // The dev server stops, and an agent or SeeAgents takes its port.
    remote.previews.agents.lock().unwrap().push(port);
    assert_eq!(browser.status("/").await, 403);
    remote.previews.agents.lock().unwrap().clear();
    assert_eq!(browser.status("/").await, 200);
    let (remote, port, _server, browser) = open_dev_server().await;
    remote.set_api(SocketAddr::new(LOOPBACK, port));
    assert_eq!(browser.status("/").await, 403);
}

#[tokio::test]
async fn the_app_and_the_previews_never_share_an_origin() {
    // The ports of the app and those of previews are apart.
    assert!(!PORTS.contains(&crate::remote::LAN_PORT));
    assert!(!PORTS.contains(&crate::server::DEFAULT_PORT));
    for port in [1, 80, 4801, 65535] {
        let all: std::collections::HashSet<u16> = candidates(port).collect();
        assert!(all.len() == 100 && all.iter().all(|at| PORTS.contains(at)));
    }
    assert_eq!(candidates(4801).next(), Some(48149));
    // The usual ports of dev servers do not follow one another at one address.
    let usual = [
        3000, 3001, 4000, 4200, 4321, 5000, 5173, 6006, 8000, 8080, 8888, 9000,
    ];
    let first: std::collections::HashSet<u16> =
        usual.iter().filter_map(|p| candidates(*p).next()).collect();
    assert_eq!(first.len(), usual.len());

    // An address a phone remembers is left out, whatever port it has.
    let remote = remote().await;
    let first = candidates(4801).next().unwrap();
    remote.add_phone("p_lan", Some(SocketAddr::new(LOOPBACK, first)));
    allow(&remote, 4801, 1).await.unwrap();
    assert_ne!(address(&remote, 4801), format!("127.0.0.1:{first}"));
    assert_ne!(remote.status().address.unwrap(), address(&remote, 4801));

    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let wifi = ip("192.168.0.10");
    // Noted without a port, or without an address, by an earlier version.
    let unnoted = [
        Kept {
            ip: Some(wifi),
            port: None,
        },
        Kept {
            ip: None,
            port: None,
        },
    ];
    assert!(unknown_port(&unnoted[..1], wifi) && unknown_port(&unnoted[1..], wifi));
    assert!(!unknown_port(&unnoted[..1], ip("192.168.0.11")));
    assert!(
        !unknown_port(&unnoted, ip("100.70.1.2")),
        "never one of the app"
    );
    let known = [Kept {
        ip: Some(wifi),
        port: Some(48101),
    }];
    assert!(!unknown_port(&known, wifi));
    assert!(known[0].covers(wifi, 48101) && !known[0].covers(wifi, 48102));
}

#[tokio::test]
async fn a_dev_server_on_ipv6_alone_is_found() {
    let Ok(listener) = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await else {
        return; // no IPv6 on this machine
    };
    let port = listener.local_addr().unwrap().port();
    assert!(connect(port).await.unwrap().peer_addr().unwrap().is_ipv6());
}

#[tokio::test]
async fn a_page_gets_nothing_from_the_app_or_the_api() {
    let (remote, _port, _server, browser) = open_dev_server().await;
    let app = format!("http://{}", remote.status().address.unwrap());
    let http = http();
    for path in ["/m/api/rpc", "/m/api/pair"] {
        // As a page may send it without asking, and the question it asks for the header.
        let simple = http
            .post(format!("{app}{path}"))
            .header("origin", &browser.base)
            .header("content-type", "text/plain")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(simple.status(), 403);
        let preflight = http
            .request(reqwest::Method::OPTIONS, format!("{app}{path}"))
            .header("origin", &browser.base)
            .header("access-control-request-method", "POST")
            .header("access-control-request-headers", "x-seeagents")
            .send()
            .await
            .unwrap();
        for response in [&simple, &preflight] {
            let headers = response.headers();
            assert!(headers.get("access-control-allow-origin").is_none());
        }
        assert!(!preflight.status().is_success());
    }
}

#[tokio::test]
async fn a_silent_port_and_every_language_get_a_page() {
    let remote = remote().await;
    let (port, server) = dev_server().await;
    allow(&remote, port, 1).await.unwrap();
    let browser = browser(&remote, PHONE, port).await;
    drop(server);
    timeout(SOON, async {
        while browser.status("/").await != 502 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("says that nothing answers");
    for (lang, text) in [
        (Lang::Ko, "다시 열어"),
        (Lang::En, "Open this link again"),
        (Lang::Ja, "もう一度"),
        (Lang::ZhCn, "重新打开"),
    ] {
        let response = page_in(lang, Page::OpenAgain, port);
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), 1 << 16).await;
        assert!(String::from_utf8_lossy(&body.unwrap()).contains(text));
    }
}

#[tokio::test]
async fn connections_are_limited() {
    let previews = Previews::new();
    let peer = |n: u8| IpAddr::V4(Ipv4Addr::new(192, 168, 0, n));
    let mut held: Vec<PeerSlot> = (0..MAX_CONNECTIONS_PER_PEER)
        .map(|_| PeerSlot::take(&previews, peer(1)).unwrap())
        .collect();
    assert!(PeerSlot::take(&previews, peer(1)).is_none());
    held.pop();
    held.extend(PeerSlot::take(&previews, peer(1)));
    held.extend(
        (2..10)
            .flat_map(|n| (0..MAX_CONNECTIONS_PER_PEER).map_while(move |_| Some(n)))
            .filter_map(|n| PeerSlot::take(&previews, peer(n))),
    );
    assert_eq!(held.len(), MAX_CONNECTIONS);
    drop(held);
    assert!(previews.peers.lock().unwrap().is_empty());
}
