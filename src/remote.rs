//! Phone access over the local network ("폰 연결", docs/MOBILE.md, stage 1).
//!
//! Off by default. Nothing here touches the loopback API or its guard
//! ([`crate::security`]): when the user asks for a pairing QR in the desktop UI, a
//! **second, separate** listener starts on this machine's private LAN address and
//! serves only:
//!
//! - `GET  /m`               the phone page (static HTML, no data);
//! - `POST /m/api/pair`      trade the one-time code from the QR for a device token;
//! - `GET  /m/api/board`     a reduced, read-only board, for a paired device only.
//!
//! Every request on that listener must come from a private, link-local or loopback
//! peer address and carry `Host: <advertised ip>:<port>` (DNS rebinding). The pairing
//! code is random (256 bits), single use and expires after five minutes; device
//! tokens are random too and only their SHA-256 is kept, in memory. Turning phone
//! access off, or quitting the app, stops the listener and forgets every device.

use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};

/// Preferred LAN port (the loopback API keeps 4747). Falls back to a free port.
pub const LAN_PORT: u16 = 4748;
/// How long a pairing QR stays valid.
pub const OFFER_TTL: Duration = Duration::from_secs(5 * 60);
/// Wrong codes tolerated before the current QR is thrown away.
const MAX_FAILURES: u8 = 5;
/// Paired phones at the same time.
pub const MAX_DEVICES: usize = 5;
/// Finished sessions sent to the phone (the rest stay on the desktop).
const DONE_LIMIT: usize = 20;

const PHONE_PAGE: &str = include_str!("remote_mobile.html");

type BoardFuture = Pin<Box<dyn Future<Output = Option<Bytes>> + Send>>;
type BoardSource = Arc<dyn Fn() -> BoardFuture + Send + Sync>;

/// Phone-access state of one server.
pub struct Remote {
    inner: Mutex<Inner>,
    board: BoardSource,
}

#[derive(Default)]
struct Inner {
    lan: Option<Lan>,
    offer: Option<Offer>,
    devices: Vec<Device>,
}

struct Lan {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Drop for Lan {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

struct Offer {
    hash: [u8; 32],
    expires: Instant,
    expires_at: DateTime<Utc>,
    failures: u8,
}

struct Device {
    id: String,
    name: String,
    token_hash: [u8; 32],
    paired_at: DateTime<Utc>,
    last_seen: Option<DateTime<Utc>>,
}

/// What the desktop UI shows (`GET /api/remote`). Never contains a secret.
#[derive(Debug, Serialize)]
pub struct RemoteStatus {
    pub enabled: bool,
    /// `ip:port` the phone dials, while enabled.
    pub address: Option<String>,
    pub offer_expires_at: Option<DateTime<Utc>>,
    pub devices: Vec<DeviceView>,
    pub max_devices: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub paired_at: DateTime<Utc>,
    pub last_seen: Option<DateTime<Utc>>,
}

/// A fresh pairing QR (`POST /api/remote/pair`). Shown once, on this machine only.
#[derive(Debug, Serialize)]
pub struct PairingOffer {
    /// `http://<ip>:<port>/m#pair=<code>`: the code rides in the fragment, which
    /// browsers never send to the server or put in a Referer.
    pub url: String,
    pub qr_svg: String,
    pub address: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteError {
    /// No private (RFC 1918 / link-local / ULA) address to offer the phone.
    NoLanAddress,
    /// The LAN listener could not be started.
    Bind,
    /// The phone's code is unknown, used, or wrong.
    BadCode,
    /// The QR expired.
    Expired,
    TooManyDevices,
}

impl RemoteError {
    pub fn code(self) -> &'static str {
        match self {
            RemoteError::NoLanAddress => "no_lan_address",
            RemoteError::Bind => "lan_bind_failed",
            RemoteError::BadCode => "bad_pairing_code",
            RemoteError::Expired => "pairing_code_expired",
            RemoteError::TooManyDevices => "too_many_devices",
        }
    }

    pub fn status(self) -> StatusCode {
        match self {
            RemoteError::NoLanAddress | RemoteError::Bind => StatusCode::SERVICE_UNAVAILABLE,
            RemoteError::BadCode | RemoteError::Expired => StatusCode::UNAUTHORIZED,
            RemoteError::TooManyDevices => StatusCode::CONFLICT,
        }
    }

    fn message(self) -> &'static str {
        match self {
            RemoteError::NoLanAddress => {
                "This computer has no private network address to offer a phone."
            }
            RemoteError::Bind => "The phone listener could not be started.",
            RemoteError::BadCode => "Unknown or already used pairing code. Scan a new QR.",
            RemoteError::Expired => "The pairing QR expired. Make a new one on the computer.",
            RemoteError::TooManyDevices => "Too many phones are paired. Remove one first.",
        }
    }

    pub fn into_response(self) -> Response {
        (
            self.status(),
            Json(json!({ "error": self.code(), "message": self.message() })),
        )
            .into_response()
    }
}

fn random_secret() -> String {
    let mut buf = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

fn digest(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

/// Constant-time equality, so a wrong token leaks nothing through timing.
fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Remote {
    /// Phone access backed by the server's cached board.
    pub fn new() -> Arc<Self> {
        Self::with_board(Arc::new(|| {
            Box::pin(crate::server::cached_board()) as BoardFuture
        }))
    }

    fn with_board(board: BoardSource) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner::default()),
            board,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> RemoteStatus {
        let inner = self.lock();
        RemoteStatus {
            enabled: inner.lan.is_some(),
            address: inner.lan.as_ref().map(|lan| lan.addr.to_string()),
            offer_expires_at: inner
                .offer
                .as_ref()
                .filter(|o| o.expires > Instant::now())
                .map(|o| o.expires_at),
            devices: inner
                .devices
                .iter()
                .map(|d| DeviceView {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    paired_at: d.paired_at,
                    last_seen: d.last_seen,
                })
                .collect(),
            max_devices: MAX_DEVICES,
        }
    }

    /// Start the LAN listener on this machine's private address (if it is not running
    /// yet) and make a new pairing QR. Any earlier, unused QR stops working.
    pub async fn start_pairing(self: &Arc<Self>) -> Result<PairingOffer, RemoteError> {
        let ip = lan_address().ok_or(RemoteError::NoLanAddress)?;
        self.start_pairing_on(ip).await
    }

    /// [`start_pairing`](Self::start_pairing) on a given address (tests use loopback).
    pub(crate) async fn start_pairing_on(
        self: &Arc<Self>,
        ip: IpAddr,
    ) -> Result<PairingOffer, RemoteError> {
        if !peer_allowed(ip) || ip.is_unspecified() {
            return Err(RemoteError::NoLanAddress);
        }
        let running = self.lock().lan.as_ref().map(|lan| lan.addr);
        let addr = match running {
            Some(addr) => addr,
            None => {
                let lan = self.listen(ip).await?;
                let addr = lan.addr;
                let mut inner = self.lock();
                match &inner.lan {
                    // Another request started one meanwhile: keep that one.
                    Some(existing) => existing.addr,
                    None => {
                        inner.lan = Some(lan);
                        addr
                    }
                }
            }
        };

        let code = random_secret();
        let expires_at = Utc::now() + chrono::Duration::from_std(OFFER_TTL).unwrap_or_default();
        self.lock().offer = Some(Offer {
            hash: digest(&code),
            expires: Instant::now() + OFFER_TTL,
            expires_at,
            failures: 0,
        });
        let url = format!("http://{addr}/m#pair={code}");
        tracing::info!(address = %addr, "phone pairing offer created");
        Ok(PairingOffer {
            qr_svg: qr_svg(&url),
            url,
            address: addr.to_string(),
            expires_at,
        })
    }

    async fn listen(self: &Arc<Self>, ip: IpAddr) -> Result<Lan, RemoteError> {
        let listener = match TcpListener::bind((ip, LAN_PORT)).await {
            Ok(l) => l,
            Err(_) => TcpListener::bind((ip, 0))
                .await
                .map_err(|_| RemoteError::Bind)?,
        };
        let addr = listener.local_addr().map_err(|_| RemoteError::Bind)?;
        let app = lan_router(LanState {
            remote: Arc::downgrade(self),
            advertised: addr,
        });
        let (tx, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let served = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
            if let Err(error) = served {
                tracing::warn!(kind = ?error.kind(), "phone listener ended with an error");
            }
        });
        tracing::info!(address = %addr, "phone listener started on the local network");
        Ok(Lan {
            addr,
            shutdown: Some(tx),
            task,
        })
    }

    /// Stop the LAN listener and forget every device and QR.
    pub fn disable(&self) {
        let mut inner = self.lock();
        let was_on = inner.lan.is_some();
        *inner = Inner::default();
        if was_on {
            tracing::info!("phone access turned off");
        }
    }

    /// Forget one phone. `false` when there is no such device.
    pub fn revoke(&self, id: &str) -> bool {
        let mut inner = self.lock();
        let before = inner.devices.len();
        inner.devices.retain(|d| d.id != id);
        inner.devices.len() != before
    }

    /// Trade the QR's code for a device token (single use).
    fn redeem(&self, code: &str, name: &str) -> Result<(String, String), RemoteError> {
        let mut inner = self.lock();
        let Some(offer) = inner.offer.as_mut() else {
            return Err(RemoteError::BadCode);
        };
        if offer.expires <= Instant::now() {
            inner.offer = None;
            return Err(RemoteError::Expired);
        }
        if !same(&offer.hash, &digest(code.trim())) {
            offer.failures += 1;
            if offer.failures >= MAX_FAILURES {
                inner.offer = None;
                tracing::warn!("pairing QR discarded after repeated wrong codes");
            }
            return Err(RemoteError::BadCode);
        }
        if inner.devices.len() >= MAX_DEVICES {
            return Err(RemoteError::TooManyDevices);
        }
        inner.offer = None;
        let token = random_secret();
        let id = uuid::Uuid::new_v4().to_string();
        inner.devices.push(Device {
            id: id.clone(),
            name: clean_name(name),
            token_hash: digest(&token),
            paired_at: Utc::now(),
            last_seen: None,
        });
        tracing::info!(device = %id, "phone paired");
        Ok((id, token))
    }

    /// The device id for a token, updating when it was last seen.
    fn authorize(&self, token: &str) -> Option<String> {
        let hash = digest(token.trim());
        let mut inner = self.lock();
        let device = inner
            .devices
            .iter_mut()
            .find(|d| same(&d.token_hash, &hash))?;
        device.last_seen = Some(Utc::now());
        Some(device.id.clone())
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        // `Lan`'s own Drop stops the listener.
        self.inner.get_mut().map(|i| i.lan.take()).ok();
    }
}

fn clean_name(raw: &str) -> String {
    let name: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect::<String>()
        .trim()
        .to_owned();
    if name.is_empty() {
        "Phone".to_owned()
    } else {
        name
    }
}

fn qr_svg(url: &str) -> String {
    match qrcode::QrCode::new(url.as_bytes()) {
        Ok(code) => code
            .render::<qrcode::render::svg::Color>()
            .min_dimensions(240, 240)
            .quiet_zone(true)
            .build(),
        Err(_) => String::new(),
    }
}

/// May this peer address talk to the phone listener at all?
/// Loopback, RFC 1918, link-local and IPv6 unique-local addresses only.
pub fn peer_allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_private(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4_private(v4),
            None => {
                let first = v6.segments()[0];
                v6.is_loopback()
                    || (first & 0xfe00) == 0xfc00 // fc00::/7 unique local
                    || (first & 0xffc0) == 0xfe80 // fe80::/10 link local
            }
        },
    }
}

fn v4_private(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private() || ip.is_link_local()
}

/// This machine's address on the network that holds the default route, when it is
/// private. A UDP `connect` only picks a route; no packet is sent.
pub fn lan_address() -> Option<IpAddr> {
    let probe = |bind: SocketAddr, target: SocketAddr| {
        let socket = std::net::UdpSocket::bind(bind).ok()?;
        socket.connect(target).ok()?;
        socket.local_addr().ok().map(|a| a.ip())
    };
    let v4 = probe(
        (Ipv4Addr::UNSPECIFIED, 0).into(),
        (Ipv4Addr::new(192, 0, 2, 1), 9).into(), // TEST-NET-1, never answered
    );
    let v6 = || {
        probe(
            (Ipv6Addr::UNSPECIFIED, 0).into(),
            ("2001:db8::1".parse::<Ipv6Addr>().ok()?, 9).into(), // documentation prefix
        )
    };
    v4.into_iter()
        .chain(v6())
        .find(|ip| peer_allowed(*ip) && !ip.is_loopback() && !ip.is_unspecified())
}

/// Why the phone listener refused a request (testable without sockets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanRejection {
    ForeignPeer,
    ForbiddenHost,
    MissingClientHeader,
}

/// The phone listener's guard: private peer, exact advertised `Host`, and the
/// client marker on writes (same reasons as [`crate::security::check`]).
pub fn lan_check(
    method: &Method,
    peer: IpAddr,
    host: Option<&str>,
    marker: Option<&str>,
    advertised: SocketAddr,
) -> Result<(), LanRejection> {
    if !peer_allowed(peer) {
        return Err(LanRejection::ForeignPeer);
    }
    let host_ok = host
        .map(|h| h.trim().eq_ignore_ascii_case(&advertised.to_string()))
        .unwrap_or(false);
    if !host_ok {
        return Err(LanRejection::ForbiddenHost);
    }
    if !matches!(*method, Method::GET | Method::HEAD) && marker.map(str::trim) != Some("1") {
        return Err(LanRejection::MissingClientHeader);
    }
    Ok(())
}

#[derive(Clone)]
struct LanState {
    remote: Weak<Remote>,
    advertised: SocketAddr,
}

fn lan_router(state: LanState) -> Router {
    Router::new()
        .route("/m", get(phone_page))
        .route("/m/", get(phone_page))
        .route("/m/api/pair", post(phone_pair))
        .route("/m/api/board", get(phone_board_route))
        .fallback(|| async { (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))) })
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            lan_guard,
        ))
        .with_state(state)
}

async fn lan_guard(
    State(state): State<LanState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let marker = request
        .headers()
        .get(crate::security::CLIENT_HEADER)
        .and_then(|v| v.to_str().ok());
    if let Err(why) = lan_check(
        request.method(),
        peer.ip(),
        host.as_deref(),
        marker,
        state.advertised,
    ) {
        tracing::warn!(reason = ?why, "phone listener refused a request");
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" }))).into_response();
    }
    let mut response = next.run(request).await;
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    response
}

async fn phone_page() -> Response {
    let mut response = Html(PHONE_PAGE).into_response();
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'unsafe-inline'; \
             connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; \
             frame-ancestors 'none'",
        ),
    );
    response
}

#[derive(Deserialize)]
struct PairReq {
    code: String,
    #[serde(default)]
    name: String,
}

async fn phone_pair(State(state): State<LanState>, body: Bytes) -> Response {
    let Some(remote) = state.remote.upgrade() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(req) = serde_json::from_slice::<PairReq>(&body) else {
        return RemoteError::BadCode.into_response();
    };
    match remote.redeem(&req.code, &req.name) {
        Ok((device_id, token)) => {
            Json(json!({ "device_id": device_id, "token": token })).into_response()
        }
        Err(e) => e.into_response(),
    }
}

fn bearer(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

async fn phone_board_route(
    State(state): State<LanState>,
    headers: axum::http::HeaderMap,
) -> Response {
    let Some(remote) = state.remote.upgrade() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if bearer(&headers).and_then(|t| remote.authorize(t)).is_none() {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unpaired" })),
        )
            .into_response();
    }
    let source = Arc::clone(&remote.board);
    drop(remote);
    match source().await.and_then(|body| phone_board(&body)) {
        Some(board) => Json(board).into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "board_warming_up" })),
        )
            .into_response(),
    }
}

fn clip(value: Option<&Value>, max: usize) -> Value {
    match value.and_then(Value::as_str) {
        Some(s) => Value::String(s.chars().take(max).collect()),
        None => Value::Null,
    }
}

fn folder(session: &Value) -> Value {
    let named = session
        .get("project")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let from_cwd = || {
        session
            .get("cwd")
            .and_then(Value::as_str)
            .and_then(|cwd| cwd.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next())
            .map(str::trim)
            .filter(|p| !p.is_empty())
    };
    match named.or_else(from_cwd) {
        Some(name) => Value::String(name.chars().take(60).collect()),
        None => Value::Null,
    }
}

/// The board as the phone sees it: most urgent first, folder names instead of full
/// paths, short strings, no event lines, tokens or subagent trees.
pub fn phone_board(body: &[u8]) -> Option<Value> {
    let raw: Value = serde_json::from_slice(body).ok()?;
    let groups = raw.get("groups")?;
    let mut sessions = Vec::new();
    for status in ["needs", "failed", "running", "stopped", "done"] {
        let Some(list) = groups.get(status).and_then(Value::as_array) else {
            continue;
        };
        let limit = if status == "done" {
            DONE_LIMIT
        } else {
            usize::MAX
        };
        for s in list.iter().take(limit) {
            let needs = s.get("needs").filter(|n| n.is_object()).map(|n| {
                json!({
                    "kind": clip(n.get("kind"), 20),
                    "tool": clip(n.get("tool"), 60),
                    "command": clip(n.get("command"), 200),
                })
            });
            sessions.push(json!({
                "id": clip(s.get("id"), 120),
                "provider": clip(s.get("provider"), 20),
                "title": clip(s.get("title"), 120),
                "project": folder(s),
                "status": status,
                "doing": clip(s.get("doing"), 200),
                "updated_at": clip(s.get("updated_at"), 40),
                "age_seconds": s.get("age_seconds").cloned().unwrap_or(Value::Null),
                "needs": needs,
            }));
        }
    }
    Some(json!({
        "generated_at": raw.get("generated_at").cloned().unwrap_or(Value::Null),
        "counts": raw.get("counts").cloned().unwrap_or(Value::Null),
        "sessions": sessions,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_private_peers_are_allowed() {
        for ip in [
            "127.0.0.1",
            "10.0.0.5",
            "172.16.3.4",
            "192.168.0.10",
            "169.254.1.1",
            "::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:192.168.1.2",
        ] {
            assert!(peer_allowed(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            "100.64.0.1", // CGNAT / Tailscale: a later stage, opt-in
            "172.32.0.1",
            "2001:4860::8888",
            "::ffff:8.8.8.8",
            "0.0.0.0",
        ] {
            assert!(!peer_allowed(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn lan_guard_wants_private_peer_exact_host_and_marker_on_writes() {
        let adv: SocketAddr = "192.168.0.10:4748".parse().unwrap();
        let lan: IpAddr = "192.168.0.22".parse().unwrap();
        let host = Some("192.168.0.10:4748");
        assert_eq!(lan_check(&Method::GET, lan, host, None, adv), Ok(()));
        assert_eq!(
            lan_check(&Method::GET, "8.8.8.8".parse().unwrap(), host, None, adv),
            Err(LanRejection::ForeignPeer)
        );
        for bad in [
            None,
            Some("evil.example:4748"),
            Some("192.168.0.10"),
            Some("192.168.0.10:4747"),
            Some("localhost:4748"),
        ] {
            assert_eq!(
                lan_check(&Method::GET, lan, bad, None, adv),
                Err(LanRejection::ForbiddenHost),
                "{bad:?}"
            );
        }
        assert_eq!(
            lan_check(&Method::POST, lan, host, None, adv),
            Err(LanRejection::MissingClientHeader)
        );
        assert_eq!(lan_check(&Method::POST, lan, host, Some("1"), adv), Ok(()));
    }

    fn fixture_board() -> Value {
        json!({
            "generated_at": "2026-11-30T00:00:00Z",
            "counts": { "running": 1, "needs": 1, "failed": 0, "stopped": 0, "done": 25 },
            "groups": {
                "running": [{ "id": "r", "provider": "codex", "title": "build", "cwd": "/home/u/api/",
                              "doing": "cargo test", "events": [{ "text": "secret line" }],
                              "tokens": { "total": 9 } }],
                "needs": [{ "id": "n", "provider": "claude", "title": "deploy", "project": "web",
                            "needs": { "source": "registry", "kind": "permission", "tool": "Bash",
                                       "command": "deploy --prod" } }],
                "failed": [],
                "stopped": [],
                "done": (0..25).map(|i| json!({ "id": format!("d{i}"), "provider": "claude" })).collect::<Vec<_>>()
            }
        })
    }

    #[test]
    fn phone_board_is_reduced_and_urgent_first() {
        let board = phone_board(fixture_board().to_string().as_bytes()).unwrap();
        let sessions = board["sessions"].as_array().unwrap();
        assert_eq!(sessions[0]["id"], "n");
        assert_eq!(sessions[0]["needs"]["tool"], "Bash");
        assert_eq!(sessions[0]["needs"]["command"], "deploy --prod");
        assert!(sessions[0]["needs"].get("source").is_none());
        assert_eq!(sessions[1]["id"], "r");
        assert_eq!(sessions[1]["project"], "api");
        assert!(sessions[1].get("events").is_none());
        assert!(sessions[1].get("tokens").is_none());
        assert!(sessions[1].get("cwd").is_none());
        assert_eq!(sessions.len(), 2 + DONE_LIMIT);
        assert_eq!(board["counts"]["needs"], 1);
        assert!(phone_board(b"nope").is_none());
    }

    fn test_remote() -> Arc<Remote> {
        let body = Bytes::from(fixture_board().to_string());
        Remote::with_board(Arc::new(move || {
            let body = body.clone();
            Box::pin(async move { Some(body) }) as BoardFuture
        }))
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[test]
    fn codes_are_single_use_and_wrong_codes_burn_the_offer() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let remote = test_remote();
            let offer = remote
                .start_pairing_on(IpAddr::V4(Ipv4Addr::LOCALHOST))
                .await
                .unwrap();
            let code = offer.url.split("#pair=").nth(1).unwrap().to_owned();
            assert!(offer.qr_svg.starts_with("<?xml") || offer.qr_svg.contains("<svg"));

            let (id, token) = remote.redeem(&code, "my\u{7}phone").unwrap();
            assert_eq!(remote.authorize(&token), Some(id.clone()));
            assert_eq!(remote.status().devices[0].name, "myphone");
            // Used: a second phone can not reuse the same QR.
            assert_eq!(remote.redeem(&code, ""), Err(RemoteError::BadCode));

            let offer = remote
                .start_pairing_on(IpAddr::V4(Ipv4Addr::LOCALHOST))
                .await
                .unwrap();
            let code = offer.url.split("#pair=").nth(1).unwrap().to_owned();
            for _ in 0..MAX_FAILURES {
                assert_eq!(remote.redeem("guess", ""), Err(RemoteError::BadCode));
            }
            // The right code no longer works once the offer is burnt.
            assert_eq!(remote.redeem(&code, ""), Err(RemoteError::BadCode));

            assert!(remote.revoke(&id));
            assert_eq!(remote.authorize(&token), None);
            remote.disable();
            assert!(!remote.status().enabled);
        });
    }

    #[test]
    fn expired_offers_are_refused() {
        let remote = test_remote();
        remote.lock().offer = Some(Offer {
            hash: digest("c"),
            expires: Instant::now() - Duration::from_secs(1),
            expires_at: Utc::now(),
            failures: 0,
        });
        assert_eq!(remote.redeem("c", ""), Err(RemoteError::Expired));
    }

    #[test]
    fn public_addresses_are_never_offered() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let remote = test_remote();
            for ip in ["8.8.8.8", "0.0.0.0", "100.64.0.1"] {
                assert_eq!(
                    remote.start_pairing_on(ip.parse().unwrap()).await.err(),
                    Some(RemoteError::NoLanAddress)
                );
            }
            assert!(!remote.status().enabled);
        });
    }

    /// End to end over HTTP on loopback: page, pairing, token-gated board, revoke, off.
    #[tokio::test]
    async fn phone_flow_over_http() {
        let remote = test_remote();
        let offer = remote
            .start_pairing_on(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .await
            .unwrap();
        let base = format!("http://{}", offer.address);
        let code = offer.url.split("#pair=").nth(1).unwrap().to_owned();
        let http = client();

        let page = http.get(format!("{base}/m")).send().await.unwrap();
        assert_eq!(page.status(), 200);
        assert!(page.headers().get("content-security-policy").is_some());

        // Nothing but the phone routes exists on this listener.
        for path in ["/api/board", "/api/settings", "/m/api/nope"] {
            let r = http.get(format!("{base}{path}")).send().await.unwrap();
            assert_eq!(r.status(), 404, "{path}");
        }
        // Allow-list, not deny-list: loopback-only actions (shell commands, moving
        // transcripts to the trash, sending, settings) do not exist here, under
        // either prefix, even with the client marker.
        for path in [
            "/api/sessions/shell",
            "/api/sessions/trash",
            "/api/sessions/send",
            "/api/sessions/new",
            "/api/sessions/stop",
            "/m/api/sessions/shell",
            "/m/api/sessions/trash",
            "/m/api/sessions/send",
            "/m/api/sessions/new",
        ] {
            let r = http
                .post(format!("{base}{path}"))
                .header("x-seeagents", "1")
                .body("{}")
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 404, "POST {path}");
        }
        for path in [
            "/api/history",
            "/api/models",
            "/api/commands",
            "/m/api/history",
        ] {
            let r = http.get(format!("{base}{path}")).send().await.unwrap();
            assert_eq!(r.status(), 404, "{path}");
        }

        let unpaired = http
            .get(format!("{base}/m/api/board"))
            .send()
            .await
            .unwrap();
        assert_eq!(unpaired.status(), 401);
        let wrong = http
            .get(format!("{base}/m/api/board"))
            .bearer_auth("not-a-token")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), 401);

        // A cross-site form post (no marker) is refused before pairing is tried.
        let no_marker = http
            .post(format!("{base}/m/api/pair"))
            .body(json!({ "code": code }).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(no_marker.status(), 403);

        // DNS rebinding: right socket, foreign Host.
        let rebound = http
            .get(format!("{base}/m"))
            .header("host", "evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(rebound.status(), 403);

        let paired: Value = http
            .post(format!("{base}/m/api/pair"))
            .header("x-seeagents", "1")
            .body(json!({ "code": code, "name": "Test phone" }).to_string())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let token = paired["token"].as_str().unwrap().to_owned();

        let board: Value = http
            .get(format!("{base}/m/api/board"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(board["sessions"][0]["status"], "needs");
        assert!(remote.status().devices[0].last_seen.is_some());

        let id = paired["device_id"].as_str().unwrap();
        assert!(remote.revoke(id));
        let revoked = http
            .get(format!("{base}/m/api/board"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(revoked.status(), 401);

        remote.disable();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(http.get(format!("{base}/m")).send().await.is_err());
    }
}
