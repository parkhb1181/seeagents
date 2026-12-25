//! Dev servers of this computer on a paired phone (docs/REMOTE-PROTOCOL.md, "Previews").
//!
//! For every port the user allows, a separate HTTP listener opens on an address the phone
//! reaches directly (Tailscale, or the Wi-Fi when plain HTTP is allowed there) and passes
//! requests on to `127.0.0.1:<port>` / `[::1]:<port>`, never anywhere else. The relay
//! carries none of it.
//!
//! - Nothing is open by default, and everything is in memory: a restart closes it all.
//! - Only this computer can allow a port. A paired phone trades its encrypted RPC for a
//!   single-use ticket, and the ticket for a cookie of this one listener.
//! - The listeners have ports of their own ([`PORTS`]), because the web app keeps its device
//!   key in the browser's storage for its origin: a page of a dev server must never be
//!   served from an address the app had, nor the app from one a page had.
//! - Each connection is one task of its listener, so ending a preview (or removing the
//!   phone) cuts running streams and WebSockets at once.

use crate::{
    i18n::Lang,
    phone_crypto as pc,
    remote::{Remote, peer_allowed},
};
use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use hyper::{
    body::{Frame, Incoming, SizeHint},
    upgrade::OnUpgrade,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    convert::Infallible,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    ops::RangeInclusive,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, Weak},
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Notify, OwnedSemaphorePermit, Semaphore},
    task::{JoinHandle, JoinSet},
};

/// The ports of the preview listeners. The phone listener never takes one of these.
pub const PORTS: RangeInclusive<u16> = 48100..=48199;
/// Allowed ports at the same time.
pub const MAX_PREVIEWS: usize = 10;
const TICKET_TTL: Duration = Duration::from_secs(60);
const OPEN_PATH: &str = "/__seeagents_open";
const COOKIE_PREFIX: &str = "seeagents_preview_";
/// Unspent tickets, and browsers signed in, per phone and preview.
const MAX_PER_DEVICE: usize = 8;
/// Open connections in all previews, and of one address.
const MAX_CONNECTIONS: usize = 128;
const MAX_CONNECTIONS_PER_PEER: usize = 48;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// For the headers of a request, also between two requests on one connection.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// For the headers of an answer: a first page can be compiled before it is sent.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(300);
/// The computer may sleep, which stops the timers: the clock is looked at this often.
const CLOCK_CHECK: Duration = Duration::from_secs(5);

/// How a phone reaches an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Tailnet,
    Lan,
}

impl Kind {
    fn allows_peer(self, ip: IpAddr) -> bool {
        match self {
            Kind::Tailnet => in_tailnet(ip),
            Kind::Lan => peer_allowed(ip),
        }
    }
}

/// 100.64.0.0/10 and fd7a:115c:a1e0::/48, the addresses Tailscale gives out.
fn in_tailnet(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64,
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// May a preview listen on this address? Never on loopback or on all addresses.
#[cfg_attr(test, allow(dead_code))]
fn usable(kind: Kind, ip: IpAddr) -> bool {
    let plain = ip.to_canonical();
    !plain.is_loopback() && !plain.is_unspecified() && kind.allows_peer(plain)
}

fn is_tailscale(interface: &str, macos: bool) -> bool {
    let name = interface.to_ascii_lowercase();
    name.starts_with(if macos { "utun" } else { "tailscale" })
}

/// This computer's Tailscale address, IPv4 before IPv6.
fn tailnet_address(interfaces: &[(String, Vec<IpAddr>)], macos: bool) -> Option<IpAddr> {
    let mut found: Vec<IpAddr> = interfaces
        .iter()
        .filter(|(name, _)| is_tailscale(name, macos))
        .flat_map(|(_, ips)| ips.iter().copied())
        .filter(|ip| usable(Kind::Tailnet, *ip))
        .collect();
    found.sort_by_key(IpAddr::is_ipv6);
    found.first().copied()
}

/// What previews need to know about phone access ([`Remote::preview_basis`]).
pub(crate) struct Basis {
    pub enabled: bool,
    pub phones: usize,
    /// The address of the phone listener, while plain HTTP on the LAN is allowed.
    pub lan: Option<IpAddr>,
    /// Addresses under which a browser may hold the app's device key.
    pub kept: Vec<Kept>,
}

/// An address the web app was served from. `None` is "not known": any on the LAN, any port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Kept {
    pub ip: Option<IpAddr>,
    pub port: Option<u16>,
}

impl Kept {
    fn may_be_on(&self, ip: IpAddr) -> bool {
        self.ip.map_or(peer_allowed(ip), |kept| kept == ip)
    }

    fn covers(&self, ip: IpAddr, port: u16) -> bool {
        self.may_be_on(ip) && self.port.is_none_or(|kept| kept == port)
    }
}

/// The app may have been served from any port of this address.
fn unknown_port(kept: &[Kept], ip: IpAddr) -> bool {
    kept.iter().any(|k| k.port.is_none() && k.may_be_on(ip))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewError {
    BadRequest,
    PhoneOff,
    NoPhone,
    /// SeeAgents or an agent listens there.
    PortRefused,
    /// Who listens there cannot be told.
    PortsUnknown,
    TooMany,
    /// The port is not allowed (any more).
    NotAllowed,
}

impl PreviewError {
    pub fn code(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::PhoneOff => "preview_phone_off",
            Self::NoPhone => "preview_no_phone",
            Self::PortRefused => "preview_port_refused",
            Self::PortsUnknown => "preview_ports_unknown",
            Self::TooMany => "too_many_previews",
            Self::NotAllowed => "preview_not_allowed",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::BadRequest => "Choose a port and 1, 8 or 24 hours.",
            Self::PhoneOff => "Phone access is off.",
            Self::NoPhone => "No phone is paired.",
            Self::PortRefused => "SeeAgents or an agent uses this port.",
            Self::PortsUnknown => {
                "Cannot tell which program uses this port. On Linux, install lsof."
            }
            Self::TooMany => "Too many dev servers are open to phones. End one first.",
            Self::NotAllowed => "This port is not open to phones.",
        }
    }

    pub fn status(self) -> StatusCode {
        match self {
            Self::BadRequest => StatusCode::BAD_REQUEST,
            Self::NotAllowed => StatusCode::NOT_FOUND,
            _ => StatusCode::CONFLICT,
        }
    }
}

/// One allowed port, as the computer and its phones list it.
#[derive(Debug, Clone, Serialize)]
pub struct PreviewView {
    pub port: u16,
    pub ends_at: DateTime<Utc>,
    pub addresses: Vec<AddressView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AddressView {
    pub kind: Kind,
    /// `ip:port`, as in the address bar.
    pub address: String,
}

/// `GET /api/previews`: what is open, and what a new one would need.
#[derive(Debug, Serialize)]
pub struct Overview {
    pub phone_access: bool,
    pub phones: usize,
    /// How phones could reach a preview now.
    pub kinds: Vec<Kind>,
    /// A phone paired by an earlier version keeps its key under this computer's Wi-Fi
    /// address, at a port that was not noted: no page is served there.
    pub lan_blocked: bool,
    pub max: usize,
    pub previews: Vec<PreviewView>,
}

/// Aborts its task when dropped.
struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Ticket {
    hash: [u8; 32],
    device: String,
    expires: Instant,
}

/// A browser that spent a ticket. Dropping it cuts its connections.
struct Session {
    hash: [u8; 32],
    device: String,
    connections: HashMap<u64, Arc<Notify>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        for cut in self.connections.values() {
            cut.notify_one();
        }
    }
}

struct Listener {
    kind: Kind,
    addr: SocketAddr,
    _task: Task,
}

struct Preview {
    /// Tells it from an earlier preview of the same port.
    id: u64,
    ends: Instant,
    ends_at: DateTime<Utc>,
    listeners: Vec<Listener>,
    tickets: Vec<Ticket>,
    sessions: Vec<Session>,
    _timer: Task,
}

impl Preview {
    /// Time left. A clock set back does not give more, a computer that slept no less.
    fn left(&self) -> Duration {
        let clock = (self.ends_at - Utc::now()).to_std().unwrap_or_default();
        self.ends
            .saturating_duration_since(Instant::now())
            .min(clock)
    }

    fn over(&self) -> bool {
        self.left().is_zero()
    }

    fn view(&self, port: u16) -> PreviewView {
        PreviewView {
            port,
            ends_at: self.ends_at,
            addresses: self
                .listeners
                .iter()
                .map(|l| AddressView {
                    kind: l.kind,
                    address: l.addr.to_string(),
                })
                .collect(),
        }
    }

    fn session(&mut self, secrets: &[&str]) -> Option<&mut Session> {
        let hashes: Vec<[u8; 32]> = secrets.iter().map(|s| digest(s)).collect();
        self.sessions
            .iter_mut()
            .find(|s| hashes.iter().any(|h| pc::same(h, &s.hash)))
    }
}

fn digest(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

#[derive(Default)]
struct Inner {
    open: BTreeMap<u16, Preview>,
    next_id: u64,
}

/// The allowed ports of one server.
pub(crate) struct Previews {
    inner: Mutex<Inner>,
    /// One look at the addresses at a time.
    refreshing: tokio::sync::Mutex<()>,
    slots: Arc<Semaphore>,
    peers: Arc<Mutex<HashMap<IpAddr, usize>>>,
    /// Tests listen on loopback, and never look at this computer's interfaces or processes.
    #[cfg(test)]
    fixed: Mutex<Vec<(Kind, IpAddr)>>,
    #[cfg(test)]
    agents: Mutex<Vec<u16>>,
}

impl Previews {
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::default(),
            refreshing: tokio::sync::Mutex::default(),
            slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            peers: Arc::default(),
            #[cfg(test)]
            fixed: Mutex::default(),
            #[cfg(test)]
            agents: Mutex::default(),
        }
    }

    // What leaves the maps is dropped after the lock is released: a connection that ends
    // takes the lock itself.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// End every preview (phone access was turned off, or the server stops).
    pub(crate) fn close_all(&self) {
        let gone = std::mem::take(&mut self.lock().open);
        drop(gone);
    }

    /// End one preview.
    pub(crate) fn end(&self, port: u16) -> bool {
        let gone = self.lock().open.remove(&port);
        gone.is_some()
    }

    /// The phone was removed: its tickets and browsers go, those of others stay.
    pub(crate) fn drop_device(&self, device: &str) {
        let mut gone = Vec::new();
        for preview in self.lock().open.values_mut() {
            preview.tickets.retain(|t| t.device != device);
            gone.extend(preview.sessions.extract_if(.., |s| s.device == device));
        }
        drop(gone);
    }

    /// Plain HTTP on the LAN was turned off.
    pub(crate) fn close_lan(&self) {
        let mut gone = Vec::new();
        for preview in self.lock().open.values_mut() {
            gone.extend(preview.listeners.extract_if(.., |l| l.kind == Kind::Lan));
        }
        drop(gone);
    }

    pub(crate) fn views(&self) -> Vec<PreviewView> {
        let inner = self.lock();
        inner
            .open
            .iter()
            .filter(|(_, p)| !p.over())
            .map(|(port, p)| p.view(*port))
            .collect()
    }

    /// Whether a preview waits for an address to listen on.
    pub(crate) fn awaits_address(&self) -> bool {
        self.lock().open.values().any(|p| p.listeners.is_empty())
    }

    /// A single-use ticket for one phone and one port.
    pub(crate) fn ticket(
        &self,
        device: &str,
        port: u16,
    ) -> Result<(String, PreviewView), PreviewError> {
        let mut inner = self.lock();
        let preview = inner
            .open
            .get_mut(&port)
            .filter(|p| !p.over())
            .ok_or(PreviewError::NotAllowed)?;
        let now = Instant::now();
        preview.tickets.retain(|t| t.expires > now);
        let mine = |t: &Ticket| t.device == device;
        if preview.tickets.iter().filter(|t| mine(t)).count() >= MAX_PER_DEVICE
            && let Some(oldest) = preview.tickets.iter().position(mine)
        {
            preview.tickets.remove(oldest);
        }
        let secret = pc::b64(&pc::random_bytes::<32>());
        preview.tickets.push(Ticket {
            hash: digest(&secret),
            device: device.to_owned(),
            expires: now + TICKET_TTL,
        });
        Ok((secret, preview.view(port)))
    }

    /// Spend a ticket: the cookie's secret, or `None` within when the browser already has
    /// a valid cookie of the same phone.
    fn spend(
        &self,
        remote: &Remote,
        gate: &Gate,
        ticket: &str,
        cookies: &[&str],
    ) -> Option<Option<String>> {
        let mut evicted = None;
        let spent = {
            let mut inner = self.lock();
            let preview = gate.preview(&mut inner)?;
            let hash = digest(ticket);
            let at = preview
                .tickets
                .iter()
                .position(|t| pc::same(&t.hash, &hash))?;
            let ticket = preview.tickets.remove(at);
            if ticket.expires <= Instant::now() {
                return None;
            }
            if preview
                .session(cookies)
                .is_some_and(|s| s.device == ticket.device)
            {
                (ticket.device, None)
            } else {
                let mine = |s: &Session| s.device == ticket.device;
                if preview.sessions.iter().filter(|s| mine(s)).count() >= MAX_PER_DEVICE
                    && let Some(oldest) = preview.sessions.iter().position(mine)
                {
                    evicted = Some(preview.sessions.remove(oldest));
                }
                let secret = pc::b64(&pc::random_bytes::<32>());
                preview.sessions.push(Session {
                    hash: digest(&secret),
                    device: ticket.device.clone(),
                    connections: HashMap::new(),
                });
                (ticket.device, Some(secret))
            }
        };
        drop(evicted);
        remote
            .preview_device(&spent.0, gate.kind)
            .then_some(spent.1)
    }

    /// Is this request from a browser that spent a ticket, of a phone still paired? Its
    /// connection is noted, to be cut when that ends.
    fn authorized(
        &self,
        remote: &Remote,
        gate: &Gate,
        cookies: &[&str],
        connection: Option<(u64, &Arc<Notify>)>,
    ) -> bool {
        let device = {
            let mut inner = self.lock();
            let Some(session) = gate
                .preview(&mut inner)
                .and_then(|preview| preview.session(cookies))
            else {
                return false;
            };
            if let Some((id, cut)) = connection {
                session.connections.insert(id, Arc::clone(cut));
            }
            session.device.clone()
        };
        // After it was noted: a phone removed meanwhile cuts it, or is seen here.
        remote.preview_device(&device, gate.kind)
    }

    fn forget_connection(&self, port: u16, connection: u64) {
        if let Some(preview) = self.lock().open.get_mut(&port) {
            for session in &mut preview.sessions {
                session.connections.remove(&connection);
            }
        }
    }

    fn next_id(&self) -> u64 {
        let mut inner = self.lock();
        inner.next_id += 1;
        inner.next_id
    }

    async fn agent_listens(&self, port: u16) -> Option<bool> {
        #[cfg(test)]
        {
            Some(self.agents.lock().unwrap().contains(&port))
        }
        #[cfg(not(test))]
        {
            tokio::task::spawn_blocking(move || crate::ports::is_agent_port(port))
                .await
                .ok()
                .flatten()
        }
    }

    /// The addresses to listen on now, one of each kind.
    async fn addresses(&self, basis: &Basis) -> Vec<(Kind, IpAddr)> {
        #[cfg(test)]
        let found = {
            let mut found = self.fixed.lock().unwrap().clone();
            found.retain(|(kind, _)| *kind != Kind::Lan || basis.lan.is_some());
            found
        };
        #[cfg(not(test))]
        let found = {
            let tailnet = tokio::task::spawn_blocking(|| {
                let interfaces: Vec<(String, Vec<IpAddr>)> =
                    sysinfo::Networks::new_with_refreshed_list()
                        .iter()
                        .map(|(name, data)| {
                            let ips = data.ip_networks().iter().map(|n| n.addr).collect();
                            (name.clone(), ips)
                        })
                        .collect();
                tailnet_address(&interfaces, cfg!(target_os = "macos"))
            })
            .await
            .ok()
            .flatten();
            let lan = basis
                .lan
                .filter(|ip| Some(*ip) != tailnet && usable(Kind::Lan, *ip));
            tailnet
                .map(|ip| (Kind::Tailnet, ip))
                .into_iter()
                .chain(lan.map(|ip| (Kind::Lan, ip)))
                .collect::<Vec<_>>()
        };
        found
            .into_iter()
            .filter(|(_, ip)| !unknown_port(&basis.kept, *ip))
            .collect()
    }
}

/// `GET /api/previews`.
pub(crate) async fn overview(remote: &Arc<Remote>) -> Overview {
    let basis = remote.preview_basis();
    let addresses = remote.previews.addresses(&basis).await;
    Overview {
        phone_access: basis.enabled,
        phones: basis.phones,
        kinds: addresses.iter().map(|(kind, _)| *kind).collect(),
        lan_blocked: basis.lan.is_some_and(|ip| unknown_port(&basis.kept, ip)),
        max: MAX_PREVIEWS,
        previews: remote.previews.views(),
    }
}

/// `POST /api/previews`: let paired phones open `port` for 1, 8 or 24 hours. For a port
/// already allowed the time starts again.
pub(crate) async fn allow(remote: &Arc<Remote>, port: u16, hours: u64) -> Result<(), PreviewError> {
    if port == 0 || !matches!(hours, 1 | 8 | 24) {
        return Err(PreviewError::BadRequest);
    }
    allow_for(remote, port, Duration::from_secs(hours * 3600)).await
}

async fn allow_for(remote: &Arc<Remote>, port: u16, time: Duration) -> Result<(), PreviewError> {
    let basis = remote.preview_basis();
    if !basis.enabled {
        return Err(PreviewError::PhoneOff);
    }
    if basis.phones == 0 {
        return Err(PreviewError::NoPhone);
    }
    if let Some(why) = refusal(remote, port).await {
        return Err(why);
    }
    let me = &remote.previews;
    let id = me.next_id();
    {
        let mut inner = me.lock();
        if !inner.open.contains_key(&port) && inner.open.len() >= MAX_PREVIEWS {
            return Err(PreviewError::TooMany);
        }
        let ends = Instant::now() + time;
        let ends_at = Utc::now() + time;
        if let Some(preview) = inner.open.get_mut(&port) {
            // Pages already open stay open; the timer reads the new end.
            (preview.ends, preview.ends_at) = (ends, ends_at);
        } else {
            let timer = Task(tokio::spawn(run_out(Arc::downgrade(remote), port, id)));
            inner.open.insert(
                port,
                Preview {
                    id,
                    ends,
                    ends_at,
                    listeners: Vec::new(),
                    tickets: Vec::new(),
                    sessions: Vec::new(),
                    _timer: timer,
                },
            );
        }
    }
    tracing::info!("a dev server was opened to paired phones");
    refresh(remote).await;
    // Turned off meanwhile: that ended the previews there were, maybe not yet this one.
    if !remote.previews_on() {
        me.end(port);
        return Err(PreviewError::PhoneOff);
    }
    Ok(())
}

/// Ends a preview when its time is over.
async fn run_out(remote: Weak<Remote>, port: u16, id: u64) {
    loop {
        let left = {
            let Some(remote) = remote.upgrade() else {
                return;
            };
            let mut inner = remote.previews.lock();
            let Some(preview) = inner.open.get(&port).filter(|p| p.id == id) else {
                return;
            };
            let left = preview.left();
            if left.is_zero() {
                let gone = inner.open.remove(&port);
                drop(inner);
                drop(gone);
                return;
            }
            left
        };
        tokio::time::sleep(left.min(CLOCK_CHECK)).await;
    }
}

/// SeeAgents' own ports and those of an agent or another SeeAgents are never opened, nor
/// one of which that is not known.
async fn refusal(remote: &Remote, port: u16) -> Option<PreviewError> {
    if PORTS.contains(&port) || remote.own_ports().contains(&port) {
        return Some(PreviewError::PortRefused);
    }
    match remote.previews.agent_listens(port).await {
        Some(false) => None,
        Some(true) => Some(PreviewError::PortRefused),
        None => Some(PreviewError::PortsUnknown),
    }
}

/// Where to listen for `port`: the same place each time, so that what a page keeps in the
/// browser is there again, and seldom that of another dev server (3000, 5000 and 8000
/// differ by hundreds, so not `port % 100`).
fn candidates(port: u16) -> impl Iterator<Item = u16> {
    (0..100).map(move |i| PORTS.start() + (port % 99 + i) % 100)
}

/// Listen on the addresses there are now, and no longer on those that are gone.
pub(crate) async fn refresh(remote: &Arc<Remote>) {
    let me = &remote.previews;
    if me.lock().open.is_empty() {
        return;
    }
    let _turn = me.refreshing.lock().await;
    let basis = remote.preview_basis();
    let addresses = me.addresses(&basis).await;
    let mut gone = Vec::new();
    let mut missing = Vec::new();
    {
        let mut inner = me.lock();
        for (port, preview) in &mut inner.open {
            gone.extend(
                preview
                    .listeners
                    .extract_if(.., |l| !addresses.contains(&(l.kind, l.addr.ip()))),
            );
            for (kind, ip) in &addresses {
                if !preview.listeners.iter().any(|l| l.addr.ip() == *ip) {
                    missing.push((*port, preview.id, *kind, *ip));
                }
            }
        }
    }
    drop(gone);
    for (port, id, kind, ip) in missing {
        let taken: Vec<u16> = me
            .lock()
            .open
            .iter()
            .filter(|(other, _)| **other != port)
            .flat_map(|(_, p)| p.listeners.iter().map(|l| l.addr.port()))
            .collect();
        for at in candidates(port) {
            if taken.contains(&at) || basis.kept.iter().any(|k| k.covers(ip, at)) {
                continue;
            }
            let listener = match TcpListener::bind((ip, at)).await {
                Ok(listener) => listener,
                Err(e) if e.kind() == std::io::ErrorKind::AddrNotAvailable => break,
                Err(_) => continue,
            };
            let gate = Arc::new(Gate {
                remote: Arc::downgrade(remote),
                port,
                id,
                kind,
                addr: SocketAddr::new(ip, at),
            });
            let addr = gate.addr;
            let mut opened = Some(Listener {
                kind,
                addr,
                _task: Task(tokio::spawn(accept(gate, listener))),
            });
            if let Some(preview) = me.lock().open.get_mut(&port).filter(|p| p.id == id) {
                preview.listeners.extend(opened.take());
            }
            // Ended meanwhile: closed again here.
            drop(opened);
            break;
        }
    }
}

/// One listener, as its connections see it.
struct Gate {
    remote: Weak<Remote>,
    port: u16,
    id: u64,
    kind: Kind,
    addr: SocketAddr,
}

impl Gate {
    fn preview<'a>(&self, inner: &'a mut Inner) -> Option<&'a mut Preview> {
        inner
            .open
            .get_mut(&self.port)
            .filter(|p| p.id == self.id && !p.over())
    }

    fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn cookie(&self) -> String {
        format!("{COOKIE_PREFIX}{}", self.addr.port())
    }
}

/// A place for one connection of `peer`.
struct PeerSlot {
    peers: Arc<Mutex<HashMap<IpAddr, usize>>>,
    peer: IpAddr,
    _slot: OwnedSemaphorePermit,
}

impl PeerSlot {
    fn take(previews: &Previews, peer: IpAddr) -> Option<Self> {
        let slot = Arc::clone(&previews.slots).try_acquire_owned().ok()?;
        let mut peers = previews.peers.lock().unwrap_or_else(|e| e.into_inner());
        let open = peers.entry(peer).or_insert(0);
        if *open >= MAX_CONNECTIONS_PER_PEER {
            return None;
        }
        *open += 1;
        drop(peers);
        Some(Self {
            peers: Arc::clone(&previews.peers),
            peer,
            _slot: slot,
        })
    }
}

impl Drop for PeerSlot {
    fn drop(&mut self) {
        let mut peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(open) = peers.get_mut(&self.peer) {
            *open -= 1;
            if *open == 0 {
                peers.remove(&self.peer);
            }
        }
    }
}

/// Take connections until the listener is closed, which ends them all.
async fn accept(gate: Arc<Gate>, listener: TcpListener) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else {
                    // Out of files, say.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let peer = peer.ip();
                if !gate.kind.allows_peer(peer) {
                    tracing::warn!("a preview refused a connection from outside its network");
                    continue;
                }
                let Some(remote) = gate.remote.upgrade() else { return };
                let Some(slot) = PeerSlot::take(&remote.previews, peer) else { continue };
                let connection = Connection {
                    gate: Arc::clone(&gate),
                    id: remote.previews.next_id(),
                    cut: Arc::default(),
                    tunnel: Mutex::default(),
                };
                connections.spawn(async move {
                    let _slot = slot;
                    connection.serve(stream).await;
                });
            }
        }
    }
}

struct Connection {
    gate: Arc<Gate>,
    id: u64,
    /// Told when the browser on it may no longer be served.
    cut: Arc<Notify>,
    /// A WebSocket that was agreed on: it takes the connection over.
    tunnel: Mutex<Option<Tunnel>>,
}

struct Tunnel {
    browser: OnUpgrade,
    server: OnUpgrade,
    _upstream: Task,
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(remote) = self.gate.remote.upgrade() {
            remote.previews.forget_connection(self.gate.port, self.id);
        }
    }
}

impl Connection {
    async fn serve(self, stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let me = &self;
        let served = async {
            let service = hyper::service::service_fn(move |request| async move {
                Ok::<_, Infallible>(me.answer(request).await)
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades()
                .await;
            let tunnel = me.tunnel.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(tunnel) = tunnel
                && let (Ok(browser), Ok(server)) = tokio::join!(tunnel.browser, tunnel.server)
            {
                let (mut browser, mut server) = (TokioIo::new(browser), TokioIo::new(server));
                let _ = tokio::io::copy_bidirectional(&mut browser, &mut server).await;
            }
        };
        tokio::select! {
            _ = me.cut.notified() => {}
            _ = served => {}
        }
    }

    /// Every check, for every request.
    async fn answer(&self, request: Request<Incoming>) -> Response {
        let gate = &self.gate;
        let headers = request.headers();
        if !single(headers, header::HOST)
            .is_some_and(|h| h.eq_ignore_ascii_case(gate.addr.to_string().as_bytes()))
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        if matches!(*request.method(), Method::CONNECT | Method::TRACE) {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        // Another page, also one on this address, does not act with the phone's cookie. A
        // worker would go on answering for this address after the preview has ended.
        if (headers.contains_key(header::ORIGIN)
            && single(headers, header::ORIGIN) != Some(gate.origin().as_bytes()))
            || headers.contains_key("service-worker")
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        let Some(remote) = gate.remote.upgrade() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let name = gate.cookie();
        let cookies: Vec<&str> = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .filter(|(key, _)| *key == name)
            .map(|(_, value)| value)
            .collect();
        if request.uri().path() == OPEN_PATH {
            return open(&remote, gate, &request, &cookies);
        }
        let connection = Some((self.id, &self.cut));
        if !remote
            .previews
            .authorized(&remote, gate, &cookies, connection)
        {
            return page(Page::OpenAgain, gate.port);
        }
        // A port can become ours or an agent's after it was allowed.
        if refusal(&remote, gate.port).await.is_some() {
            return page(Page::Refused, gate.port);
        }
        drop(remote);
        self.forward(request).await
    }

    async fn forward(&self, mut request: Request<Incoming>) -> Response {
        let gate = &self.gate;
        // The path alone: a request that names another server is still for this one.
        let Some(path) = request
            .uri()
            .path_and_query()
            .filter(|p| p.as_str().starts_with('/'))
            .cloned()
        else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let browser = is_websocket(&request).then(|| hyper::upgrade::on(&mut request));
        let (parts, body) = request.into_parts();
        let mut out = Request::new(body);
        *out.method_mut() = parts.method;
        *out.uri_mut() = Uri::from(path);
        *out.headers_mut() =
            request_headers(&parts.headers, &gate.origin(), gate.port, browser.is_some());

        let Some(stream) = connect(gate.port).await else {
            return page(Page::NoAnswer, gate.port);
        };
        let Ok((mut sender, connection)) =
            hyper::client::conn::http1::handshake::<_, Incoming>(TokioIo::new(stream)).await
        else {
            return page(Page::NoAnswer, gate.port);
        };
        let upstream = Task(tokio::spawn(async move {
            let _ = connection.with_upgrades().await;
        }));
        let sent = tokio::time::timeout(ANSWER_TIMEOUT, sender.send_request(out)).await;
        let Ok(Ok(mut answer)) = sent else {
            return page(Page::NoAnswer, gate.port);
        };
        let switching = answer.status() == StatusCode::SWITCHING_PROTOCOLS;
        let headers = response_headers(answer.headers(), gate.port, switching);
        if switching {
            let Some(browser) = browser else {
                return page(Page::NoAnswer, gate.port);
            };
            let server = hyper::upgrade::on(&mut answer);
            *self.tunnel.lock().unwrap_or_else(|e| e.into_inner()) = Some(Tunnel {
                browser,
                server,
                _upstream: upstream,
            });
            let mut response = StatusCode::SWITCHING_PROTOCOLS.into_response();
            *response.headers_mut() = headers;
            return response;
        }
        let mut response = Response::new(Body::empty());
        *response.status_mut() = answer.status();
        *response.headers_mut() = headers;
        *response.body_mut() = Body::new(Streamed {
            body: answer.into_body(),
            _upstream: upstream,
        });
        response
    }
}

/// An answer of the dev server as it arrives; dropping it ends the connection to there.
struct Streamed {
    body: Incoming,
    _upstream: Task,
}

impl hyper::body::Body for Streamed {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// The dev server on this computer: where to is decided by the allowed port alone.
async fn connect(port: u16) -> Option<TcpStream> {
    let dial = |ip: IpAddr| async move {
        let connecting = TcpStream::connect((ip, port));
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
            .await
            .ok()?
            .ok()?;
        let _ = stream.set_nodelay(true);
        Some(stream)
    };
    let mut v4 = std::pin::pin!(dial(Ipv4Addr::LOCALHOST.into()));
    let mut v6 = std::pin::pin!(dial(Ipv6Addr::LOCALHOST.into()));
    // Windows takes two seconds to refuse a closed port, for every file of a page.
    match tokio::time::timeout(Duration::from_millis(100), &mut v4).await {
        Ok(Some(stream)) => return Some(stream),
        Ok(None) => return v6.await,
        Err(_) => {}
    }
    tokio::select! {
        Some(stream) = &mut v4 => Some(stream),
        Some(stream) = &mut v6 => Some(stream),
        else => None,
    }
}

/// `GET /__seeagents_open?ticket=…&to=/path`: the ticket for a cookie.
fn open(remote: &Remote, gate: &Gate, request: &Request<Incoming>, cookies: &[&str]) -> Response {
    let query = request.uri().query().unwrap_or("");
    let (mut ticket, mut to) = (String::new(), "/".to_owned());
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match &*key {
            "ticket" => ticket = value.into_owned(),
            "to" => to = value.into_owned(),
            _ => {}
        }
    }
    let Some(to) = destination(&gate.origin(), &to).filter(|_| request.method() == Method::GET)
    else {
        return page(Page::OpenAgain, gate.port);
    };
    let cookie = match remote.previews.spend(remote, gate, &ticket, cookies) {
        Some(cookie) => cookie,
        // The page was loaded again, or the link tapped twice.
        None if remote.previews.authorized(remote, gate, cookies, None) => None,
        None => return page(Page::OpenAgain, gate.port),
    };
    let mut response = StatusCode::SEE_OTHER.into_response();
    let headers = response.headers_mut();
    headers.insert(header::LOCATION, to);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    // `Strict` would be left out of the very redirect that follows: the link is on the
    // page of another site.
    if let Some(secret) = cookie
        && let Ok(value) = HeaderValue::from_str(&format!(
            "{}={secret}; Path=/; HttpOnly; SameSite=Lax",
            gate.cookie()
        ))
    {
        headers.insert(header::SET_COOKIE, value);
    }
    response
}

/// `to` as a full address of this same origin, so that no spelling of it leads elsewhere.
fn destination(origin: &str, to: &str) -> Option<HeaderValue> {
    let mut chars = to.chars();
    if chars.next() != Some('/')
        || matches!(chars.next(), Some('/' | '\\'))
        || to.chars().any(char::is_control)
    {
        return None;
    }
    let base = url::Url::parse(origin).ok()?;
    let url = base.join(to).ok()?;
    (url.origin() == base.origin())
        .then(|| HeaderValue::from_str(url.as_str()).ok())
        .flatten()
}

/// The value of a header that is there exactly once.
fn single(headers: &HeaderMap, name: HeaderName) -> Option<&[u8]> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?;
    values.next().is_none().then(|| value.as_bytes())
}

fn has_token(headers: &HeaderMap, name: HeaderName, token: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| t.trim().eq_ignore_ascii_case(token))
}

fn is_websocket(request: &Request<Incoming>) -> bool {
    request.method() == Method::GET
        && has_token(request.headers(), header::CONNECTION, "upgrade")
        && has_token(request.headers(), header::UPGRADE, "websocket")
}

/// Headers for one connection only, which are not passed on.
fn hop_by_hop(headers: &HeaderMap, name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-connection"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "expect"
    ) || has_token(headers, header::CONNECTION, name.as_str())
}

fn websocket_headers(out: &mut HeaderMap) {
    out.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    out.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
}

/// What the dev server gets: as if the page had been opened at `localhost:<port>`, and
/// nothing of SeeAgents.
fn request_headers(from: &HeaderMap, own: &str, port: u16, websocket: bool) -> HeaderMap {
    let local = format!("http://localhost:{port}");
    let mut out = HeaderMap::new();
    for (name, value) in from {
        let text = name.as_str();
        if hop_by_hop(from, name)
            || text.starts_with("x-seeagents")
            || text.starts_with("x-forwarded-")
            || matches!(text, "forwarded" | "x-real-ip" | "host" | "origin")
            || (*name == header::CONTENT_LENGTH && from.contains_key(header::TRANSFER_ENCODING))
        {
            continue;
        }
        let value = if *name == header::COOKIE {
            page_cookies(value)
        } else if *name == header::REFERER {
            // Of another page, or with a ticket in it: nothing the dev server should see.
            value
                .to_str()
                .ok()
                .and_then(|v| v.strip_prefix(own))
                .filter(|path| path.starts_with('/') && !path.starts_with(OPEN_PATH))
                .and_then(|path| HeaderValue::from_str(&format!("{local}{path}")).ok())
        } else {
            Some(value.clone())
        };
        if let Some(value) = value {
            out.append(name, value);
        }
    }
    let local = |text: &str| HeaderValue::from_str(text).expect("an address");
    out.insert(header::HOST, local(&format!("localhost:{port}")));
    if from.contains_key(header::ORIGIN) {
        // Only its own gets here.
        out.insert(header::ORIGIN, local(&format!("http://localhost:{port}")));
    }
    if websocket {
        websocket_headers(&mut out);
    }
    out
}

fn is_preview_cookie(pair: &[u8]) -> bool {
    // A cookie without a name is sent as its value alone.
    let pair = pair.trim_ascii();
    let pair = pair.strip_prefix(b"=").unwrap_or(pair).trim_ascii_start();
    pair.get(..COOKIE_PREFIX.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(COOKIE_PREFIX.as_bytes()))
}

/// A `Cookie` header without the cookies of previews.
fn page_cookies(value: &HeaderValue) -> Option<HeaderValue> {
    let kept: Vec<&[u8]> = value
        .as_bytes()
        .split(|b| *b == b';')
        .map(<[u8]>::trim_ascii)
        .filter(|pair| !pair.is_empty() && !is_preview_cookie(pair))
        .collect();
    (!kept.is_empty())
        .then(|| HeaderValue::from_bytes(&kept.join(&b"; "[..])).ok())
        .flatten()
}

fn response_headers(from: &HeaderMap, port: u16, websocket: bool) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in from {
        if hop_by_hop(from, name)
            || (*name == header::CONTENT_LENGTH && from.contains_key(header::TRANSFER_ENCODING))
        {
            continue;
        }
        let value = if *name == header::SET_COOKIE {
            set_cookie(value)
        } else if *name == header::LOCATION {
            Some(location(value, port).unwrap_or_else(|| value.clone()))
        } else {
            Some(value.clone())
        };
        if let Some(value) = value {
            out.append(name, value);
        }
    }
    if websocket {
        websocket_headers(&mut out);
    }
    out
}

/// A cookie the page sets: none that looks like ours, and for the address the phone uses
/// instead of `localhost`.
fn set_cookie(value: &HeaderValue) -> Option<HeaderValue> {
    let bytes = value.as_bytes();
    if is_preview_cookie(bytes) {
        return None;
    }
    let local = |attribute: &[u8]| {
        let mut parts = attribute.splitn(2, |b| *b == b'=');
        let name = parts.next().unwrap_or_default().trim_ascii();
        let domain = parts.next().unwrap_or_default().trim_ascii();
        let domain = domain.strip_prefix(b".").unwrap_or(domain);
        name.eq_ignore_ascii_case(b"domain") && domain.eq_ignore_ascii_case(b"localhost")
    };
    let kept: Vec<&[u8]> = bytes
        .split(|b| *b == b';')
        .enumerate()
        .filter(|(i, part)| *i == 0 || !local(part))
        .map(|(_, part)| part)
        .collect();
    HeaderValue::from_bytes(&kept.join(&b";"[..])).ok()
}

/// A redirect of the dev server to itself, as a path; `None` leaves it as it is.
fn location(value: &HeaderValue, port: u16) -> Option<HeaderValue> {
    let text = value.to_str().ok()?.trim();
    let lower = text.get(..7).unwrap_or(text).to_ascii_lowercase();
    if lower != "http://" && !text.starts_with("//") {
        return None;
    }
    let base = url::Url::parse(&format!("http://localhost:{port}")).ok()?;
    let url = base.join(text).ok()?;
    let local = matches!(url.host_str()?, "localhost" | "127.0.0.1" | "[::1]");
    if !local || url.port_or_known_default() != Some(port) {
        return None;
    }
    let mut path = &url[url::Position::BeforePath..];
    let dotted;
    if path.starts_with("//") {
        // Read as another host otherwise.
        dotted = format!("/.{path}");
        path = &dotted;
    }
    HeaderValue::from_str(path).ok()
}

/// The pages of the preview itself.
#[derive(Clone, Copy)]
enum Page {
    OpenAgain,
    NoAnswer,
    Refused,
}

fn page(what: Page, port: u16) -> Response {
    page_in(crate::desktop::language(), what, port)
}

fn page_in(lang: Lang, what: Page, port: u16) -> Response {
    let (status, texts) = match what {
        Page::OpenAgain => (
            StatusCode::FORBIDDEN,
            [
                "SeeAgents에서 이 링크를 다시 열어 주세요.",
                "Open this link again from SeeAgents.",
                "SeeAgents からこのリンクをもう一度開いてください。",
                "请从 SeeAgents 重新打开此链接。",
            ],
        ),
        Page::NoAnswer => (
            StatusCode::BAD_GATEWAY,
            [
                "컴퓨터의 포트 {0}에서 응답이 없습니다. 개발 서버가 실행 중인지 확인하세요.",
                "Nothing answers on port {0} of the computer. Check that the dev server is running.",
                "コンピューターのポート {0} から応答がありません。開発サーバーが動いているか確認してください。",
                "电脑的端口 {0} 没有响应。请确认开发服务器正在运行。",
            ],
        ),
        Page::Refused => (
            StatusCode::FORBIDDEN,
            [
                "포트 {0}은(는) SeeAgents나 에이전트가 쓰고 있어 열 수 없습니다.",
                "Port {0} is used by SeeAgents or an agent and cannot be opened.",
                "ポート {0} は SeeAgents またはエージェントが使用しているため開けません。",
                "端口 {0} 正由 SeeAgents 或代理使用，无法打开。",
            ],
        ),
    };
    let html = format!(
        "<!doctype html><html lang=\"{}\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>SeeAgents</title><style>:root{{color-scheme:light dark}}\
         body{{font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:20vh auto;padding:0 1rem}}\
         </style><h1>SeeAgents</h1><p>{}</p></html>",
        lang.code(),
        lang.fill(texts, &[&port]),
    );
    let mut response = (status, html).into_response();
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; \
             form-action 'none'; frame-ancestors 'none'",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
mod tests;
