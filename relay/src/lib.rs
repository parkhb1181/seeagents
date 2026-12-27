//! SeeAgents relay (docs/REMOTE-PROTOCOL.md, "Relay transport").
//!
//! Phones talk HTTPS, each desktop holds one WebSocket. The relay forwards `env` objects and
//! pairing frames between them without ever decrypting anything; it only sees routing ids.

mod limit;
pub mod push;
pub mod store;

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Path, Query, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::serve::ListenerExt;
use axum::{Json, Router};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};
use tower_http::services::{ServeDir, ServeFile};

use crate::push::{PushOutcome, PushSender};
use crate::store::{Check, Device, DeviceAuth, PushSaved, Store};

/// Tunables. `Default` is what the protocol document specifies; tests shorten the timers.
#[derive(Clone, Debug)]
pub struct Settings {
    /// How long a phone request waits for the desktop's reply (504 after).
    pub rpc_timeout: Duration,
    /// Token bucket size and refill per minute, per device.
    pub rpc_per_minute: u32,
    pub max_sse_per_device: usize,
    pub max_body: usize,
    pub ping_interval: Duration,
    pub sse_keepalive: Duration,
    pub hsts: bool,
    pub static_dir: Option<PathBuf>,
    /// Take the client address from the last `X-Forwarded-For` entry (only behind a proxy you run).
    pub trust_proxy: bool,
    /// Serve this desktop id alone; every other one is refused. The desktop app runs the
    /// relay for itself this way, on an address anyone can reach.
    pub only_desktop: Option<String>,
    /// rpc + pair + push-subscribe requests per minute per client IP.
    pub ip_requests_per_minute: u32,
    /// Pairing attempts per minute per client IP.
    pub pair_per_minute: u32,
    /// New desktop ids registered per hour per client IP.
    pub registrations_per_hour: u32,
    pub max_sse_per_ip: usize,
    /// Connections open at once; further ones wait until one ends.
    pub max_connections: usize,
    /// A connection on which nothing moves for this long is closed.
    pub idle_timeout: Duration,
    /// How long a phone may take to send a request's body (408 after).
    pub body_timeout: Duration,
    /// Request bodies being received at once per client IP.
    pub max_bodies_per_ip: usize,
    /// Desktop registrations not seen for this long are forgotten.
    pub registration_ttl: Duration,
    /// Web Push deliveries per minute per desktop.
    pub push_per_minute: u32,
    /// Repeated wakeups of one device within this window are coalesced into one push.
    pub push_coalesce: Duration,
    /// Web Push deliveries in flight across the whole relay; more are dropped.
    pub max_push_in_flight: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            rpc_timeout: Duration::from_secs(30),
            rpc_per_minute: 60,
            max_sse_per_device: 5,
            max_body: 256 * 1024,
            ping_interval: Duration::from_secs(25),
            sse_keepalive: Duration::from_secs(20),
            hsts: false,
            static_dir: None,
            trust_proxy: false,
            only_desktop: None,
            ip_requests_per_minute: 120,
            pair_per_minute: 10,
            registrations_per_hour: 10,
            max_sse_per_ip: 10,
            max_connections: 4096,
            // Longer than proxies keep an unused connection (Tailscale 90 s, Caddy 120 s).
            idle_timeout: Duration::from_secs(150),
            body_timeout: Duration::from_secs(20),
            max_bodies_per_ip: 16,
            registration_ttl: Duration::from_secs(90 * 24 * 3600),
            push_per_minute: 20,
            push_coalesce: Duration::from_secs(10),
            max_push_in_flight: 64,
        }
    }
}

/// Largest frame accepted from a desktop (replies can be bigger than phone requests).
const MAX_WS_MESSAGE: usize = 16 * 1024 * 1024;
const DESKTOP_QUEUE: usize = 256;
const EVENT_BUFFER: usize = 64;
const MAX_DEVICES: usize = 256;
const MAX_SUBSCRIPTION_BYTES: usize = 4 * 1024;
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

/// Push services the relay is willing to POST to (exact hosts, then `*.` suffixes).
const PUSH_HOSTS: &[&str] = &[
    "fcm.googleapis.com",
    "web.push.apple.com",
    "updates.push.services.mozilla.com",
];
const PUSH_HOST_SUFFIXES: &[&str] = &[".push.apple.com", ".notify.windows.com", ".wns.windows.com"];

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self'; manifest-src 'self'; worker-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// A phone's request on its way to the desktop's socket.
struct Outgoing {
    rid: String,
    text: String,
    /// The phone is told it failed then: nothing may be written after it.
    deadline: Instant,
}

#[derive(Clone)]
struct DesktopConn {
    conn: u64,
    tx: mpsc::Sender<Outgoing>,
    kill: Arc<Notify>,
}

enum Reply {
    Rpc(Value),
    /// The desktop refused the request with this HTTP error status.
    RpcError(u16),
    Pair(u16, Value),
}

struct Pending {
    desktop: String,
    conn: u64,
    tx: oneshot::Sender<Reply>,
}

struct Bucket {
    tokens: f64,
    at: Instant,
    cap: f64,
    per_sec: f64,
}

pub struct Relay {
    settings: Settings,
    store: Store,
    vapid_public: String,
    pusher: Arc<dyn PushSender>,
    next_conn: AtomicU64,
    desktops: Mutex<HashMap<String, DesktopConn>>,
    pending: Mutex<HashMap<String, Pending>>,
    /// `"<desktop_id>/<device_id>"` → that device's event fan-out.
    events: Mutex<HashMap<String, broadcast::Sender<Arc<str>>>>,
    /// `"dev:<desktop>/<device>"` and `"ip:<client>"` → open SSE streams.
    sse: Mutex<HashMap<String, usize>>,
    /// Client IP → request bodies being received.
    bodies: Mutex<HashMap<String, usize>>,
    buckets: Mutex<HashMap<String, Bucket>>,
    /// Bounds outbound Web Push work (`max_push_in_flight`).
    push_slots: Arc<tokio::sync::Semaphore>,
    /// `"<desktop>/<device>"` → when its last push was started (coalescing).
    push_recent: Mutex<HashMap<String, Instant>>,
    /// `"<desktop>/<device>"` → the latest coalesced payload, sent when its window ends.
    push_trailing: Mutex<HashMap<String, Option<Vec<u8>>>>,
}

impl Relay {
    pub fn new(
        settings: Settings,
        store: Store,
        vapid_public: String,
        pusher: Arc<dyn PushSender>,
    ) -> Arc<Self> {
        let push_slots = Arc::new(tokio::sync::Semaphore::new(
            settings.max_push_in_flight.max(1),
        ));
        let relay = Arc::new(Self {
            push_slots,
            push_recent: Mutex::default(),
            push_trailing: Mutex::default(),
            settings,
            store,
            vapid_public,
            pusher,
            next_conn: AtomicU64::new(1),
            desktops: Mutex::default(),
            pending: Mutex::default(),
            events: Mutex::default(),
            sse: Mutex::default(),
            bodies: Mutex::default(),
            buckets: Mutex::default(),
        });
        relay.expire_stale();
        relay
    }

    /// The stored push subscription of a device of a desktop, if any.
    pub fn push_subscription(&self, desktop: &str, device: &str) -> Option<Value> {
        self.store.push(desktop, device)
    }

    /// A replacement/disconnected desktop may have lost its live subscriptions.
    /// End that desktop's SSE streams so clients reconnect and request full snapshots.
    fn close_desktop_events(&self, desktop: &str) {
        let prefix = format!("{desktop}/");
        self.events
            .lock()
            .unwrap()
            .retain(|key, _| !key.starts_with(&prefix));
    }

    /// Whether a desktop holds a WebSocket right now.
    pub fn is_online(&self, desktop: &str) -> bool {
        self.desktops.lock().unwrap().contains_key(desktop)
    }

    /// Forgets desktop registrations (and their push subscriptions) not seen for `registration_ttl`.
    pub fn expire_stale(&self) -> usize {
        self.store.write_again();
        let online: HashSet<String> = self.desktops.lock().unwrap().keys().cloned().collect();
        // A connection can outlive the ttl. Record it as seen, or a restart after a crash
        // would forget a desktop that was in use all along.
        self.store.touch_all(&online);
        let n = self
            .store
            .expire(self.settings.registration_ttl, |id| online.contains(id));
        if n > 0 {
            tracing::info!("forgot {n} desktop registration(s) not seen for a long time");
        }
        n
    }

    /// Token bucket: `cap` requests per `per`, refilled continuously.
    fn allow(&self, key: String, cap: u32, per: Duration) -> bool {
        let cap = f64::from(cap.max(1));
        let per_sec = cap / per.as_secs_f64();
        let now = Instant::now();
        let mut map = self.buckets.lock().unwrap();
        if map.len() > 100_000 {
            // Forget keys whose bucket has refilled anyway.
            map.retain(|_, b| {
                b.tokens + now.duration_since(b.at).as_secs_f64() * b.per_sec < b.cap
            });
        }
        let b = map.entry(key).or_insert(Bucket {
            tokens: cap,
            at: now,
            cap,
            per_sec,
        });
        b.tokens = (b.tokens + now.duration_since(b.at).as_secs_f64() * b.per_sec).min(b.cap);
        b.at = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Sends a frame (built around a fresh `rid`) to the desktop and waits for the matching reply.
    async fn forward(
        &self,
        desktop: &str,
        frame: impl FnOnce(&str) -> Value,
    ) -> Result<Reply, StatusCode> {
        let conn = self
            .desktops
            .lock()
            .unwrap()
            .get(desktop)
            .cloned()
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        let rid = random_hex(16);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(
            rid.clone(),
            Pending {
                desktop: desktop.to_string(),
                conn: conn.conn,
                tx,
            },
        );
        let _guard = PendingGuard {
            relay: self,
            rid: &rid,
        };
        conn.tx
            .try_send(Outgoing {
                text: frame(&rid).to_string(),
                rid: rid.clone(),
                deadline: Instant::now() + self.settings.rpc_timeout,
            })
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        match tokio::time::timeout(self.settings.rpc_timeout, rx).await {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(_)) => Err(StatusCode::SERVICE_UNAVAILABLE),
            Err(_) => {
                tracing::info!(desktop = short(desktop), "desktop did not answer in time");
                Err(StatusCode::GATEWAY_TIMEOUT)
            }
        }
    }

    fn complete(&self, desktop: &str, rid: &str, reply: Reply) {
        let mut pending = self.pending.lock().unwrap();
        if pending.get(rid).is_some_and(|p| p.desktop == desktop)
            && let Some(p) = pending.remove(rid)
        {
            let _ = p.tx.send(reply);
        }
    }

    /// Handles one text frame from a desktop; returns a frame to send back, if any.
    fn on_desktop_frame(self: &Arc<Self>, desktop: &str, conn: u64, text: &str) -> Option<String> {
        let Ok(frame) = serde_json::from_str::<Value>(text) else {
            tracing::debug!(desktop = short(desktop), "ignoring a non-JSON frame");
            return None;
        };
        let rid = frame["rid"].as_str().unwrap_or_default();
        match frame["type"].as_str().unwrap_or_default() {
            "rpc_reply" => {
                let reply = match (frame.get("env"), frame["status"].as_u64()) {
                    (Some(env), _) => Reply::Rpc(env.clone()),
                    // Pass the desktop's refusal on (401 unpaired, 429 busy, ...) so
                    // the phone can react as it does on the local network.
                    (None, Some(code @ 400..=599)) => Reply::RpcError(code as u16),
                    (None, _) => Reply::Rpc(Value::Null),
                };
                self.complete(desktop, rid, reply);
            }
            "pair_reply" => {
                let status = frame["status"]
                    .as_u64()
                    .and_then(|s| u16::try_from(s).ok())
                    .unwrap_or(0);
                let body = frame.get("body").cloned().unwrap_or(Value::Null);
                self.complete(desktop, rid, Reply::Pair(status, body));
            }
            "event" => {
                let device = frame["device"].as_str().unwrap_or_default();
                if !valid_id(device, 'p') {
                    return None;
                }
                let env = frame.get("env").filter(|e| e.is_object())?;
                let key = format!("{desktop}/{device}");
                let mut events = self.events.lock().unwrap();
                if let Some(tx) = events.get(&key)
                    && tx.send(Arc::from(env.to_string())).is_err()
                {
                    events.remove(&key);
                }
            }
            "devices" => {
                let list = frame["devices"].as_array()?;
                let mut devices: Vec<Device> = Vec::new();
                for item in list {
                    // `{ id, auth }`; a bare id string (previous desktops) has no auth and is refused.
                    let (id, auth) = match item {
                        Value::String(id) => (id.as_str(), None),
                        Value::Object(o) => (
                            o.get("id").and_then(Value::as_str).unwrap_or_default(),
                            o.get("auth")
                                .and_then(Value::as_str)
                                .map(str::to_ascii_lowercase)
                                .filter(|a| {
                                    a.len() == 64 && a.bytes().all(|c| c.is_ascii_hexdigit())
                                }),
                        ),
                        _ => continue,
                    };
                    if valid_id(id, 'p')
                        && !devices.iter().any(|x| x.id == id)
                        && devices.len() < MAX_DEVICES
                    {
                        devices.push(Device {
                            id: id.to_string(),
                            auth,
                        });
                    }
                }
                tracing::debug!(
                    desktop = short(desktop),
                    count = devices.len(),
                    "device list updated"
                );
                // Open event streams of devices that left the list end now: dropping
                // the only sender closes every receiver of that stream.
                let prefix = format!("{desktop}/");
                // Held until the list is stored: a connection that was just replaced must
                // not put its older list over the new one's.
                let desktops = self.desktops.lock().unwrap();
                if desktops.get(desktop).is_none_or(|d| d.conn != conn) {
                    return None;
                }
                self.store.set_devices(desktop, devices.clone());
                self.events.lock().unwrap().retain(|k, _| {
                    k.strip_prefix(&prefix)
                        .is_none_or(|id| devices.iter().any(|d| d.id == id))
                });
            }
            "push" => {
                let device = frame["device"].as_str().unwrap_or_default();
                // The desktop's sealed envelope (`{n, c}`), passed on as is; too big → none.
                let payload = frame
                    .get("env")
                    .filter(|e| e.is_object())
                    .map(|e| e.to_string().into_bytes())
                    .filter(|p| p.len() <= crate::push::MAX_PAYLOAD);
                if valid_id(device, 'p') && self.store.has_device(desktop, device) {
                    self.send_push(desktop.to_string(), device.to_string(), payload);
                } else {
                    tracing::debug!(
                        desktop = short(desktop),
                        "push for a device not in the list, ignored"
                    );
                }
            }
            "ping" => return Some(json!({ "type": "pong" }).to_string()),
            "pong" => {}
            _ => tracing::debug!(desktop = short(desktop), "ignoring an unknown frame type"),
        }
        None
    }

    fn send_push(self: &Arc<Self>, desktop: String, device: String, payload: Option<Vec<u8>>) {
        let Some(stored) = self.store.push(&desktop, &device) else {
            tracing::debug!(
                device = short(&device),
                "push requested but no subscription"
            );
            return;
        };
        let Ok(sub) = serde_json::from_value::<push::SubscriptionInfo>(stored.clone()) else {
            return;
        };
        // Coalesce repeated wakeups of one device: one push already tells the phone to look.
        let key = format!("{desktop}/{device}");
        let now = Instant::now();
        {
            let mut recent = self.push_recent.lock().unwrap();
            if recent.len() > 10_000 {
                let window = self.settings.push_coalesce;
                recent.retain(|_, at| now.duration_since(*at) < window);
            }
            if let Some(at) = recent.get(&key)
                && now.duration_since(*at) < self.settings.push_coalesce
            {
                // Keep the latest one (another session's request, say) and send it
                // when the window ends, rather than dropping it.
                let wait = self.settings.push_coalesce - now.duration_since(*at);
                tracing::debug!(device = short(&device), "push coalesced");
                let first = self
                    .push_trailing
                    .lock()
                    .unwrap()
                    .insert(key.clone(), payload)
                    .is_none();
                if first {
                    let relay = self.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(wait).await;
                        let payload = relay.push_trailing.lock().unwrap().remove(&key);
                        if let Some(payload) = payload {
                            relay.send_push(desktop, device, payload);
                        }
                    });
                }
                return;
            }
        }
        if !self.allow(
            format!("push:{desktop}"),
            self.settings.push_per_minute,
            MINUTE,
        ) {
            tracing::info!(
                desktop = short(&desktop),
                "push rate limit reached, dropped"
            );
            return;
        }
        let Ok(permit) = self.push_slots.clone().try_acquire_owned() else {
            tracing::warn!("too many pushes in flight, dropped");
            return;
        };
        self.push_recent.lock().unwrap().insert(key, now);
        let relay = self.clone();
        let fut = self.pusher.send(sub, payload);
        tokio::spawn(async move {
            let _permit = permit;
            match fut.await {
                PushOutcome::Sent => tracing::info!(device = short(&device), "push sent"),
                PushOutcome::Gone => {
                    tracing::info!(
                        device = short(&device),
                        "push subscription gone, dropping it"
                    );
                    relay.store.remove_push(&desktop, &device, &stored);
                }
                PushOutcome::Failed(e) => {
                    tracing::warn!(device = short(&device), "push failed: {e}")
                }
            }
        });
    }
}

struct PendingGuard<'a> {
    relay: &'a Relay,
    rid: &'a str,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.relay.pending.lock().unwrap().remove(self.rid);
    }
}

struct BodyGuard<'a> {
    relay: &'a Relay,
    ip: &'a str,
}

impl Drop for BodyGuard<'_> {
    fn drop(&mut self) {
        let mut bodies = self.relay.bodies.lock().unwrap();
        if let Some(n) = bodies.get_mut(self.ip) {
            *n -= 1;
            if *n == 0 {
                bodies.remove(self.ip);
            }
        }
    }
}

struct SseGuard {
    relay: Arc<Relay>,
    /// The counters this stream holds a slot in.
    slots: [String; 2],
    key: String,
}

impl Drop for SseGuard {
    fn drop(&mut self) {
        {
            let mut sse = self.relay.sse.lock().unwrap();
            for slot in &self.slots {
                if let Some(n) = sse.get_mut(slot) {
                    *n -= 1;
                    if *n == 0 {
                        sse.remove(slot);
                    }
                }
            }
        }
        let mut events = self.relay.events.lock().unwrap();
        if events
            .get(&self.key)
            .is_some_and(|tx| tx.receiver_count() == 0)
        {
            events.remove(&self.key);
        }
    }
}

/// `^[dp]_[0-9a-f]{32}$` with the given prefix letter.
pub fn valid_id(id: &str, prefix: char) -> bool {
    let b = id.as_bytes();
    b.len() == 34
        && b[0] == prefix as u8
        && b[1] == b'_'
        && b[2..]
            .iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// Only the big browser push services: https on port 443, no credentials, no trailing dot.
pub fn allowed_push_endpoint(endpoint: &str) -> bool {
    let Ok(u) = url::Url::parse(endpoint) else {
        return false;
    };
    if u.scheme() != "https"
        || u.port().is_some_and(|p| p != 443)
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return false;
    }
    let Some(url::Host::Domain(host)) = u.host() else {
        return false;
    };
    PUSH_HOSTS.contains(&host)
        || PUSH_HOST_SUFFIXES.iter().any(|s| {
            host.strip_suffix(s)
                .is_some_and(|sub| sub.split('.').all(|l| !l.is_empty()))
        })
}

/// The client's address: the TCP peer, or the last `X-Forwarded-For` hop when `trust_proxy`.
#[derive(Clone, Copy, Debug)]
struct ClientIp(IpAddr);

impl FromRequestParts<Arc<Relay>> for ClientIp {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, relay: &Arc<Relay>) -> Result<Self, Infallible> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip());
        let forwarded = if relay.settings.trust_proxy {
            parts
                .headers
                .get_all("x-forwarded-for")
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .filter_map(|s| s.trim().parse::<IpAddr>().ok())
                .next_back()
        } else {
            None
        };
        Ok(ClientIp(
            forwarded
                .or(peer)
                .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
        ))
    }
}

impl ClientIp {
    /// IPv4 as is; IPv6 grouped by /64 (one subscriber usually owns a whole /64).
    fn key(self) -> String {
        match self.0 {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => v4.to_string(),
                None => {
                    let s = v6.segments();
                    format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
                }
            },
        }
    }
}

/// Ids in logs are cut to 8 characters.
fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

fn status(code: StatusCode) -> Response {
    let text = code.canonical_reason().unwrap_or("error");
    (code, Json(json!({ "error": text }))).into_response()
}

pub fn router(relay: Arc<Relay>) -> Router {
    let hsts = relay.settings.hsts;
    let max_body = relay.settings.max_body;
    let static_dir = relay.settings.static_dir.clone();
    let mut app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/desktop/{desktop_id}", get(desktop_ws))
        .route("/v1/pair/{desktop_id}", post(pair))
        .route("/v1/rpc/{desktop_id}", post(rpc))
        .route("/v1/events/{desktop_id}", get(events))
        .route("/v1/vapid", get(vapid))
        .route("/v1/push/{desktop_id}", post(push_subscribe))
        .route(
            "/v1/{*rest}",
            any(|| async { status(StatusCode::NOT_FOUND) }),
        )
        .layer(axum::middleware::from_fn_with_state(
            relay.clone(),
            receive_body,
        ))
        .with_state(relay)
        .layer(DefaultBodyLimit::max(max_body));
    app = match static_dir {
        Some(dir) => {
            let index = ServeFile::new(dir.join("index.html"));
            app.fallback_service(ServeDir::new(dir).fallback(index))
        }
        None => app.fallback(|| async { status(StatusCode::NOT_FOUND) }),
    };
    app.layer(axum::middleware::from_fn(
        move |req: Request, next: Next| security_headers(req, next, hsts),
    ))
}

/// Counts a request with a body against its sender and receives the body, within limits:
/// anyone can open a request and never finish it.
async fn receive_body(
    State(relay): State<Arc<Relay>>,
    ip: ClientIp,
    req: Request,
    next: Next,
) -> Response {
    if req.body().is_end_stream() {
        return next.run(req).await;
    }
    let s = &relay.settings;
    let ip = ip.key();
    if !relay.allow(format!("ip:{ip}"), s.ip_requests_per_minute, MINUTE) {
        return status(StatusCode::TOO_MANY_REQUESTS);
    }
    let (parts, body) = req.into_parts();
    let body = {
        {
            let mut bodies = relay.bodies.lock().unwrap();
            let open = bodies.entry(ip.clone()).or_insert(0);
            if *open >= s.max_bodies_per_ip {
                return status(StatusCode::TOO_MANY_REQUESTS);
            }
            *open += 1;
        }
        let _guard = BodyGuard {
            relay: &relay,
            ip: &ip,
        };
        match tokio::time::timeout(s.body_timeout, axum::body::to_bytes(body, s.max_body)).await {
            Ok(Ok(body)) => body,
            // Too long, or the connection broke off and nobody reads this.
            Ok(Err(_)) => return status(StatusCode::PAYLOAD_TOO_LARGE),
            Err(_) => return status(StatusCode::REQUEST_TIMEOUT),
        }
    };
    next.run(Request::from_parts(parts, Body::from(body))).await
}

/// Serves the relay with peer addresses available, plus an hourly sweep of stale registrations.
pub async fn serve(
    listener: tokio::net::TcpListener,
    relay: Arc<Relay>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    // Weak: the sweep ends with the relay, which the desktop app starts and stops.
    let sweeper = Arc::downgrade(&relay);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(HOUR);
        loop {
            tick.tick().await;
            let Some(relay) = sweeper.upgrade() else {
                return;
            };
            relay.expire_stale();
        }
    });
    let s = &relay.settings;
    let listener = limit::Limited::new(listener, s.max_connections, s.idle_timeout);
    axum::serve(
        // Only this wrapper hands the peer's address on for a listener of our own.
        listener.tap_io(|_| {}),
        router(relay).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

async fn security_headers(req: Request, next: Next, hsts: bool) -> Response {
    let path = req.uri().path();
    let api = path.starts_with("/v1/") || path == "/healthz";
    let cache = static_cache_control(path);
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    if !api && !h.contains_key(header::CACHE_CONTROL) {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    }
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
    if !api {
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        );
    }
    if hsts {
        h.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    res
}

/// The phone app's files: hashed bundles keep forever, everything else (the page,
/// `sw.js`, icons) is checked on every load, so a new version reaches phones at once.
fn static_cache_control(path: &str) -> &'static str {
    if path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

// ---------------------------------------------------------------- desktop side

async fn desktop_ws(
    State(relay): State<Arc<Relay>>,
    Path(desktop): Path<String>,
    ip: ClientIp,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if !valid_id(&desktop, 'd') {
        return status(StatusCode::BAD_REQUEST);
    }
    let only = relay.settings.only_desktop.as_deref();
    if only.is_some_and(|only| only != desktop) {
        return status(StatusCode::FORBIDDEN);
    }
    let secret = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| (16..=512).contains(&s.len()));
    let Some(secret) = secret else {
        return status(StatusCode::UNAUTHORIZED);
    };
    let hash = hex::encode(Sha256::digest(secret.as_bytes()));
    let ws = match ws {
        Ok(ws) => ws,
        Err(e) => return e.into_response(),
    };
    let mut check = relay.store.check(&desktop, &hash);
    if check == Check::Unknown {
        let s = &relay.settings;
        if !relay.allow(format!("reg:{}", ip.key()), s.registrations_per_hour, HOUR) {
            tracing::warn!("too many new desktop registrations from one address");
            return status(StatusCode::TOO_MANY_REQUESTS);
        }
        check = relay.store.register(&desktop, &hash);
        if check == Check::Unsaved {
            return status(StatusCode::SERVICE_UNAVAILABLE);
        }
        tracing::info!(desktop = short(&desktop), "desktop registered");
    }
    if check != Check::Match {
        tracing::warn!(desktop = short(&desktop), "desktop secret mismatch");
        return status(StatusCode::UNAUTHORIZED);
    }
    relay.store.touch(&desktop);
    ws.max_message_size(MAX_WS_MESSAGE)
        .on_upgrade(move |socket| run_desktop(relay, desktop, socket))
}

/// Sends one frame; false when the socket is gone or takes nothing for `limit`.
/// Without a limit a stalled write would also hold back the idle check and `kill`.
async fn send(socket: &mut WebSocket, message: Message, limit: Duration) -> bool {
    matches!(
        tokio::time::timeout(limit, socket.send(message)).await,
        Ok(Ok(()))
    )
}

async fn run_desktop(relay: Arc<Relay>, desktop: String, mut socket: WebSocket) {
    let conn = relay.next_conn.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::channel::<Outgoing>(DESKTOP_QUEUE);
    let kill = Arc::new(Notify::new());
    let old = {
        let mut desktops = relay.desktops.lock().unwrap();
        let old = desktops.insert(
            desktop.clone(),
            DesktopConn {
                conn,
                tx,
                kill: kill.clone(),
            },
        );
        relay.close_desktop_events(&desktop);
        old
    };
    if let Some(old) = old {
        tracing::info!(
            desktop = short(&desktop),
            "desktop reconnected, replacing the old connection"
        );
        old.kill.notify_one();
    } else {
        tracing::info!(desktop = short(&desktop), "desktop connected");
    }

    let ping_every = relay.settings.ping_interval;
    let idle_limit = ping_every * 3;
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + ping_every, ping_every);
    let mut last_seen = Instant::now();
    // A write that was cut off leaves its rest buffered: anything sent after it, even a
    // close frame, would push out a request the phone was told had failed.
    let mut cut_off = false;
    let ping = json!({ "type": "ping" }).to_string();

    loop {
        tokio::select! {
            _ = kill.notified() => break,
            out = rx.recv() => match out {
                Some(out) => {
                    // The phone was already told this one timed out: do not run it late.
                    if !relay.pending.lock().unwrap().contains_key(&out.rid) {
                        continue;
                    }
                    // Cut off mid-write the desktop never sees the request, but the socket is
                    // unusable: the desktop connects again.
                    let left = out.deadline.saturating_duration_since(Instant::now());
                    // The request may still be listed for a moment after its time was up.
                    if left.is_zero() {
                        continue;
                    }
                    if !send(&mut socket, Message::Text(out.text.into()), left.min(idle_limit)).await {
                        cut_off = true;
                        break;
                    }
                }
                None => break,
            },
            _ = ticker.tick() => {
                if last_seen.elapsed() > idle_limit {
                    tracing::info!(desktop = short(&desktop), "desktop idle, closing");
                    break;
                }
                if !send(&mut socket, Message::Text(ping.clone().into()), idle_limit).await {
                    break;
                }
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(text))) => {
                    last_seen = Instant::now();
                    if let Some(answer) = relay.on_desktop_frame(&desktop, conn, text.as_str())
                        && !send(&mut socket, Message::Text(answer.into()), idle_limit).await {
                            break;
                        }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Binary(_))) => last_seen = Instant::now(),
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
            },
        }
    }

    if !cut_off {
        send(&mut socket, Message::Close(None), Duration::from_secs(5)).await;
    }
    drop(socket);
    {
        let mut desktops = relay.desktops.lock().unwrap();
        if desktops.get(&desktop).is_some_and(|d| d.conn == conn) {
            desktops.remove(&desktop);
            relay.close_desktop_events(&desktop);
            tracing::info!(desktop = short(&desktop), "desktop disconnected");
        }
    }
    relay.store.touch(&desktop);
    // Requests sent down this socket will never be answered: fail them now (503).
    relay.pending.lock().unwrap().retain(|_, p| p.conn != conn);
}

// ---------------------------------------------------------------- phone side

/// `base64url(sha256("seeagents-relay-auth" || device_key))`, sent by the phone.
const TOKEN_HEADER: &str = "x-seeagents-device-token";

fn header_token(headers: &HeaderMap) -> Option<&str> {
    headers.get(TOKEN_HEADER).and_then(|v| v.to_str().ok())
}

/// Checks the device token for (desktop, device): unknown device → 404, bad token → 401.
/// Runs after the per-IP bucket and before anything per-device.
#[allow(clippy::result_large_err)]
fn authenticate(
    relay: &Relay,
    desktop: &str,
    device: &str,
    token: Option<&str>,
) -> Result<(), Response> {
    let token = token
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.len() <= 128);
    match relay.store.auth_device(desktop, device, token) {
        DeviceAuth::Ok => Ok(()),
        DeviceAuth::Unknown => Err(status(StatusCode::NOT_FOUND)),
        DeviceAuth::Bad => {
            tracing::info!(
                desktop = short(desktop),
                device = short(device),
                "device token rejected"
            );
            Err(status(StatusCode::UNAUTHORIZED))
        }
    }
}

#[derive(Deserialize)]
struct RpcBody {
    device: String,
    env: Value,
}

async fn rpc(
    State(relay): State<Arc<Relay>>,
    Path(desktop): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !valid_id(&desktop, 'd') {
        return status(StatusCode::BAD_REQUEST);
    }
    let Ok(req) = serde_json::from_slice::<RpcBody>(&body) else {
        return status(StatusCode::BAD_REQUEST);
    };
    if !valid_id(&req.device, 'p') || !req.env.is_object() {
        return status(StatusCode::BAD_REQUEST);
    }
    let s = &relay.settings;
    if let Err(res) = authenticate(&relay, &desktop, &req.device, header_token(&headers)) {
        return res;
    }
    if !relay.allow(
        format!("dev:{desktop}/{}", req.device),
        s.rpc_per_minute,
        MINUTE,
    ) {
        return status(StatusCode::TOO_MANY_REQUESTS);
    }
    let device = req.device;
    let env = req.env;
    let reply = relay
        .forward(
            &desktop,
            |rid| json!({ "type": "rpc", "rid": rid, "device": device, "env": env }),
        )
        .await;
    match reply {
        Ok(Reply::Rpc(env)) if env.is_object() => Json(json!({ "env": env })).into_response(),
        Ok(Reply::RpcError(code)) => {
            status(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY))
        }
        Ok(_) => status(StatusCode::BAD_GATEWAY),
        Err(code) => status(code),
    }
}

#[derive(Deserialize)]
struct PairBody {
    proof: String,
    #[serde(default)]
    name: String,
}

async fn pair(
    State(relay): State<Arc<Relay>>,
    Path(desktop): Path<String>,
    ip: ClientIp,
    body: Bytes,
) -> Response {
    if !valid_id(&desktop, 'd') {
        return status(StatusCode::BAD_REQUEST);
    }
    let Ok(req) = serde_json::from_slice::<PairBody>(&body) else {
        return status(StatusCode::BAD_REQUEST);
    };
    if req.proof.is_empty() || req.proof.len() > 256 || req.name.len() > 256 {
        return status(StatusCode::BAD_REQUEST);
    }
    let s = &relay.settings;
    let ip = ip.key();
    if !relay.allow(format!("pair-ip:{ip}"), s.pair_per_minute, MINUTE) {
        tracing::info!(desktop = short(&desktop), "pairing attempts rate limited");
        return status(StatusCode::TOO_MANY_REQUESTS);
    }
    let reply = relay
        .forward(
            &desktop,
            |rid| json!({ "type": "pair", "rid": rid, "proof": req.proof, "name": req.name }),
        )
        .await;
    match reply {
        Ok(Reply::Pair(code, body)) if (200..=599).contains(&code) => {
            let code = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
            (code, Json(body)).into_response()
        }
        Ok(_) => status(StatusCode::BAD_GATEWAY),
        Err(code) => status(code),
    }
}

#[derive(Deserialize)]
struct EventsQuery {
    #[serde(default)]
    device: String,
    /// The device token (EventSource cannot set headers). URIs are never logged.
    #[serde(default)]
    token: Option<String>,
}

async fn events(
    State(relay): State<Arc<Relay>>,
    Path(desktop): Path<String>,
    ip: ClientIp,
    Query(q): Query<EventsQuery>,
) -> Response {
    if !valid_id(&desktop, 'd') || !valid_id(&q.device, 'p') {
        return status(StatusCode::BAD_REQUEST);
    }
    if !relay.allow(
        format!("ip:{}", ip.key()),
        relay.settings.ip_requests_per_minute,
        MINUTE,
    ) {
        return status(StatusCode::TOO_MANY_REQUESTS);
    }
    if let Err(res) = authenticate(&relay, &desktop, &q.device, q.token.as_deref()) {
        return res;
    }
    let slots = [
        format!("dev:{desktop}/{}", q.device),
        format!("ip:{}", ip.key()),
    ];
    {
        let mut sse = relay.sse.lock().unwrap();
        let caps = [
            relay.settings.max_sse_per_device,
            relay.settings.max_sse_per_ip,
        ];
        if slots
            .iter()
            .zip(caps)
            .any(|(slot, cap)| sse.get(slot).copied().unwrap_or(0) >= cap)
        {
            return status(StatusCode::TOO_MANY_REQUESTS);
        }
        for slot in &slots {
            *sse.entry(slot.clone()).or_insert(0) += 1;
        }
    }
    let key = format!("{desktop}/{}", q.device);
    let rx = relay
        .events
        .lock()
        .unwrap()
        .entry(key.clone())
        .or_insert_with(|| broadcast::channel(EVENT_BUFFER).0)
        .subscribe();
    let keepalive = relay.settings.sse_keepalive;
    let guard = SseGuard { relay, slots, key };
    // Unpaired since the check above: its streams were already closed, this one came after.
    if !guard.relay.store.has_device(&desktop, &q.device) {
        drop(rx);
        return status(StatusCode::NOT_FOUND);
    }
    // The receiver is listed first so it is dropped before the guard looks at receiver_count.
    let stream = futures_util::stream::unfold((rx, guard), |(mut rx, guard)| async move {
        // Reconnect after a gap: the lost frame could be the final reply.
        let data = rx.recv().await.ok()?;
        Some((
            Ok::<_, Infallible>(Event::default().data(&*data)),
            (rx, guard),
        ))
    });
    let mut res = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(keepalive))
        .into_response();
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-store"),
    );
    res.headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    res
}

async fn vapid(State(relay): State<Arc<Relay>>) -> Response {
    Json(json!({ "public_key": relay.vapid_public })).into_response()
}

#[derive(Deserialize)]
struct PushBody {
    device: String,
    subscription: Value,
}

async fn push_subscribe(
    State(relay): State<Arc<Relay>>,
    Path(desktop): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !valid_id(&desktop, 'd') {
        return status(StatusCode::BAD_REQUEST);
    }
    let Ok(req) = serde_json::from_slice::<PushBody>(&body) else {
        return status(StatusCode::BAD_REQUEST);
    };
    if !valid_id(&req.device, 'p') {
        return status(StatusCode::BAD_REQUEST);
    }
    if req.subscription.to_string().len() > MAX_SUBSCRIPTION_BYTES {
        return status(StatusCode::PAYLOAD_TOO_LARGE);
    }
    if let Err(res) = authenticate(&relay, &desktop, &req.device, header_token(&headers)) {
        return res;
    }
    let Ok(sub) = serde_json::from_value::<push::SubscriptionInfo>(req.subscription) else {
        return status(StatusCode::BAD_REQUEST);
    };
    // The relay will POST to this URL: only the known browser push services.
    if !allowed_push_endpoint(&sub.endpoint)
        || sub.keys.p256dh.is_empty()
        || sub.keys.auth.is_empty()
    {
        return status(StatusCode::BAD_REQUEST);
    }
    let Ok(value) = serde_json::to_value(&sub) else {
        return status(StatusCode::INTERNAL_SERVER_ERROR);
    };
    match relay.store.set_push(&desktop, &req.device, value) {
        PushSaved::Yes => {}
        PushSaved::UnknownDevice => return status(StatusCode::NOT_FOUND),
        // The phone tries again; a 204 would make it think notifications are set up.
        PushSaved::Failed => return status(StatusCode::SERVICE_UNAVAILABLE),
    }
    tracing::info!(
        device = short(&req.device),
        desktop = short(&desktop),
        "push subscription stored"
    );
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod desktop_event_tests {
    use super::*;

    struct NoPush;
    impl PushSender for NoPush {
        fn send(&self, _: push::SubscriptionInfo, _: Option<Vec<u8>>) -> push::PushFuture {
            Box::pin(async { PushOutcome::Sent })
        }
    }

    #[test]
    fn a_replaced_connection_cannot_change_the_device_list() {
        let relay = Relay::new(
            Settings::default(),
            Store::open(None).unwrap(),
            String::new(),
            Arc::new(NoPush),
        );
        let desktop = format!("d_{}", "a".repeat(32));
        let device = |c: &str| format!("p_{}", c.repeat(32));
        relay.store.register(&desktop, "hash");
        let (tx, _rx) = mpsc::channel(1);
        relay.desktops.lock().unwrap().insert(
            desktop.clone(),
            DesktopConn {
                conn: 2,
                tx,
                kill: Arc::new(Notify::new()),
            },
        );
        let frame = |id: &str| json!({ "type": "devices", "devices": [{ "id": id }] }).to_string();
        relay.on_desktop_frame(&desktop, 2, &frame(&device("b")));
        relay.on_desktop_frame(&desktop, 1, &frame(&device("c")));
        assert!(relay.store.has_device(&desktop, &device("b")));
        assert!(!relay.store.has_device(&desktop, &device("c")));
    }

    #[test]
    fn connection_changes_close_only_that_desktops_event_streams() {
        let relay = Relay::new(
            Settings::default(),
            Store::open(None).unwrap(),
            String::new(),
            Arc::new(NoPush),
        );
        let (a, mut rx_a) = broadcast::channel(2);
        let (b, mut rx_b) = broadcast::channel(2);
        relay
            .events
            .lock()
            .unwrap()
            .extend([("desktop-a/phone".into(), a), ("desktop-b/phone".into(), b)]);
        relay.close_desktop_events("desktop-a");
        assert!(matches!(
            rx_a.try_recv(),
            Err(broadcast::error::TryRecvError::Closed)
        ));
        assert!(matches!(
            rx_b.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }
}
