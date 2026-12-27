//! End-to-end tests: a real relay on 127.0.0.1:0, `tokio-tungstenite` as the desktop,
//! `reqwest` as the phone, and a mock push sender instead of the internet.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use seeagents_relay::push::{PushFuture, PushOutcome, PushSender, SubscriptionInfo};
use seeagents_relay::store::Store;
use seeagents_relay::{Relay, Settings, allowed_push_endpoint, serve};

const DESKTOP: &str = "d_0123456789abcdef0123456789abcdef";
const DESKTOP2: &str = "d_ffffffffffffffffffffffffffffffff";
const PHONE_A: &str = "p_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PHONE_B: &str = "p_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PHONE_C: &str = "p_cccccccccccccccccccccccccccccccc";
const SECRET: &str = "c2VjcmV0LXNlY3JldC1zZWNyZXQtc2VjcmV0LXNlY3I";
const FCM: &str = "https://fcm.googleapis.com/fcm/send/abc";

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct MockPush {
    calls: Arc<Mutex<Vec<String>>>,
    payloads: Arc<Mutex<Vec<Option<Vec<u8>>>>>,
    outcome: PushOutcome,
}

impl PushSender for MockPush {
    fn send(&self, subscription: SubscriptionInfo, payload: Option<Vec<u8>>) -> PushFuture {
        self.calls.lock().unwrap().push(subscription.endpoint);
        self.payloads.lock().unwrap().push(payload);
        let outcome = self.outcome.clone();
        Box::pin(async move { outcome })
    }
}

struct TestRelay {
    http: String,
    ws: String,
    relay: Arc<Relay>,
    pushes: Arc<Mutex<Vec<String>>>,
    payloads: Arc<Mutex<Vec<Option<Vec<u8>>>>>,
    dir: tempfile::TempDir,
    client: reqwest::Client,
}

async fn start_in(dir: tempfile::TempDir, settings: Settings, outcome: PushOutcome) -> TestRelay {
    let store = Store::open(Some(dir.path().to_path_buf())).unwrap();
    let pushes = Arc::new(Mutex::new(Vec::new()));
    let payloads = Arc::new(Mutex::new(Vec::new()));
    let pusher = Arc::new(MockPush {
        calls: pushes.clone(),
        payloads: payloads.clone(),
        outcome,
    });
    let relay = Relay::new(settings, store, "TEST_PUBLIC_KEY".into(), pusher);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let r = relay.clone();
    tokio::spawn(async move { serve(listener, r, std::future::pending()).await.unwrap() });
    TestRelay {
        http: format!("http://{addr}"),
        ws: format!("ws://{addr}"),
        relay,
        pushes,
        payloads,
        dir,
        client: reqwest::Client::new(),
    }
}

async fn start_with(settings: Settings, outcome: PushOutcome) -> TestRelay {
    start_in(tempfile::tempdir().unwrap(), settings, outcome).await
}

async fn start() -> TestRelay {
    start_with(Settings::default(), PushOutcome::Sent).await
}

fn trusting() -> Settings {
    Settings {
        trust_proxy: true,
        ..Settings::default()
    }
}

#[allow(clippy::result_large_err)]
async fn connect_from(
    t: &TestRelay,
    id: &str,
    secret: Option<&str>,
    xff: Option<&str>,
) -> Result<Ws, WsError> {
    let mut req = format!("{}/v1/desktop/{id}", t.ws)
        .into_client_request()
        .unwrap();
    if let Some(s) = secret {
        req.headers_mut()
            .insert("authorization", format!("Bearer {s}").parse().unwrap());
    }
    if let Some(ip) = xff {
        req.headers_mut()
            .insert("x-forwarded-for", ip.parse().unwrap());
    }
    connect_async(req).await.map(|(ws, _)| ws)
}

#[allow(clippy::result_large_err)]
async fn connect(t: &TestRelay, id: &str, secret: Option<&str>) -> Result<Ws, WsError> {
    connect_from(t, id, secret, None).await
}

fn http_status(r: Result<Ws, WsError>) -> u16 {
    match r {
        Err(WsError::Http(resp)) => resp.status().as_u16(),
        Err(e) => panic!("unexpected error {e}"),
        Ok(_) => 101,
    }
}

async fn next_json(ws: &mut Ws) -> Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
        {
            Some(Ok(Message::Text(t))) => return serde_json::from_str(&t).unwrap(),
            Some(Ok(_)) => continue,
            other => panic!("socket ended: {other:?}"),
        }
    }
}

async fn send_json(ws: &mut Ws, v: Value) {
    ws.send(Message::Text(v.to_string().into())).await.unwrap();
}

/// Sends a ping and waits for the pong, so every earlier frame has been handled.
async fn sync(ws: &mut Ws) {
    send_json(ws, json!({ "type": "ping" })).await;
    loop {
        if next_json(ws).await["type"] == "pong" {
            return;
        }
    }
}

/// The phone's relay token: `base64url(sha256("seeagents-relay-auth" || device_key))`,
/// with a made-up device key per device id.
fn token(device: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"seeagents-relay-auth");
    h.update(format!("device-key-of-{device}").as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(h.finalize())
}

/// What the desktop announces for a device: `hex(sha256(token))`.
fn auth(device: &str) -> String {
    hex::encode(Sha256::digest(token(device).as_bytes()))
}

/// Connects a desktop, announces its paired devices and waits until the relay has both.
async fn desktop_as(t: &TestRelay, id: &str, devices: &[&str]) -> Ws {
    let mut ws = connect(t, id, Some(SECRET))
        .await
        .expect("desktop connects");
    let list: Vec<Value> = devices
        .iter()
        .map(|d| json!({ "id": d, "auth": auth(d) }))
        .collect();
    send_json(&mut ws, json!({ "type": "devices", "devices": list })).await;
    sync(&mut ws).await;
    ws
}

/// Registers a desktop with its devices, then disconnects it (so rpc answers 503).
async fn offline_desktop(t: &TestRelay, id: &str, devices: &[&str]) {
    let mut ws = desktop_as(t, id, devices).await;
    ws.close(None).await.unwrap();
    assert!(wait_until(|| !t.relay.is_online(id)).await);
}

async fn desktop(t: &TestRelay) -> Ws {
    desktop_as(t, DESKTOP, &[PHONE_A, PHONE_B]).await
}

/// A desktop that answers rpc with an echo and pairing with a fixed device.
/// Frames sent through the returned channel are written to the socket in order.
fn echo_desktop(mut ws: Ws) -> tokio::sync::mpsc::Sender<Value> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Value>(16);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                out = rx.recv() => match out {
                    Some(v) => send_json(&mut ws, v).await,
                    None => break,
                },
                msg = ws.next() => {
                    let Some(Ok(Message::Text(t))) = msg else {
                        if msg.is_none() { break } else { continue }
                    };
                    let f: Value = serde_json::from_str(&t).unwrap();
                    match f["type"].as_str().unwrap() {
                        "rpc" => send_json(&mut ws, json!({
                            "type": "rpc_reply", "rid": f["rid"],
                            "env": { "n": "nonce", "c": format!("echo:{}:{}", f["device"].as_str().unwrap(), f["env"]["c"].as_str().unwrap()) }
                        })).await,
                        "pair" => {
                            let ok = f["proof"] == "good";
                            send_json(&mut ws, json!({
                                "type": "pair_reply", "rid": f["rid"],
                                "status": if ok { 200 } else { 403 },
                                "body": if ok { json!({ "device_id": PHONE_A, "box": { "n": "x", "c": "y" }, "name": f["name"] }) } else { json!({ "error": "bad proof" }) }
                            })).await;
                        }
                        _ => {}
                    }
                }
            }
        }
    });
    tx
}

async fn post(t: &TestRelay, path: &str, body: Value) -> reqwest::Response {
    post_from(t, path, body, None).await
}

/// Posts like a phone: rpc and push carry the device's token header.
async fn post_from(t: &TestRelay, path: &str, body: Value, xff: Option<&str>) -> reqwest::Response {
    let tok = body["device"].as_str().map(token);
    post_token(t, path, body, xff, tok.as_deref()).await
}

async fn post_token(
    t: &TestRelay,
    path: &str,
    body: Value,
    xff: Option<&str>,
    token: Option<&str>,
) -> reqwest::Response {
    let mut req = t.client.post(format!("{}{path}", t.http)).json(&body);
    if let Some(tok) = token {
        req = req.header("x-seeagents-device-token", tok);
    }
    if let Some(ip) = xff {
        req = req.header("x-forwarded-for", ip);
    }
    req.send().await.unwrap()
}

fn sub(endpoint: &str) -> Value {
    json!({ "endpoint": endpoint, "expirationTime": null, "keys": { "p256dh": "BKey", "auth": "AuthSecret" } })
}

async fn subscribe(t: &TestRelay, desktop: &str, device: &str, subscription: Value) -> u16 {
    post(
        t,
        &format!("/v1/push/{desktop}"),
        json!({ "device": device, "subscription": subscription }),
    )
    .await
    .status()
    .as_u16()
}

async fn wait_until(mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..100 {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn desktop_registers_and_wrong_secret_is_401() {
    let t = start().await;
    assert_eq!(http_status(connect(&t, DESKTOP, None).await), 401);
    let first = connect(&t, DESKTOP, Some(SECRET))
        .await
        .expect("first connect registers");
    let stored = std::fs::read_to_string(t.dir.path().join("desktops.json")).unwrap();
    assert!(
        stored.contains(DESKTOP) && !stored.contains(SECRET),
        "only the hash is stored"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(t.dir.path().join("desktops.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let wrong = connect(&t, DESKTOP, Some("another-secret-another-secret")).await;
    assert_eq!(http_status(wrong), 401);
    // The right secret again replaces the old connection.
    let _second = connect(&t, DESKTOP, Some(SECRET))
        .await
        .expect("same secret reconnects");
    let mut first = first;
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match first.next().await {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "the replaced connection is closed");
}

#[tokio::test]
async fn rpc_round_trip() {
    let t = start().await;
    let _d = echo_desktop(desktop(&t).await);
    let res = post(
        &t,
        &format!("/v1/rpc/{DESKTOP}"),
        json!({ "device": PHONE_A, "env": { "n": "a", "c": "hello" } }),
    )
    .await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    assert_eq!(res.headers()["referrer-policy"], "no-referrer");
    assert_eq!(res.headers()["x-frame-options"], "DENY");
    assert_eq!(res.headers()["cross-origin-resource-policy"], "same-origin");
    assert!(
        res.headers().get("content-security-policy").is_none(),
        "no CSP on API answers"
    );
    assert!(res.headers().get("access-control-allow-origin").is_none());
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["env"]["c"], format!("echo:{PHONE_A}:hello"));
}

#[tokio::test]
async fn rpc_without_desktop_is_503() {
    let t = start().await;
    offline_desktop(&t, DESKTOP, &[PHONE_A]).await;
    let res = post(
        &t,
        &format!("/v1/rpc/{DESKTOP}"),
        json!({ "device": PHONE_A, "env": { "n": "a", "c": "b" } }),
    )
    .await;
    assert_eq!(res.status(), 503);
}

#[tokio::test]
async fn rpc_timeout_is_504() {
    let settings = Settings {
        rpc_timeout: Duration::from_millis(300),
        ..Settings::default()
    };
    let t = start_with(settings, PushOutcome::Sent).await;
    let mut silent = desktop(&t).await;
    let res = post(
        &t,
        &format!("/v1/rpc/{DESKTOP}"),
        json!({ "device": PHONE_A, "env": { "n": "a", "c": "b" } }),
    )
    .await;
    assert_eq!(res.status(), 504);
    // The desktop did see the request, with a relay rid.
    let f = next_json(&mut silent).await;
    assert_eq!(f["type"], "rpc");
    assert_eq!(f["device"], PHONE_A);
    assert!(f["rid"].as_str().is_some_and(|r| !r.is_empty()));
}

/// A desktop that stopped reading: a request the phone was told had failed must not be
/// written later, when the desktop reads again.
#[tokio::test]
async fn a_request_is_not_written_after_the_phone_was_told_it_failed() {
    let settings = Settings {
        rpc_timeout: Duration::from_millis(500),
        max_body: 1024 * 1024,
        max_bodies_per_ip: 64,
        ..Settings::default()
    };
    let t = start_with(settings, PushOutcome::Sent).await;
    let mut stuck = desktop(&t).await;
    let path = format!("/v1/rpc/{DESKTOP}");
    let big = "x".repeat(900 * 1024);
    // Far more than the socket buffers hold, so a write blocks.
    let sent = 24;
    let posts = (0..sent).map(|_| {
        post(
            &t,
            &path,
            json!({ "device": PHONE_A, "env": { "n": "a", "c": big } }),
        )
    });
    // Behind the blocked write until its time is up: it must never arrive.
    let last = async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let body = json!({ "device": PHONE_A, "env": { "n": "last", "c": "b" } });
        post(&t, &path, body).await
    };
    let (posts, last) =
        futures_util::future::join(futures_util::future::join_all(posts), last).await;
    assert!([503, 504].contains(&last.status().as_u16()));
    for res in posts {
        assert!(
            [503, 504].contains(&res.status().as_u16()),
            "{}",
            res.status()
        );
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut seen = 0;
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(message)) = stuck.next().await {
            seen += usize::from(matches!(message, Message::Text(_)));
            if let Message::Text(text) = &message {
                assert!(!text.as_str().contains("\"last\""), "written too late");
            }
            // A close frame can only follow the rest of the request that was cut off.
            assert!(!message.is_close(), "written after the time was up");
        }
    })
    .await;
    assert!(closed.is_ok(), "the blocked connection is given up");
    assert!(seen < sent, "{seen} of {sent} were written");
}

#[tokio::test]
async fn rpc_error_status_from_the_desktop_reaches_the_phone() {
    let t = start().await;
    let mut d = desktop(&t).await;
    for (reply, want) in [
        (json!({ "status": 401 }), 401),
        (json!({ "status": 429 }), 429),
        (json!({ "status": 200 }), 502),
        (json!({}), 502),
    ] {
        let path = format!("/v1/rpc/{DESKTOP}");
        let phone = post(
            &t,
            &path,
            json!({ "device": PHONE_A, "env": { "n": "a", "c": "b" } }),
        );
        let answer = async {
            let f = next_json(&mut d).await;
            let mut frame = json!({ "type": "rpc_reply", "rid": f["rid"] });
            frame
                .as_object_mut()
                .unwrap()
                .extend(reply.as_object().unwrap().clone());
            send_json(&mut d, frame).await;
        };
        let (res, ()) = tokio::join!(phone, answer);
        assert_eq!(res.status(), want, "{reply}");
    }
}

#[tokio::test]
async fn pair_round_trip() {
    let t = start().await;
    let _d = echo_desktop(desktop(&t).await);
    let res = post(
        &t,
        &format!("/v1/pair/{DESKTOP}"),
        json!({ "proof": "good", "name": "Pixel" }),
    )
    .await;
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["device_id"], PHONE_A);
    assert_eq!(body["name"], "Pixel");
    let res = post(
        &t,
        &format!("/v1/pair/{DESKTOP}"),
        json!({ "proof": "bad", "name": "Pixel" }),
    )
    .await;
    assert_eq!(res.status(), 403, "the desktop's status is passed through");
}

#[tokio::test]
async fn pairing_is_rate_limited_per_ip_only() {
    let t = start_with(trusting(), PushOutcome::Sent).await;
    let body = json!({ "proof": "x", "name": "n" });
    let pair = format!("/v1/pair/{DESKTOP}");
    for i in 0..10 {
        let r = post_from(&t, &pair, body.clone(), Some("203.0.113.1")).await;
        assert_eq!(r.status(), 503, "attempt {i} passes the limiter");
    }
    let r = post_from(&t, &pair, body.clone(), Some("203.0.113.1")).await;
    assert_eq!(r.status(), 429, "11th attempt from one IP");
    let r = post_from(
        &t,
        &format!("/v1/pair/{DESKTOP2}"),
        body.clone(),
        Some("203.0.113.1"),
    )
    .await;
    assert_eq!(r.status(), 429, "the IP budget covers every desktop");
    // No per-desktop budget: a stranger cannot lock everyone else out of pairing this desktop.
    let r = post_from(&t, &pair, body, Some("203.0.113.2")).await;
    assert_eq!(r.status(), 503, "another IP still reaches the desktop");
}

async fn open_sse(t: &TestRelay, desktop: &str, device: &str) -> reqwest::Response {
    open_sse_token(t, desktop, device, Some(&token(device))).await
}

async fn open_sse_token(
    t: &TestRelay,
    desktop: &str,
    device: &str,
    tok: Option<&str>,
) -> reqwest::Response {
    let mut url = format!("{}/v1/events/{desktop}?device={device}", t.http);
    if let Some(tok) = tok {
        url.push_str(&format!("&token={tok}"));
    }
    t.client.get(url).send().await.unwrap()
}

async fn read_data_line(res: &mut reqwest::Response, wait: Duration) -> Option<String> {
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let chunk = tokio::time::timeout_at(deadline, res.chunk())
            .await
            .ok()?
            .ok()??;
        buf.push_str(std::str::from_utf8(&chunk).unwrap());
        if let Some(line) = buf.lines().find_map(|l| l.strip_prefix("data:")) {
            return Some(line.trim().to_string());
        }
    }
}

#[tokio::test]
async fn sse_events_reach_only_their_device() {
    let t = start().await;
    let d = echo_desktop(desktop(&t).await);
    let _d2 = desktop_as(&t, DESKTOP2, &[PHONE_A]).await;
    let mut a = open_sse(&t, DESKTOP, PHONE_A).await;
    let mut b = open_sse(&t, DESKTOP, PHONE_B).await;
    let mut other_desktop = open_sse(&t, DESKTOP2, PHONE_A).await;
    assert_eq!(a.status(), 200);
    assert_eq!(other_desktop.status(), 200);
    assert!(
        a.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );

    d.send(json!({ "type": "event", "device": PHONE_A, "env": { "n": "n1", "c": "c1" } }))
        .await
        .unwrap();
    let got = read_data_line(&mut a, Duration::from_secs(5))
        .await
        .expect("device A gets its event");
    assert_eq!(
        serde_json::from_str::<Value>(&got).unwrap(),
        json!({ "n": "n1", "c": "c1" })
    );
    assert_eq!(
        read_data_line(&mut b, Duration::from_millis(300)).await,
        None
    );
    assert_eq!(
        read_data_line(&mut other_desktop, Duration::from_millis(300)).await,
        None
    );
}

#[tokio::test]
async fn sse_ends_when_its_desktop_disconnects() {
    let t = start().await;
    let mut d = desktop(&t).await;
    let _other = desktop_as(&t, DESKTOP2, &[PHONE_A]).await;
    let mut a = open_sse(&t, DESKTOP, PHONE_A).await;
    let mut b = open_sse(&t, DESKTOP2, PHONE_A).await;
    assert_eq!(a.status(), 200);
    assert_eq!(b.status(), 200);
    d.close(None).await.unwrap();
    // A timeout here would mean the browser still believes its old watch is alive.
    tokio::time::timeout(Duration::from_secs(5), async {
        while a.chunk().await.unwrap().is_some() {}
    })
    .await
    .expect("desktop disconnect closes the old stream");
    assert!(
        tokio::time::timeout(Duration::from_millis(150), b.chunk())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn sse_needs_a_listed_device() {
    let t = start().await;
    assert_eq!(
        open_sse(&t, DESKTOP, PHONE_A).await.status(),
        404,
        "unknown desktop"
    );
    let _d = desktop(&t).await;
    assert_eq!(
        open_sse(&t, DESKTOP, PHONE_C).await.status(),
        404,
        "device not paired"
    );
    assert_eq!(open_sse(&t, DESKTOP, PHONE_A).await.status(), 200);
}

#[tokio::test]
async fn sse_streams_are_capped_per_device() {
    let t = start().await;
    let _d = desktop(&t).await;
    let _d2 = desktop_as(&t, DESKTOP2, &[PHONE_A]).await;
    let mut open = Vec::new();
    for _ in 0..5 {
        let r = open_sse(&t, DESKTOP, PHONE_A).await;
        assert_eq!(r.status(), 200);
        open.push(r);
    }
    assert_eq!(open_sse(&t, DESKTOP, PHONE_A).await.status(), 429);
    // The cap is per (desktop, device): the same device id elsewhere is unaffected.
    let other = open_sse(&t, DESKTOP2, PHONE_A).await;
    assert_eq!(other.status(), 200);
    drop(other);
    drop(open.pop());
    // The slot frees once the server notices the closed stream.
    let mut freed = false;
    for _ in 0..50 {
        if open_sse(&t, DESKTOP, PHONE_A).await.status() == 200 {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(freed);
}

#[tokio::test]
async fn sse_streams_are_capped_per_ip() {
    let t = start().await;
    let _d = desktop_as(&t, DESKTOP, &[PHONE_A, PHONE_B, PHONE_C]).await;
    let mut open = Vec::new();
    for device in [PHONE_A, PHONE_B] {
        for _ in 0..5 {
            let r = open_sse(&t, DESKTOP, device).await;
            assert_eq!(r.status(), 200);
            open.push(r);
        }
    }
    assert_eq!(
        open_sse(&t, DESKTOP, PHONE_C).await.status(),
        429,
        "11th stream from one IP"
    );
}

#[tokio::test]
async fn bad_ids_are_400() {
    let t = start().await;
    let env = json!({ "n": "a", "c": "b" });
    for bad in [
        "d_123",
        "p_0123456789abcdef0123456789abcdef",
        "d_0123456789ABCDEF0123456789ABCDEF",
        "x",
    ] {
        let r = post(
            &t,
            &format!("/v1/rpc/{bad}"),
            json!({ "device": PHONE_A, "env": env }),
        )
        .await;
        assert_eq!(r.status(), 400, "rpc desktop id {bad}");
        assert_eq!(
            http_status(connect(&t, bad, Some(SECRET)).await),
            400,
            "ws id {bad}"
        );
    }
    let r = post(
        &t,
        &format!("/v1/rpc/{DESKTOP}"),
        json!({ "device": DESKTOP2, "env": env }),
    )
    .await;
    assert_eq!(r.status(), 400);
    assert_eq!(open_sse(&t, DESKTOP, "p_nothex").await.status(), 400);
    let r = post(&t, &format!("/v1/pair/{PHONE_A}"), json!({ "proof": "x" })).await;
    assert_eq!(r.status(), 400);
    assert_eq!(subscribe(&t, DESKTOP, "p_short", sub(FCM)).await, 400);
}

#[tokio::test]
async fn body_too_large_is_413() {
    let t = start().await;
    let big = "x".repeat(300 * 1024);
    let r = post(
        &t,
        &format!("/v1/rpc/{DESKTOP}"),
        json!({ "device": PHONE_A, "env": { "n": "a", "c": big } }),
    )
    .await;
    assert_eq!(r.status(), 413);
}

#[tokio::test]
async fn rpc_rate_limit_is_429() {
    let t = start().await;
    offline_desktop(&t, DESKTOP, &[PHONE_A, PHONE_B]).await;
    let env = json!({ "n": "a", "c": "b" });
    for i in 0..60 {
        let r = post(
            &t,
            &format!("/v1/rpc/{DESKTOP}"),
            json!({ "device": PHONE_A, "env": env }),
        )
        .await;
        assert_eq!(r.status(), 503, "request {i} is within the budget");
    }
    let r = post(
        &t,
        &format!("/v1/rpc/{DESKTOP}"),
        json!({ "device": PHONE_A, "env": env }),
    )
    .await;
    assert_eq!(r.status(), 429);
    let r = post(
        &t,
        &format!("/v1/rpc/{DESKTOP}"),
        json!({ "device": PHONE_B, "env": env }),
    )
    .await;
    assert_eq!(r.status(), 503, "other devices have their own budget");
}

#[tokio::test]
async fn rpc_is_rate_limited_per_ip() {
    let t = start_with(trusting(), PushOutcome::Sent).await;
    offline_desktop(&t, DESKTOP, &[PHONE_A, PHONE_B, PHONE_C]).await;
    let env = json!({ "n": "a", "c": "b" });
    let rpc = format!("/v1/rpc/{DESKTOP}");
    for device in [PHONE_A, PHONE_B] {
        for _ in 0..60 {
            let r = post_from(
                &t,
                &rpc,
                json!({ "device": device, "env": env }),
                Some("198.51.100.7"),
            )
            .await;
            assert_eq!(r.status(), 503);
        }
    }
    let r = post_from(
        &t,
        &rpc,
        json!({ "device": PHONE_C, "env": env }),
        Some("198.51.100.7"),
    )
    .await;
    assert_eq!(r.status(), 429, "121st request from one IP");
    let r = post_from(
        &t,
        &rpc,
        json!({ "device": PHONE_C, "env": env }),
        Some("198.51.100.8"),
    )
    .await;
    assert_eq!(r.status(), 503, "another IP has its own budget");
}

#[tokio::test]
async fn new_registrations_are_rate_limited_per_ip() {
    let ids: Vec<String> = (0..12).map(|i| format!("d_{i:032x}")).collect();
    // Without --trust-proxy a forged X-Forwarded-For changes nothing.
    let t = start().await;
    for id in &ids[..10] {
        assert_eq!(
            http_status(connect_from(&t, id, Some(SECRET), Some("192.0.2.1")).await),
            101
        );
    }
    assert_eq!(
        http_status(connect_from(&t, &ids[10], Some(SECRET), Some("192.0.2.2")).await),
        429
    );
    assert_eq!(
        http_status(connect(&t, &ids[0], Some(SECRET)).await),
        101,
        "known ids still connect"
    );

    // Behind a trusted proxy the forwarded address counts.
    let t = start_with(trusting(), PushOutcome::Sent).await;
    for id in &ids[..10] {
        assert_eq!(
            http_status(connect_from(&t, id, Some(SECRET), Some("192.0.2.1")).await),
            101
        );
    }
    assert_eq!(
        http_status(connect_from(&t, &ids[10], Some(SECRET), Some("192.0.2.1")).await),
        429
    );
    assert_eq!(
        http_status(connect_from(&t, &ids[11], Some(SECRET), Some("192.0.2.2")).await),
        101
    );
}

fn write(dir: &Path, name: &str, v: Value) {
    std::fs::write(dir.join(name), v.to_string()).unwrap();
}

#[tokio::test]
async fn stale_registrations_expire() {
    let dir = tempfile::tempdir().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    write(
        dir.path(),
        "desktops.json",
        json!({
            DESKTOP: { "hash": "00", "devices": [PHONE_A], "last_seen": now - 91 * 24 * 3600 },
            DESKTOP2: { "hash": "00", "devices": [PHONE_A], "last_seen": now - 3600 },
        }),
    );
    write(
        dir.path(),
        "push.json",
        json!({ format!("{DESKTOP}/{PHONE_A}"): sub(FCM), format!("{DESKTOP2}/{PHONE_A}"): sub(FCM) }),
    );
    let t = start_in(dir, Settings::default(), PushOutcome::Sent).await;
    assert!(
        t.relay.push_subscription(DESKTOP, PHONE_A).is_none(),
        "expired with its desktop"
    );
    assert!(t.relay.push_subscription(DESKTOP2, PHONE_A).is_some());
    assert_eq!(
        http_status(connect(&t, DESKTOP, Some(SECRET)).await),
        101,
        "the id is free again"
    );
    assert_eq!(
        http_status(connect(&t, DESKTOP2, Some(SECRET)).await),
        401,
        "still registered"
    );
}

#[tokio::test]
async fn legacy_desktops_file_still_loads() {
    let dir = tempfile::tempdir().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    write(
        dir.path(),
        "desktops.json",
        json!({
            DESKTOP: "00",
            // Device lists of the previous version: bare ids, which carry no auth.
            DESKTOP2: { "hash": "00", "devices": [PHONE_A], "last_seen": now },
        }),
    );
    let t = start_in(dir, Settings::default(), PushOutcome::Sent).await;
    assert_eq!(http_status(connect(&t, DESKTOP, Some(SECRET)).await), 401);
    assert_eq!(
        open_sse(&t, DESKTOP2, PHONE_A).await.status(),
        401,
        "known but no auth"
    );
    assert_eq!(open_sse(&t, DESKTOP2, PHONE_B).await.status(), 404);
}

#[test]
fn push_endpoints_are_limited_to_known_services() {
    for ok in [
        "https://fcm.googleapis.com/fcm/send/abc",
        "https://web.push.apple.com/QW1",
        "https://api.push.apple.com/x",
        "https://updates.push.services.mozilla.com/wpush/v2/x",
        "https://db5p.notify.windows.com/w/?token=x",
        "https://wns2-par02p.notify.windows.com/x",
        "https://a.b.wns.windows.com/x",
        "https://fcm.googleapis.com:443/x",
    ] {
        assert!(allowed_push_endpoint(ok), "{ok}");
    }
    for bad in [
        "http://fcm.googleapis.com/x",
        "https://fcm.googleapis.com:8443/x",
        "https://fcm.googleapis.com./x",
        "https://localhost.:9555/x",
        "https://x.nip.io/x",
        "https://foo.internal/x",
        "https://127.0.0.1/x",
        "https://[::1]/x",
        "https://push.apple.com/x",
        "https://.push.apple.com/x",
        "https://evilpush.apple.com/x",
        "https://fcm.googleapis.com.evil.com/x",
        "https://user:pw@fcm.googleapis.com/x",
        "not a url",
    ] {
        assert!(!allowed_push_endpoint(bad), "{bad}");
    }
}

#[tokio::test]
async fn push_subscription_is_stored_and_used() {
    let t = start().await;
    let r = t
        .client
        .get(format!("{}/v1/vapid", t.http))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.json::<Value>().await.unwrap()["public_key"],
        "TEST_PUBLIC_KEY"
    );

    assert_eq!(
        subscribe(&t, DESKTOP, PHONE_A, sub(FCM)).await,
        404,
        "desktop unknown"
    );
    let d = echo_desktop(desktop(&t).await);
    for bad in [
        sub("https://localhost.:9555/x"),
        sub("https://x.nip.io/x"),
        json!({ "endpoint": FCM }),
    ] {
        assert_eq!(subscribe(&t, DESKTOP, PHONE_A, bad).await, 400);
    }
    let huge = json!({ "endpoint": FCM, "keys": { "p256dh": "k".repeat(5000), "auth": "a" } });
    assert_eq!(subscribe(&t, DESKTOP, PHONE_A, huge).await, 413);
    assert_eq!(
        subscribe(&t, DESKTOP, PHONE_C, sub(FCM)).await,
        404,
        "device not paired"
    );
    assert_eq!(subscribe(&t, DESKTOP, PHONE_A, sub(FCM)).await, 204);
    let second = "https://fcm.googleapis.com/fcm/send/second";
    assert_eq!(subscribe(&t, DESKTOP, PHONE_A, sub(second)).await, 204);
    let stored = t.relay.push_subscription(DESKTOP, PHONE_A).expect("stored");
    assert_eq!(stored["endpoint"], second, "one subscription per device");
    let file = std::fs::read_to_string(t.dir.path().join("push.json")).unwrap();
    assert!(file.contains(&format!("{DESKTOP}/{PHONE_A}")) && !file.contains("send/abc"));

    d.send(json!({ "type": "push", "device": PHONE_A }))
        .await
        .unwrap();
    d.send(json!({ "type": "push", "device": PHONE_B }))
        .await
        .unwrap();
    assert!(wait_until(|| !t.pushes.lock().unwrap().is_empty()).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*t.pushes.lock().unwrap(), vec![second.to_string()]);
}

#[tokio::test]
async fn pushes_are_coalesced_and_rate_limited_per_desktop() {
    let t = start_with(
        Settings {
            push_per_minute: 2,
            ..Settings::default()
        },
        PushOutcome::Sent,
    )
    .await;
    let mut d = desktop_as(&t, DESKTOP, &[PHONE_A, PHONE_B, PHONE_C]).await;
    for phone in [PHONE_A, PHONE_B, PHONE_C] {
        assert_eq!(subscribe(&t, DESKTOP, phone, sub(FCM)).await, 204);
    }
    // A burst for one device is one delivery.
    for _ in 0..50 {
        send_json(&mut d, json!({ "type": "push", "device": PHONE_A })).await;
    }
    sync(&mut d).await;
    assert!(wait_until(|| t.pushes.lock().unwrap().len() == 1).await);
    // Other devices of the same desktop share its per-minute budget (2).
    send_json(&mut d, json!({ "type": "push", "device": PHONE_B })).await;
    send_json(&mut d, json!({ "type": "push", "device": PHONE_C })).await;
    sync(&mut d).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(t.pushes.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_coalesced_push_sends_the_latest_payload_when_its_window_ends() {
    let t = start_with(
        Settings {
            push_coalesce: Duration::from_millis(300),
            ..Settings::default()
        },
        PushOutcome::Sent,
    )
    .await;
    let mut d = desktop(&t).await;
    assert_eq!(subscribe(&t, DESKTOP, PHONE_A, sub(FCM)).await, 204);
    for c in ["first", "second", "third"] {
        let env = json!({ "n": "x", "c": c });
        send_json(
            &mut d,
            json!({ "type": "push", "device": PHONE_A, "env": env }),
        )
        .await;
    }
    sync(&mut d).await;
    assert!(wait_until(|| t.payloads.lock().unwrap().len() == 2).await);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let got = t.payloads.lock().unwrap().clone();
    assert_eq!(got.len(), 2, "one trailing push, not one per frame");
    let c = |p: &Option<Vec<u8>>| {
        serde_json::from_slice::<Value>(p.as_ref().unwrap()).unwrap()["c"].clone()
    };
    assert_eq!((c(&got[0]), c(&got[1])), (json!("first"), json!("third")));
}

#[tokio::test]
async fn push_frames_only_reach_the_senders_devices() {
    let t = start().await;
    let _d = desktop(&t).await;
    assert_eq!(subscribe(&t, DESKTOP, PHONE_A, sub(FCM)).await, 204);
    // Another desktop that does not list PHONE_A, and one that lists it but has no subscription.
    let mut other = desktop_as(&t, DESKTOP2, &[PHONE_B]).await;
    send_json(&mut other, json!({ "type": "push", "device": PHONE_A })).await;
    sync(&mut other).await;
    send_json(
        &mut other,
        json!({ "type": "devices", "devices": [PHONE_A] }),
    )
    .await;
    send_json(&mut other, json!({ "type": "push", "device": PHONE_A })).await;
    sync(&mut other).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(t.pushes.lock().unwrap().is_empty(), "no cross-desktop push");
    assert_eq!(
        subscribe(&t, DESKTOP2, PHONE_B, sub(FCM)).await,
        404,
        "PHONE_B was unpaired"
    );
}

#[tokio::test]
async fn unpaired_devices_lose_their_subscription() {
    let t = start().await;
    let mut d = desktop(&t).await;
    assert_eq!(subscribe(&t, DESKTOP, PHONE_A, sub(FCM)).await, 204);
    assert_eq!(subscribe(&t, DESKTOP, PHONE_B, sub(FCM)).await, 204);
    send_json(&mut d, json!({ "type": "devices", "devices": [PHONE_B] })).await;
    sync(&mut d).await;
    assert!(t.relay.push_subscription(DESKTOP, PHONE_A).is_none());
    assert!(t.relay.push_subscription(DESKTOP, PHONE_B).is_some());
}

#[tokio::test]
async fn gone_push_subscription_is_dropped() {
    let t = start_with(Settings::default(), PushOutcome::Gone).await;
    let d = echo_desktop(desktop(&t).await);
    assert_eq!(subscribe(&t, DESKTOP, PHONE_A, sub(FCM)).await, 204);
    d.send(json!({ "type": "push", "device": PHONE_A }))
        .await
        .unwrap();
    assert!(wait_until(|| t.relay.push_subscription(DESKTOP, PHONE_A).is_none()).await);
    assert_eq!(t.pushes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn healthz_static_and_headers() {
    let web = tempfile::tempdir().unwrap();
    std::fs::write(web.path().join("index.html"), "<p>app</p>").unwrap();
    std::fs::write(web.path().join("app.js"), "console.log(1)").unwrap();
    std::fs::create_dir(web.path().join("assets")).unwrap();
    std::fs::write(web.path().join("assets/index-abc.js"), "1").unwrap();
    let settings = Settings {
        hsts: true,
        static_dir: Some(web.path().to_path_buf()),
        ..Settings::default()
    };
    let t = start_with(settings, PushOutcome::Sent).await;
    let get = |p: &str| t.client.get(format!("{}{p}", t.http)).send();
    let r = get("/healthz").await.unwrap();
    assert_eq!(r.headers()["strict-transport-security"], "max-age=31536000");
    assert_eq!(r.headers()["cross-origin-resource-policy"], "same-origin");
    assert!(r.headers().get("content-security-policy").is_none());
    assert_eq!(r.text().await.unwrap(), "ok");
    let r = get("/app.js").await.unwrap();
    let csp = r.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        csp.starts_with("default-src 'none'; script-src 'self'")
            && csp.ends_with("frame-ancestors 'none'")
    );
    assert_eq!(r.headers()["cross-origin-resource-policy"], "same-origin");
    assert_eq!(r.headers()["cache-control"], "no-cache");
    assert_eq!(r.text().await.unwrap(), "console.log(1)");
    let r = get("/assets/index-abc.js").await.unwrap();
    assert_eq!(
        r.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );
    let r = get("/m/some/route").await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers().get("content-security-policy").is_some());
    assert_eq!(
        r.headers()["cache-control"],
        "no-cache",
        "the page is never kept stale"
    );
    assert_eq!(r.text().await.unwrap(), "<p>app</p>");
    let r = get("/v1/nothing").await.unwrap();
    assert_eq!(r.status(), 404);
    assert!(r.headers().get("content-security-policy").is_none());
    assert!(r.headers().get("cache-control").is_none());
}

#[tokio::test]
async fn rpc_needs_the_device_token() {
    let t = start().await;
    let mut d = desktop(&t).await;
    let rpc = format!("/v1/rpc/{DESKTOP}");
    let body = json!({ "device": PHONE_A, "env": { "n": "a", "c": "b" } });
    let wrong = token(PHONE_B);
    for tok in [None, Some("x"), Some(wrong.as_str())] {
        let r = post_token(&t, &rpc, body.clone(), None, tok).await;
        assert_eq!(r.status(), 401, "token {tok:?}");
    }
    let unknown = json!({ "device": PHONE_C, "env": { "n": "a", "c": "b" } });
    let r = post_token(&t, &rpc, unknown, None, Some(&token(PHONE_C))).await;
    assert_eq!(r.status(), 404, "device not paired with this desktop");
    // Nothing of the above reached the desktop: the next frame it sees is our pong.
    send_json(&mut d, json!({ "type": "ping" })).await;
    assert_eq!(next_json(&mut d).await["type"], "pong");
    // Failed tokens do not spend the device's own budget.
    for _ in 0..70 {
        let r = post_token(&t, &rpc, body.clone(), None, Some("bad")).await;
        assert_eq!(r.status(), 401);
    }
    let _d = echo_desktop(d);
    let r = post(&t, &rpc, body).await;
    assert_eq!(r.status(), 200);
}

#[tokio::test]
async fn sse_needs_the_device_token() {
    let t = start().await;
    let _d = desktop(&t).await;
    assert_eq!(
        open_sse_token(&t, DESKTOP, PHONE_A, None).await.status(),
        401
    );
    assert_eq!(
        open_sse_token(&t, DESKTOP, PHONE_A, Some(&token(PHONE_B)))
            .await
            .status(),
        401
    );
    assert_eq!(
        open_sse_token(&t, DESKTOP, PHONE_C, Some(&token(PHONE_C)))
            .await
            .status(),
        404
    );
    assert_eq!(open_sse(&t, DESKTOP, PHONE_A).await.status(), 200);
}

#[tokio::test]
async fn push_subscribe_needs_the_device_token() {
    let t = start().await;
    let _d = desktop(&t).await;
    let path = format!("/v1/push/{DESKTOP}");
    assert_eq!(subscribe(&t, DESKTOP, PHONE_A, sub(FCM)).await, 204);
    let evil = json!({ "device": PHONE_A, "subscription": sub("https://fcm.googleapis.com/fcm/send/evil") });
    for tok in [None, Some(token(PHONE_B))] {
        let r = post_token(&t, &path, evil.clone(), None, tok.as_deref()).await;
        assert_eq!(r.status(), 401);
    }
    assert_eq!(
        t.relay.push_subscription(DESKTOP, PHONE_A).unwrap()["endpoint"],
        FCM,
        "not overwritten"
    );
}

#[tokio::test]
async fn devices_without_auth_are_refused() {
    let t = start().await;
    let mut d = connect(&t, DESKTOP, Some(SECRET)).await.unwrap();
    // The previous frame format: bare ids, no auth. Also a malformed auth.
    send_json(
        &mut d,
        json!({ "type": "devices", "devices": [PHONE_A, { "id": PHONE_B, "auth": "nothex" }] }),
    )
    .await;
    sync(&mut d).await;
    assert_eq!(open_sse(&t, DESKTOP, PHONE_A).await.status(), 401);
    assert_eq!(open_sse(&t, DESKTOP, PHONE_B).await.status(), 401);
    assert_eq!(subscribe(&t, DESKTOP, PHONE_A, sub(FCM)).await, 401);
    let r = post(
        &t,
        &format!("/v1/rpc/{DESKTOP}"),
        json!({ "device": PHONE_A, "env": { "n": "a", "c": "b" } }),
    )
    .await;
    assert_eq!(r.status(), 401);
    // An upper-case auth is accepted (hex is compared lower-case).
    send_json(
        &mut d,
        json!({ "type": "devices", "devices": [{ "id": PHONE_A, "auth": auth(PHONE_A).to_uppercase() }] }),
    )
    .await;
    sync(&mut d).await;
    assert_eq!(open_sse(&t, DESKTOP, PHONE_A).await.status(), 200);
}

#[tokio::test]
async fn unpaired_devices_lose_their_event_stream() {
    let t = start().await;
    let mut d = desktop(&t).await;
    let mut a = open_sse(&t, DESKTOP, PHONE_A).await;
    let mut b = open_sse(&t, DESKTOP, PHONE_B).await;
    assert_eq!((a.status().as_u16(), b.status().as_u16()), (200, 200));
    let list = json!([{ "id": PHONE_B, "auth": auth(PHONE_B) }]);
    send_json(&mut d, json!({ "type": "devices", "devices": list })).await;
    sync(&mut d).await;
    // A's stream ends (end of body), B's stays open.
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match a.chunk().await {
                Ok(Some(_)) => continue,
                _ => return true,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(ended, "removed device's stream is closed");
    assert!(
        tokio::time::timeout(Duration::from_millis(300), b.chunk())
            .await
            .is_err(),
        "listed device keeps its stream"
    );
    assert_eq!(open_sse(&t, DESKTOP, PHONE_A).await.status(), 404);
}

#[tokio::test]
async fn push_frames_carry_the_sealed_envelope_as_is() {
    let t = start_with(
        Settings {
            push_coalesce: Duration::ZERO,
            ..Settings::default()
        },
        PushOutcome::Sent,
    )
    .await;
    let mut d = desktop(&t).await;
    assert_eq!(subscribe(&t, DESKTOP, PHONE_A, sub(FCM)).await, 204);
    let env = json!({ "n": "bm9uY2U", "c": "Y2lwaGVydGV4dA" });
    send_json(
        &mut d,
        json!({ "type": "push", "device": PHONE_A, "env": env }),
    )
    .await;
    sync(&mut d).await;
    let big = json!({ "n": "x", "c": "y".repeat(4000) });
    send_json(
        &mut d,
        json!({ "type": "push", "device": PHONE_A, "env": big }),
    )
    .await;
    sync(&mut d).await;
    send_json(&mut d, json!({ "type": "push", "device": PHONE_A })).await;
    sync(&mut d).await;
    assert!(wait_until(|| t.payloads.lock().unwrap().len() == 3).await);
    let got = t.payloads.lock().unwrap().clone();
    let first: Value = serde_json::from_slice(got[0].as_ref().expect("payload")).unwrap();
    assert_eq!(first, env);
    assert!(got[1].is_none(), "too big: sent without a payload");
    assert!(got[2].is_none());
}

#[tokio::test]
async fn a_relay_for_one_desktop_refuses_every_other() {
    let settings = Settings {
        only_desktop: Some(DESKTOP.to_string()),
        ..Settings::default()
    };
    let t = start_with(settings, PushOutcome::Sent).await;
    assert_eq!(http_status(connect(&t, DESKTOP2, Some(SECRET)).await), 403);
    assert!(connect(&t, DESKTOP, Some(SECRET)).await.is_ok());
}

/// Opens a request and never finishes its body.
async fn unfinished(t: &TestRelay, ip: &str) -> TcpStream {
    use tokio::io::AsyncWriteExt;
    let mut s = TcpStream::connect(t.http.trim_start_matches("http://"))
        .await
        .unwrap();
    let head = format!(
        "POST /v1/pair/{DESKTOP} HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: {ip}\r\nContent-Length: 1000\r\n\r\n{{"
    );
    s.write_all(head.as_bytes()).await.unwrap();
    s
}

async fn answer(s: &mut TcpStream) -> String {
    use tokio::io::AsyncReadExt;
    let mut text = String::new();
    tokio::time::timeout(Duration::from_secs(5), s.read_to_string(&mut text))
        .await
        .expect("the connection is closed")
        .unwrap();
    text
}

#[tokio::test]
async fn a_body_that_never_ends_is_given_up() {
    let t = start_with(
        Settings {
            body_timeout: Duration::from_millis(300),
            ..trusting()
        },
        PushOutcome::Sent,
    )
    .await;
    let mut s = unfinished(&t, "203.0.113.1").await;
    assert!(answer(&mut s).await.starts_with("HTTP/1.1 408"));
}

#[tokio::test]
async fn one_address_cannot_open_many_unfinished_requests() {
    let t = start_with(
        Settings {
            max_bodies_per_ip: 2,
            body_timeout: Duration::from_millis(1500),
            ..trusting()
        },
        PushOutcome::Sent,
    )
    .await;
    let mut held = [
        unfinished(&t, "203.0.113.1").await,
        unfinished(&t, "203.0.113.1").await,
    ];
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut third = unfinished(&t, "203.0.113.1").await;
    assert!(answer(&mut third).await.starts_with("HTTP/1.1 429"));
    let pair = async |ip| {
        post_from(
            &t,
            &format!("/v1/pair/{DESKTOP}"),
            json!({ "proof": "x" }),
            Some(ip),
        )
        .await
        .status()
    };
    assert_eq!(pair("203.0.113.2").await, 503, "others are not affected");
    for s in &mut held {
        assert!(answer(s).await.starts_with("HTTP/1.1 408"));
    }
    assert_eq!(pair("203.0.113.1").await, 503, "its places are free again");
}

#[tokio::test]
async fn connections_are_capped_and_idle_ones_make_room() {
    let t = start_with(
        Settings {
            max_connections: 3,
            idle_timeout: Duration::from_millis(1000),
            ..trusting()
        },
        PushOutcome::Sent,
    )
    .await;
    let addr = t.http.trim_start_matches("http://").to_owned();
    let mut silent = Vec::new();
    for _ in 0..3 {
        silent.push(TcpStream::connect(&addr).await.unwrap());
    }
    let ask = || t.client.get(format!("{}/healthz", t.http)).send();
    assert!(
        tokio::time::timeout(Duration::from_millis(300), ask())
            .await
            .is_err(),
        "every place is taken"
    );
    let ok = tokio::time::timeout(Duration::from_secs(5), ask())
        .await
        .expect("silent connections were closed")
        .unwrap();
    assert_eq!(ok.status(), 200);
}

#[tokio::test]
async fn pings_and_keepalives_count_as_activity() {
    let t = start_with(
        Settings {
            idle_timeout: Duration::from_millis(600),
            ping_interval: Duration::from_millis(150),
            sse_keepalive: Duration::from_millis(150),
            ..Settings::default()
        },
        PushOutcome::Sent,
    )
    .await;
    let mut ws = desktop(&t).await;
    let mut sse = open_sse(&t, DESKTOP, PHONE_A).await;
    assert_eq!(sse.status(), 200);
    let until = tokio::time::Instant::now() + Duration::from_millis(1800);
    while tokio::time::Instant::now() < until {
        if tokio::time::timeout(Duration::from_millis(100), ws.next())
            .await
            .is_ok()
        {
            send_json(&mut ws, json!({ "type": "pong" })).await;
        }
    }
    send_json(
        &mut ws,
        json!({ "type": "event", "device": PHONE_A, "env": { "n": "late" } }),
    )
    .await;
    let line = read_data_line(&mut sse, Duration::from_secs(3)).await;
    assert!(line.unwrap().contains("late"));
}
