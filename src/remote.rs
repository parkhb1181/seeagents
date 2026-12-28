//! Phone access ("폰 연결"): docs/MOBILE.md and docs/REMOTE-PROTOCOL.md.
//!
//! Off by default. A paired phone runs the same web app as the desktop and talks to
//! this computer through one encrypted channel (NaCl secretbox with a key made for
//! that phone at pairing time), either:
//!
//! - directly on the local network: a **separate** listener on this machine's private
//!   address (never the loopback API), which serves the web app, `POST /m/api/pair`,
//!   `POST /m/api/rpc` and `GET /m/api/events`; or
//! - through a relay on the internet (`relay/`), which only ever sees ciphertext.
//!
//! Each decrypted request is checked against an allow-list and then handed to the local
//! API router in process, so the phone gets exactly the desktop's behaviour for the
//! routes it may use, and nothing else (no shell, Trash, settings, accounts, …).
//! The pairing secret travels only in the QR; device keys live in `remote.json`
//! (mode 0600) next to the rest of SeeAgents' data.

use crate::{
    direct,
    phone_crypto::{self as pc, Envelope, Key},
    previews::{self, Previews},
};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{ConnectInfo, Query, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    convert::Infallible,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::broadcast, sync::oneshot, task::JoinHandle};

/// Preferred LAN port (the loopback API keeps 4747). Falls back to a free port.
pub const LAN_PORT: u16 = 4748;
/// How long a pairing QR stays valid.
pub const OFFER_TTL: Duration = Duration::from_secs(5 * 60);
/// Wrong proofs tolerated before the current QR is thrown away.
const MAX_FAILURES: u8 = 5;
/// Paired phones at the same time.
pub const MAX_DEVICES: usize = 5;
/// A request whose timestamp is further than this from our clock is refused.
const CLOCK_SKEW_MS: i64 = 120_000;
/// Request ids are remembered this long (replay protection).
const REPLAY_WINDOW: Duration = Duration::from_secs(600);
const MAX_ACTIVE_IDS: usize = 4096;
const MAX_REQUESTS_PER_SECOND: usize = 40;

#[derive(Default)]
struct DeviceReplay {
    ids: HashSet<String>,
    by_age: VecDeque<(Instant, String)>,
    burst: VecDeque<Instant>,
}

impl DeviceReplay {
    fn reserve(&mut self, rid: &str, now: Instant) -> Result<(), StatusCode> {
        while self
            .by_age
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) >= REPLAY_WINDOW)
        {
            let (_, expired) = self.by_age.pop_front().unwrap();
            self.ids.remove(&expired);
        }
        while self
            .burst
            .front()
            .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(1))
        {
            self.burst.pop_front();
        }
        if self.ids.contains(rid) {
            return Err(StatusCode::UNAUTHORIZED);
        }
        if self.ids.len() >= MAX_ACTIVE_IDS || self.burst.len() >= MAX_REQUESTS_PER_SECOND {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        self.ids.insert(rid.to_owned());
        self.by_age.push_back((now, rid.to_owned()));
        self.burst.push_back(now);
        Ok(())
    }
}

/// Largest phone request accepted (envelope included).
const MAX_BODY: usize = 256 * 1024;
// The relay accepts 16 MiB WebSocket messages. Leave room for the response's
// base64 secretbox envelope, as well as the RPC and relay framing.
const MAX_RESPONSE_BODY: usize = 11 * 1024 * 1024;
/// Open LAN event streams: per phone, per peer address, and in total.
const MAX_LAN_STREAMS_PER_DEVICE: usize = 3;
const MAX_LAN_STREAMS_PER_PEER: usize = 4;
const MAX_LAN_STREAMS: usize = 16;

const FILE_NAME: &str = "remote.json";
/// The relay pings every 25 s and answers ours; this long with nothing received
/// means a half-open connection (the relay itself gives up after 3 pings too).
const RELAY_SILENCE: Duration = Duration::from_secs(75);
/// How often the LAN address is looked at again (network change, boot offline).
const LAN_CHECK: Duration = Duration::from_secs(30);
/// The same while there is no address to listen on.
const LAN_RETRY: Duration = Duration::from_secs(5);
/// Phone RPCs from the relay running at once.
const MAX_RELAY_RPCS: usize = 16;

/// What `remote.json` holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Saved {
    desktop_id: String,
    desktop_secret: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    relay_url: Option<String>,
    /// Phones reach this computer directly through Tailscale Funnel (src/direct.rs);
    /// `relay_url` is kept, but not used while this is on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    direct: bool,
    /// The public port of the direct address: phones keep their key under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct_port: Option<u16>,
    /// Pairing and serving phones on the local network over plain HTTP. Off for new
    /// installs (an on-path attacker on the Wi-Fi can alter the page that handles the
    /// pairing secret); a `remote.json` from before this switch that already has
    /// LAN-paired phones keeps it on. `None` only until the first load decides.
    #[serde(default)]
    lan_http: Option<bool>,
    #[serde(default)]
    devices: Vec<SavedDevice>,
    /// Phones were limited to shared sessions. The setting is in `store.json`; when that
    /// is lost they must not see more than before.
    /// `None`: not noted yet (an earlier version).
    #[serde(default)]
    limited: Option<bool>,
    /// Accepted writes, kept until their signed timestamp is too old to dispatch.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    writes: HashMap<String, i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedDevice {
    id: String,
    name: String,
    /// base64url device key.
    key: String,
    paired_at: DateTime<Utc>,
    #[serde(default)]
    last_seen: Option<DateTime<Utc>>,
    /// `lan` or `relay`: the path the phone paired on, and the only one its key works
    /// on (a key from a plain-http LAN page is never good on the internet).
    #[serde(default)]
    via: String,
    /// This computer's address a `lan` phone last reached it on: the phone keeps its key
    /// under that origin. Text, so that a bad value never makes the file unreadable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lan_ip: Option<String>,
    /// The port of that address. Missing: noted by an earlier version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lan_port: Option<u16>,
}

/// Which path a phone request came in on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Lan,
    Relay,
}

impl Via {
    fn as_str(self) -> &'static str {
        match self {
            Via::Lan => "lan",
            Via::Relay => "relay",
        }
    }
}

fn hex_id(prefix: &str) -> String {
    let bytes: [u8; 16] = pc::random_bytes();
    format!(
        "{prefix}{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    )
}

/// `d_…` / `p_…` ids as the relay accepts them.
pub fn valid_id(id: &str, prefix: char) -> bool {
    id.len() == 34
        && id.starts_with(prefix)
        && id.as_bytes()[1] == b'_'
        && id[2..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Saved {
    fn fresh() -> Self {
        Saved {
            desktop_id: hex_id("d_"),
            desktop_secret: pc::b64(&pc::random_bytes::<32>()),
            enabled: false,
            relay_url: None,
            direct: false,
            direct_port: None,
            lan_http: Some(false),
            devices: Vec::new(),
            limited: Some(false),
            writes: HashMap::new(),
        }
    }

    fn lan_http(&self) -> bool {
        self.lan_http.unwrap_or(false)
    }
}

/// The service worker shows a push older than this without its text (`web/public/sw.js`).
const PUSH_FRESH: chrono::Duration = chrono::Duration::minutes(15);
/// Bound the retry list even if approvals arrive continuously while offline.
const MAX_APPROVAL_PUSHES: usize = 256;
/// relay/src/push.rs allows 3000 bytes for {"n":"…","c":"…"} including the
/// 32-character nonce, unpadded base64 ciphertext and 16-byte secretbox tag.
const PUSH_PLAIN_LIMIT: usize = (3000 - r#"{"n":"","c":""}"#.len() - 32) * 3 / 4 - 16;
/// Leave a margin past the relay's ten-second per-device coalescing window.
const PUSH_SPACING: Duration = Duration::from_secs(11);
const MAX_ORDINARY_PUSHES: usize = 3;

/// One event for paired phones (sealed per device before it leaves).
#[derive(Debug, Clone, Serialize)]
pub struct PhoneEvent {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub data: Value,
    /// Also wake the phone with a push (relay only).
    #[serde(skip)]
    pub push: bool,
    /// Only for this phone (a live feed it asked for); `None`: every phone.
    #[serde(skip)]
    pub device: Option<String>,
}

impl PhoneEvent {
    /// Whether `device` gets this event.
    fn for_device(&self, device: &str) -> bool {
        self.device.as_deref().is_none_or(|d| d == device)
    }

    async fn send_to(
        &self,
        remote: &Remote,
        device: &str,
        kind: &str,
        tx: &mut (impl futures_util::Sink<tokio_tungstenite::tungstenite::Message> + Unpin),
    ) -> Result<(), ()> {
        use futures_util::SinkExt;
        let Some(key) = remote.device_key_on(device, Via::Relay) else {
            return Ok(());
        };
        let Some((payload, approvals)) = self.relay_payload(
            device,
            kind == "push",
            remote.scope().as_deref(),
            &crate::settings::current(),
        ) else {
            return Ok(());
        };
        let env = pc::seal_json(&key, &payload);
        let frame = json!({ "type": kind, "device": device, "env": env });
        tokio::time::timeout(Duration::from_secs(10), tx.send(frame.to_string().into()))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;
        if kind == "push"
            && let Some(batch) = self.data["push"].as_array()
        {
            remote.push_sent(device, &approvals, batch);
        }
        Ok(())
    }

    /// The receiver survives disconnects. Recheck each frame, including after
    /// the event send has yielded and before minting any lock-screen ticket.
    fn relay_payload(
        &self,
        device: &str,
        push: bool,
        scope: Option<&HashSet<String>>,
        settings: &crate::settings::Settings,
    ) -> Option<(Value, Vec<String>)> {
        use crate::notices::{Kind, Notice, push_allowed, quiet_now};

        if !self.for_device(device) || (push && !self.push) {
            return None;
        }
        if self.kind == "live"
            && let Some(scope) = scope
            && !shared(
                scope,
                self.data["provider"].as_str()?,
                self.data["id"].as_str()?,
            )
        {
            return None;
        }
        if self.kind != "notice" {
            let mut frame = json!({ "ts": Utc::now().timestamp_millis(), "type": self.kind, "data": self.data });
            if self.kind == "live" {
                crate::phone_live::protect_frame(&mut frame["data"], settings.privacy);
            }
            return Some((frame, Vec::new()));
        }
        let in_scope =
            |n: &Notice| scope.is_none_or(|s| n.key.as_ref().is_some_and(|key| s.contains(key)));
        let read = |field: &str| -> Vec<Notice> {
            self.data[field]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| Notice::deserialize(n).ok())
                .filter(in_scope)
                .collect()
        };

        // Never expand the original push selection (away status and cooldown).
        let now = Utc::now();
        let mut wanted = read("push");
        if quiet_now(settings) {
            wanted.clear();
        }
        wanted.retain(|n| push_allowed(n, &settings.phone_notify));
        if !wanted.is_empty() {
            let pending = crate::approvals::pending();
            wanted.retain(|n| {
                if n.kind != Kind::Approval {
                    return now - n.at < PUSH_FRESH;
                }
                pending.iter().any(|a| {
                    Some(&a.id) == n.approval.as_ref()
                        && n.key.as_deref() == Some(&format!("{}:{}", a.provider, a.session_id))
                })
            });
        }
        // Compare muted projects before masking their display names.
        for n in &mut wanted {
            n.protect_text(settings.privacy);
        }
        if !push {
            // An open phone page lists every notice of a shared session, pushed or not.
            let mut notices = read("notices");
            for n in &mut notices {
                n.protect_text(settings.privacy);
            }
            if notices.is_empty() {
                return None;
            }
            return Some((
                json!({
                    "ts": now.timestamp_millis(), "type": "notice",
                    "data": { "notices": notices, "push": wanted },
                }),
                Vec::new(),
            ));
        }
        // A request that still waits is current however long ago it was asked.
        let approvals = wanted.iter().any(|n| n.kind == Kind::Approval);
        if approvals {
            wanted.retain(|n| n.kind == Kind::Approval);
        }
        let ts = if approvals { now } else { wanted.first()?.at }.timestamp_millis();
        let mut payload = json!({ "type": "push", "notices": [], "ts": ts });
        let mut remaining = PUSH_PLAIN_LIMIT - payload.to_string().len();
        let shown = payload["notices"].as_array_mut()?;
        let mut ids = Vec::new();
        for n in wanted {
            if !approvals && shown.len() == MAX_ORDINARY_PUSHES {
                break;
            }
            let mut item = json!({
                "kind": n.kind, "key": n.key, "project": n.project, "title": n.title,
            });
            let mut bytes = item.to_string().len() + usize::from(!shown.is_empty());
            if bytes > remaining {
                if !shown.is_empty() {
                    break;
                }
                // An unusually long project or session name must not block the queue.
                item = json!({"kind": n.kind, "title": n.title});
                bytes = item.to_string().len();
                if bytes > remaining {
                    return None;
                }
            }
            remaining -= bytes;
            shown.push(item);
            if let Some(id) = n.approval {
                ids.push(id);
            }
        }
        // The worker shows the first notice and a count. Only singles have actions.
        if shown.len() == 1
            && let Some(id) = ids.first()
        {
            lock_screen_answer(&mut shown[0], id, device);
            if payload.to_string().len() > PUSH_PLAIN_LIMIT {
                payload["notices"][0].as_object_mut()?.remove("approval");
            }
        }
        Some((payload, ids))
    }
}

type Dispatch = (Router, SocketAddr);

/// Phone-access state of one server.
pub struct Remote {
    inner: Mutex<Inner>,
    file: Option<PathBuf>,
    storage_failed: bool,
    web_dist: OnceLock<Option<PathBuf>>,
    events: broadcast::Sender<PhoneEvent>,
    // RPC tests use their own snapshot, never the process-wide live log scanner.
    #[cfg(test)]
    board_fixture: Arc<crate::server::BoardAccess>,
    /// Open LAN event streams, counted and per phone.
    lan_streams: Arc<Mutex<LanStreams>>,
    /// Dev servers opened to paired phones. In memory only.
    pub(crate) previews: Previews,
    #[cfg(test)]
    tailscale: OnceLock<fn() -> Option<PathBuf>>,
}

/// One open LAN event stream of a phone: its id, the signal that ends it and the
/// count keys it holds.
type OpenStream = (u64, oneshot::Sender<()>, [String; 3]);

#[derive(Default)]
struct LanStreams {
    /// `dev:<id>` / `ip:<peer>` / `all` → open LAN event streams.
    counts: HashMap<String, usize>,
    /// Each phone's open streams, oldest first.
    by_device: HashMap<String, VecDeque<OpenStream>>,
    next_id: u64,
}

impl LanStreams {
    fn release(&mut self, keys: &[String; 3]) {
        for key in keys {
            if let Some(n) = self.counts.get_mut(key) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    self.counts.remove(key);
                }
            }
        }
    }
}

/// A slot in [`Remote::lan_streams`], released when the stream ends.
struct StreamSlot {
    streams: Arc<Mutex<LanStreams>>,
    device: String,
    id: u64,
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        let Some(open) = streams.by_device.get_mut(&self.device) else {
            return;
        };
        // Not listed: replaced by a newer stream, which already gave its counts back.
        let Some(at) = open.iter().position(|(id, _, _)| *id == self.id) else {
            return;
        };
        let Some((_, _, keys)) = open.remove(at) else {
            return;
        };
        if open.is_empty() {
            streams.by_device.remove(&self.device);
        }
        streams.release(&keys);
    }
}

/// Only approvals originally selected for push. A successful write removes one
/// recipient. Keep the ID until the approval closes to ignore repeat announcements.
struct ApprovalPush {
    notice: Value,
    devices: HashSet<String>,
}

struct Inner {
    approval_pushes: VecDeque<ApprovalPush>,
    ordinary_pushes: HashMap<String, VecDeque<Value>>,
    // The relay coalesces across reconnects and relay task restarts, too.
    next_push: HashMap<String, tokio::time::Instant>,
    seen: HashMap<String, DeviceReplay>,
    saved: Saved,
    dispatch: Option<Dispatch>,
    closed: bool,
    /// Local session mode: `provider:id` of the sessions phones may see (`/phone`).
    /// `None`: the whole board.
    scope: Option<Arc<HashSet<String>>>,
    lan_revision: u64,
    lan: Option<Lan>,
    offer: Option<Offer>,
    relay: Option<JoinHandle<()>>,
    relay_connected: bool,
    direct: Direct,
    watcher: Option<JoinHandle<()>>,
}

/// Direct phone access while it runs.
#[derive(Default)]
struct Direct {
    /// Counts turnings-on: a task that was stopped may still be running for a moment.
    run: u64,
    state: direct::State,
    task: Option<JoinHandle<()>>,
    tunnel: Option<direct::Tunnel>,
    /// The public address, and where the relay in this app listens, once known.
    address: Option<(String, SocketAddr)>,
}

impl Direct {
    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        // The tunnel ends, and what the old task still says is ignored.
        *self = Self {
            run: self.run + 1,
            ..Self::default()
        };
    }

    fn ready(&self) -> bool {
        matches!(self.state, direct::State::Ready { .. })
    }
}

impl Inner {
    fn stop_transports(&mut self) {
        self.lan_revision += 1;
        self.lan = None;
        self.offer = None;
        self.relay_connected = false;
        self.direct.stop();
        for task in [self.relay.take(), self.watcher.take()]
            .into_iter()
            .flatten()
        {
            task.abort();
        }
    }

    /// Close the LAN listener, and the pairing offer that names its address.
    fn close_lan(&mut self) {
        self.lan = None;
        if self.offer.as_ref().is_some_and(|o| o.via == Via::Lan) {
            self.offer = None;
        }
    }

    /// The address phones use away from home: the direct one, or that of a relay.
    fn outside_url(&self) -> Option<&String> {
        if self.saved.direct {
            self.direct.address.as_ref().map(|(url, _)| url)
        } else {
            self.saved.relay_url.as_ref()
        }
    }

    /// That address works now.
    fn outside_up(&self) -> bool {
        self.relay_connected && (!self.saved.direct || self.direct.ready())
    }

    fn close_outside(&mut self) {
        if self.offer.as_ref().is_some_and(|o| o.via == Via::Relay) {
            self.offer = None;
        }
        self.relay_connected = false;
        if let Some(task) = self.relay.take() {
            task.abort();
        }
    }

    fn active(&self, via: Via) -> bool {
        !self.closed
            && self.saved.enabled
            && match via {
                Via::Lan => self.saved.lan_http() && self.lan.is_some(),
                Via::Relay => self.outside_url().is_some(),
            }
    }
}

struct Lan {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    _lifetime: tokio::sync::watch::Sender<()>,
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
    proof: String,
    wrap: Key,
    expires: Instant,
    expires_at: DateTime<Utc>,
    failures: u8,
    via: Via,
    relay_url: Option<String>,
}

/// What the desktop UI shows (`GET /api/remote`). Never contains a secret.
#[derive(Debug, Serialize)]
pub struct RemoteStatus {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'static str>,
    /// `ip:port` the phone dials on the LAN, while enabled.
    pub address: Option<String>,
    pub relay_url: Option<String>,
    pub relay_connected: bool,
    pub direct: DirectView,
    /// Phones may pair and connect on the local network (plain HTTP).
    pub lan_http: bool,
    pub offer_expires_at: Option<DateTime<Utc>>,
    pub devices: Vec<DeviceView>,
    pub max_devices: usize,
}

/// Direct access through Tailscale: whether it is chosen, and how far it is.
#[derive(Debug, Serialize)]
pub struct DirectView {
    pub on: bool,
    pub url: Option<String>,
    #[serde(flatten)]
    pub state: direct::State,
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
    /// The pairing secret rides in the URL fragment, which browsers never send to a
    /// server or put in a Referer.
    pub url: String,
    pub qr_svg: String,
    pub address: String,
    pub expires_at: DateTime<Utc>,
    /// `lan` or `relay`: where the QR points.
    pub via: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteError {
    /// No private (RFC 1918 / link-local / ULA) address to offer the phone.
    NoLanAddress,
    /// The LAN listener could not be started.
    Bind,
    /// The phone's proof is unknown, used, or wrong.
    BadCode,
    /// The QR expired.
    Expired,
    TooManyDevices,
    /// The relay address is not an https URL.
    BadRelay,
    /// Local-network (plain HTTP) phone access is off and there is no relay.
    LanOff,
    /// Direct access is chosen, and still waits for Tailscale.
    DirectNotReady,
    Storage,
    Closed,
}

impl RemoteError {
    pub fn code(self) -> &'static str {
        match self {
            RemoteError::Storage => "remote_storage_error",
            RemoteError::Closed => "remote_closed",
            RemoteError::NoLanAddress => "no_lan_address",
            RemoteError::Bind => "lan_bind_failed",
            RemoteError::BadCode => "bad_pairing_code",
            RemoteError::Expired => "pairing_code_expired",
            RemoteError::TooManyDevices => "too_many_devices",
            RemoteError::BadRelay => "bad_relay_url",
            RemoteError::LanOff => "lan_http_off",
            RemoteError::DirectNotReady => "direct_not_ready",
        }
    }

    pub fn status(self) -> StatusCode {
        match self {
            RemoteError::Storage | RemoteError::Closed => StatusCode::SERVICE_UNAVAILABLE,
            RemoteError::NoLanAddress | RemoteError::Bind => StatusCode::SERVICE_UNAVAILABLE,
            RemoteError::BadCode | RemoteError::Expired => StatusCode::UNAUTHORIZED,
            RemoteError::TooManyDevices => StatusCode::CONFLICT,
            RemoteError::BadRelay => StatusCode::BAD_REQUEST,
            RemoteError::LanOff | RemoteError::DirectNotReady => StatusCode::CONFLICT,
        }
    }

    fn message(self) -> &'static str {
        match self {
            RemoteError::Storage => "Phone state could not be read or saved.",
            RemoteError::Closed => "The server has stopped.",
            RemoteError::NoLanAddress => {
                "This computer has no private network address to offer a phone."
            }
            RemoteError::Bind => "The phone listener could not be started.",
            RemoteError::BadCode => "Unknown or already used pairing code. Scan a new QR.",
            RemoteError::Expired => "The pairing QR expired. Make a new one on the computer.",
            RemoteError::TooManyDevices => "Too many phones are paired. Remove one first.",
            RemoteError::BadRelay => "The relay address must start with https://",
            RemoteError::DirectNotReady => {
                "Direct phone access is not ready yet. Finish the Tailscale steps under Phone."
            }
            RemoteError::LanOff => {
                "Phone access on the local network (plain HTTP) is off. Set a relay, or turn \
                 on local-network access in Settings → Phone."
            }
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

/// The decrypted phone request.
#[derive(Debug, Deserialize)]
struct RpcRequest {
    ts: i64,
    rid: String,
    method: String,
    path: String,
    #[serde(default)]
    body: Value,
}

/// Which routes a paired phone may reach (docs/REMOTE-PROTOCOL.md).
pub fn phone_may_call(method: &str, path: &str) -> bool {
    let (path, query) = split_query(path);
    if path.contains("..") || path.contains("//") || !path.starts_with("/api/") {
        return false;
    }
    // Writes take everything from the (checked) body: a query string there would only
    // be a way to make this path differ from the one the dispatcher checks.
    if method != "GET" && query.is_some() {
        return false;
    }
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let safe = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    match (method, parts.as_slice()) {
        (
            "GET",
            [
                "api",
                "health" | "meta" | "board" | "dashboard" | "settings" | "models" | "history"
                | "commands" | "approvals" | "notices" | "permission-modes",
            ],
        ) => true,
        // The same history read with folder filters in the request body.
        ("POST", ["api", "history"]) => true,
        // A fixed read-only snapshot; no caller-supplied subroutes.
        ("GET", ["api", "phone", "board"]) => query.is_none(),
        // Dev servers the computer opened to phones, and a ticket for one. A phone never
        // opens a port itself (`/api/previews`).
        ("GET", ["api", "phone", "previews"]) => query.is_none(),
        ("POST", ["api", "phone", "previews", "ticket"]) => true,
        // The worktree list of a board folder (checked in `dispatch`); no changes.
        ("GET", ["api", "worktrees"]) => true,
        // The reply as it is written, on the phone's event channel (`phone_live`).
        (
            "GET",
            [
                "api",
                "sessions",
                "claude" | "codex" | "antigravity",
                id,
                "live",
            ],
        ) => safe(id),
        // Allow / Deny from the lock screen, with the push's one-time ticket (`phone_act`).
        ("POST", ["api", "phone", "approve"]) => true,
        (
            "GET",
            [
                "api",
                "sessions",
                "claude" | "codex" | "antigravity",
                id,
                "events" | "diff",
            ],
        ) => safe(id),
        (
            "GET",
            [
                "api",
                "sessions",
                "claude" | "codex" | "antigravity",
                id,
                "subagents",
                agent,
            ],
        ) => safe(id) && safe(agent),
        // Permission modes: read, and picked like a message is sent (a board session
        // only, checked in `dispatch`).
        (
            "GET" | "POST",
            [
                "api",
                "sessions",
                "claude" | "codex" | "antigravity",
                id,
                "permission-mode",
            ],
        ) => safe(id),
        // Summarise a board session now (`/compact`), and a Codex thread's goal
        // (`/goal`): session actions like a send (a board session only, in `dispatch`).
        (
            "POST",
            [
                "api",
                "sessions",
                "claude" | "codex" | "antigravity",
                id,
                "compact",
            ],
        ) => safe(id),
        ("POST", ["api", "sessions", "codex", id, "goal"]) => safe(id),
        ("POST", ["api", "sessions", "send" | "stop" | "new"]) => true,
        // Photos for a message: images only, saved under a server-chosen name.
        ("POST", ["api", "attachments"]) => true,
        ("GET", ["api", "attachments", name, "preview"]) => {
            query.is_none() && crate::attachments::attachment_name(std::path::Path::new(name))
        }
        ("POST", ["api", "approvals", id]) => safe(id) && *id != "request",
        _ => false,
    }
}

fn shared(scope: &HashSet<String>, provider: &str, id: &str) -> bool {
    scope.contains(&format!("{provider}:{id}"))
}

/// An approval waiting on a session shared with the phone.
fn approval_shared(scope: &HashSet<String>, id: &str) -> bool {
    crate::approvals::pending()
        .iter()
        .any(|a| a.id == id && shared(scope, &a.provider, &a.session_id))
}

/// Whether a phone asks for a permission mode that stops the agent from asking: only the
/// computer switches a session to one, so that a lost phone cannot.
fn picks_dangerous(route: &str, body: &Value) -> bool {
    let (provider, picks) = match route.split('/').collect::<Vec<_>>().as_slice() {
        ["", "api", "sessions", provider, _, "permission-mode"] => (*provider, &body["picks"]),
        ["", "api", "sessions", "new"] => {
            (body["provider"].as_str().unwrap_or(""), &body["permission"])
        }
        _ => return false,
    };
    let Ok(provider) = serde_json::from_value(json!(provider)) else {
        return false; // An unknown provider starts and changes nothing.
    };
    picks.as_object().is_some_and(|picks| {
        picks.iter().any(|(axis, option)| {
            option
                .as_str()
                .is_some_and(|o| crate::sessions::perm::is_dangerous(provider, axis, o))
        })
    })
}

/// Local session mode: refuse what touches a session not shared with `/phone`, and
/// what reaches beyond sessions (history search, worktrees, new sessions).
fn scope_refusal(
    scope: &HashSet<String>,
    method: &str,
    path: &str,
    body: &Value,
) -> Option<(u16, Value)> {
    let (route, query) = split_query(path);
    let parts: Vec<&str> = route.split('/').collect();
    let pick = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or("");
    let ok = match parts.as_slice() {
        ["", "api", "history"] | ["", "api", "worktrees"] => false,
        ["", "api", "sessions", "new"] => {
            return Some((403, json!({"error": "local_session_creation"})));
        }
        ["", "api", "sessions", "send" | "stop"] => {
            shared(scope, pick("provider"), pick("session_id"))
        }
        ["", "api", "sessions", provider, id, ..] => shared(scope, provider, id),
        ["", "api", "commands"] => {
            let query: HashMap<String, String> =
                url::form_urlencoded::parse(query.unwrap_or("").as_bytes())
                    .into_owned()
                    .collect();
            let get = |k: &str| query.get(k).map(String::as_str).unwrap_or("");
            shared(scope, get("provider"), get("session_id"))
        }
        ["", "api", "approvals", id] if method == "POST" => approval_shared(scope, id),
        ["", "api", "phone", "approve"] => approval_shared(scope, pick("id")),
        _ => true,
    };
    (!ok).then(|| (403, json!({ "error": "session_not_shared" })))
}

/// Cut a successful answer to the sessions shared with `/phone`.
fn scope_response(scope: &HashSet<String>, route: &str, value: &mut Value) {
    fn board(scope: &HashSet<String>, board: &mut Value) {
        let mut total = 0;
        let mut subagents = 0;
        let mut counts = Vec::new();
        if let Some(groups) = board.get_mut("groups").and_then(Value::as_object_mut) {
            for (state, rows) in groups.iter_mut() {
                let Some(rows) = rows.as_array_mut() else {
                    continue;
                };
                rows.retain(|row| {
                    let get = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or("");
                    shared(scope, get("provider"), get("id"))
                });
                total += rows.len();
                subagents += rows
                    .iter()
                    .filter_map(|row| row.get("subagents").and_then(Value::as_array))
                    .map(Vec::len)
                    .sum::<usize>();
                counts.push((state.clone(), rows.len()));
            }
        }
        if let Some(c) = board.get_mut("counts").and_then(Value::as_object_mut) {
            for (state, n) in counts {
                if c.contains_key(&state) {
                    c.insert(state, json!(n));
                }
            }
        }
        if board.get("total_sessions").is_some() {
            board["total_sessions"] = json!(total);
        }
        if board.get("total_subagents").is_some() {
            board["total_subagents"] = json!(subagents);
        }
        if board.get("hidden_done").is_some() {
            board["hidden_done"] = json!(0);
        }
    }
    fn approvals(scope: &HashSet<String>, list: &mut Value) {
        if let Some(list) = list.as_array_mut() {
            list.retain(|a| {
                let get = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("");
                shared(scope, get("provider"), get("session_id"))
            });
        }
    }
    match route {
        "/api/board" => board(scope, value),
        "/api/phone/board" => {
            if let Some(b) = value.get_mut("board") {
                board(scope, b);
            }
            if let Some(a) = value.get_mut("approvals") {
                approvals(scope, a);
            }
        }
        "/api/approvals" => approvals(scope, value),
        "/api/notices" => {
            if let Some(list) = value.get_mut("notices") {
                scope_notices(scope, list);
            }
        }
        "/api/settings" => {
            if let Some(layout) = value.get_mut("layout")
                && let Some(panes) = layout.get_mut("panes").and_then(Value::as_array_mut)
            {
                let before = panes.len();
                panes.retain(|p| {
                    let get = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("");
                    shared(scope, get("provider"), get("id"))
                });
                if panes.len() != before {
                    layout["focus"] = json!(0);
                    layout["sizes"] = json!([]);
                    layout["rows"] = json!([]);
                    layout["heights"] = json!([]);
                }
            }
        }
        _ => {}
    }
}

/// Notices about a shared session only (each names its session as `provider:id`).
fn scope_notices(scope: &HashSet<String>, list: &mut Value) {
    if let Some(list) = list.as_array_mut() {
        list.retain(|n| {
            n.get("key")
                .and_then(Value::as_str)
                .is_some_and(|k| scope.contains(k))
        });
    }
}

/// `(path, query)` of a phone request target. A fragment is never valid.
fn split_query(target: &str) -> (&str, Option<&str>) {
    if target.contains('#') {
        return ("", None);
    }
    match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    }
}

impl Remote {
    /// Phone access with its state in `<data_dir>/remote.json`.
    pub fn new(data_dir: &std::path::Path) -> Arc<Self> {
        let file = data_dir.join(FILE_NAME);
        let load = || -> std::io::Result<Saved> {
            #[cfg(windows)]
            if file.exists() {
                crate::security::restrict_windows_acl(&file, false)?;
            }
            let mut saved = match std::fs::read(&file) {
                Ok(bytes) => serde_json::from_slice::<Saved>(&bytes)?,
                Err(e)
                    if e.kind() == std::io::ErrorKind::NotFound
                        && std::fs::symlink_metadata(&file)
                            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                {
                    let saved = Saved::fresh();
                    Self::write_file(&file, &saved)?;
                    return Ok(saved);
                }
                Err(e) => return Err(e),
            };
            if !valid_id(&saved.desktop_id, 'd') {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            if saved.lan_http.is_none() {
                saved.lan_http = Some(saved.devices.iter().any(|d| d.via == Via::Lan.as_str()));
            }
            // Saved by an older version as typed: phones compare it with the browser's origin.
            if let Some(origin) = saved.relay_url.as_deref().and_then(relay_origin) {
                saved.relay_url = Some(origin);
            }
            // Off is off: a public address opens again only when that itself is turned on.
            saved.direct &= saved.enabled;
            let now = Utc::now().timestamp_millis();
            saved.writes.retain(|_, expires| *expires >= now);
            Ok(saved)
        };
        match load() {
            Ok(saved) => Self::build(saved, Some(file), false),
            Err(e) => {
                tracing::warn!(kind = ?e.kind(), "phone state unavailable");
                Self::build(Saved::fresh(), Some(file), true)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn in_memory() -> Arc<Self> {
        Self::build(Saved::fresh(), None, false)
    }

    /// Pair a phone without the QR (tests of other modules).
    #[cfg(test)]
    pub(crate) fn add_phone(&self, id: &str, lan: Option<SocketAddr>) {
        self.lock().saved.devices.push(SavedDevice {
            id: id.to_owned(),
            name: "phone".into(),
            key: pc::b64(&pc::random_bytes::<32>()),
            paired_at: Utc::now(),
            last_seen: None,
            via: lan.map_or(Via::Relay, |_| Via::Lan).as_str().to_owned(),
            lan_ip: lan.map(|addr| addr.ip().to_string()),
            lan_port: lan.map(|addr| addr.port()),
        });
    }

    /// The API's address, without what [`attach`](Self::attach) starts.
    #[cfg(test)]
    pub(crate) fn set_api(&self, addr: SocketAddr) {
        self.lock().dispatch = Some((Router::new(), addr));
    }

    /// A phone request after decryption (tests of other modules).
    #[cfg(test)]
    pub(crate) async fn phone_call(
        &self,
        device: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (u16, Value) {
        if !phone_may_call(method, path) {
            return (403, json!({ "error": "not_allowed" }));
        }
        self.dispatch_phone(device, method, path, body, "r1").await
    }

    fn build(saved: Saved, file: Option<PathBuf>, storage_failed: bool) -> Arc<Self> {
        let (events, _) = broadcast::channel(64);
        Arc::new(Self {
            inner: Mutex::new(Inner {
                approval_pushes: VecDeque::new(),
                ordinary_pushes: HashMap::new(),
                next_push: HashMap::new(),
                seen: HashMap::new(),
                saved,
                dispatch: None,
                closed: false,
                scope: None,
                lan_revision: 0,
                lan: None,
                offer: None,
                relay: None,
                relay_connected: false,
                direct: Direct::default(),
                watcher: None,
            }),
            file,
            storage_failed,
            web_dist: OnceLock::new(),
            events,
            #[cfg(test)]
            board_fixture: Arc::default(),
            lan_streams: Arc::default(),
            previews: Previews::new(),
            #[cfg(test)]
            tailscale: OnceLock::new(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    // Callers hold the state lock until the latest change is committed.
    fn update_saved(
        &self,
        inner: &mut Inner,
        change: impl FnOnce(&mut Saved),
    ) -> Result<(), RemoteError> {
        if self.storage_failed {
            return Err(RemoteError::Storage);
        }
        if inner.closed {
            return Err(RemoteError::Closed);
        }
        let mut next = inner.saved.clone();
        change(&mut next);
        if let Some(file) = &self.file {
            Self::write_file(file, &next).map_err(|_| RemoteError::Storage)?;
        }
        inner.saved = next;
        Ok(())
    }

    /// Write the private replacement before atomically publishing it.
    fn write_file(file: &std::path::Path, saved: &Saved) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(saved)?;
        crate::store::write_private(file, &bytes)
    }

    /// Whether phones were limited to shared sessions when this was last saved; `None`
    /// when phones are paired and an earlier version did not note it.
    pub fn was_limited(&self) -> Option<bool> {
        let saved = &self.lock().saved;
        saved
            .limited
            .or_else(|| saved.devices.is_empty().then_some(false))
    }

    /// Local session mode on (`Some`): phones keep their connection but see and act on
    /// only the sessions shared with `/phone`. `None`: the whole board.
    pub fn set_scope(&self, scope: Option<HashSet<String>>) {
        let scope = scope.map(Arc::new);
        let mut inner = self.lock();
        let limited = Some(scope.is_some());
        if inner.saved.limited != limited
            && self
                .update_saved(&mut inner, |s| s.limited = limited)
                .is_err()
        {
            tracing::warn!("could not save what phones may see");
        }
        if inner.scope == scope {
            return;
        }
        inner.scope = scope.clone();
        let devices: HashSet<String> = inner.saved.devices.iter().map(|d| d.id.clone()).collect();
        drop(inner);
        if let Some(scope) = scope {
            // A live view already open on a session no longer shared ends now, not
            // when its watch would have run out.
            crate::phone_live::retain(|device, provider, id| {
                !devices.contains(device) || shared(&scope, provider, id)
            });
        }
        // Unshared sessions leave the phone's list at once.
        self.notify(PhoneEvent {
            kind: "board",
            data: Value::Null,
            push: false,
            device: None,
        });
    }

    /// Whether a paired phone can see this session (always, outside local session mode).
    pub fn phone_sees(&self, provider: &str, id: &str) -> bool {
        self.scope()
            .is_none_or(|scope| shared(&scope, provider, id))
    }

    fn scope(&self) -> Option<Arc<HashSet<String>>> {
        self.lock().scope.clone()
    }

    /// Called once the local API router exists. Resume configured phone access.
    pub fn attach(self: &Arc<Self>, router: Router, addr: SocketAddr, web_dist: Option<PathBuf>) {
        let _ = self.web_dist.set(web_dist);
        let mut inner = self.lock();
        inner.dispatch = Some((router, addr));
        if inner.saved.enabled {
            let revision = inner.lan_revision;
            let me = Arc::clone(self);
            tokio::spawn(async move {
                if let Err(e) = me.enable_at(revision).await {
                    tracing::warn!(error = e.code(), "could not resume phone access");
                    // Started without a network: the watcher binds the LAN
                    // listener once an address shows up.
                    me.ensure_watcher();
                }
            });
        }
    }

    pub fn status(&self) -> RemoteStatus {
        let inner = self.lock();
        RemoteStatus {
            enabled: inner.saved.enabled,
            error: self.storage_failed.then_some(RemoteError::Storage.code()),
            address: inner.lan.as_ref().map(|lan| lan.addr.to_string()),
            relay_url: inner.saved.relay_url.clone(),
            relay_connected: inner.relay_connected && !inner.saved.direct,
            direct: DirectView {
                on: inner.saved.direct,
                url: inner.direct.address.as_ref().map(|(url, _)| url.clone()),
                // Public, but this app's own relay has not answered yet.
                state: if inner.direct.ready() && !inner.relay_connected {
                    direct::State::Starting
                } else {
                    inner.direct.state.clone()
                },
            },
            lan_http: inner.saved.lan_http(),
            offer_expires_at: inner
                .offer
                .as_ref()
                .filter(|o| o.expires > Instant::now())
                .map(|o| o.expires_at),
            devices: inner
                .saved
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

    pub fn has_devices(&self) -> bool {
        let inner = self.lock();
        inner.saved.enabled && !inner.saved.devices.is_empty()
    }

    /// Phone access is on, or phones were paired: someone uses it.
    pub fn in_use(&self) -> bool {
        let inner = self.lock();
        inner.saved.enabled || !inner.saved.devices.is_empty()
    }

    /// Turn phone access on: LAN listener (when there is a private address), relay
    /// connection (when configured) and the change watcher.
    pub async fn enable(self: &Arc<Self>) -> Result<(), RemoteError> {
        let revision = self.lock().lan_revision;
        self.enable_at(revision).await
    }

    async fn enable_at(self: &Arc<Self>, revision: u64) -> Result<(), RemoteError> {
        let ip = {
            let inner = self.lock();
            if inner.saved.lan_http() && inner.lan.is_none() {
                pick_lan(&inner.saved.devices, None, lan_address(), has_address)
            } else {
                None
            }
        };
        let lan = match ip {
            Some(ip) => Some(self.listen(ip).await?),
            None => None,
        };
        {
            let mut inner = self.lock();
            if self.storage_failed {
                return Err(RemoteError::Storage);
            }
            if inner.closed || revision != inner.lan_revision {
                return Err(RemoteError::Closed);
            }
            if inner.lan.is_none()
                && lan.is_none()
                && inner.saved.relay_url.is_none()
                && !inner.saved.direct
            {
                return Err(if inner.saved.lan_http() {
                    RemoteError::NoLanAddress
                } else {
                    RemoteError::LanOff
                });
            }
            if !inner.saved.enabled {
                self.update_saved(&mut inner, |s| s.enabled = true)?;
            }
            if inner.lan.is_none() {
                inner.lan = lan;
            }
        }
        self.ensure_watcher();
        // A relay that is already running stays connected (a LAN switch or a new
        // pairing QR must not drop the phones that use it).
        let relay_running = self
            .lock()
            .relay
            .as_ref()
            .is_some_and(|task| !task.is_finished());
        if !relay_running {
            self.restart_relay();
        }
        self.start_direct();
        Ok(())
    }

    /// Reach this computer directly through Tailscale, or stop that. On also turns phone
    /// access on; `status` says what is left to do.
    pub async fn set_direct(self: &Arc<Self>, on: bool) -> Result<(), RemoteError> {
        let enabled = {
            let mut inner = self.lock();
            if inner.saved.direct == on && (!on || inner.saved.enabled) {
                return Ok(());
            }
            self.update_saved(&mut inner, |s| {
                s.direct = on;
                // Without it nothing may be left to connect to.
                s.enabled = on || (s.enabled && (s.relay_url.is_some() || s.lan_http()));
            })?;
            inner.close_outside();
            inner.direct.stop();
            if !inner.saved.enabled {
                inner.stop_transports();
                self.previews.close_all();
            }
            inner.saved.enabled
        };
        if enabled {
            self.enable().await?;
        }
        Ok(())
    }

    /// A tunnel an earlier run left behind is ended also while phone access is off: its
    /// address would stay public. Before anything starts one of its own.
    pub async fn end_left_over_tunnel(&self) {
        let resumes = {
            let inner = self.lock();
            inner.saved.enabled && inner.saved.direct
        };
        let dir = self.file.as_ref().and_then(|f| f.parent());
        if let Some(dir) = dir.map(PathBuf::from).filter(|_| !resumes) {
            let _ = tokio::task::spawn_blocking(move || direct::end_left_over(&dir)).await;
        }
    }

    fn start_direct(self: &Arc<Self>) {
        let mut inner = self.lock();
        if inner.closed || !inner.saved.enabled || !inner.saved.direct {
            return;
        }
        if inner.direct.task.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        inner.direct.state = direct::State::Starting;
        let host = direct::Host {
            desktop_id: inner.saved.desktop_id.clone(),
            desktop_secret: inner.saved.desktop_secret.clone(),
            data_dir: self
                .file
                .as_ref()
                .and_then(|f| f.parent())
                .map(PathBuf::from),
            web_dist: self.web_dist.get().cloned().flatten(),
            run: inner.direct.run,
        };
        inner.direct.task = Some(tokio::spawn(direct::run(
            Arc::downgrade(self),
            host,
            self.find_tailscale(),
        )));
    }

    #[cfg(not(test))]
    fn find_tailscale(&self) -> fn() -> Option<PathBuf> {
        direct::find_tailscale
    }

    /// Tests never touch the Tailscale of the computer they run on.
    #[cfg(test)]
    fn find_tailscale(&self) -> fn() -> Option<PathBuf> {
        self.tailscale.get().copied().unwrap_or(|| None)
    }

    pub(crate) fn set_direct_state(&self, run: u64, state: direct::State) {
        let mut inner = self.lock();
        if inner.direct.run == run {
            inner.direct.state = state;
        }
    }

    pub(crate) fn direct_port(&self) -> Option<u16> {
        self.lock().saved.direct_port
    }

    /// `None` (and the tunnel ends): direct access was turned off meanwhile.
    pub(crate) fn hold_tunnel(&self, run: u64, tunnel: direct::Tunnel) -> Option<()> {
        let mut inner = self.lock();
        if inner.direct.run != run {
            return None;
        }
        inner.direct.tunnel = Some(tunnel);
        Some(())
    }

    pub(crate) fn take_tunnel(&self, run: u64) -> Option<direct::Tunnel> {
        let mut inner = self.lock();
        if inner.direct.run != run {
            return None;
        }
        inner.direct.tunnel.take()
    }

    /// `url` is published now and leads to the relay at `local`.
    pub(crate) fn direct_published(
        self: &Arc<Self>,
        run: u64,
        url: String,
        port: u16,
        local: SocketAddr,
    ) {
        let same = {
            let mut inner = self.lock();
            if inner.direct.run != run {
                return;
            }
            if inner.saved.direct_port != Some(port)
                && self
                    .update_saved(&mut inner, |s| s.direct_port = Some(port))
                    .is_err()
            {
                tracing::warn!("could not save the phone address");
            }
            let address = Some((url, local));
            let same = inner.direct.address == address && inner.relay.is_some();
            if inner.direct.address != address
                && inner.offer.as_ref().is_some_and(|o| o.via == Via::Relay)
            {
                inner.offer = None; // its QR names the old address
            }
            inner.direct.address = address;
            inner.direct.state = direct::State::Opening;
            same
        };
        if !same {
            self.restart_relay();
        }
    }

    /// Start (if needed) and make a new pairing QR. Any earlier, unused QR stops working.
    pub async fn start_pairing(self: &Arc<Self>) -> Result<PairingOffer, RemoteError> {
        // The network may have changed since the last check.
        self.refresh_lan(lan_address()).await;
        self.enable().await?;
        self.make_offer()
    }

    /// [`start_pairing`](Self::start_pairing) on a given LAN address (tests use loopback).
    #[cfg(test)]
    pub(crate) async fn start_pairing_on(
        self: &Arc<Self>,
        ip: IpAddr,
    ) -> Result<PairingOffer, RemoteError> {
        let lan = self.listen(ip).await?;
        {
            let mut inner = self.lock();
            inner.saved.lan_http = Some(true);
            inner.saved.enabled = true;
            inner.lan = Some(lan);
        }
        self.make_offer()
    }

    fn make_offer(&self) -> Result<PairingOffer, RemoteError> {
        let secret: [u8; 32] = pc::random_bytes();
        let expires_at = Utc::now() + chrono::Duration::from_std(OFFER_TTL).unwrap_or_default();
        let mut inner = self.lock();
        if inner.closed || !inner.saved.enabled {
            return Err(RemoteError::Closed);
        }
        let fragment = format!("p={}&d={}", pc::b64(&secret), inner.saved.desktop_id);
        // Prefer the relay when it is up: the phone then works away from home too.
        let (url, address, via) = match (inner.outside_url(), inner.outside_up(), &inner.lan) {
            (Some(relay), true, _) => (
                format!("{relay}/#{fragment}&r={}", urlencode(relay)),
                relay.clone(),
                Via::Relay,
            ),
            // Never a QR for the Wi-Fi only while the user waits for one that works anywhere.
            (_, false, _) if inner.saved.direct => return Err(RemoteError::DirectNotReady),
            (_, _, Some(lan)) => (
                format!("http://{}/#{fragment}", lan.addr),
                lan.addr.to_string(),
                Via::Lan,
            ),
            (Some(relay), false, None) => (
                format!("{relay}/#{fragment}&r={}", urlencode(relay)),
                relay.clone(),
                Via::Relay,
            ),
            (None, _, None) => return Err(RemoteError::NoLanAddress),
        };
        let relay_url = inner.outside_url().cloned().filter(|_| via == Via::Relay);
        inner.offer = Some(Offer {
            proof: pc::pair_proof(&secret),
            wrap: pc::pair_wrap(&secret),
            expires: Instant::now() + OFFER_TTL,
            expires_at,
            failures: 0,
            via,
            relay_url,
        });
        tracing::info!(via = via.as_str(), "phone pairing offer created");
        Ok(PairingOffer {
            qr_svg: qr_svg(&url),
            url,
            address,
            expires_at,
            via: via.as_str(),
        })
    }

    /// Set (or clear) the relay address; reconnects.
    pub fn set_relay(self: &Arc<Self>, url: Option<String>) -> Result<(), RemoteError> {
        let url = match url
            .map(|u| u.trim().trim_end_matches('/').to_owned())
            .filter(|u| !u.is_empty())
        {
            None => None,
            Some(u) => Some(relay_origin(&u).ok_or(RemoteError::BadRelay)?),
        };
        let enabled = {
            let mut inner = self.lock();
            let changed = inner.saved.relay_url != url;
            // Setting a relay chooses it over direct access.
            let direct = inner.saved.direct && url.is_none();
            let switched = inner.saved.direct != direct;
            self.update_saved(&mut inner, |s| {
                s.relay_url = url;
                s.direct = direct;
            })?;
            if direct {
                return Ok(());
            }
            let same = !changed && !switched;
            let offer = inner.offer.take().filter(|o| o.via == Via::Lan || same);
            inner.close_outside();
            inner.offer = offer;
            if switched {
                inner.direct.stop();
            }
            inner.saved.enabled
        };
        if enabled {
            self.restart_relay();
        }
        Ok(())
    }

    /// Allow (or stop) phone access on the local network over plain HTTP. Turning it
    /// off closes the LAN listener at once; LAN-paired phones stay paired but cannot
    /// connect until it is on again.
    pub async fn set_lan_http(self: &Arc<Self>, on: bool) -> Result<(), RemoteError> {
        let (enabled, revision) = {
            let mut inner = self.lock();
            self.update_saved(&mut inner, |s| s.lan_http = Some(on))?;
            inner.lan_revision += 1;
            if !on {
                inner.close_lan();
                self.previews.close_lan();
            }
            (inner.saved.enabled, inner.lan_revision)
        };
        if on && enabled {
            self.enable_at(revision).await?;
            previews::refresh(self).await;
        }
        Ok(())
    }

    /// Stop serving without changing the user's preference for the next launch.
    pub fn shutdown(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.dispatch.take();
        inner.stop_transports();
        self.previews.close_all();
    }

    pub fn disable(&self) -> Result<(), RemoteError> {
        let mut inner = self.lock();
        // Closed first: a file that cannot be written must not keep an address open. The
        // next change that can be saved then saves this too.
        inner.stop_transports();
        self.previews.close_all();
        inner.saved.enabled = false;
        // A public address opens again only when the user asks for that itself.
        inner.saved.direct = false;
        self.update_saved(&mut inner, |_| {})
    }

    /// Phone access is on, so previews may be served.
    pub(crate) fn previews_on(&self) -> bool {
        let inner = self.lock();
        !inner.closed && inner.saved.enabled
    }

    pub(crate) fn preview_basis(&self) -> previews::Basis {
        let inner = self.lock();
        previews::Basis {
            enabled: !inner.closed && inner.saved.enabled,
            phones: inner.saved.devices.len(),
            lan: inner
                .lan
                .as_ref()
                .filter(|_| inner.active(Via::Lan))
                .map(|lan| lan.addr.ip()),
            kept: kept_addresses(&inner.saved.devices, cfg!(target_os = "linux")),
        }
    }

    /// Whether a browser of this phone may still be served over `kind`.
    pub(crate) fn preview_device(&self, device: &str, kind: previews::Kind) -> bool {
        let inner = self.lock();
        !inner.closed
            && inner.saved.enabled
            && (kind != previews::Kind::Lan || inner.saved.lan_http())
            && inner.saved.devices.iter().any(|d| d.id == device)
    }

    /// The ports SeeAgents listens on itself: the API, and the phone listener.
    pub(crate) fn own_ports(&self) -> Vec<u16> {
        let inner = self.lock();
        let api = inner.dispatch.as_ref().map(|(_, addr)| addr.port());
        let phone = inner.lan.as_ref().map(|lan| lan.addr.port());
        [Some(LAN_PORT), api, phone].into_iter().flatten().collect()
    }

    /// Success is reported only after the key is removed from disk.
    pub fn revoke(&self, id: &str) -> Result<bool, RemoteError> {
        let mut inner = self.lock();
        if self.storage_failed {
            return Err(RemoteError::Storage);
        }
        if !inner.saved.devices.iter().any(|d| d.id == id) {
            return Ok(false);
        }
        self.update_saved(&mut inner, |s| s.devices.retain(|d| d.id != id))?;
        inner.seen.remove(id);
        inner.ordinary_pushes.remove(id);
        inner.next_push.remove(id);
        self.previews.drop_device(id);
        crate::phone_live::stop(id);
        self.notify(PhoneEvent {
            kind: "board",
            data: Value::Null,
            push: false,
            device: None,
        });
        Ok(true)
    }

    /// Check the pairing proof (single use) and create a device key for the phone.
    /// Returns `(device_id, box)` where `box` holds the key, sealed with the QR's secret.
    fn redeem(
        &self,
        proof: &str,
        name: &str,
        via: Via,
        relay_url: Option<&str>,
    ) -> Result<(String, Envelope), RemoteError> {
        let result = {
            let mut inner = self.lock();
            if !inner.active(via) {
                return Err(RemoteError::BadCode);
            }
            let Some(offer) = inner.offer.as_mut() else {
                return Err(RemoteError::BadCode);
            };
            if offer.via != via || offer.relay_url.as_deref() != relay_url {
                return Err(RemoteError::BadCode);
            }
            if offer.expires <= Instant::now() {
                inner.offer = None;
                return Err(RemoteError::Expired);
            }
            if !pc::same(offer.proof.as_bytes(), proof.trim().as_bytes()) {
                // Counted for the log only: a 256-bit secret cannot be guessed, and
                // throwing the QR away would let anyone who knows the desktop id
                // (through the relay) block pairing.
                offer.failures = offer.failures.saturating_add(1);
                if offer.failures == MAX_FAILURES {
                    tracing::warn!("repeated wrong pairing proofs");
                }
                return Err(RemoteError::BadCode);
            }
            let wrap = offer.wrap;
            if inner.saved.devices.len() >= MAX_DEVICES {
                return Err(RemoteError::TooManyDevices);
            }
            let key: Key = pc::random_bytes();
            let id = hex_id("p_");
            // A LAN offer ends with its listener, so this is the address in the QR.
            let lan = inner
                .lan
                .as_ref()
                .filter(|_| via == Via::Lan)
                .map(|lan| lan.addr);
            self.update_saved(&mut inner, |s| {
                s.devices.push(SavedDevice {
                    id: id.clone(),
                    name: clean_name(name),
                    key: pc::b64(&key),
                    paired_at: Utc::now(),
                    last_seen: None,
                    via: via.as_str().to_owned(),
                    lan_ip: lan.map(|addr| addr.ip().to_string()),
                    lan_port: lan.map(|addr| addr.port()),
                })
            })?;
            inner.offer = None;
            // The computer's name labels it on a phone paired with several.
            let boxed = pc::seal_json(
                &wrap,
                &json!({ "device_key": pc::b64(&key), "desktop_name": desktop_name() }),
            );
            (id, boxed)
        };
        tracing::info!(device = %&result.0[..10], "phone paired");
        Ok(result)
    }

    #[cfg(test)]
    fn device_key(&self, device: &str) -> Option<Key> {
        let inner = self.lock();
        let d = inner.saved.devices.iter().find(|d| d.id == device)?;
        pc::key_from_b64(&d.key)
    }

    /// The key of a device paired on `via` (and only on that path).
    fn device_key_on(&self, device: &str, via: Via) -> Option<Key> {
        let inner = self.lock();
        if !inner.active(via) {
            return None;
        }
        let d = inner
            .saved
            .devices
            .iter()
            .find(|d| d.id == device && d.via == via.as_str())?;
        pc::key_from_b64(&d.key)
    }

    /// The `devices` list for the relay: each relay-paired phone with the hash of the
    /// token it proves itself with.
    fn relay_devices(&self) -> Vec<Value> {
        self.devices_on(Via::Relay)
            .into_iter()
            .map(|(id, key)| json!({ "id": id, "auth": pc::relay_auth(&key) }))
            .collect()
    }

    fn devices_on(&self, via: Via) -> Vec<(String, Key)> {
        let inner = self.lock();
        if !inner.active(via) {
            return Vec::new();
        }
        inner
            .saved
            .devices
            .iter()
            .filter(|d| d.via == via.as_str())
            .filter_map(|d| Some((d.id.clone(), pc::key_from_b64(&d.key)?)))
            .collect()
    }

    /// Note an accepted request, and on the LAN the address it came in on (`lan`).
    /// Saved once a minute, or when that address changed.
    fn touch(&self, device: &str, lan: Option<SocketAddr>) {
        let lan = lan.map(|addr| (addr.ip().to_string(), addr.port()));
        let mut inner = self.lock();
        if let Some(d) = inner.saved.devices.iter_mut().find(|d| d.id == device) {
            let stale = d
                .last_seen
                .is_none_or(|t| (Utc::now() - t).num_seconds() > 60);
            let moved = lan.as_ref().is_some_and(|(ip, port)| {
                d.lan_ip.as_ref() != Some(ip) || d.lan_port != Some(*port)
            });
            if stale || moved {
                d.last_seen = Some(Utc::now());
                if let Some((ip, port)) = lan {
                    (d.lan_ip, d.lan_port) = (Some(ip), Some(port));
                }
                if let Some(file) = &self.file {
                    let _ = Self::write_file(file, &inner.saved);
                }
            }
        }
    }

    /// Reserve a fresh id before dispatch. Save accepted writes until their signed
    /// timestamp expires so restarting the server does not reset the replay window.
    fn claim_rid(&self, device: &str, rid: &str, write_ts: Option<i64>) -> Result<(), StatusCode> {
        {
            // Keep the device check and bucket creation ordered with revocation.
            let mut inner = self.lock();
            if inner.closed || !inner.saved.devices.iter().any(|d| d.id == device) {
                return Err(StatusCode::UNAUTHORIZED);
            }
            if write_ts.is_some()
                && inner
                    .saved
                    .writes
                    .get(&format!("{device}:{rid}"))
                    .is_some_and(|expires| *expires >= Utc::now().timestamp_millis())
            {
                return Err(StatusCode::UNAUTHORIZED);
            }
            inner
                .seen
                .entry(device.to_owned())
                .or_default()
                .reserve(rid, Instant::now())?;
        }
        if let (Some(ts), Some(file)) = (write_ts, &self.file) {
            // A committed row is the dispatch barrier. No RPC/state mutex is held
            // during disk I/O. The expiry index bounds cleanup to expired rows.
            let store = || -> rusqlite::Result<bool> {
                let mut db =
                    rusqlite::Connection::open(file.with_file_name("remote-replay.sqlite3"))?;
                // Several photos, or two phones, write at the same moment.
                db.busy_timeout(Duration::from_secs(5))?;
                db.execute_batch(
                    "CREATE TABLE IF NOT EXISTS writes (
                    device TEXT NOT NULL, rid TEXT NOT NULL, expires INTEGER NOT NULL,
                    PRIMARY KEY (device, rid));
                    CREATE INDEX IF NOT EXISTS writes_expiry ON writes(expires);",
                )?;
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                tx.execute(
                    "DELETE FROM writes WHERE expires < ?1",
                    [Utc::now().timestamp_millis()],
                )?;
                let added = tx.execute(
                    "INSERT OR IGNORE INTO writes VALUES (?1, ?2, ?3)",
                    rusqlite::params![device, rid, ts.saturating_add(CLOCK_SKEW_MS)],
                )?;
                tx.commit()?;
                Ok(added == 1)
            };
            if !store().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)? {
                return Err(StatusCode::UNAUTHORIZED);
            }
        }
        Ok(())
    }

    /// Check a LAN event-stream proof: `{ts, rid, purpose: "events"}` sealed with the
    /// device key (so a device id seen on the network is not enough). Single use.
    fn check_stream_proof(&self, device: &str, env: &Envelope) -> Option<Key> {
        #[derive(Deserialize)]
        struct Proof {
            ts: i64,
            rid: String,
            purpose: String,
        }
        let key = self.device_key_on(device, Via::Lan)?;
        let proof: Proof = pc::open_json(&key, env)?;
        let now = Utc::now().timestamp_millis();
        if proof.purpose != "events"
            || now.abs_diff(proof.ts) > CLOCK_SKEW_MS as u64
            || proof.rid.is_empty()
            || proof.rid.len() > 64
            || self
                .claim_rid(device, &format!("ev:{}", proof.rid), None)
                .is_err()
        {
            return None;
        }
        Some(key)
    }

    /// Take a slot for a LAN event stream, or `None` when a limit is reached. The
    /// receiver fires when a newer stream of the same phone takes the slot over.
    fn open_stream_slot(
        &self,
        device: &str,
        peer: IpAddr,
    ) -> Option<(StreamSlot, oneshot::Receiver<()>)> {
        let keys = [
            format!("dev:{device}"),
            format!("ip:{peer}"),
            "all".to_owned(),
        ];
        let limits = [
            MAX_LAN_STREAMS_PER_DEVICE,
            MAX_LAN_STREAMS_PER_PEER,
            MAX_LAN_STREAMS,
        ];
        let mut streams = self.lan_streams.lock().unwrap_or_else(|e| e.into_inner());
        let full = |s: &LanStreams| {
            keys.iter()
                .zip(limits)
                .any(|(k, max)| s.counts.get(k).copied().unwrap_or(0) >= max)
        };
        if full(&streams) {
            // A phone that went to sleep or changed networks leaves half-open
            // streams behind that only a TCP timeout would end. Its fresh proof
            // replaces its own oldest stream instead of being refused.
            let oldest = streams
                .by_device
                .get_mut(device)
                .and_then(VecDeque::pop_front);
            if let Some((_, end, old_keys)) = oldest {
                let _ = end.send(());
                streams.release(&old_keys);
                if streams
                    .by_device
                    .get(device)
                    .is_some_and(VecDeque::is_empty)
                {
                    streams.by_device.remove(device);
                }
            }
            if full(&streams) {
                return None;
            }
        }
        for k in &keys {
            *streams.counts.entry(k.clone()).or_insert(0) += 1;
        }
        let id = streams.next_id;
        streams.next_id += 1;
        let (end, ended) = oneshot::channel();
        streams
            .by_device
            .entry(device.to_owned())
            .or_default()
            .push_back((id, end, keys));
        Some((
            StreamSlot {
                streams: Arc::clone(&self.lan_streams),
                device: device.to_owned(),
                id,
            },
            ended,
        ))
    }

    /// Decrypt, check and run one phone request; returns the sealed response.
    pub async fn handle_rpc(
        self: &Arc<Self>,
        device: &str,
        env: &Envelope,
        via: Via,
    ) -> Result<Envelope, StatusCode> {
        self.handle_rpc_at(device, env, via, None).await
    }

    /// [`handle_rpc`](Self::handle_rpc) for a request that came in on the LAN address
    /// `lan`.
    async fn handle_rpc_at(
        self: &Arc<Self>,
        device: &str,
        env: &Envelope,
        via: Via,
        lan: Option<SocketAddr>,
    ) -> Result<Envelope, StatusCode> {
        let remote = Arc::clone(self);
        let device_id = device.to_owned();
        let env = env.clone();
        // Replay checks are committed before dispatch, but filesystem sync must
        // not occupy a Tokio worker. Reuse the same atomic replay reservation.
        let (key, req, allowed) = tokio::task::spawn_blocking(move || {
            let key = remote
                .device_key_on(&device_id, via)
                .ok_or(StatusCode::UNAUTHORIZED)?;
            let req: RpcRequest = pc::open_json(&key, &env).ok_or(StatusCode::UNAUTHORIZED)?;
            let now = Utc::now().timestamp_millis();
            if req.rid.is_empty() || req.rid.len() > 64 {
                return Err(StatusCode::UNAUTHORIZED);
            }
            if now.abs_diff(req.ts) > CLOCK_SKEW_MS as u64 {
                // The phone proved its key, so this is not "unpaired": answer sealed
                // (never dispatched) so the phone can tell a wrong clock apart.
                return Ok((key, req, None));
            }
            let allowed = phone_may_call(&req.method, &req.path);
            remote.claim_rid(
                &device_id,
                &req.rid,
                (allowed && req.method != "GET").then_some(req.ts),
            )?;
            remote.touch(&device_id, lan);
            Ok((key, req, Some(allowed)))
        })
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)??;
        let Some(allowed) = allowed else {
            return Ok(pc::seal_json(
                &key,
                &json!({
                    "rid": req.rid,
                    "status": 400,
                    "body": { "error": "clock_skew", "now": Utc::now().timestamp_millis() },
                }),
            ));
        };
        let (status, body) = if allowed {
            self.dispatch_phone(device, &req.method, &req.path, req.body, &req.rid)
                .await
        } else {
            tracing::warn!(method = %req.method, "phone request outside the allow-list refused");
            (403, json!({ "error": "not_allowed" }))
        };
        Ok(pc::seal_json(
            &key,
            &json!({ "rid": req.rid, "status": status, "body": body }),
        ))
    }

    /// In local session mode a phone reaches only the sessions shared with `/phone`:
    /// anything about another session is refused, and lists are cut to the shared ones.
    async fn dispatch_phone(
        &self,
        device: &str,
        method: &str,
        path: &str,
        mut body: Value,
        rid: &str,
    ) -> (u16, Value) {
        let Some(scope) = self.scope() else {
            return self
                .dispatch_phone_all(device, method, path, body, rid)
                .await;
        };
        if let Some(refused) = scope_refusal(&scope, method, path, &body) {
            return refused;
        }
        if split_query(path).0 == "/api/sessions/send" {
            if body["fork"] == true
                || !body["resume_at"].is_null()
                || (!body["resume_id"].is_null() && body["resume_id"] != body["session_id"])
            {
                return (403, json!({"error": "local_session_creation"}));
            }
            // verified_resume must also reject a recording that resolves to another ID.
            body["resume_id"] = body["session_id"].clone();
        }
        let (status, mut value) = self
            .dispatch_phone_all(device, method, path, body, rid)
            .await;
        if status == 200 {
            scope_response(&scope, split_query(path).0, &mut value);
        }
        (status, value)
    }

    /// Routes answered here rather than by the API router: the live feed watch, previews
    /// and lock-screen answers. Everything else goes to [`Self::dispatch`].
    async fn dispatch_phone_all(
        &self,
        device: &str,
        method: &str,
        path: &str,
        body: Value,
        rid: &str,
    ) -> (u16, Value) {
        let (route, query) = split_query(path);
        let parts: Vec<&str> = route.split('/').collect();
        if method == "GET" && route == "/api/phone/board" {
            let ((status, board), (approval_status, approvals)) = tokio::join!(
                self.dispatch("GET", "/api/board", Value::Null),
                self.dispatch("GET", "/api/approvals", Value::Null)
            );
            return (
                200,
                json!({
                    "board": board,
                    "board_status": status,
                    "approvals": if approval_status == 200 { approvals } else { Value::Null }
                }),
            );
        }
        if method == "GET" && route == "/api/phone/previews" {
            return (200, json!({ "previews": self.previews.views() }));
        }
        if method == "POST" && route == "/api/phone/previews/ticket" {
            let Some(port) = body["port"].as_u64().and_then(|p| u16::try_from(p).ok()) else {
                return (400, json!({ "error": "bad_request" }));
            };
            return match self.previews.ticket(device, port) {
                Ok((ticket, preview)) => {
                    let mut out = json!(preview);
                    out["ticket"] = json!(ticket);
                    (200, out)
                }
                Err(e) => (e.status().as_u16(), json!({ "error": e.code() })),
            };
        }
        if method == "GET"
            && let ["", "api", "sessions", provider, id, "live"] = parts.as_slice()
        {
            if query == Some("stop=1") {
                crate::phone_live::stop(device);
                return (200, json!({ "ok": true }));
            }
            if query.is_some() {
                return (400, json!({ "error": "bad_request" }));
            }
            let Some(kind) = crate::phone_live::provider_of(provider) else {
                return (404, json!({ "error": "not_found" }));
            };
            if self.board_cwd(provider, id).is_none() {
                return (404, json!({ "error": "session_not_on_board" }));
            }
            let frame = crate::phone_live::watch(
                self.events.clone(),
                device,
                kind,
                provider,
                id,
                rid.to_owned(),
            );
            return (
                200,
                json!({ "ok": true, "ttl": crate::phone_live::TTL.as_secs(), "frame": frame }),
            );
        }
        if method == "POST" && route == "/api/phone/approve" {
            let pick = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or("");
            let (id, decision, ticket) = (pick("id"), pick("decision"), pick("ticket"));
            if !matches!(decision, "allow" | "deny")
                || id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || id == "request"
            {
                return (400, json!({ "error": "bad_request" }));
            }
            if !crate::phone_act::redeem(device, ticket, id) {
                return (403, json!({ "error": "ticket_expired" }));
            }
            let id: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
            return self
                .dispatch(
                    "POST",
                    &format!("/api/approvals/{id}"),
                    json!({ "decision": decision }),
                )
                .await;
        }
        self.dispatch(method, path, body).await
    }

    /// Run an allow-listed request against the local API router, in process.
    async fn dispatch(&self, method: &str, path: &str, mut body: Value) -> (u16, Value) {
        use tower::ServiceExt;
        let Some((router, addr)) = self.lock().dispatch.clone() else {
            return (503, json!({ "error": "not_ready" }));
        };
        // The same parse as the allow-list: every check below looks at the route itself.
        let (route, query) = split_query(path);
        if method != "GET" && query.is_some() {
            return (403, json!({ "error": "not_allowed" }));
        }
        if method == "POST" && picks_dangerous(route, &body) {
            return (403, json!({ "error": "permission_computer_only" }));
        }
        // A goal goes on by itself, in whatever mode the thread already runs.
        if method == "POST"
            && route.starts_with("/api/sessions/codex/")
            && route.ends_with("/goal")
            && !matches!(body["action"].as_str(), Some("get" | "pause" | "clear"))
        {
            return (403, json!({ "error": "goal_computer_only" }));
        }
        let mut path = path.to_owned();
        if method == "POST"
            && let [
                "",
                "api",
                "sessions",
                provider,
                id,
                "permission-mode" | "compact" | "goal",
            ] = route.split('/').collect::<Vec<_>>().as_slice()
            && self.board_cwd(provider, id).is_none()
        {
            return (404, json!({ "error": "session_not_on_board" }));
        }
        if route == "/api/sessions/stop" {
            // Stop only a session the board shows, like a send.
            let pick = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or("");
            if self
                .board_cwd(pick("provider"), pick("session_id"))
                .is_none()
            {
                return (404, json!({ "error": "session_not_on_board" }));
            }
        }
        if route == "/api/sessions/send" {
            // Only to a session on the board, resuming that same session, in the folder
            // the board knows; and never a `!` message (Claude Code would run it as a
            // shell command when it is pasted into the terminal).
            let Some(obj) = body.as_object_mut() else {
                return (400, json!({ "error": "bad_request" }));
            };
            let provider = obj
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let id = obj
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let resume = obj
                .get("resume_id")
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_owned();
            let prompt = obj
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_start()
                .to_owned();
            if resume != id || prompt.starts_with('!') {
                return (403, json!({ "error": "not_allowed" }));
            }
            let Some(cwd) = self.board_cwd(&provider, &id) else {
                return (404, json!({ "error": "session_not_on_board" }));
            };
            // A moved or deleted folder is refused by the send itself (it never runs
            // in another folder), which also recreates a cleaned-up Claude scratch
            // folder the session recorded.
            obj.insert("cwd".into(), cwd.map(Value::String).unwrap_or(Value::Null));
            // What nobody picked for this session must not come from the CLI's own
            // configuration, which may run without asking.
            obj.insert("from_phone".into(), json!(true));
        }
        if route == "/api/sessions/new" {
            // A new session only in a folder one of the board's sessions already uses,
            // never a `!` message, and no worktree from a phone.
            let Some(obj) = body.as_object_mut() else {
                return (400, json!({ "error": "bad_request" }));
            };
            let cwd = obj
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let prompt = obj
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_start()
                .to_owned();
            if prompt.is_empty()
                || prompt.starts_with('!')
                || obj.get("worktree").is_some_and(|w| !w.is_null())
            {
                return (403, json!({ "error": "not_allowed" }));
            }
            if cwd.is_empty() || !self.board_has_folder(&cwd) {
                return (403, json!({ "error": "folder_not_on_board" }));
            }
            // What the phone did not pick is set here: the CLI's own default may be a
            // mode that runs without asking.
            use crate::sessions::perm;
            if let Some(provider) = obj
                .get("provider")
                .and_then(|p| serde_json::from_value(p.clone()).ok())
            {
                let picked: perm::Picks = match obj.get("permission") {
                    None | Some(Value::Null) => perm::Picks::new(),
                    Some(picks) => match serde_json::from_value(picks.clone()) {
                        Ok(picks) => picks,
                        Err(_) => return (400, json!({ "error": "bad_request" })),
                    },
                };
                obj.insert(
                    "permission".into(),
                    json!(perm::phone_picks(provider, &picked)),
                );
            }
            // The board may still list a project that was moved or deleted since.
            let folder = tokio::task::spawn_blocking(move || std::path::Path::new(&cwd).is_dir());
            match tokio::time::timeout(Duration::from_secs(2), folder).await {
                Ok(Ok(true)) => {}
                Ok(Ok(false)) => return (409, json!({ "error": "folder_missing" })),
                _ => return (503, json!({ "error": "folder_unavailable" })),
            }
        }
        if route == "/api/worktrees" {
            // Only the repository of a folder one of the board's sessions uses.
            let query: HashMap<String, String> =
                url::form_urlencoded::parse(query.unwrap_or("").as_bytes())
                    .into_owned()
                    .collect();
            let cwd = query.get("cwd").cloned().unwrap_or_default();
            if cwd.is_empty() || !self.board_has_folder(&cwd) {
                return (403, json!({ "error": "folder_not_on_board" }));
            }
            let mut q = url::form_urlencoded::Serializer::new(String::new());
            q.append_pair("cwd", &cwd);
            if let Some(base) = query.get("base") {
                q.append_pair("base", base);
            }
            path = format!("/api/worktrees?{}", q.finish());
        }
        if route == "/api/commands" {
            // A phone may only ask about a folder one of the board's sessions uses.
            let query: HashMap<String, String> = url::form_urlencoded::parse(
                path.split_once('?')
                    .map(|(_, q)| q)
                    .unwrap_or("")
                    .as_bytes(),
            )
            .into_owned()
            .collect();
            let provider = query.get("provider").cloned().unwrap_or_default();
            let cwd = query.get("cwd").cloned().unwrap_or_default();
            let known = !cwd.is_empty() && self.board_has_folder(&cwd);
            let session_id = query
                .get("session_id")
                .filter(|id| crate::sessions::is_session_id(id));
            let session_folder = session_id.and_then(|id| self.board_cwd(&provider, id));
            let mut q = url::form_urlencoded::Serializer::new(String::new());
            q.append_pair("provider", &provider);
            if let Some(folder) = session_folder {
                if let Some(id) = session_id {
                    q.append_pair("session_id", id);
                }
                if let Some(folder) = folder {
                    q.append_pair("cwd", &folder);
                }
            } else if known {
                q.append_pair("cwd", &cwd);
            }
            path = format!("/api/commands?{}", q.finish());
        }
        let path = path.as_str();
        let has_body = method != "GET" && !body.is_null();
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, addr.to_string())
            .header(crate::security::CLIENT_HEADER, "1")
            .header(header::CONTENT_TYPE, "application/json")
            // Already authenticated with the device key; the API token is for other callers.
            .extension(crate::security::InProcess)
            .body(if has_body {
                Body::from(serde_json::to_vec(&body).unwrap_or_default())
            } else {
                Body::empty()
            });
        let Ok(request) = request else {
            return (400, json!({ "error": "bad_request" }));
        };
        let Ok(response) = router.oneshot(request).await;
        let status = response.status().as_u16();
        let bytes = match axum::body::to_bytes(response.into_body(), MAX_RESPONSE_BODY).await {
            Ok(bytes) => bytes,
            // Don't send a successful empty body when a response couldn't be read.
            Err(_) => return (502, json!({"error": "response_too_large"})),
        };
        let value = serde_json::from_slice::<Value>(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        if route == "/api/board" && status == 200 {
            let mut value = value;
            crate::desktop::mark_unlisted(&mut value, self.scope().as_deref());
            return (status, value);
        }
        if route == "/api/settings" && status == 200 {
            // Unknown desktop settings can contain credentials. The phone fills its
            // defaults for fields that do not apply to its UI.
            let mut prefs = serde_json::Map::new();
            for field in [
                "language",
                "theme",
                "clock",
                "defaultView",
                "sendKey",
                "providers",
                "layout",
                "notifications",
                "refresh",
                "privacy",
                "phoneNotify",
                "phoneApprovals",
            ] {
                if let Some(v) = value.get(field) {
                    prefs.insert(field.to_owned(), v.clone());
                }
            }
            if let Some(layout) = prefs.get_mut("layout")
                && let Some(panes) = layout.get_mut("panes").and_then(Value::as_array_mut)
            {
                let before = panes.len();
                panes.retain(|p| p.get("provider").and_then(Value::as_str) != Some("terminal"));
                if panes.len() != before {
                    layout["focus"] = json!(0);
                    layout["sizes"] = json!([]);
                    layout["rows"] = json!([]);
                    layout["heights"] = json!([]);
                }
            }
            return (status, Value::Object(prefs));
        }
        if route == "/api/worktrees" && status == 200 {
            let mut value = value;
            value["setup"] =
                json!({"sources": [], "copy": [], "run": [], "trusted": false, "error": null});
            fn mask_field(row: &mut Value, field: &str) {
                if let Some(raw) = row.get(field).and_then(Value::as_str) {
                    row[field] = json!(crate::board::redact::redact(raw));
                }
            }
            mask_field(&mut value, "root");
            if let Some(trees) = value.get_mut("worktrees").and_then(Value::as_array_mut) {
                for tree in trees {
                    mask_field(tree, "path");
                    mask_field(tree, "subject");
                }
            }
            return (status, value);
        }
        (status, value)
    }

    /// Tell paired phones something changed.
    pub fn notify(&self, event: PhoneEvent) {
        // Live frames can evict a notice from the broadcast ring while offline.
        if event.push
            && let Some(list) = event.data["push"].as_array()
        {
            let mut inner = self.lock();
            let devices: HashSet<_> = inner
                .saved
                .devices
                .iter()
                .filter(|d| d.via == Via::Relay.as_str() && event.for_device(&d.id))
                .map(|d| d.id.clone())
                .collect();
            // A list has its newest first, as the queue does: the phone shows the first.
            for notice in list.iter().rev().filter(|n| n["kind"] != "approval") {
                for device in &devices {
                    let recent = inner.ordinary_pushes.entry(device.clone()).or_default();
                    recent.push_front(notice.clone());
                    recent.truncate(MAX_ORDINARY_PUSHES);
                }
            }
            for notice in list.iter().filter(|n| n["kind"] == "approval") {
                if inner
                    .approval_pushes
                    .iter()
                    .any(|p| p.notice["approval"] == notice["approval"])
                {
                    continue;
                }
                if inner.approval_pushes.len() >= MAX_APPROVAL_PUSHES {
                    inner.approval_pushes.pop_front();
                }
                inner.approval_pushes.push_back(ApprovalPush {
                    notice: notice.clone(),
                    devices: devices.clone(),
                });
            }
        }
        let _ = self.events.send(event);
    }

    fn ready_phones(&self) -> Vec<String> {
        let mut inner = self.lock();
        let now = tokio::time::Instant::now();
        inner.next_push.retain(|_, at| *at > now);
        inner.approval_pushes.retain(|p| {
            p.notice["approval"]
                .as_str()
                .is_some_and(crate::approvals::is_pending)
        });
        inner
            .saved
            .devices
            .iter()
            .filter(|d| !inner.next_push.contains_key(&d.id))
            .filter(|d| {
                inner.ordinary_pushes.contains_key(&d.id)
                    || inner
                        .approval_pushes
                        .iter()
                        .any(|p| p.devices.contains(&d.id))
            })
            .map(|d| d.id.clone())
            .collect()
    }

    // Take the snapshot after the activity check and any writes to other phones.
    fn pending_pushes(&self, device: &str) -> Vec<Value> {
        let inner = self.lock();
        inner
            .approval_pushes
            .iter()
            .filter(|p| p.devices.contains(device))
            .map(|p| &p.notice)
            .chain(inner.ordinary_pushes.get(device).into_iter().flatten())
            .cloned()
            .collect()
    }

    fn push_sent(&self, device: &str, approvals: &[String], batch: &[Value]) {
        let mut inner = self.lock();
        if approvals.is_empty() {
            // New notices may have arrived while writing this ordinary batch.
            if let Some(recent) = inner.ordinary_pushes.get_mut(device) {
                recent.retain(|n| !batch.contains(n));
                if recent.is_empty() {
                    inner.ordinary_pushes.remove(device);
                }
            }
        } else {
            for p in &mut inner.approval_pushes {
                if approvals.iter().any(|id| p.notice["approval"] == *id) {
                    p.devices.remove(device);
                }
            }
        }
        if inner.saved.devices.iter().any(|d| d.id == device) {
            inner.next_push.insert(
                device.to_owned(),
                tokio::time::Instant::now() + PUSH_SPACING,
            );
        }
    }

    /// Watch the board and approvals; tell phones when something changes, and wake
    /// them (push) when a session needs the user, failed or finished.
    fn ensure_watcher(self: &Arc<Self>) {
        let mut inner = self.lock();
        if inner.closed || !inner.saved.enabled {
            return;
        }
        if inner.watcher.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let weak = Arc::downgrade(self);
        let mut updates = crate::notices::subscribe();
        inner.watcher = Some(tokio::spawn(async move {
            let mut lan_check = tokio::time::interval(LAN_CHECK);
            lan_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                let update = tokio::select! {
                    update = updates.recv() => match update {
                        Ok(u) => u,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => return,
                    },
                    _ = lan_check.tick() => {
                        let Some(me) = weak.upgrade() else { return };
                        let ip = tokio::task::spawn_blocking(lan_address).await.ok().flatten();
                        me.refresh_lan(ip).await;
                        previews::refresh(&me).await;
                        if me.awaits_lan() || me.previews.awaits_address() {
                            // Wi-Fi is often back within seconds (waking up, say).
                            lan_check.reset_after(LAN_RETRY);
                        }
                        continue;
                    }
                };
                let Some(me) = weak.upgrade() else { return };
                if update.changed {
                    me.notify(PhoneEvent {
                        kind: "board",
                        data: Value::Null,
                        push: false,
                        device: None,
                    });
                }
                let mut fresh = update.fresh;
                if let Some(scope) = me.scope() {
                    // Local session mode: only notices about sessions shared with `/phone`.
                    fresh.retain(|n| n.key.as_deref().is_some_and(|k| scope.contains(k)));
                }
                if !fresh.is_empty() {
                    // Push only what the user asked for, not while they are at the computer
                    // (unless asked), and not the same session twice within seconds.
                    // Quiet hours and muted projects hold pushes too (the phone still
                    // lists every notice).
                    let current = crate::settings::current();
                    let prefs = current.phone_notify.clone();
                    let away = prefs.when_active || crate::notices::user_away().await;
                    let wanted: Vec<&crate::notices::Notice> =
                        if away && !crate::notices::quiet_now(&current) {
                            crate::notices::phone_candidates(&fresh, &prefs)
                                .into_iter()
                                .filter(|n| {
                                    crate::notices::reserve_push(&format!(
                                        "{:?}:{}",
                                        n.kind,
                                        n.approval.as_deref().or(n.key.as_deref()).unwrap_or("")
                                    ))
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                    let push = !wanted.is_empty();
                    me.notify(PhoneEvent {
                        kind: "notice",
                        data: json!({ "notices": fresh, "push": wanted }),
                        push,
                        device: None,
                    });
                }
            }
        }));
    }

    fn restart_relay(self: &Arc<Self>) {
        let mut inner = self.lock();
        if inner.closed || !inner.saved.enabled {
            return;
        }
        if let Some(task) = inner.relay.take() {
            task.abort();
        }
        let Some(url) = inner.outside_url().cloned() else {
            return;
        };
        let dial = match &inner.direct.address {
            Some((_, local)) if inner.saved.direct => format!("http://{local}"),
            _ => url.clone(),
        };
        let id = inner.saved.desktop_id.clone();
        let secret = inner.saved.desktop_secret.clone();
        inner.relay = Some(tokio::spawn(relay_loop(
            Arc::downgrade(self),
            url,
            dial,
            id,
            secret,
        )));
    }

    /// Listen on the address [`pick_lan`] names; `route` is the default route's. Once the
    /// address in use is gone (new network, DHCP), its listener closes in any case.
    async fn refresh_lan(self: &Arc<Self>, route: Option<IpAddr>) {
        let (revision, before, ip) = {
            let mut inner = self.lock();
            if inner.closed || !inner.saved.enabled || !inner.saved.lan_http() {
                return;
            }
            let current = inner.lan.as_ref().map(|lan| lan.addr.ip());
            let ip = pick_lan(&inner.saved.devices, current, route, has_address);
            if ip == current {
                return;
            }
            if current.is_some_and(|ip| !has_address(ip)) {
                inner.close_lan();
            }
            let before = inner.lan.as_ref().map(|lan| lan.addr);
            (inner.lan_revision, before, ip)
        };
        let Some(ip) = ip else { return };
        // An address still in use stays open until the new listener is there.
        let Ok(lan) = self.listen(ip).await else {
            return;
        };
        {
            let mut inner = self.lock();
            let current = inner.lan.as_ref().map(|lan| lan.addr);
            if inner.closed
                || revision != inner.lan_revision
                || !inner.saved.enabled
                || !inner.saved.lan_http()
                || current != before
                // A phone may have paired on the old address meanwhile.
                || pick_lan(
                    &inner.saved.devices,
                    current.map(|addr| addr.ip()),
                    route,
                    has_address,
                ) != Some(ip)
            {
                return;
            }
            inner.close_lan();
            inner.lan = Some(lan);
        }
        tracing::info!("phone listener moved to another LAN address");
    }

    /// Phone access on the local network is on, but there is no address to listen on.
    fn awaits_lan(&self) -> bool {
        let inner = self.lock();
        inner.saved.enabled && inner.saved.lan_http() && inner.lan.is_none()
    }

    fn set_relay_connected(&self, up: bool) {
        self.lock().relay_connected = up;
    }

    async fn listen(self: &Arc<Self>, ip: IpAddr) -> Result<Lan, RemoteError> {
        let listener = bind_app(|port| TcpListener::bind((ip, port)))
            .await
            .map_err(|_| RemoteError::Bind)?;
        let addr = listener.local_addr().map_err(|_| RemoteError::Bind)?;
        let web = self.web_dist.get().cloned().flatten();
        let (lifetime, closed) = tokio::sync::watch::channel(());
        let app = lan_router(
            LanState {
                remote: Arc::downgrade(self),
                advertised: addr,
                closed,
            },
            web,
        );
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
        tracing::info!("phone listener started on the local network");
        Ok(Lan {
            addr,
            shutdown: Some(tx),
            _lifetime: lifetime,
            task,
        })
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        if let Ok(inner) = self.inner.get_mut() {
            inner.lan.take();
            inner.direct.stop();
            for task in [inner.relay.take(), inner.watcher.take()]
                .into_iter()
                .flatten()
            {
                task.abort();
            }
        }
    }
}

/// The phone listener: [`LAN_PORT`], or a free port. Never one of the previews: the phone
/// keeps its key for this address, and a page of a dev server could be served there later.
async fn bind_app<F>(mut bind: impl FnMut(u16) -> F) -> std::io::Result<TcpListener>
where
    F: Future<Output = std::io::Result<TcpListener>>,
{
    if let Ok(listener) = bind(LAN_PORT).await {
        return Ok(listener);
    }
    // Held meanwhile, so that the system does not offer the same port again.
    let mut held = Vec::new();
    for _ in previews::PORTS {
        let listener = bind(0).await?;
        if !previews::PORTS.contains(&listener.local_addr()?.port()) {
            return Ok(listener);
        }
        held.push(listener);
    }
    Err(std::io::ErrorKind::AddrInUse.into())
}

/// Where paired phones keep their key: no preview listens there. An earlier version did
/// not note the port. It was [`LAN_PORT`] or one the system gave out, which only
/// where that range is `wide` (Linux) can be a port of the previews.
fn kept_addresses(devices: &[SavedDevice], wide: bool) -> Vec<previews::Kept> {
    devices
        .iter()
        .filter(|d| d.via == Via::Lan.as_str() && (d.lan_port.is_some() || wide))
        .map(|d| previews::Kept {
            ip: d.lan_ip.as_deref().and_then(|ip| ip.parse().ok()),
            port: d.lan_port,
        })
        .collect()
}

fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

impl Remote {
    #[cfg(not(test))]
    fn board_snapshot(&self) -> Option<Arc<crate::server::BoardAccess>> {
        crate::server::cached_board_access()
    }

    #[cfg(test)]
    fn board_snapshot(&self) -> Option<Arc<crate::server::BoardAccess>> {
        Some(Arc::clone(&self.board_fixture))
    }

    fn board_has_folder(&self, cwd: &str) -> bool {
        self.board_snapshot()
            .is_some_and(|board| board.folders.contains(cwd))
    }

    fn board_cwd(&self, provider: &str, id: &str) -> Option<Option<String>> {
        self.board_snapshot()?
            .session(provider, id)
            .filter(|cwd| cwd.is_some() || provider == "antigravity")
    }
}

/// Local desktop folder lookup: prefer the private board cache, then resolve the
/// session transcript when the board is cold or the session is no longer visible.
/// Phone authorization uses the separate, cache-only Remote method.
pub(crate) async fn board_cwd(provider: &str, id: &str) -> Option<String> {
    if let Some(cwd) =
        crate::server::cached_board_access().and_then(|board| board.cwd(provider, id))
    {
        return Some(cwd);
    }
    #[cfg(not(test))]
    {
        let provider = provider.to_owned();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || crate::board::recorded_cwd(&provider, &id))
            .await
            .ok()
            .flatten()
    }
    #[cfg(test)]
    None
}

// ── relay client ──

/// `url` is the relay as phones know it; `dial` is where this computer connects to it.
async fn relay_loop(
    remote: Weak<Remote>,
    url: String,
    dial: String,
    desktop_id: String,
    secret: String,
) {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let ws_url = format!(
        "{}/v1/desktop/{desktop_id}",
        dial.replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1)
    );
    relay_loop_with(remote, url, crate::notices::user_away, || async {
        let mut request = ws_url.as_str().into_client_request().ok()?;
        let auth = HeaderValue::from_str(&format!("Bearer {secret}")).ok()?;
        request.headers_mut().insert(header::AUTHORIZATION, auth);
        tokio::time::timeout(
            Duration::from_secs(15),
            tokio_tungstenite::connect_async(request),
        )
        .await
        .ok()?
        .ok()
        .map(|(ws, _)| ws)
    })
    .await;
}

async fn relay_loop_with<S, F>(
    remote: Weak<Remote>,
    url: String,
    user_away: impl AsyncFn() -> bool,
    connect: impl Fn() -> F,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    F: Future<Output = Option<tokio_tungstenite::WebSocketStream<S>>>,
{
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let mut backoff = 2u64;
    // Keep recent page events across reconnects. Pushes have their own queues.
    let Some(me) = remote.upgrade() else { return };
    let mut events = me.events.subscribe();
    drop(me);
    // Phone RPCs run as their own tasks, so a dropped connection never cancels a
    // send or stop half way. A reply for an older connection is dropped (the relay
    // already failed that request).
    let (reply_tx, mut replies) = tokio::sync::mpsc::unbounded_channel::<(u64, Option<Value>)>();
    let mut inflight = 0usize;
    let mut connection = 0u64;
    loop {
        if remote.strong_count() == 0 {
            return;
        }
        let Some(ws) = connect().await else {
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(60);
            continue;
        };
        backoff = 2;
        connection += 1;
        if let Some(me) = remote.upgrade() {
            me.set_relay_connected(true);
        }
        tracing::info!("connected to the phone relay");
        let (mut tx, mut rx) = ws.split();
        let mut ping = tokio::time::interval(Duration::from_secs(25));
        let mut last_heard = Instant::now();
        // Tell the relay which phones belong to this desktop (it only routes pushes
        // and event streams for those), now and whenever the list changes.
        let mut announced: Option<Vec<Value>> = None;
        let mut check_devices = tokio::time::interval(Duration::from_secs(3));
        // First, before any event held back while disconnected.
        {
            let Some(me) = remote.upgrade() else { return };
            let ids = me.relay_devices();
            drop(me);
            let frame = json!({ "type": "devices", "devices": ids });
            if matches!(
                tokio::time::timeout(
                    Duration::from_secs(10),
                    tx.send(Message::Text(frame.to_string().into()))
                )
                .await,
                Ok(Ok(()))
            ) {
                announced = Some(ids);
            }
        }
        // Do not allow an unresponsive peer or a slow local API request to
        // starve event delivery and heartbeats indefinitely.
        let mut check_pushes = true;
        // Pushes wait while the user is at the computer: looked at again now and then.
        let mut held: Option<Instant> = None;
        'connected: while announced.is_some() {
            if check_pushes {
                check_pushes = false;
                let Some(me) = remote.upgrade() else { return };
                let phones = me.ready_phones();
                held = None;
                if phones.is_empty() {
                } else if !(crate::settings::current().phone_notify.when_active
                    || user_away().await)
                {
                    held = Some(Instant::now());
                } else {
                    for device in phones {
                        let event = PhoneEvent {
                            kind: "notice",
                            push: true,
                            device: None,
                            data: json!({"push":me.pending_pushes(&device)}),
                        };
                        if event.send_to(&me, &device, "push", &mut tx).await.is_err() {
                            break 'connected;
                        }
                    }
                }
            }
            let reply = tokio::select! {
                frame = rx.next() => {
                    let Some(Ok(frame)) = frame else { break };
                    last_heard = Instant::now();
                    let Message::Text(text) = frame else { continue };
                    let Ok(msg) = serde_json::from_str::<Value>(&text) else { continue };
                    let Some(me) = remote.upgrade() else { return };
                    if msg["type"] == "rpc" {
                        if inflight >= MAX_RELAY_RPCS {
                            Some(json!({"type": "rpc_reply", "rid": msg["rid"], "status": 429}))
                        } else {
                            let url = url.clone();
                            let done = reply_tx.clone();
                            let from = connection;
                            inflight += 1;
                            tokio::spawn(async move {
                                let reply = relay_frame(&me, &msg, &url).await;
                                let _ = done.send((from, reply));
                            });
                            continue;
                        }
                    } else {
                        relay_frame(&me, &msg, &url).await
                    }
                }
                Some((from, reply)) = replies.recv() => {
                    inflight = inflight.saturating_sub(1);
                    if from != connection {
                        continue;
                    }
                    reply
                }
                event = events.recv() => {
                    check_pushes = event.as_ref().map_or(true, |event| event.push);
                    let event = match event {
                        Ok(event) => event,
                        // Events were missed (a burst, or a long time offline). Keep
                        // the connection and its RPCs: phones reload the board, and
                        // an open live view gets its full snapshot at its next
                        // renewal (every 25 s).
                        Err(broadcast::error::RecvError::Lagged(_)) => PhoneEvent {
                            kind: "board",
                            data: Value::Null,
                            push: false,
                            device: None,
                        },
                        Err(broadcast::error::RecvError::Closed) => return,
                    };
                    let Some(me) = remote.upgrade() else { return };
                    for (device, _) in me.devices_on(Via::Relay) {
                        if event.send_to(&me, &device, "event", &mut tx).await.is_err() { break 'connected; }
                    }
                    continue;
                }
                _ = ping.tick() => {
                    if last_heard.elapsed() > RELAY_SILENCE {
                        tracing::info!("phone relay went silent");
                        break;
                    }
                    if !matches!(tokio::time::timeout(Duration::from_secs(10), tx.send(Message::Text(json!({ "type": "ping" }).to_string().into()))).await, Ok(Ok(()))) { break; }
                    continue;
                }
                // Fires at once after connecting, then every 3 s.
                _ = check_devices.tick() => {
                    let now = tokio::time::Instant::now();
                    let Some(me) = remote.upgrade() else { return };
                    check_pushes = me.lock().next_push.values().any(|at| *at <= now)
                        || held.is_some_and(|since| since.elapsed() >= Duration::from_secs(15));
                    let ids = me.relay_devices();
                    drop(me);
                    if announced.as_ref() != Some(&ids) {
                        let frame = json!({ "type": "devices", "devices": ids });
                        if !matches!(tokio::time::timeout(Duration::from_secs(10), tx.send(Message::Text(frame.to_string().into()))).await, Ok(Ok(()))) { break; }
                        announced = Some(ids);
                    }
                    continue;
                }
            };
            let frames = match reply {
                Some(Value::Array(list)) => list,
                Some(one) => vec![one],
                None => Vec::new(),
            };
            let mut broken = false;
            for frame in frames {
                if frame.get("type").and_then(Value::as_str) == Some("devices") {
                    announced = frame
                        .get("devices")
                        .and_then(|d| serde_json::from_value(d.clone()).ok());
                }
                if !matches!(
                    tokio::time::timeout(
                        Duration::from_secs(10),
                        tx.send(Message::Text(frame.to_string().into()))
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    broken = true;
                    break;
                }
            }
            if broken {
                break;
            }
        }
        if let Some(me) = remote.upgrade() {
            me.set_relay_connected(false);
        }
        tracing::info!("phone relay connection closed; retrying");
        tokio::time::sleep(Duration::from_secs(backoff)).await;
    }
}

/// Add a one-time Allow / Deny ticket to a pushed approval notice, when that request
/// is still waiting and safe to answer without opening the app.
fn lock_screen_answer(shown: &mut Value, id: &str, device: &str) {
    let pending = crate::approvals::pending();
    let Some(a) = pending.iter().find(|a| a.id == id) else {
        return;
    };
    if crate::phone_act::quick_ok(a) {
        shown["approval"] = json!({ "id": id, "ticket": crate::phone_act::mint(device, id) });
    }
}

/// Answer one frame from the relay.
async fn relay_frame(remote: &Arc<Remote>, msg: &Value, relay_url: &str) -> Option<Value> {
    let kind = msg.get("type")?.as_str()?;
    let rid = msg
        .get("rid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    match kind {
        "ping" => Some(json!({ "type": "pong" })),
        "rpc" => {
            let device = msg.get("device")?.as_str()?;
            let env: Envelope = serde_json::from_value(msg.get("env")?.clone()).ok()?;
            match remote.handle_rpc(device, &env, Via::Relay).await {
                Ok(env) => Some(json!({ "type": "rpc_reply", "rid": rid, "env": env })),
                Err(status) => {
                    Some(json!({ "type": "rpc_reply", "rid": rid, "status": status.as_u16() }))
                }
            }
        }
        "pair" => {
            let proof = msg.get("proof").and_then(Value::as_str).unwrap_or("");
            let name = msg.get("name").and_then(Value::as_str).unwrap_or("");
            Some(
                match remote.redeem(proof, name, Via::Relay, Some(relay_url)) {
                    Ok((device_id, boxed)) => {
                        // The relay must know the new phone before it answers it, or the
                        // phone's first event stream and push subscription would be refused.
                        let devices = remote.relay_devices();
                        json!([
                            { "type": "devices", "devices": devices },
                            { "type": "pair_reply", "rid": rid, "status": 200, "body": { "device_id": device_id, "box": boxed } }
                        ])
                    }
                    Err(e) => {
                        json!({ "type": "pair_reply", "rid": rid, "status": e.status().as_u16(), "body": { "error": e.code() } })
                    }
                },
            )
        }
        _ => None,
    }
}

/// This computer's name, as a phone lists it (`MacBook-Pro`, without `.local`).
fn desktop_name() -> String {
    let raw = sysinfo::System::host_name().unwrap_or_default();
    let raw = raw.trim_end_matches(".local").trim_end_matches(".lan");
    let name = clean_name(raw);
    if name == "Phone" {
        "Computer".to_owned()
    } else {
        name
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
    v4.into_iter().chain(v6()).find(|ip| lan_allowed(*ip))
}

/// May the phone listener open on this address? Private, and never loopback.
fn lan_allowed(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    peer_allowed(ip) && !ip.is_loopback() && !ip.is_unspecified()
}

/// The address for the phone listener. A phone keeps its key under the address it paired
/// on and cannot follow to another one, so: the one in use (`current`) while a phone uses
/// it, else that of the phone seen last, else the one in use, else the default route's
/// (`route`). Only addresses this computer `has` now.
fn pick_lan(
    devices: &[SavedDevice],
    current: Option<IpAddr>,
    route: Option<IpAddr>,
    has: impl Fn(IpAddr) -> bool,
) -> Option<IpAddr> {
    let current = current.filter(|ip| has(*ip));
    // From a file: held to the same rule as the default route's (tests use loopback).
    let mut phones: Vec<(DateTime<Utc>, IpAddr)> = devices
        .iter()
        .filter(|d| d.via == Via::Lan.as_str())
        .filter_map(|d| {
            let ip: IpAddr = d.lan_ip.as_deref()?.parse().ok()?;
            let allowed = lan_allowed(ip) || (cfg!(test) && ip.is_loopback());
            allowed.then_some((d.last_seen.unwrap_or(d.paired_at), ip))
        })
        .collect();
    if current.is_some_and(|ip| phones.iter().any(|(_, used)| *used == ip)) {
        return current;
    }
    phones.sort_by_key(|(seen, _)| std::cmp::Reverse(*seen));
    phones
        .into_iter()
        .map(|(_, ip)| ip)
        .find(|ip| has(*ip))
        .or(current)
        .or(route)
}

/// Whether `ip` is still an address of this computer. Any other failure to bind (no
/// free port or file left) does not say that it is gone.
fn has_address(ip: IpAddr) -> bool {
    !matches!(std::net::UdpSocket::bind((ip, 0)),
        Err(e) if e.kind() == std::io::ErrorKind::AddrNotAvailable)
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
    closed: tokio::sync::watch::Receiver<()>,
}

/// Content-Security-Policy for the web app as served to phones: only our own files,
/// and network access only back to this listener.
const APP_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
     img-src 'self' data:; font-src 'self' data:; connect-src 'self'; manifest-src 'self'; \
     worker-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn lan_router(state: LanState, web: Option<PathBuf>) -> Router {
    let api = Router::new()
        .route("/m/api/pair", post(lan_pair))
        .route("/m/api/rpc", post(lan_rpc))
        .route("/m/api/events", get(lan_events))
        .route("/m/api/{*rest}", get(api_not_found).post(api_not_found));
    let app = match web {
        Some(dist) => {
            let serve = tower_http::services::ServeDir::new(&dist).fallback(
                tower_http::services::ServeFile::new(dist.join("index.html")),
            );
            api.fallback_service(serve)
        }
        None => api.fallback(|| async {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "SeeAgents: the web app is not available on this computer.",
            )
        }),
    };
    app.layer(axum::extract::DefaultBodyLimit::max(MAX_BODY))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            lan_guard,
        ))
        .with_state(state)
}

async fn api_not_found() -> Response {
    (StatusCode::NOT_FOUND, Json(json!({ "error": "not_found" }))).into_response()
}

async fn lan_guard(
    State(state): State<LanState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    if state.closed.has_changed().is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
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
    let is_api = request.uri().path().starts_with("/m/api/");
    let mut response = next.run(request).await;
    let h = response.headers_mut();
    if is_api {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    } else {
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(APP_CSP),
        );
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
    response
}

#[derive(Deserialize)]
struct PairReq {
    proof: String,
    #[serde(default)]
    name: String,
}

async fn lan_pair(State(state): State<LanState>, body: Bytes) -> Response {
    let Some(remote) = state.remote.upgrade() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(req) = serde_json::from_slice::<PairReq>(&body) else {
        return RemoteError::BadCode.into_response();
    };
    match remote.redeem(&req.proof, &req.name, Via::Lan, None) {
        Ok((device_id, boxed)) => {
            Json(json!({ "device_id": device_id, "box": boxed })).into_response()
        }
        Err(e) => e.into_response(),
    }
}

#[derive(Deserialize)]
struct RpcEnvelope {
    device: String,
    env: Envelope,
}

async fn lan_rpc(State(state): State<LanState>, body: Bytes) -> Response {
    let Some(remote) = state.remote.upgrade() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(req) = serde_json::from_slice::<RpcEnvelope>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "bad_request" })),
        )
            .into_response();
    };
    match remote
        .handle_rpc_at(&req.device, &req.env, Via::Lan, Some(state.advertised))
        .await
    {
        Ok(env) => Json(json!({ "env": env })).into_response(),
        Err(status) => {
            let error = if status.is_server_error() {
                "internal_error"
            } else {
                "unauthorized"
            };
            (status, Json(json!({ "error": error }))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct EventsQuery {
    device: String,
    /// The stream proof (an [`Envelope`]), as `n` and `c`.
    #[serde(default)]
    n: String,
    #[serde(default)]
    c: String,
}

/// Server-sent events for one phone: each `data:` is an envelope sealed with its key.
/// Opening one needs a fresh proof sealed with the device key, and the number of open
/// streams is capped per phone, per peer and in total.
async fn lan_events(
    State(state): State<LanState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(q): Query<EventsQuery>,
) -> Response {
    let Some(remote) = state.remote.upgrade() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let proof = Envelope { n: q.n, c: q.c };
    let Some(key) = remote.check_stream_proof(&q.device, &proof) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unpaired" })),
        )
            .into_response();
    };
    let Some((slot, ended)) = remote.open_stream_slot(&q.device, peer.ip()) else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": "too_many_streams" })),
        )
            .into_response();
    };
    let rx = remote.events.subscribe();
    drop(remote);
    let weak = state.remote.clone();
    let device = q.device.clone();
    let stream = futures_util::stream::unfold(
        (rx, state.closed, ended),
        move |(mut rx, mut closed, mut ended)| {
            let weak = weak.clone();
            let device = device.clone();
            // Held for as long as the stream lives (dropped with it).
            let _slot = &slot;
            async move {
                loop {
                    let event = tokio::select! {
                        biased;
                        _ = closed.changed() => return None,
                        // A newer stream of this phone took the slot over.
                        _ = &mut ended => return None,
                        event = rx.recv() => event,
                    };
                    match event {
                        Ok(event) if !event.for_device(&device) => continue,
                        Ok(event) => {
                            // A phone removed on the computer stops hearing anything at once.
                            let remote = weak.upgrade()?;
                            remote.device_key_on(&device, Via::Lan)?;
                            let Some((payload, _)) = event.relay_payload(
                                &device,
                                false,
                                remote.scope().as_deref(),
                                &crate::settings::current(),
                            ) else {
                                continue;
                            };
                            let env = pc::seal_json(&key, &payload);
                            let data = serde_json::to_string(&env).unwrap_or_default();
                            return Some((
                                Ok::<Event, Infallible>(Event::default().data(data)),
                                (rx, closed, ended),
                            ));
                        }
                        // A gap may have swallowed the final live frame. Reopen the
                        // stream so the phone renews its watch with a fresh snapshot.
                        Err(broadcast::error::RecvError::Lagged(_))
                        | Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            }
        },
    );
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(20)))
        .into_response()
}

/// The relay address as a browser writes its origin (lower-case host, no default port).
/// The phone pairs only when both are the same text, so a path or a query, which an
/// origin cannot hold, is refused here instead of failing later on the phone.
fn relay_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    let local = matches!(url.host_str()?, "127.0.0.1" | "localhost");
    let plain = url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    (plain && (url.scheme() == "https" || (url.scheme() == "http" && local)))
        .then(|| url.origin().ascii_serialization())
}

#[cfg(test)]
mod relay_origin_tests {
    use super::relay_origin;

    #[test]
    fn a_relay_address_is_stored_as_the_browser_origin() {
        let ok = |raw: &str| relay_origin(raw).unwrap();
        assert_eq!(ok("https://Relay.Example:443"), "https://relay.example");
        assert_eq!(
            ok("https://relay.example:8443/"),
            "https://relay.example:8443"
        );
        assert_eq!(ok("http://127.0.0.1:8080"), "http://127.0.0.1:8080");
        for raw in [
            "http://relay.example",
            "https://relay.example/path",
            "https://relay.example/?a=1",
            "https://user:pw@relay.example",
            "ftp://localhost",
            "relay.example",
        ] {
            assert_eq!(relay_origin(raw), None, "{raw}");
        }
    }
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

    #[test]
    fn allow_list() {
        for (m, p) in [
            ("GET", "/api/board"),
            ("GET", "/api/phone/board"),
            ("GET", "/api/phone/previews"),
            ("POST", "/api/phone/previews/ticket"),
            ("GET", "/api/dashboard"),
            ("GET", "/api/sessions/claude/abc-1/events"),
            ("GET", "/api/sessions/codex/abc/subagents/a_1"),
            ("POST", "/api/sessions/send"),
            ("POST", "/api/sessions/stop"),
            ("POST", "/api/approvals/x-1"),
            ("GET", "/api/approvals"),
            ("GET", "/api/history?q=a&limit=5"),
            ("POST", "/api/history"),
            ("GET", "/api/notices?since=3"),
            ("GET", "/api/sessions/claude/abc-1/diff"),
            ("POST", "/api/attachments"),
            ("POST", "/api/sessions/new"),
            ("GET", "/api/sessions/antigravity/x/events"),
            ("GET", "/api/sessions/antigravity/x/diff"),
            ("GET", "/api/sessions/antigravity/x/subagents/c-1"),
            ("GET", "/api/permission-modes"),
            ("GET", "/api/sessions/codex/abc/permission-mode"),
            ("POST", "/api/sessions/claude/abc-1/permission-mode"),
            ("POST", "/api/sessions/antigravity/x/permission-mode"),
            ("GET", "/api/worktrees?cwd=%2Fw%2Fapp"),
            ("GET", "/api/sessions/claude/abc-1/live"),
            ("GET", "/api/sessions/codex/abc/live?stop=1"),
            ("GET", "/api/sessions/antigravity/x/live"),
            ("POST", "/api/phone/approve"),
            ("POST", "/api/sessions/claude/abc-1/compact"),
            ("POST", "/api/sessions/codex/abc/compact"),
            ("POST", "/api/sessions/antigravity/x/compact"),
            ("POST", "/api/sessions/codex/abc/goal"),
        ] {
            assert!(phone_may_call(m, p), "{m} {p}");
        }
        for (m, p) in [
            ("POST", "/api/phone/board"),
            // A phone never opens, ends or prolongs a dev server.
            ("GET", "/api/previews"),
            ("POST", "/api/previews"),
            ("DELETE", "/api/previews/4801"),
            ("POST", "/api/phone/previews"),
            ("DELETE", "/api/phone/previews/4801"),
            ("GET", "/api/phone/previews?port=4801"),
            ("GET", "/api/phone/previews/ticket"),
            ("POST", "/api/phone/previews/ticket?port=4801"),
            ("GET", "/api/phone/board?path=/api/settings"),
            ("POST", "/api/sessions/shell"),
            ("POST", "/api/sessions/trash"),
            ("PATCH", "/api/settings"),
            ("POST", "/api/settings"),
            ("POST", "/api/app/quit"),
            ("POST", "/api/app/dictation"),
            ("GET", "/api/app/update"),
            ("POST", "/api/app/update"),
            ("POST", "/api/remote/pair"),
            ("GET", "/api/remote"),
            ("DELETE", "/api/accounts/x"),
            ("GET", "/api/sessions/claude/../x/events"),
            ("GET", "/api/sessions/claude/a b/events"),
            ("GET", "/api/sessions/gemini/x/diff"),
            ("GET", "/api/sessions/codex/x/image?path=out.png"),
            ("GET", "/m/api/board"),
            ("GET", "api/board"),
            ("POST", "/api/approvals/request"),
            ("POST", "/api/oauth/start"),
            ("POST", "/api/update/apply"),
            ("POST", "/api/sessions/send?x=1"),
            ("POST", "/api/approvals/x-1?a=b"),
            ("GET", "/api/board#x"),
            ("POST", "/api/open-url"),
            ("POST", "/api/files/open"),
            ("GET", "/api/schedules"),
            ("POST", "/api/schedules"),
            ("POST", "/api/schedules/x/run"),
            ("GET", "/api/artifacts"),
            ("GET", "/api/extensions"),
            ("GET", "/api/search?q=a"),
            ("GET", "/api/ports"),
            ("POST", "/api/sessions/claude/abc/git/commit"),
            ("POST", "/api/sessions/claude/abc/git/push"),
            ("POST", "/api/sessions/claude/abc/terminal"),
            ("POST", "/api/sessions/claude/abc/native-terminal"),
            ("POST", "/api/terminal/ticket"),
            ("DELETE", "/api/terminal/term-1"),
            ("POST", "/api/attachments?x=1"),
            ("POST", "/api/sessions/claude/abc/permission-mode?x=1"),
            ("POST", "/api/sessions/claude/a b/permission-mode"),
            ("PUT", "/api/sessions/claude/abc/permission-mode"),
            ("POST", "/api/sessions/gemini/abc/permission-mode"),
            ("POST", "/api/permission-modes"),
            ("GET", "/api/sessions/claude/abc/login"),
            ("POST", "/api/worktrees"),
            ("POST", "/api/worktrees/remove"),
            ("POST", "/api/worktrees/prune"),
            ("POST", "/api/worktrees/setup"),
            ("GET", "/api/worktrees/setup/abc"),
            ("GET", "/api/worktrees/pending/abc"),
            ("POST", "/api/sessions/claude/abc/live"),
            ("GET", "/api/sessions/gemini/abc/live"),
            ("GET", "/api/sessions/claude/a b/live"),
            ("GET", "/api/phone/approve"),
            ("POST", "/api/phone/approve?x=1"),
            ("POST", "/api/phone/other"),
            ("GET", "/api/sessions/claude/abc/compact"),
            ("POST", "/api/sessions/claude/abc/compact?x=1"),
            ("POST", "/api/sessions/gemini/abc/compact"),
            ("POST", "/api/sessions/claude/abc/goal"),
            ("POST", "/api/sessions/antigravity/abc/goal"),
            ("GET", "/api/sessions/codex/abc/goal"),
        ] {
            assert!(!phone_may_call(m, p), "{m} {p}");
        }
    }

    #[test]
    fn ids() {
        assert!(valid_id(&hex_id("d_"), 'd'));
        assert!(valid_id(&hex_id("p_"), 'p'));
        assert!(!valid_id("d_xyz", 'd'));
        assert!(!valid_id(&hex_id("p_"), 'd'));
    }

    fn pair(remote: &Remote, offer_secret: &[u8]) -> (String, Key) {
        let (id, boxed) = remote
            .redeem(
                &pc::pair_proof(offer_secret),
                "Test phone",
                Via::Relay,
                Some("https://relay.example"),
            )
            .unwrap();
        let v: Value = pc::open_json(&pc::pair_wrap(offer_secret), &boxed).unwrap();
        (
            id,
            pc::key_from_b64(v["device_key"].as_str().unwrap()).unwrap(),
        )
    }

    fn offer_secret(remote: &Remote) -> Vec<u8> {
        let offer = remote.make_offer_for_tests();
        let frag = offer.url.split('#').nth(1).unwrap();
        let p = frag
            .split('&')
            .find_map(|kv| kv.strip_prefix("p="))
            .unwrap();
        pc::unb64(p).unwrap()
    }

    impl Remote {
        fn make_offer_for_tests(&self) -> PairingOffer {
            // Offers need somewhere to point; a fake relay will do.
            self.lock().saved.enabled = true;
            self.lock().saved.relay_url = Some("https://relay.example".into());
            self.make_offer().unwrap()
        }
    }

    #[test]
    fn pairing_is_single_use_and_wrong_proofs_do_not_burn_the_offer() {
        let remote = Remote::in_memory();
        let secret = offer_secret(&remote);
        let (id, key) = pair(&remote, &secret);
        assert!(valid_id(&id, 'p'));
        assert_eq!(remote.device_key(&id), Some(key));
        assert_eq!(
            remote
                .redeem(
                    &pc::pair_proof(&secret),
                    "again",
                    Via::Relay,
                    Some("https://relay.example")
                )
                .unwrap_err(),
            RemoteError::BadCode
        );

        let secret = offer_secret(&remote);
        for _ in 0..MAX_FAILURES {
            assert_eq!(
                remote
                    .redeem("wrong", "x", Via::Relay, Some("https://relay.example"))
                    .unwrap_err(),
                RemoteError::BadCode
            );
        }
        // Strangers who know the desktop id cannot throw the QR away.
        assert!(
            remote
                .redeem(
                    &pc::pair_proof(&secret),
                    "x",
                    Via::Relay,
                    Some("https://relay.example")
                )
                .is_ok()
        );
    }

    #[test]
    fn expired_offers_are_refused() {
        let remote = Remote::in_memory();
        let secret = offer_secret(&remote);
        remote.lock().offer.as_mut().unwrap().expires = Instant::now() - Duration::from_secs(1);
        assert_eq!(
            remote
                .redeem(
                    &pc::pair_proof(&secret),
                    "x",
                    Via::Relay,
                    Some("https://relay.example")
                )
                .unwrap_err(),
            RemoteError::Expired
        );
    }

    #[test]
    fn device_limit() {
        let remote = Remote::in_memory();
        for _ in 0..MAX_DEVICES {
            let s = offer_secret(&remote);
            pair(&remote, &s);
        }
        let s = offer_secret(&remote);
        assert_eq!(
            remote
                .redeem(
                    &pc::pair_proof(&s),
                    "x",
                    Via::Relay,
                    Some("https://relay.example")
                )
                .unwrap_err(),
            RemoteError::TooManyDevices
        );
    }

    #[tokio::test]
    async fn local_sessions_keep_phone_access_on_and_scope_it() {
        let remote = Remote::in_memory();
        let offer = remote
            .start_pairing_on(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
            .await
            .unwrap();
        assert!(!offer.url.is_empty());
        remote.set_scope(Some(HashSet::new()));
        let status = remote.status();
        assert!(status.enabled && status.offer_expires_at.is_some());
        assert!(remote.set_relay(Some("https://example.com".into())).is_ok());
        assert!(!remote.phone_sees("claude", "abc"));
        remote.set_scope(Some(HashSet::from(["claude:abc".to_owned()])));
        assert!(remote.phone_sees("claude", "abc") && !remote.phone_sees("claude", "xyz"));
        remote.set_scope(None);
        assert!(remote.phone_sees("claude", "xyz"));
    }

    #[tokio::test]
    async fn unsharing_a_session_ends_a_phone_live_view_already_open() {
        use crate::sessions::owned::live::{self, Ev};
        let remote = Remote::in_memory();
        let (a, _) = pair(&remote, &offer_secret(&remote));
        let (b, _) = pair(&remote, &offer_secret(&remote));
        let mut rx = remote.events.subscribe();
        let p = crate::models::ProviderKind::Claude;
        for (device, id) in [(&a, "scope-live-a"), (&b, "scope-live-b")] {
            crate::phone_live::watch(remote.events.clone(), device, p, "claude", id, "w".into());
        }
        while rx.try_recv().is_ok() {}
        // Local session mode with only `b` shared: `a`'s open view must stop at once.
        remote.set_scope(Some(HashSet::from(["claude:scope-live-b".to_owned()])));
        for id in ["scope-live-a", "scope-live-b"] {
            live::apply(
                p,
                id,
                Ev::Append {
                    seg: None,
                    text: "reply".into(),
                },
            );
        }
        let mut seen = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while let Ok(Ok(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
            if ev.kind == "live" {
                seen.push(ev.data["id"].as_str().unwrap_or("").to_owned());
                if seen.iter().any(|id| id == "scope-live-b") {
                    break;
                }
            }
        }
        assert!(seen.iter().any(|id| id == "scope-live-b"), "{seen:?}");
        assert!(!seen.iter().any(|id| id == "scope-live-a"), "{seen:?}");
        crate::phone_live::stop(&b);
    }

    #[tokio::test]
    async fn local_session_mode_shows_a_phone_only_shared_sessions() {
        let mut remote = Remote::in_memory();
        Arc::get_mut(&mut remote).unwrap().board_fixture = Arc::new(crate::server::BoardAccess {
            sessions: HashMap::from([(
                "claude".into(),
                HashMap::from([
                    ("abc".into(), Some("/fixture/project".into())),
                    ("xyz".into(), Some("/fixture/project".into())),
                ]),
            )]),
            folders: ["/fixture/project".into()].into_iter().collect(),
        });
        let sends = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&sends);
        let router = Router::new()
            .route(
                "/api/board",
                get(|| async {
                    Json(json!({
                        "counts": { "running": 2 },
                        "total_sessions": 2,
                        "total_subagents": 3,
                        "groups": { "running": [
                            { "provider": "claude", "id": "abc", "subagents": [{}] },
                            { "provider": "claude", "id": "xyz", "subagents": [{}, {}] },
                        ] },
                    }))
                }),
            )
            .route(
                "/api/notices",
                get(|| async {
                    Json(json!({ "notices": [
                        { "key": "claude:abc" }, { "key": "claude:xyz" }, { "title": "no session" },
                    ] }))
                }),
            )
            .route("/api/history", get(|| async { Json(json!([])) }))
            .route(
                "/api/sessions/claude/{id}/compact",
                post(|| async { Json(json!({ "ok": true })) }),
            )
            .route(
                "/api/sessions/claude/{id}/events",
                get(|| async { Json(json!({ "events": [] })) }),
            )
            .route(
                "/api/sessions/send",
                post(move |Json(body): Json<Value>| {
                    assert_eq!(body["resume_id"], "abc");
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async { Json(json!({ "ok": true })) }
                }),
            );
        remote.lock().dispatch = Some((router, "127.0.0.1:4747".parse().unwrap()));
        remote.set_scope(Some(HashSet::from(["claude:abc".to_owned()])));
        let s = offer_secret(&remote);
        let (id, key) = pair(&remote, &s);
        let now = Utc::now().timestamp_millis();
        let call = |rid: &str, method: &str, path: &str, body: Value| {
            let env = pc::seal_json(
                &key,
                &json!({ "ts": now, "rid": rid, "method": method, "path": path, "body": body }),
            );
            let remote = Arc::clone(&remote);
            let id = id.clone();
            async move {
                let reply = remote.handle_rpc(&id, &env, Via::Relay).await.unwrap();
                pc::open_json::<Value>(&key, &reply).unwrap()
            }
        };
        let board = call("b1", "GET", "/api/board", Value::Null).await;
        assert_eq!(
            board["body"]["groups"]["running"],
            json!([{ "provider": "claude", "id": "abc", "subagents": [{}] }])
        );
        assert_eq!(board["body"]["counts"]["running"], 1);
        assert_eq!(board["body"]["total_sessions"], 1);
        // Subagents of an unshared session are not counted either.
        assert_eq!(board["body"]["total_subagents"], 1);
        let notices = call("n1", "GET", "/api/notices", Value::Null).await;
        assert_eq!(notices["body"]["notices"], json!([{ "key": "claude:abc" }]));

        let shared = call("e1", "GET", "/api/sessions/claude/abc/events", Value::Null).await;
        assert_eq!(shared["status"], 200);
        let other = call("e2", "GET", "/api/sessions/claude/xyz/events", Value::Null).await;
        assert_eq!(
            (other["status"].as_u64(), other["body"]["error"].as_str()),
            (Some(403), Some("session_not_shared"))
        );
        assert_eq!(
            call("h1", "GET", "/api/history", Value::Null).await["status"],
            403
        );
        let new = json!({ "provider": "claude", "cwd": "/fixture/project", "prompt": "hi" });
        assert_eq!(
            call("w1", "POST", "/api/sessions/new", new).await["status"],
            403
        );

        let to = |sid: &str| json!({ "provider": "claude", "session_id": sid, "prompt": "hi" });
        assert_eq!(
            call("s1", "POST", "/api/sessions/send", to("xyz")).await["status"],
            403
        );
        assert_eq!(
            call("s2", "POST", "/api/sessions/stop", to("xyz")).await["status"],
            403
        );
        for (rid, path) in [
            ("handoff", "/api/sessions/handoff"),
            ("rewind", "/api/sessions/claude/abc/rewind"),
            ("fork", "/api/sessions/claude/abc/fork"),
        ] {
            assert_eq!(call(rid, "POST", path, to("abc")).await["status"], 403);
        }
        for (rid, extra) in [
            ("resume", json!({"resume_id": "xyz"})),
            ("branch", json!({"fork": true})),
            ("at", json!({"fork": true, "resume_at": "turn"})),
            ("point", json!({"resume_at": "turn"})),
        ] {
            let mut body = to("abc");
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let reply = call(rid, "POST", "/api/sessions/send", body).await;
            assert_eq!(reply["status"], 403, "{rid}");
            assert_eq!(reply["body"]["error"], "local_session_creation");
        }
        assert_eq!(sends.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(
            call("s3", "POST", "/api/sessions/send", to("abc")).await["status"],
            200
        );
        assert_eq!(sends.load(std::sync::atomic::Ordering::SeqCst), 1);

        // `/compact`: a shared board session only.
        let compact = |sid: &str| format!("/api/sessions/claude/{sid}/compact");
        assert_eq!(
            call("c1", "POST", &compact("xyz"), json!({})).await["status"],
            403
        );
        assert_eq!(
            call("c2", "POST", &compact("abc"), json!({})).await["status"],
            200
        );
        remote.set_scope(Some(HashSet::from(["claude:gone".to_owned()])));
        let gone = call("c3", "POST", &compact("gone"), json!({})).await;
        assert_eq!(
            (gone["status"].as_u64(), gone["body"]["error"].as_str()),
            (Some(404), Some("session_not_on_board"))
        );

        // Local session mode off: the whole board again.
        remote.set_scope(None);
        let board = call("b2", "GET", "/api/board", Value::Null).await;
        assert_eq!(
            board["body"]["groups"]["running"].as_array().map(Vec::len),
            Some(2)
        );
    }

    #[test]
    fn relay_must_be_https() {
        let remote = Remote::in_memory();
        assert_eq!(
            remote.set_relay(Some("http://relay.example".into())),
            Err(RemoteError::BadRelay)
        );
        assert_eq!(
            remote.set_relay(Some("ftp://x".into())),
            Err(RemoteError::BadRelay)
        );
        assert!(
            remote
                .set_relay(Some("https://relay.example/".into()))
                .is_ok()
        );
        assert_eq!(
            remote.status().relay_url.as_deref(),
            Some("https://relay.example")
        );
        assert!(remote.set_relay(None).is_ok());
    }

    fn rpc(key: &Key, method: &str, path: &str, ts: i64, rid: &str) -> Envelope {
        pc::seal_json(
            key,
            &json!({ "ts": ts, "rid": rid, "method": method, "path": path, "body": null }),
        )
    }

    #[tokio::test]
    async fn phone_board_bundle_returns_approvals_even_while_the_board_is_building() {
        let remote = Remote::in_memory();
        let router = Router::new()
            .route(
                "/api/board",
                axum::routing::get(|| async {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({"error": "building"})),
                    )
                }),
            )
            .route(
                "/api/approvals",
                axum::routing::get(|| async { Json(json!([{"id": "fixture"}])) }),
            );
        remote.lock().dispatch = Some((router, "127.0.0.1:4747".parse().unwrap()));
        let secret = offer_secret(&remote);
        let (id, key) = pair(&remote, &secret);
        let result = remote
            .handle_rpc(
                &id,
                &rpc(
                    &key,
                    "GET",
                    "/api/phone/board",
                    Utc::now().timestamp_millis(),
                    "board-bundle",
                ),
                Via::Relay,
            )
            .await
            .unwrap();
        let reply: Value = pc::open_json(&key, &result).unwrap();
        assert_eq!(reply["status"], 200);
        assert_eq!(reply["body"]["board_status"], 503);
        assert_eq!(reply["body"]["approvals"], json!([{"id": "fixture"}]));
    }

    #[tokio::test]
    async fn lock_screen_answers_need_this_phones_ticket_once() {
        let remote = Remote::in_memory();
        let seen = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
        let log = Arc::clone(&seen);
        let router = Router::new().route(
            "/api/approvals/{id}",
            axum::routing::post(
                move |axum::extract::Path(id): axum::extract::Path<String>,
                      Json(body): Json<Value>| {
                    let log = Arc::clone(&log);
                    async move {
                        log.lock().unwrap().push((id, body));
                        Json(json!({ "ok": true }))
                    }
                },
            ),
        );
        remote.lock().dispatch = Some((router, "127.0.0.1:4747".parse().unwrap()));
        let s = offer_secret(&remote);
        let (id, key) = pair(&remote, &s);
        let call = |body: Value, rid: &str| {
            pc::seal_json(
                &key,
                &json!({ "ts": Utc::now().timestamp_millis(), "rid": rid, "method": "POST", "path": "/api/phone/approve", "body": body }),
            )
        };
        let status = |env: Envelope| {
            let v: Value = pc::open_json(&key, &env).unwrap();
            v["status"].as_u64().unwrap()
        };
        let ticket = crate::phone_act::mint(&id, "req-9");
        let bad = call(
            json!({ "id": "req-9", "decision": "maybe", "ticket": ticket }),
            "a0",
        );
        assert_eq!(
            status(remote.handle_rpc(&id, &bad, Via::Relay).await.unwrap()),
            400
        );
        let ok = call(
            json!({ "id": "req-9", "decision": "allow", "ticket": ticket }),
            "a1",
        );
        assert_eq!(
            status(remote.handle_rpc(&id, &ok, Via::Relay).await.unwrap()),
            200
        );
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            &[("req-9".to_owned(), json!({ "decision": "allow" }))]
        );
        // The same ticket again (a new rid), and one minted for another phone.
        let again = call(
            json!({ "id": "req-9", "decision": "allow", "ticket": ticket }),
            "a2",
        );
        assert_eq!(
            status(remote.handle_rpc(&id, &again, Via::Relay).await.unwrap()),
            403
        );
        let foreign = crate::phone_act::mint("p_someone_else", "req-9");
        let other = call(
            json!({ "id": "req-9", "decision": "deny", "ticket": foreign }),
            "a3",
        );
        assert_eq!(
            status(remote.handle_rpc(&id, &other, Via::Relay).await.unwrap()),
            403
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn targeted_events_reach_only_their_phone() {
        let e = PhoneEvent {
            kind: "live",
            data: Value::Null,
            push: false,
            device: Some("p_a".into()),
        };
        assert!(e.for_device("p_a"));
        assert!(!e.for_device("p_b"));
        let all = PhoneEvent { device: None, ..e };
        assert!(all.for_device("p_b"));
    }

    #[tokio::test]
    async fn rpc_checks_key_clock_replay_and_allow_list() {
        let remote = Remote::in_memory();
        let router = Router::new().route(
            "/api/health",
            get(|headers: axum::http::HeaderMap| async move {
                Json(json!({ "ok": true, "host": headers.get("host").and_then(|h| h.to_str().ok()) }))
            }),
        );
        remote.lock().dispatch = Some((router, "127.0.0.1:4747".parse().unwrap()));
        let s = offer_secret(&remote);
        let (id, key) = pair(&remote, &s);
        let now = Utc::now().timestamp_millis();

        let reply = remote
            .handle_rpc(&id, &rpc(&key, "GET", "/api/health", now, "r1"), Via::Relay)
            .await
            .unwrap();
        let v: Value = pc::open_json(&key, &reply).unwrap();
        assert_eq!(
            (v["status"].as_u64(), v["rid"].as_str()),
            (Some(200), Some("r1"))
        );
        assert_eq!(v["body"]["host"], "127.0.0.1:4747");

        // Replay of the same rid.
        assert_eq!(
            remote
                .handle_rpc(&id, &rpc(&key, "GET", "/api/health", now, "r1"), Via::Relay)
                .await
                .unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
        // Old timestamp: a paired phone with a wrong clock is told so (sealed),
        // not answered with the 401 that means "unpaired", and nothing runs.
        let reply = remote
            .handle_rpc(
                &id,
                &rpc(&key, "GET", "/api/health", now - 10 * 60_000, "r2"),
                Via::Relay,
            )
            .await
            .unwrap();
        let v: Value = pc::open_json(&key, &reply).unwrap();
        assert_eq!(
            (
                v["status"].as_u64(),
                v["rid"].as_str(),
                v["body"]["error"].as_str()
            ),
            (Some(400), Some("r2"), Some("clock_skew"))
        );
        assert!(v["body"]["host"].is_null());
        // Wrong key / unknown device.
        let other: Key = pc::random_bytes();
        assert_eq!(
            remote
                .handle_rpc(
                    &id,
                    &rpc(&other, "GET", "/api/health", now, "r3"),
                    Via::Relay
                )
                .await
                .unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            remote
                .handle_rpc(
                    "p_00",
                    &rpc(&key, "GET", "/api/health", now, "r4"),
                    Via::Relay
                )
                .await
                .unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
        // Outside the allow-list: answered (sealed) with 403, never dispatched.
        let reply = remote
            .handle_rpc(
                &id,
                &rpc(&key, "POST", "/api/sessions/shell", now, "r5"),
                Via::Relay,
            )
            .await
            .unwrap();
        let v: Value = pc::open_json(&key, &reply).unwrap();
        assert_eq!(v["status"], 403);
        // Revoked phones are refused.
        assert!(remote.revoke(&id).unwrap());
        assert_eq!(
            remote
                .handle_rpc(&id, &rpc(&key, "GET", "/api/health", now, "r6"), Via::Relay)
                .await
                .unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
    }

    /// The computer's own default may be a mode that runs without asking.
    #[tokio::test]
    async fn a_session_started_from_a_phone_names_every_permission() {
        let folder = std::env::temp_dir();
        let cwd = folder.to_string_lossy().into_owned();
        let mut remote = Remote::in_memory();
        Arc::get_mut(&mut remote).unwrap().board_fixture = Arc::new(crate::server::BoardAccess {
            sessions: HashMap::new(),
            folders: [cwd.clone()].into_iter().collect(),
        });
        let router = Router::new().route(
            "/api/sessions/new",
            post(|Json(body): Json<Value>| async move { Json(body["permission"].clone()) }),
        );
        remote.lock().dispatch = Some((router, "127.0.0.1:4747".parse().unwrap()));
        for (provider, picked, want) in [
            ("claude", json!(null), json!({ "mode": "manual" })),
            (
                "claude",
                json!({ "mode": "plan" }),
                json!({ "mode": "plan" }),
            ),
            (
                "codex",
                json!({}),
                json!({ "approval": "on-request", "sandbox": "workspace-write" }),
            ),
            (
                "codex",
                json!({ "sandbox": "read-only" }),
                json!({ "approval": "on-request", "sandbox": "read-only" }),
            ),
            ("antigravity", json!(null), json!({ "mode": "default" })),
        ] {
            let body =
                json!({ "provider": provider, "cwd": cwd, "prompt": "hi", "permission": picked });
            assert_eq!(
                remote.dispatch("POST", "/api/sessions/new", body).await,
                (200, want),
                "{provider}"
            );
        }
        let body = json!({ "provider": "claude", "cwd": cwd, "prompt": "hi", "permission": "x" });
        assert_eq!(
            remote.dispatch("POST", "/api/sessions/new", body).await.0,
            400
        );
    }

    /// Nor may a session that was started in a terminal go on in such a mode from there.
    #[tokio::test]
    async fn a_message_from_a_phone_is_marked_as_one() {
        let mut remote = Remote::in_memory();
        Arc::get_mut(&mut remote).unwrap().board_fixture = Arc::new(crate::server::BoardAccess {
            sessions: HashMap::from([(
                "codex".into(),
                HashMap::from([("abc".into(), Some("/w".into()))]),
            )]),
            folders: Default::default(),
        });
        let router = Router::new().route(
            "/api/sessions/send",
            post(|Json(body): Json<Value>| async move {
                let req: crate::sessions::SendSessionPromptReq =
                    serde_json::from_value(body).unwrap();
                Json(json!(req.from_phone))
            }),
        );
        remote.lock().dispatch = Some((router, "127.0.0.1:4747".parse().unwrap()));
        let body = json!({ "provider": "codex", "session_id": "abc", "prompt": "hi", "from_phone": false });
        assert_eq!(
            remote.dispatch("POST", "/api/sessions/send", body).await,
            (200, json!(true))
        );
    }

    #[test]
    fn turning_off_ends_phone_access_even_if_that_cannot_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        let remote = Remote::new(dir.path());
        remote.lock().saved.enabled = true;
        remote.lock().saved.direct = true;
        // A folder in the place of the file.
        let _ = std::fs::remove_file(dir.path().join(FILE_NAME));
        std::fs::create_dir_all(dir.path().join(FILE_NAME).join("x")).unwrap();
        assert_eq!(remote.disable(), Err(RemoteError::Storage));
        let status = remote.status();
        assert!(!status.enabled && !status.direct.on);
        assert!(!remote.previews_on());
    }

    #[tokio::test]
    async fn keys_work_only_on_their_path_and_sends_are_checked() {
        let mut remote = Remote::in_memory();
        Arc::get_mut(&mut remote).unwrap().board_fixture = Arc::new(crate::server::BoardAccess {
            sessions: HashMap::from([(
                "claude".into(),
                HashMap::from([("abc".into(), Some("/fixture/project".into()))]),
            )]),
            folders: ["/fixture/project".into()].into_iter().collect(),
        });
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        let router = Router::new().route(
            "/api/sessions/send",
            post(move |Json(body): Json<Value>| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async move {
                    assert_eq!(body["cwd"], "/fixture/project");
                    Json(json!({ "ok": true }))
                }
            }),
        );
        remote.lock().dispatch = Some((router, "127.0.0.1:4747".parse().unwrap()));
        let secret = offer_secret(&remote);
        let (id, boxed) = remote
            .redeem(
                &pc::pair_proof(&secret),
                "relay phone",
                Via::Relay,
                Some("https://relay.example"),
            )
            .unwrap();
        let v: Value = pc::open_json(&pc::pair_wrap(&secret), &boxed).unwrap();
        let key = pc::key_from_b64(v["device_key"].as_str().unwrap()).unwrap();
        let now = Utc::now().timestamp_millis();
        // A relay-paired key is refused on the LAN path.
        assert_eq!(
            remote
                .handle_rpc(&id, &rpc(&key, "GET", "/api/health", now, "k1"), Via::Lan)
                .await
                .unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
        let send_to = |rid: &str, path: &str, body: Value| {
            pc::seal_json(
                &key,
                &json!({ "ts": now, "rid": rid, "method": "POST", "path": path, "body": body }),
            )
        };
        // A query string must not route around the send checks (same URI for both).
        for (rid, path) in [
            ("q1", "/api/sessions/send?x=1"),
            ("q2", "/api/sessions/send?"),
            ("q3", "/api/sessions/send#x"),
        ] {
            let reply = remote
                .handle_rpc(
                    &id,
                    &send_to(rid, path, json!({ "provider": "claude", "session_id": "not-on-board", "cwd": "/", "prompt": "hi" })),
                    Via::Relay,
                )
                .await
                .unwrap();
            let out: Value = pc::open_json(&key, &reply).unwrap();
            assert_eq!(out["status"], 403, "{path}");
        }
        let send = |rid: &str, body: Value| send_to(rid, "/api/sessions/send", body);
        for (rid, body, want) in [
            (
                "s1",
                json!({ "provider": "claude", "session_id": "abc", "prompt": "!rm -rf /" }),
                403,
            ),
            (
                "s2",
                json!({ "provider": "claude", "session_id": "abc", "resume_id": "--version", "prompt": "hi" }),
                403,
            ),
            (
                "s3",
                json!({ "provider": "claude", "session_id": "not-on-board", "prompt": "hi" }),
                404,
            ),
        ] {
            let reply = remote
                .handle_rpc(&id, &send(rid, body), Via::Relay)
                .await
                .unwrap();
            let out: Value = pc::open_json(&key, &reply).unwrap();
            assert_eq!(out["status"], want, "{rid}");
        }
        // New sessions from a phone: a board folder only, no `!`, no worktree.
        let new = |rid: &str, body: Value| send_to(rid, "/api/sessions/new", body);
        for (rid, body) in [
            (
                "n1",
                json!({ "provider": "claude", "cwd": "/etc", "prompt": "hi" }),
            ),
            (
                "n2",
                json!({ "provider": "claude", "cwd": "/w/app", "prompt": "!id" }),
            ),
            (
                "n3",
                json!({ "provider": "claude", "cwd": "/w/app", "prompt": "hi", "worktree": "x" }),
            ),
            ("n4", json!({ "provider": "claude", "prompt": "hi" })),
        ] {
            let reply = remote
                .handle_rpc(&id, &new(rid, body), Via::Relay)
                .await
                .unwrap();
            let out: Value = pc::open_json(&key, &reply).unwrap();
            assert_eq!(out["status"], 403, "{rid}");
        }
        // Only the computer lets an agent run without asking.
        for (rid, path, body, want) in [
            (
                "p1",
                "/api/sessions/claude/abc/permission-mode",
                json!({ "picks": { "mode": "bypassPermissions" } }),
                Some("permission_computer_only"),
            ),
            (
                "p2",
                "/api/sessions/codex/abc/permission-mode",
                json!({ "picks": { "approval": "on-request", "sandbox": "danger-full-access" } }),
                Some("permission_computer_only"),
            ),
            (
                "p3",
                "/api/sessions/new",
                json!({ "provider": "antigravity", "cwd": "/w/app", "prompt": "hi", "permission": { "mode": "bypass" } }),
                Some("permission_computer_only"),
            ),
            (
                "g1",
                "/api/sessions/codex/abc/goal",
                json!({ "action": "set", "objective": "x" }),
                Some("goal_computer_only"),
            ),
            (
                "g2",
                "/api/sessions/codex/abc/goal",
                json!({ "action": "resume" }),
                Some("goal_computer_only"),
            ),
            // Any other mode passes this check (the test router has no such route).
            (
                "p4",
                "/api/sessions/claude/abc/permission-mode",
                json!({ "picks": { "mode": "plan" } }),
                None,
            ),
        ] {
            let reply = remote
                .handle_rpc(&id, &send_to(rid, path, body), Via::Relay)
                .await
                .unwrap();
            let out: Value = pc::open_json(&key, &reply).unwrap();
            assert_eq!(out["body"]["error"].as_str(), want, "{rid}");
            assert_eq!(out["status"] == 403, want.is_some(), "{rid}");
        }
        // Stopping: a board session only (the router has no stop route, so a
        // dispatched stop would answer 404 without the board error).
        let reply = remote
            .handle_rpc(
                &id,
                &send_to(
                    "x1",
                    "/api/sessions/stop",
                    json!({ "provider": "claude", "session_id": "not-on-board" }),
                ),
                Via::Relay,
            )
            .await
            .unwrap();
        let out: Value = pc::open_json(&key, &reply).unwrap();
        assert_eq!(
            (out["status"].as_u64(), out["body"]["error"].as_str()),
            (Some(404), Some("session_not_on_board"))
        );
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "nothing reached the send route"
        );
        let reply = remote
            .handle_rpc(
                &id,
                &send(
                    "valid",
                    json!({
                        "provider": "claude", "session_id": "abc", "cwd": "/ignored", "prompt": "hi"
                    }),
                ),
                Via::Relay,
            )
            .await
            .unwrap();
        let out: Value = pc::open_json(&key, &reply).unwrap();
        assert_eq!(out["status"], 200);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn lan_http_is_off_for_new_state_and_kept_for_existing_lan_phones() {
        let dir =
            std::env::temp_dir().join(format!("seeagents-remote-lan-{}", uuid::Uuid::new_v4()));
        assert!(!Remote::new(&dir).status().lan_http, "new installs: off");
        // A remote.json from before the switch with a LAN phone keeps working.
        let mut old = Saved::fresh();
        old.lan_http = None;
        old.devices.push(SavedDevice {
            id: hex_id("p_"),
            name: "phone".into(),
            key: pc::b64(&pc::random_bytes::<32>()),
            paired_at: Utc::now(),
            last_seen: None,
            via: "lan".into(),
            lan_ip: None,
            lan_port: None,
        });
        std::fs::write(dir.join(FILE_NAME), serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(Remote::new(&dir).status().lan_http);
        // Without LAN phones it stays off.
        old.lan_http = None;
        old.devices[0].via = "relay".into();
        std::fs::write(dir.join(FILE_NAME), serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(!Remote::new(&dir).status().lan_http);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn pairing_without_lan_http_or_relay_is_refused() {
        let remote = Remote::in_memory();
        assert_eq!(
            remote.start_pairing().await.unwrap_err(),
            RemoteError::LanOff
        );
        assert!(
            !remote.status().enabled && remote.lock().lan.is_none(),
            "no plain-http listener was opened"
        );
    }

    #[test]
    fn retained_text_uses_delivery_privacy() {
        let raw = "person@example.org sk-abcdefghijklmnop";
        let list = json!([{"seq": 1, "at": Utc::now(), "kind": "failed",
            "key": "codex:fixture", "title": raw, "project": raw}]);
        let notice = PhoneEvent {
            kind: "notice",
            data: json!({"notices": list, "push": list}),
            push: true,
            device: None,
        };
        let live = PhoneEvent {
            kind: "live",
            data: json!({"id":"fixture", "provider":"codex", "snap":{
                "user":{"text":raw}, "text":raw, "suggestion":raw,
                "running_tools":[{"name":raw, "message":raw}],
                "approvals":[{"id":"a", "tool":raw, "detail":raw, "project":raw,
                    "questions":[{"question":raw, "header":raw, "multiSelect":false, "other":false, "options":[{"label":raw,"description":raw}]}]}]
            }}),
            push: false,
            device: None,
        };
        let mut settings = crate::settings::Settings::default();
        for (redact, mask, expected) in [
            (false, false, raw),
            (true, false, "[REDACTED] [REDACTED]"),
            (false, true, "[REDACTED] sk-abcdefghijklmnop"),
        ] {
            settings.privacy.redact_secrets = redact;
            settings.privacy.mask = mask;
            let (page, _) = notice.relay_payload("p", false, None, &settings).unwrap();
            let (push, _) = notice.relay_payload("p", true, None, &settings).unwrap();
            for n in [
                &page["data"]["notices"][0],
                &page["data"]["push"][0],
                &push["notices"][0],
            ] {
                assert_eq!(n["title"], expected);
                assert_eq!(n["project"], expected);
                assert_eq!(n["key"], "codex:fixture");
            }
            let (frame, _) = live.relay_payload("p", false, None, &settings).unwrap();
            let snap = &frame["data"]["snap"];
            assert_eq!(snap["text"], expected);
            assert_eq!(snap["approvals"][0]["id"], "a");
            if redact || mask {
                assert!(!snap.to_string().contains("person@"));
            }
        }
    }

    fn waiting_approval(session_id: &str) -> String {
        crate::approvals::open_owned(
            crate::approvals::Ask {
                // Not Codex: a test of its shared server ends every Codex request at once.
                provider: "antigravity",
                session_id,
                tool: "Read",
                detail: None,
                input: &Value::Null,
                questions: None,
                allow_always: false,
                cwd: None,
            },
            Box::new(|_| Box::pin(async { true })),
        )
    }

    #[tokio::test]
    async fn retained_relay_events_respect_current_scope_and_preferences() {
        let remote = Remote::in_memory();
        let mut events = remote.events.subscribe();
        let device = "fixture".to_owned();
        // Only the still-pending approval should survive the disconnection.
        let approval = waiting_approval("waiting");
        let at = Utc::now() - chrono::Duration::minutes(2);
        let notices = json!([
            {"seq":1, "at":at, "kind":"failed", "key":"codex:removed", "title":"fixture"},
            {"seq":2, "at":at, "kind":"done", "key":"antigravity:waiting", "title":"fixture"},
            {"seq":3, "at":at, "kind":"approval", "key":"antigravity:waiting", "approval":"answered", "title":"fixture"},
            {"seq":4, "at":at, "kind":"approval", "key":"antigravity:waiting", "project":"muted", "approval":approval, "title":"fixture"}
        ]);
        remote.notify(PhoneEvent {
            kind: "live",
            data: json!({"provider":"codex","id":"removed"}),
            push: false,
            device: Some(device.clone()),
        });
        remote.notify(PhoneEvent {
            kind: "notice",
            data: json!({ "notices": notices, "push": notices }),
            push: true,
            device: None,
        });
        remote.set_scope(Some(HashSet::from(["antigravity:waiting".into()])));
        let prefs = crate::settings::Settings::default();
        let payload = |event: &PhoneEvent, push, settings: &crate::settings::Settings| {
            event
                .relay_payload(&device, push, remote.scope().as_deref(), settings)
                .map(|(payload, _)| payload)
        };
        let live = events.recv().await.unwrap();
        let notice = events.recv().await.unwrap();
        let event = payload(&notice, false, &prefs).unwrap();
        // The open page lists all notices of a shared session, and none of another.
        let listed = event["data"]["notices"].as_array().unwrap();
        assert_eq!(listed.len(), 3);
        assert!(listed.iter().all(|n| n["key"] == "antigravity:waiting"));
        let list = event["data"]["push"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["approval"], approval);
        let push = payload(&notice, true, &prefs).unwrap();
        // Still waiting, so current.
        assert!(push["ts"].as_i64().unwrap() > at.timestamp_millis());
        assert_eq!(push["notices"].as_array().unwrap().len(), 1);
        assert_eq!(push["notices"][0]["kind"], "approval");

        assert!(payload(&live, false, &prefs).is_none());
        let mut muted = prefs.clone();
        muted.phone_notify.muted_projects.push("Muted".into());
        assert!(payload(&notice, true, &muted).is_none());
        let mut quiet = prefs.clone();
        let hours = &mut quiet.notifications.quiet_hours;
        hours.enabled = true;
        let now = chrono::Local::now();
        hours.start = (now - chrono::Duration::hours(1))
            .format("%H:%M")
            .to_string();
        hours.end = (now + chrono::Duration::hours(1))
            .format("%H:%M")
            .to_string();
        assert!(payload(&notice, true, &quiet).is_none());
        let event = payload(&notice, false, &quiet).unwrap();
        assert_eq!(event["data"]["notices"].as_array().unwrap().len(), 3);
        assert!(event["data"]["push"].as_array().unwrap().is_empty());
        crate::approvals::close_owned(&approval);
        assert!(payload(&notice, true, &prefs).is_none());

        // What happened keeps its time, and is not pushed once the phone would hide it.
        let failed = |minutes| {
            let at = Utc::now() - chrono::Duration::minutes(minutes);
            let list = json!([{"seq":5, "at":at, "kind":"failed", "key":"antigravity:waiting", "title":"fixture"}]);
            let event = PhoneEvent {
                kind: "notice",
                data: json!({ "notices": list, "push": list }),
                push: true,
                device: None,
            };
            (at, event)
        };
        let (at, event) = failed(10);
        let push = payload(&event, true, &prefs).unwrap();
        assert_eq!(push["ts"], at.timestamp_millis());
        assert!(payload(&failed(20).1, true, &prefs).is_none());
        remote.set_scope(Some(HashSet::new()));
        assert!(payload(&event, false, &prefs).is_none());
    }

    fn test_relay(
        remote: &Arc<Remote>,
        away: Arc<std::sync::atomic::AtomicBool>,
    ) -> (
        JoinHandle<()>,
        tokio::sync::mpsc::Receiver<tokio_tungstenite::WebSocketStream<tokio::io::DuplexStream>>,
    ) {
        use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let task = tokio::spawn(relay_loop_with(
            Arc::downgrade(remote),
            "https://relay.example".into(),
            async move || away.load(std::sync::atomic::Ordering::Relaxed),
            move || {
                let tx = tx.clone();
                async move {
                    // Less than one push: dropping the reader fails the next write.
                    let (client, server) = tokio::io::duplex(64);
                    tx.send(WebSocketStream::from_raw_socket(server, Role::Server, None).await)
                        .await
                        .ok()?;
                    Some(WebSocketStream::from_raw_socket(client, Role::Client, None).await)
                }
            },
        ));
        (task, rx)
    }

    #[test]
    fn the_newest_of_several_notices_stays_first() {
        let remote = Remote::in_memory();
        let (device, _) = pair(&remote, &offer_secret(&remote));
        let notify = |titles: &[&str]| {
            let list: Vec<_> = titles
                .iter()
                .map(|t| json!({"kind":"failed", "title":t}))
                .collect();
            remote.notify(PhoneEvent {
                kind: "notice",
                data: json!({ "push": list }),
                push: true,
                device: None,
            });
        };
        let waiting = || -> Vec<String> {
            let list = remote.pending_pushes(&device);
            list.iter()
                .map(|n| n["title"].as_str().unwrap().to_owned())
                .collect()
        };
        notify(&["4", "3", "2", "1"]);
        assert_eq!(waiting(), ["4", "3", "2"]);
        notify(&["6", "5"]);
        assert_eq!(waiting(), ["6", "5", "4"]);
    }

    #[tokio::test(start_paused = true)]
    async fn ordinary_pushes_share_the_approval_window_but_page_events_do_not() {
        use futures_util::StreamExt;
        use tokio::time::{Instant, advance, timeout};
        let remote = Remote::in_memory();
        let (device, key) = pair(&remote, &offer_secret(&remote));
        let (task, mut connections) = test_relay(&remote, Arc::new(true.into()));
        let mut ws = connections.recv().await.unwrap();
        // Finish the initial device announcement before the first live notice.
        ws.next().await.unwrap().unwrap();
        tokio::task::yield_now().await;
        let approval = waiting_approval("request");
        let notify = |seq: u64, kind: &str, session: &str| {
            let list = json!([{"seq":seq, "kind":kind, "at":Utc::now(), "title":session,
                "key":format!("antigravity:{session}"), "approval":(kind == "approval").then_some(&approval)}]);
            remote.notify(PhoneEvent {
                kind: "notice",
                data: json!({"notices":list, "push":list}),
                push: true,
                device: None,
            });
        };
        let mut next = async || loop {
            let msg = timeout(Duration::from_secs(15), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let frame: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            if frame["type"] == "push" || frame["type"] == "event" {
                assert_eq!(frame["device"], device);
                let env = serde_json::from_value(frame["env"].clone()).unwrap();
                break pc::open_json::<Value>(&key, &env).unwrap();
            }
        };
        let start = Instant::now();
        notify(1, "failed", "first");
        assert_eq!(next().await["type"], "notice");
        assert_eq!(next().await["notices"][0]["title"], "first");
        assert!(start.elapsed() < Duration::from_secs(1));
        advance(Duration::from_secs(2)).await;
        notify(2, "approval", "request");
        assert_eq!(next().await["type"], "notice");
        advance(Duration::from_secs(2)).await;
        notify(3, "needs", "other");
        assert_eq!(next().await["type"], "notice");
        assert!(start.elapsed() < Duration::from_secs(5));
        let push = next().await;
        assert_eq!(push["notices"][0]["title"], "request");
        assert_eq!(push["notices"].as_array().unwrap().len(), 1);
        assert!(start.elapsed() > Duration::from_secs(10));
        let second = Instant::now();
        assert_eq!(next().await["notices"][0]["title"], "other");
        assert!(second.elapsed() > Duration::from_secs(10));
        for (i, session) in ["oldest", "older", "newest", "private"].iter().enumerate() {
            notify(4 + i as u64, "failed", session);
            assert_eq!(next().await["type"], "notice");
        }
        assert_eq!(remote.pending_pushes(&device).len(), 3);
        remote.set_scope(Some(HashSet::from([
            "antigravity:older".into(),
            "antigravity:newest".into(),
        ])));
        assert_eq!(next().await["type"], "board");
        let push = next().await;
        assert_eq!(push["notices"].as_array().unwrap().len(), 2);
        assert_eq!(push["notices"][0]["title"], "newest");
        assert_eq!(push["notices"][1]["title"], "older");
        task.abort();
        crate::approvals::close_owned(&approval);
    }

    #[tokio::test(start_paused = true)]
    async fn approval_pushes_fit_one_envelope_per_phone_per_window() {
        use futures_util::StreamExt;
        let remote = Remote::in_memory();
        let (device, key) = pair(&remote, &offer_secret(&remote));
        let mut ids = vec![waiting_approval("private")];
        ids.extend((0..5).map(|_| waiting_approval("batch")));
        for (i, id) in ids.iter().enumerate() {
            let session = if i == 0 { "private" } else { "batch" };
            let notice = json!({"seq":i, "at":Utc::now(), "kind":"approval",
                "key":format!("antigravity:{session}"), "approval":id, "project":"project",
                "title":format!("{i}{}", "한".repeat(119))});
            remote.notify(PhoneEvent {
                kind: "notice",
                data: json!({"push":[notice]}),
                push: true,
                device: None,
            });
        }
        remote.set_scope(Some(HashSet::from(["antigravity:batch".into()])));
        let (task, mut connections) = test_relay(&remote, Arc::new(true.into()));
        let mut ws = connections.recv().await.unwrap();
        let start = tokio::time::Instant::now();
        for expected in [1..5, 5..6] {
            let frame = loop {
                let msg = tokio::time::timeout(Duration::from_secs(15), ws.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let frame: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
                if frame["type"] == "push" {
                    break frame;
                }
            };
            assert_eq!(frame["device"], device);
            assert!(frame["env"].to_string().len() <= 3000);
            let env = serde_json::from_value(frame["env"].clone()).unwrap();
            let data: Value = pc::open_json(&key, &env).unwrap();
            let notices = data["notices"].as_array().unwrap();
            assert_eq!(notices.len(), expected.len());
            if expected.start == 1 {
                assert!(notices.iter().all(|n| n.get("approval").is_none()));
                // Reconnecting must not let the next batch bypass the relay window.
                drop(ws);
                ws = connections.recv().await.unwrap();
            } else {
                assert!(start.elapsed() > Duration::from_secs(10));
            }
            for (n, i) in notices.iter().zip(expected) {
                assert!(n["title"].as_str().unwrap().starts_with(&i.to_string()));
            }
        }
        tokio::task::yield_now().await;
        let pending = remote.pending_pushes(&device);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["approval"], ids[0]);
        task.abort();
        for id in ids {
            crate::approvals::close_owned(&id);
        }
    }

    #[tokio::test]
    async fn approval_survives_live_overflow_once_per_phone() {
        use futures_util::StreamExt;
        let remote = Remote::in_memory();
        let phones = [
            pair(&remote, &offer_secret(&remote)),
            pair(&remote, &offer_secret(&remote)),
        ];
        let away = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (task, mut connections) = test_relay(&remote, away.clone());
        drop(connections.recv().await.unwrap());
        tokio::time::sleep(Duration::from_millis(100)).await;
        let approval = waiting_approval("overflow");
        let list = json!([{"seq":1,"at":Utc::now(),"kind":"approval","key":"antigravity:overflow",
            "approval":approval,"title":"Read file"}]);
        remote.notify(PhoneEvent {
            kind: "notice",
            data: json!({"notices":list, "push":list}),
            push: true,
            device: None,
        });
        for _ in 0..65 {
            remote.notify(PhoneEvent {
                kind: "live",
                data: Value::Null,
                push: false,
                device: Some("another-phone".into()),
            });
        }
        let mut pushed = HashSet::new();
        // First reconnect while active. Next, lose the connection after one push.
        // Only the other phone should get a push on the following connection.
        for expected in [0, 1, 2] {
            away.store(expected > 0, std::sync::atomic::Ordering::Relaxed);
            let mut ws = tokio::time::timeout(Duration::from_secs(8), connections.recv())
                .await
                .unwrap()
                .unwrap();
            let msg = ws.next().await.unwrap().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(msg.to_text().unwrap()).unwrap()["type"],
                "devices"
            );
            // A marker behind the backlog.
            remote.notify(PhoneEvent {
                kind: "board",
                data: json!("end"),
                push: false,
                device: Some(phones[0].0.clone()),
            });
            loop {
                let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let frame: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
                if frame["type"] == "ping" {
                    continue;
                }
                let (device, key) = phones
                    .iter()
                    .find(|(id, _)| frame["device"] == *id)
                    .unwrap();
                let env = serde_json::from_value(frame["env"].clone()).unwrap();
                let data: Value = pc::open_json(key, &env).unwrap();
                if data["data"] == "end" {
                    break;
                }
                if frame["type"] == "push" {
                    assert_eq!(data["notices"][0]["title"], "Read file");
                    assert!(pushed.insert(device));
                    if expected == 1 {
                        break;
                    }
                }
            }
            assert_eq!(pushed.len(), expected);
        }
        task.abort();
        crate::approvals::close_owned(&approval);
    }

    #[tokio::test]
    async fn relay_reconnect_delivers_what_happened_while_offline() {
        use futures_util::StreamExt;
        let remote = Remote::in_memory();
        let s = offer_secret(&remote);
        let (device, key) = pair(&remote, &s);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(relay_loop(
            Arc::downgrade(&remote),
            url.clone(),
            url,
            "d_test".into(),
            "secret".into(),
        ));
        let text = |msg: tokio_tungstenite::tungstenite::Message| -> Value {
            serde_json::from_str(msg.to_text().unwrap()).unwrap()
        };
        // First connection: the relay hears the device list, then goes away.
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let first = text(ws.next().await.unwrap().unwrap());
        assert_eq!(first["type"], "devices");
        drop(ws);
        tokio::time::sleep(Duration::from_millis(500)).await;
        // Something happens while the desktop waits to reconnect.
        remote.notify(PhoneEvent {
            kind: "notice",
            data: json!({ "notices": [{"seq":1,"at":Utc::now(),"kind":"failed","key":"codex:fixture","title":"fixture"}], "push": [] }),
            push: false,
            device: None,
        });
        let (tcp, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let mut kinds = Vec::new();
        while kinds.len() < 2 {
            let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let v = text(frame);
            if v["type"] == "event" {
                assert_eq!(v["device"], device.as_str());
                let env: Envelope = serde_json::from_value(v["env"].clone()).unwrap();
                let event: Value = pc::open_json(&key, &env).unwrap();
                assert_eq!(event["type"], "notice");
            }
            kinds.push(v["type"].as_str().unwrap().to_owned());
        }
        assert_eq!(
            kinds,
            ["devices", "event"],
            "devices first, then the held event"
        );
        task.abort();
    }

    #[tokio::test]
    async fn lan_listener_follows_the_address() {
        let remote = Remote::in_memory();
        let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
        // Off, or not enabled: nothing is opened.
        remote.refresh_lan(Some(loopback)).await;
        assert!(remote.lock().lan.is_none());
        {
            let mut inner = remote.lock();
            inner.saved.enabled = true;
            inner.saved.lan_http = Some(true);
        }
        // Started without a network: no address yet, then one shows up.
        remote.refresh_lan(None).await;
        assert!(remote.lock().lan.is_none());
        remote.refresh_lan(Some(loopback)).await;
        let first = remote.lock().lan.as_ref().map(|lan| lan.addr);
        assert_eq!(first.map(|a| a.ip()), Some(loopback));
        // Same address, or none for a moment: the listener stays as it is.
        remote.refresh_lan(Some(loopback)).await;
        remote.refresh_lan(None).await;
        assert_eq!(remote.lock().lan.as_ref().map(|lan| lan.addr), first);
        // The default route moved (a dock, a VPN), but the address is still this
        // computer's: the phones on it stay connected.
        let other = IpAddr::V6(Ipv6Addr::LOCALHOST);
        remote.refresh_lan(Some(other)).await;
        assert_eq!(remote.lock().lan.as_ref().map(|lan| lan.addr), first);
        // The address is gone (another network, DHCP): the listener moves, and a QR
        // that names the old address stops counting.
        let leave = || {
            let mut inner = remote.lock();
            // TEST-NET-1: never an address of this computer.
            inner.lan.as_mut().unwrap().addr = "192.0.2.1:4748".parse().unwrap();
        };
        remote.make_offer().unwrap();
        leave();
        remote.refresh_lan(Some(other)).await;
        assert_eq!(
            remote.lock().lan.as_ref().map(|lan| lan.addr.ip()),
            Some(other)
        );
        assert!(remote.lock().offer.is_none());
        // Gone with no other to use: nothing stays open on it.
        leave();
        remote.refresh_lan(None).await;
        assert!(remote.lock().lan.is_none());
        remote.shutdown();
    }

    /// A phone paired on the LAN, last seen `minutes` ago on `ip`.
    fn lan_phone(ip: Option<&str>, minutes: i64) -> SavedDevice {
        SavedDevice {
            id: hex_id("p_"),
            name: "phone".into(),
            key: pc::b64(&pc::random_bytes::<32>()),
            paired_at: Utc::now() - chrono::Duration::days(1),
            last_seen: Some(Utc::now() - chrono::Duration::minutes(minutes)),
            via: "lan".into(),
            lan_ip: ip.map(str::to_owned),
            lan_port: None,
        }
    }

    fn lan_remote(devices: Vec<SavedDevice>) -> Arc<Remote> {
        let remote = Remote::in_memory();
        let mut inner = remote.lock();
        inner.saved.enabled = true;
        inner.saved.lan_http = Some(true);
        inner.saved.devices = devices;
        // Stands in for the real watcher, which would look at the board.
        inner.watcher = Some(tokio::spawn(std::future::pending()));
        drop(inner);
        remote
    }

    fn listening_on(remote: &Remote) -> Option<IpAddr> {
        remote.lock().lan.as_ref().map(|lan| lan.addr.ip())
    }

    #[tokio::test]
    async fn the_phone_listener_never_takes_a_port_of_the_previews() {
        // LAN_PORT is taken, and the system offers ports of the previews first.
        let mut offered = previews::PORTS.rev();
        let mut asked = Vec::new();
        let listener = bind_app(|port| {
            asked.push(port);
            let mut next = Vec::new();
            if port == 0 && asked.len() < 5 {
                next.extend(offered.by_ref().take(20));
            }
            async move {
                if port != 0 {
                    return Err(std::io::ErrorKind::AddrInUse.into());
                }
                for at in next {
                    if let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, at)).await {
                        return Ok(listener);
                    }
                }
                loop {
                    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
                    if !previews::PORTS.contains(&listener.local_addr()?.port()) {
                        return Ok(listener);
                    }
                }
            }
        })
        .await
        .unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!previews::PORTS.contains(&port), "{port}");
        assert_eq!(asked, [LAN_PORT, 0, 0, 0, 0]);
    }

    #[test]
    fn addresses_of_paired_phones_are_kept_from_previews() {
        let mut noted = lan_phone(Some("192.168.0.10"), 1);
        noted.lan_port = Some(50001);
        let mut relay = lan_phone(None, 1);
        relay.via = "relay".into();
        let phones = [noted, relay, lan_phone(Some("10.0.0.5"), 1)];
        let ip = |s: &str| s.parse::<IpAddr>().ok();
        let known = previews::Kept {
            ip: ip("192.168.0.10"),
            port: Some(50001),
        };
        assert_eq!(kept_addresses(&phones, false), [known]);
        // Where the system gives out ports of the previews, an unnoted one could be any.
        let unknown = previews::Kept {
            ip: ip("10.0.0.5"),
            port: None,
        };
        assert_eq!(kept_addresses(&phones, true), [known, unknown]);
    }

    #[test]
    fn the_listening_address_is_picked_for_the_paired_phones() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let (wired, wifi, vpn) = ("10.0.0.5", "192.168.0.10", "10.8.0.2");
        let pick = |phones: &[SavedDevice], current: Option<&str>, here: &[&str]| {
            pick_lan(phones, current.map(ip), here.first().map(|s| ip(s)), |a| {
                here.iter().any(|s| ip(s) == a)
            })
            .map(|a| a.to_string())
        };
        let on = |a: &str| Some(a.to_owned());
        // No phone, or one from an earlier version: the address in use, then the route's.
        for phones in [vec![], vec![lan_phone(None, 1)]] {
            assert_eq!(pick(&phones, Some(wifi), &[wired, wifi]), on(wifi));
            assert_eq!(pick(&phones, Some(wifi), &[wired]), on(wired));
            assert_eq!(pick(&phones, None, &[wired, wifi]), on(wired));
            assert_eq!(pick(&phones, Some(wifi), &[]), None);
        }
        // Two phones on two addresses: the one seen last at the start, no move later.
        let two = [lan_phone(Some(wired), 9), lan_phone(Some(wifi), 1)];
        assert_eq!(pick(&two, None, &[vpn, wired, wifi]), on(wifi));
        assert_eq!(pick(&two, Some(wired), &[vpn, wired, wifi]), on(wired));
        assert_eq!(pick(&two, Some(vpn), &[vpn, wired, wifi]), on(wifi));
        assert_eq!(pick(&two, Some(wifi), &[vpn, wired]), on(wired));
        assert_eq!(pick(&two, None, &[vpn]), on(vpn));
        // A phone that was never seen again counts from its pairing.
        let mut new = lan_phone(Some(wired), 0);
        (new.paired_at, new.last_seen) = (Utc::now(), None);
        assert_eq!(
            pick(&[two[1].clone(), new], None, &[wifi, wired]),
            on(wired)
        );
        // What the file names is not listened on unless it is a private LAN address.
        for bad in ["8.8.8.8", "0.0.0.0", "not an address"] {
            assert_eq!(
                pick(
                    &[lan_phone(Some(bad), 1)],
                    None,
                    &[wifi, "8.8.8.8", "0.0.0.0"]
                ),
                on(wifi)
            );
        }
        for bad in ["127.0.0.1", "::1", "::ffff:127.0.0.1", "::", "8.8.8.8"] {
            assert!(!lan_allowed(ip(bad)), "{bad}");
        }
        assert!(lan_allowed(ip(wifi)) && lan_allowed(ip("fd12:3456::1")));
        let mut relay = lan_phone(Some(wired), 1);
        relay.via = "relay".into();
        assert_eq!(pick(&[relay], None, &[wifi, wired]), on(wifi));
    }

    #[test]
    fn a_phones_address_is_saved_only_when_it_changed() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join(FILE_NAME);
        // Written by an earlier version, and with a field only a later one knows.
        let mut old = Saved::fresh();
        old.devices.push(lan_phone(None, 0));
        let id = old.devices[0].id.clone();
        let mut old = serde_json::to_value(&old).unwrap();
        assert!(old["devices"][0].get("lan_ip").is_none());
        old["devices"][0]["later"] = json!("x");
        std::fs::write(&file, old.to_string()).unwrap();

        let remote = Remote::new(&dir);
        let saved = || Remote::new(&dir).lock().saved.devices[0].lan_ip.clone();
        let ip = |s: &str| Some(SocketAddr::new(s.parse().unwrap(), LAN_PORT));
        remote.touch(&id, ip("192.168.0.10"));
        assert_eq!(saved().as_deref(), Some("192.168.0.10"));
        std::fs::write(&file, b"untouched").unwrap();
        remote.touch(&id, ip("192.168.0.10"));
        remote.touch(&id, None);
        assert_eq!(std::fs::read(&file).unwrap(), b"untouched");
        remote.touch(&id, ip("10.0.0.5"));
        assert_eq!(saved().as_deref(), Some("10.0.0.5"));
        remote.touch(&id, Some("10.0.0.5:50001".parse().unwrap()));
        assert_eq!(
            Remote::new(&dir).lock().saved.devices[0].lan_port,
            Some(50001)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn the_listener_returns_to_the_address_a_phone_uses() {
        let dock = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let wifi = IpAddr::V6(Ipv6Addr::LOCALHOST);
        let remote = lan_remote(Vec::new());
        // Undocked: on the Wi-Fi address. Then the dock, where the phone paired, is back.
        remote.refresh_lan(Some(wifi)).await;
        remote.make_offer().unwrap();
        remote.lock().saved.devices = vec![lan_phone(Some("127.0.0.1"), 5)];
        remote.refresh_lan(Some(dock)).await;
        assert_eq!(listening_on(&remote), Some(dock));
        assert!(
            remote.lock().offer.is_none(),
            "its QR named the old address"
        );

        // A second phone on the other address: both are present, so nothing moves and an
        // open QR stays, whichever holds the default route.
        let addr = remote.lock().lan.as_ref().map(|lan| lan.addr);
        remote.make_offer().unwrap();
        remote.lock().saved.devices.push(lan_phone(Some("::1"), 0));
        for route in [Some(wifi), Some(dock), None] {
            remote.refresh_lan(route).await;
            assert_eq!(remote.lock().lan.as_ref().map(|lan| lan.addr), addr);
        }
        assert!(remote.lock().offer.is_some());

        // The phone here is removed: the other one is served.
        remote.lock().saved.devices.remove(0);
        remote.refresh_lan(Some(dock)).await;
        assert_eq!(listening_on(&remote), Some(wifi));
        remote.shutdown();
    }

    #[tokio::test]
    async fn phone_access_resumes_on_the_address_a_phone_uses() {
        let remote = lan_remote(vec![lan_phone(Some("::1"), 5)]);
        remote.enable().await.unwrap();
        assert_eq!(
            listening_on(&remote),
            Some(IpAddr::V6(Ipv6Addr::LOCALHOST)),
            "not the default route's"
        );
        remote.shutdown();
    }

    #[tokio::test]
    async fn a_pairing_offer_never_names_an_address_that_is_gone() {
        let remote = Remote::in_memory();
        remote
            .start_pairing_on(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .await
            .unwrap();
        let gone: SocketAddr = "192.0.2.1:4748".parse().unwrap();
        remote.lock().lan.as_mut().unwrap().addr = gone;
        // With or without a network on the computer that runs this test.
        match remote.start_pairing().await {
            Ok(offer) => assert_ne!(offer.address, gone.to_string()),
            Err(e) => assert_eq!(e, RemoteError::NoLanAddress),
        }
        remote.shutdown();
    }

    /// A tunnel that outlived the app is ended at the next start, also with phone access off.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_tunnel_left_behind_is_ended_while_phone_access_is_off() {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let mut left = std::process::Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = left.id();
        let started = crate::sessions::owned::registry::start_time(pid).unwrap();
        let note = dir.path().join("phone-direct/tailscale.json");
        std::fs::create_dir_all(note.parent().unwrap()).unwrap();
        std::fs::write(&note, json!({ "pid": pid, "started": started }).to_string()).unwrap();
        let reaper = std::thread::spawn(move || left.wait());
        let remote = Remote::new(dir.path());
        assert!(!remote.status().enabled);
        remote.end_left_over_tunnel().await;
        assert!(!reaper.join().unwrap().unwrap().success(), "it was ended");
        assert!(!note.exists());
    }

    /// The whole way with a stand-in for the `tailscale` command: signed out, waiting for
    /// approval, public, a phone paired through the relay in this app, and off again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_phone_pairs_directly_and_turning_it_off_ends_the_public_address() {
        use std::os::unix::fs::PermissionsExt;
        static TOOL: OnceLock<PathBuf> = OnceLock::new();
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        // Like the macOS command, a shell script with the real program as its child.
        std::fs::write(
            at("tailscale"),
            r#"#!/bin/sh
d=$(dirname "$0")
case "$1" in
  status)
    if [ -f "$d/up" ]; then state=Running; else state=NeedsLogin; fi
    echo "{\"BackendState\":\"$state\",\"Self\":{\"DNSName\":\"mac.tail12.ts.net.\"}}" ;;
  serve) cat "$d/serve.json" 2>/dev/null || echo '{}' ;;
  funnel)
    sh -c '
      trap "rm -f \"$1/serve.json\"; exit 0" TERM
      if [ ! -f "$1/approved" ]; then
        echo "To enable, visit: https://login.tailscale.com/f/funnel?node=n1"
        while [ ! -f "$1/approved" ]; do sleep 0.1; done
      fi
      echo "{\"Foreground\":{\"a\":{\"TCP\":{\"443\":{\"HTTPS\":true}},\"Web\":{\"mac.tail12.ts.net:443\":{\"Handlers\":{\"/\":{\"Proxy\":\"$2\"}}}},\"AllowFunnel\":{\"mac.tail12.ts.net:443\":true}}}}" > "$1/serve.tmp"
      mv "$1/serve.tmp" "$1/serve.json"
      while :; do sleep 0.1; done
    ' sh "$d" "$3"
    true ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(at("tailscale"), std::fs::Permissions::from_mode(0o755)).unwrap();
        TOOL.set(at("tailscale")).unwrap();

        let remote = Remote::new(&at("data"));
        remote.tailscale.set(|| TOOL.get().cloned()).unwrap();
        let reach = async |want: &str| {
            for _ in 0..200 {
                let seen = serde_json::to_value(remote.status().direct).unwrap();
                if seen["state"] == want {
                    return seen;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("never {want}: {:?}", remote.status().direct);
        };

        remote.set_direct(true).await.unwrap();
        assert!(remote.status().enabled);
        reach("not_running").await;
        assert_eq!(
            remote.make_offer().unwrap_err(),
            RemoteError::DirectNotReady
        );

        std::fs::write(at("up"), "").unwrap();
        let seen = reach("needs_approval").await;
        assert_eq!(
            seen["approve_url"],
            "https://login.tailscale.com/f/funnel?node=n1"
        );

        std::fs::write(at("approved"), "").unwrap();
        // Published, but a phone could not open it yet: no QR.
        let seen = reach("opening").await;
        assert_eq!(seen["url"], "https://mac.tail12.ts.net");
        assert_eq!(
            remote.make_offer().unwrap_err(),
            RemoteError::DirectNotReady
        );
        std::fs::write(at("reachable"), "").unwrap();
        assert_eq!(reach("ready").await["confirmed"], true);
        // What a task of an earlier turning-on still says changes nothing.
        remote.set_direct_state(u64::MAX, direct::State::PortBusy);
        assert!(remote.take_tunnel(u64::MAX).is_none());
        reach("ready").await;
        for _ in 0..100 {
            if remote.lock().outside_up() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let offer = remote.make_offer().unwrap();
        assert!(offer.url.starts_with("https://mac.tail12.ts.net/#p="));
        let p = offer.url.split("p=").nth(1).unwrap();
        let secret = pc::unb64(p.split('&').next().unwrap()).unwrap();
        let (desktop, local) = {
            let inner = remote.lock();
            let (_, local) = inner.direct.address.clone().unwrap();
            (inner.saved.desktop_id.clone(), local)
        };
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let pair = |id: &str| {
            http.post(format!("http://{local}/v1/pair/{id}"))
                .json(&json!({"proof": pc::pair_proof(&secret), "name": "Phone"}))
                .send()
        };
        // Somebody else's computer is not served here.
        let other = format!("d_{}", "0".repeat(32));
        assert_eq!(pair(&other).await.unwrap().status(), 503);
        let paired = pair(&desktop).await.unwrap();
        assert_eq!(paired.status(), 200);
        let body: Value = paired.json().await.unwrap();
        assert_eq!(remote.status().devices[0].id, body["device_id"]);

        remote.disable().unwrap();
        for _ in 0..100 {
            if !at("serve.json").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!at("serve.json").exists(), "the public address ended");
        assert!(pair(&desktop).await.is_err(), "nothing listens any more");
        // Off means off: a new QR alone does not publish anything again. The port is kept.
        assert!(!remote.status().direct.on);
        assert_eq!(remote.direct_port(), Some(443));
        // Nor does a file that says otherwise.
        remote.lock().saved.direct = true;
        let saved = remote.lock().saved.clone();
        Remote::write_file(&at("data").join(FILE_NAME), &saved).unwrap();
        assert!(!Remote::new(&at("data")).status().direct.on);
    }

    #[tokio::test]
    async fn direct_access_and_a_relay_replace_each_other() {
        let remote = Remote::in_memory();
        remote
            .set_relay(Some("https://relay.example".into()))
            .unwrap();
        remote.set_direct(true).await.unwrap();
        assert!(remote.status().direct.on);
        assert_eq!(
            remote.make_offer().unwrap_err(),
            RemoteError::DirectNotReady
        );
        // Off again: back to the relay that was set.
        remote.set_direct(false).await.unwrap();
        assert!(remote.status().enabled);
        assert_eq!(
            remote.make_offer().unwrap().address,
            "https://relay.example"
        );
        remote.set_direct(true).await.unwrap();
        remote
            .set_relay(Some("https://other.example".into()))
            .unwrap();
        assert!(!remote.status().direct.on);
        // With nothing else to connect to, off is off.
        remote.set_relay(None).unwrap();
        remote.set_direct(true).await.unwrap();
        remote.set_direct(false).await.unwrap();
        assert!(!remote.status().enabled);
        remote.shutdown();
    }

    #[test]
    fn state_survives_a_restart_with_private_permissions() {
        let dir = std::env::temp_dir().join(format!("seeagents-remote-{}", uuid::Uuid::new_v4()));
        let remote = Remote::new(&dir);
        remote.lock().saved.relay_url = Some("https://relay.example".into());
        let s = offer_secret(&remote);
        let (id, key) = pair(&remote, &s);
        let desktop = remote.lock().saved.desktop_id.clone();
        drop(remote);
        let again = Remote::new(&dir);
        assert_eq!(again.lock().saved.desktop_id, desktop);
        assert_eq!(again.device_key(&id), Some(key));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE_NAME))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unreadable_state_is_preserved_and_remains_disabled() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), b"invalid").unwrap();
        let remote = Remote::new(&dir);
        assert_eq!(remote.status().error, Some(RemoteError::Storage.code()));
        assert_eq!(remote.set_relay(None), Err(RemoteError::Storage));
        assert_eq!(std::fs::read(dir.join(FILE_NAME)).unwrap(), b"invalid");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn revocation_can_be_retried_after_a_storage_failure() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let remote = Remote::new(&dir);
        let (id, _) = pair(&remote, &offer_secret(&remote));
        let file = dir.join(FILE_NAME);
        std::fs::rename(&file, dir.join("saved")).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert_eq!(remote.revoke(&id), Err(RemoteError::Storage));
        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(dir.join("saved"), &file).unwrap();
        assert_eq!(remote.revoke(&id), Ok(true));
        assert!(Remote::new(&dir).device_key(&id).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn replay_limits_preserve_previous_ids_until_expiry() {
        let start = Instant::now();
        let mut bucket = DeviceReplay::default();
        for i in 0..MAX_ACTIVE_IDS {
            let at = start + Duration::from_secs((i / MAX_REQUESTS_PER_SECOND) as u64);
            bucket.reserve(&i.to_string(), at).unwrap();
            if i == MAX_REQUESTS_PER_SECOND - 1 {
                assert_eq!(
                    bucket.reserve("burst", at),
                    Err(StatusCode::TOO_MANY_REQUESTS)
                );
            }
        }
        let later = start + REPLAY_WINDOW - Duration::from_millis(1);
        assert_eq!(
            bucket.reserve("new", later),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        assert_eq!(bucket.reserve("0", later), Err(StatusCode::UNAUTHORIZED));
        bucket.reserve("0", start + REPLAY_WINDOW).unwrap();
    }

    #[tokio::test]
    async fn writes_are_reserved_before_dispatch_and_across_restart() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let remote = Remote::new(&dir);
        let (id, key) = pair(&remote, &offer_secret(&remote));
        let write = rpc(
            &key,
            "POST",
            "/api/attachments",
            Utc::now().timestamp_millis(),
            "write",
        );
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = hits.clone();
        let router = Router::new().route(
            "/api/attachments",
            post(move || {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async { StatusCode::NO_CONTENT }
            }),
        );
        let addr = "127.0.0.1:4747".parse().unwrap();
        remote.lock().dispatch = Some((router.clone(), addr));
        let _ = remote.handle_rpc(&id, &write, Via::Relay).await.unwrap();
        let again = Remote::new(&dir);
        again.lock().dispatch = Some((router, addr));
        assert_eq!(
            again.handle_rpc(&id, &write, Via::Relay).await.unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn oversized_phone_response_is_an_error_not_an_empty_success() {
        let remote = Remote::in_memory();
        remote.lock().dispatch = Some((
            Router::new().route(
                "/api/sessions/codex/synthetic/events",
                get(|| async { "x".repeat(MAX_RESPONSE_BODY + 1) }),
            ),
            "127.0.0.1:4747".parse().unwrap(),
        ));
        let (status, body) = remote
            .dispatch("GET", "/api/sessions/codex/synthetic/events", Value::Null)
            .await;
        assert_eq!(status, 502);
        assert_eq!(body["error"], "response_too_large");
    }

    #[tokio::test]
    async fn settings_only_return_phone_preferences() {
        let remote = Remote::in_memory();
        remote.lock().dispatch = Some((Router::new().route("/api/settings", get(|| async {
            Json(json!({"language":"ko", "theme":"dark", "privacy":{"localSessionsOnly":true},
                "phoneSessions":["claude:private"], "externalNotify":{"url":"fixture"}, "unknown":"private"}))
        })), "127.0.0.1:4747".parse().unwrap()));
        let (code, prefs) = remote
            .dispatch("GET", "/api/settings?x=1", Value::Null)
            .await;
        assert_eq!(code, 200);
        assert_eq!(
            prefs,
            json!({"language":"ko", "theme":"dark", "privacy":{"localSessionsOnly":true}})
        );
    }

    #[tokio::test]
    async fn phone_layout_omits_desktop_terminals() {
        let remote = Remote::in_memory();
        remote.lock().dispatch = Some((Router::new().route("/api/settings", get(|| async {
            Json(json!({"layout":{"panes":[{"provider":"terminal","id":"term-a","cwd":"/fixture/private"},{"provider":"claude","id":"abc"}],"focus":1,"rows":[2],"sizes":[10000],"heights":[5000,5000]}}))
        })), "127.0.0.1:4747".parse().unwrap()));
        let (code, prefs) = remote.dispatch("GET", "/api/settings", Value::Null).await;
        assert_eq!(code, 200);
        assert_eq!(
            prefs["layout"]["panes"],
            json!([{"provider":"claude","id":"abc"}])
        );
        assert_eq!(prefs["layout"]["focus"], 0);
        assert_eq!(prefs["layout"]["rows"], json!([]));
    }

    #[tokio::test]
    async fn offers_only_work_on_the_issued_transport_and_relay() {
        let remote = Remote::in_memory();
        let secret = offer_secret(&remote);
        let proof = pc::pair_proof(&secret);
        // Both paths are available, but this QR named the relay.
        let lan = remote
            .listen(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .await
            .unwrap();
        remote.lock().saved.lan_http = Some(true);
        remote.lock().lan = Some(lan);
        assert_eq!(
            remote.redeem(&proof, "other", Via::Lan, None).unwrap_err(),
            RemoteError::BadCode
        );
        assert_eq!(
            remote
                .redeem(&proof, "other", Via::Relay, Some("https://other.example"))
                .unwrap_err(),
            RemoteError::BadCode
        );
        assert!(
            remote
                .redeem(&proof, "ok", Via::Relay, Some("https://relay.example"))
                .is_ok()
        );
        let offer = remote.make_offer().unwrap();
        assert_eq!(offer.via, "lan");
        let secret = pc::unb64(
            offer
                .url
                .split("p=")
                .nth(1)
                .unwrap()
                .split('&')
                .next()
                .unwrap(),
        )
        .unwrap();
        let proof = pc::pair_proof(&secret);
        assert_eq!(
            remote
                .redeem(&proof, "other", Via::Relay, Some("https://relay.example"))
                .unwrap_err(),
            RemoteError::BadCode
        );
        assert!(remote.redeem(&proof, "ok", Via::Lan, None).is_ok());
    }

    #[tokio::test]
    async fn lan_flow_over_http() {
        let remote = Remote::in_memory();
        remote.lock().dispatch = Some((
            Router::new().route(
                "/api/board",
                get(|| async { Json(json!({ "groups": {} })) }),
            ),
            "127.0.0.1:4747".parse().unwrap(),
        ));
        let offer = remote
            .start_pairing_on("127.0.0.1".parse().unwrap())
            .await
            .unwrap();
        let base = format!("http://{}", offer.address);
        let secret = pc::unb64(
            offer
                .url
                .split("p=")
                .nth(1)
                .unwrap()
                .split('&')
                .next()
                .unwrap(),
        )
        .unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();

        // Writes need the marker; foreign Host is refused.
        let r = http
            .post(format!("{base}/m/api/pair"))
            .json(&json!({ "proof": pc::pair_proof(&secret) }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403);
        let r = http
            .get(format!("{base}/m/api/events?device=x"))
            .header("host", "evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403);

        let r = http
            .post(format!("{base}/m/api/pair"))
            .header("x-seeagents", "1")
            .json(&json!({ "proof": pc::pair_proof(&secret), "name": "QA" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let v: Value = r.json().await.unwrap();
        let device = v["device_id"].as_str().unwrap().to_owned();
        let boxed: Envelope = serde_json::from_value(v["box"].clone()).unwrap();
        let k: Value = pc::open_json(&pc::pair_wrap(&secret), &boxed).unwrap();
        let key = pc::key_from_b64(k["device_key"].as_str().unwrap()).unwrap();
        // Pairing notes the address; a phone from before that gets it with a request.
        let noted = remote.lock().saved.devices[0].lan_ip.take();
        assert_eq!(noted.as_deref(), Some("127.0.0.1"));

        let env = rpc(
            &key,
            "GET",
            "/api/board",
            Utc::now().timestamp_millis(),
            "a1",
        );
        let r = http
            .post(format!("{base}/m/api/rpc"))
            .header("x-seeagents", "1")
            .json(&json!({ "device": device, "env": env }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let v: Value = r.json().await.unwrap();
        let out: Value =
            pc::open_json(&key, &serde_json::from_value(v["env"].clone()).unwrap()).unwrap();
        assert_eq!(out["status"], 200);
        assert!(out["body"]["groups"].is_object());
        assert_eq!(remote.lock().saved.devices[0].lan_ip, noted);

        // Event streams need a fresh proof sealed with the device key.
        let proof = |rid: &str, purpose: &str| {
            let env = pc::seal_json(
                &key,
                &json!({ "ts": Utc::now().timestamp_millis(), "rid": rid, "purpose": purpose }),
            );
            format!(
                "{base}/m/api/events?device={device}&n={}&c={}",
                env.n, env.c
            )
        };
        let r = http
            .get(format!("{base}/m/api/events?device={device}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401, "a device id alone is not enough");
        let wrong_key = pc::seal_json(
            &pc::random_bytes::<32>(),
            &json!({ "ts": Utc::now().timestamp_millis(), "rid": "w", "purpose": "events" }),
        );
        let r = http
            .get(format!(
                "{base}/m/api/events?device={device}&n={}&c={}",
                wrong_key.n, wrong_key.c
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401);
        let r = http.get(proof("e0", "rpc")).send().await.unwrap();
        assert_eq!(r.status(), 401, "wrong purpose");
        let first_url = proof("e1", "events");
        let mut open = Vec::new();
        let r = http.get(&first_url).send().await.unwrap();
        assert_eq!(r.status(), 200);
        open.push(r);
        let r = http.get(&first_url).send().await.unwrap();
        assert_eq!(r.status(), 401, "a proof works once");
        for i in 2..=MAX_LAN_STREAMS_PER_DEVICE {
            let r = http
                .get(proof(&format!("e{i}"), "events"))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
            open.push(r);
        }
        // Over the cap, the phone's fresh stream replaces its oldest (which may be
        // half-open after sleep or a network change) instead of a 429.
        let r = http.get(proof("over", "events")).send().await.unwrap();
        assert_eq!(r.status(), 200, "a new stream replaces the phone's oldest");
        let mut oldest = open.remove(0);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), oldest.chunk())
                .await
                .unwrap()
                .unwrap()
                .is_none(),
            "the replaced stream ends"
        );
        open.push(r);
        assert_eq!(
            remote
                .lan_streams
                .lock()
                .unwrap()
                .counts
                .get(&format!("dev:{device}")),
            Some(&MAX_LAN_STREAMS_PER_DEVICE),
            "streams per phone stay capped"
        );
        drop(open.pop());
        tokio::time::sleep(Duration::from_millis(100)).await;
        let r = http.get(proof("again", "events")).send().await.unwrap();
        assert_eq!(r.status(), 200, "a closed stream frees its slot");
        drop(r);
        drop(open);

        // Nothing of the loopback API is reachable here.
        for path in [
            "/api/board",
            "/api/settings",
            "/m/api/board",
            "/m/api/whatever",
        ] {
            let r = http.get(format!("{base}{path}")).send().await.unwrap();
            assert_ne!(r.status(), 200, "{path}");
        }
        // Too large a body.
        let big = "x".repeat(MAX_BODY + 10);
        let r = http
            .post(format!("{base}/m/api/rpc"))
            .header("x-seeagents", "1")
            .body(big)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 413);

        let mut events = http.get(proof("last", "events")).send().await.unwrap();
        let revision = remote.lock().lan_revision;
        remote.set_lan_http(false).await.unwrap();
        assert!(remote.device_key_on(&device, Via::Lan).is_none());
        assert_eq!(remote.enable_at(revision).await, Err(RemoteError::Closed));
        assert!(
            tokio::time::timeout(Duration::from_secs(1), events.chunk())
                .await
                .unwrap()
                .unwrap()
                .is_none()
        );
        remote.shutdown();
        assert!(remote.lock().dispatch.is_none());

        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            http.get(format!("{base}/m/api/events?device={device}"))
                .send()
                .await
                .is_err()
        );
    }
}
