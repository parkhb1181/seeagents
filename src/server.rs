//! The local HTTP server: routes, background jobs and lifecycle.
//!
//! [`run`] is the entry point for both the `seeagents` CLI and the desktop shell:
//! it binds loopback only, falls back to a free port when the preferred one is
//! taken, and returns a [`ServerHandle`] that knows the chosen port and can shut
//! the server down gracefully.

use crate::sessions::owned;
use crate::{
    advisor, board, focus, logging, mcp,
    models::*,
    news,
    notifier::Notifier,
    oauth::OAuthManager,
    platform, providers, remote, security, sessions,
    settings::{self, Settings},
    setup,
    store::{SettingsUpdateError, Store, default_data_dir},
    updater,
};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::{delete, get, patch, post, put},
};
use chrono::{DateTime, Timelike, Utc};
use reqwest::Client;
use serde::Deserialize;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{RwLock, watch},
    task::JoinHandle,
};
use tower_http::services::{ServeDir, ServeFile};

/// Preferred port. When it is taken the server moves to a free one (see [`ServerOptions`]).
pub const DEFAULT_PORT: u16 = 4747;
/// File in the data directory that records the port of the running server.
pub const PORT_FILE: &str = "server.json";
const HTTP_DRAIN: Duration = Duration::from_millis(1500);

static BOUND_PORT: AtomicU16 = AtomicU16::new(DEFAULT_PORT);

/// Port of the server running in this process (the default until one has started).
pub fn bound_port() -> u16 {
    BOUND_PORT.load(Ordering::Relaxed)
}

/// How to start the server.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Address to listen on. Must be loopback; anything else is refused.
    pub bind: IpAddr,
    /// Preferred port (`0` = let the OS pick).
    pub port: u16,
    /// When the preferred port can not be bound, use a free loopback port instead of failing.
    pub port_fallback: bool,
    /// Folder with the built web UI (`index.html`). By default, use the installed
    /// UI or the executable's own build checkout. Without a UI only the API is served.
    pub static_dir: Option<PathBuf>,
    /// Where `store.json`, `server.json` and `logs/` live. `None` = the default data directory.
    pub data_dir: Option<PathBuf>,
    /// Run the periodic quota/news refresh, local discovery and update checks.
    /// Turn off for tests and for tools that only need the routes.
    pub background_tasks: bool,
    /// Write JSON logs to `<data dir>/logs/seeagents.log` (rotated by size).
    pub log_to_file: bool,
    /// Also log human-readable lines to stdout.
    pub log_to_stdout: bool,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: DEFAULT_PORT,
            port_fallback: true,
            static_dir: None,
            data_dir: None,
            background_tasks: true,
            log_to_file: true,
            log_to_stdout: true,
        }
    }
}

#[derive(Debug)]
pub enum ServerError {
    /// The API is local-only by design.
    NotLoopback(IpAddr),
    /// No port could be bound (`port` is the one that was asked for).
    Bind { port: u16, source: std::io::Error },
    /// The data directory is in use or could not be locked.
    DataDir(std::io::Error),
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServerError::NotLoopback(ip) => {
                write!(
                    f,
                    "refusing to listen on {ip}: only loopback addresses are allowed"
                )
            }
            ServerError::Bind { port, source } => {
                write!(f, "could not bind 127.0.0.1:{port}: {source}")
            }
            ServerError::DataDir(source) => {
                write!(f, "could not acquire the data directory: {source}")
            }
        }
    }
}

impl std::error::Error for ServerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ServerError::NotLoopback(_) => None,
            ServerError::Bind { source, .. } => Some(source),
            ServerError::DataDir(source) => Some(source),
        }
    }
}

pub type Result<T> = std::result::Result<T, ServerError>;

/// All writers share this lease. Field drop order releases the file lock before
/// closing the channel that wakes shutdown.
pub(crate) struct DataDirLease {
    _lock: DataDirLock,
    released: watch::Sender<()>,
}

/// A running server. Dropping the handle stops the background jobs and asks the
/// server to shut down; call [`ServerHandle::shutdown`] to wait for it.
pub struct ServerHandle {
    addr: SocketAddr,
    data_dir: PathBuf,
    lease: Arc<DataDirLease>,
    api_token: String,
    port_file: PathBuf,
    remote: Arc<remote::Remote>,
    oauth: Arc<OAuthManager>,
    shutdown: Option<watch::Sender<bool>>,
    serve_task: Option<JoinHandle<()>>,
    background: Vec<JoinHandle<()>>,
    checkpoints: Arc<crate::chat_recovery::ReplyCheckpoints>,
}

impl std::fmt::Debug for ServerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerHandle")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl ServerHandle {
    /// The port that was actually bound (differs from the requested one after a fallback).
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// `http://127.0.0.1:<port>`: what the desktop shell loads in its window.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    /// Browser credential for this run, handed to the desktop shell's windows.
    pub fn api_token(&self) -> &str {
        &self.api_token
    }

    fn begin_shutdown(&mut self) -> bool {
        let Some(closing) = self.shutdown.take() else {
            return false;
        };
        closing.send_replace(true);
        self.oauth.shutdown();
        for task in self.background.drain(..) {
            task.abort();
        }
        let _ = std::fs::remove_file(&self.port_file);
        true
    }

    /// Close admission first, then drain connections and child processes concurrently.
    pub async fn shutdown(mut self) {
        let start = Instant::now();
        self.begin_shutdown();
        let remote = Arc::clone(&self.remote);
        let phone = tokio::task::spawn_blocking(move || {
            remote.shutdown();
            #[cfg(not(test))]
            crate::notices::stop_watcher();
            tracing::info!(ms = start.elapsed().as_millis(), "phone shutdown complete");
        });
        let http = async {
            if let Some(mut task) = self.serve_task.take()
                && tokio::time::timeout(HTTP_DRAIN, &mut task).await.is_err()
            {
                tracing::warn!("HTTP drain timed out");
                task.abort();
                let _ = task.await;
            }
            tracing::info!(ms = start.elapsed().as_millis(), "HTTP drain complete");
        };
        let terminals = async {
            #[cfg(not(test))]
            {
                let closing = tokio::task::spawn_blocking(crate::terminal::close_all);
                match closing.await {
                    Ok(terminals) => {
                        tracing::info!(
                            ms = start.elapsed().as_millis(),
                            "terminal close requested"
                        );
                        if tokio::time::timeout(Duration::from_secs(3), async {
                            for mut done in terminals {
                                let _ = done.wait_for(|finished| *finished).await;
                            }
                        })
                        .await
                        .is_err()
                        {
                            tracing::warn!("terminals did not all stop in time");
                        }
                    }
                    Err(error) => tracing::warn!(%error, "terminal shutdown failed"),
                }
            }
            tracing::info!(ms = start.elapsed().as_millis(), "terminal drain finished");
        };
        // Keep cleanup and the directory lease alive if the desktop stops waiting.
        let lease = Arc::clone(&self.lease);
        let owned = tokio::spawn(async move {
            let _lease = lease;
            owned::stop_all().await;
            tracing::info!(
                ms = start.elapsed().as_millis(),
                "owned session drain complete"
            );
        });
        let (owned, phone, _, _) = tokio::join!(owned, phone, http, terminals);
        if let Err(error) = owned {
            tracing::warn!(%error, "owned session shutdown failed");
        }
        if let Err(error) = phone {
            tracing::warn!(%error, "phone shutdown failed");
        }
        #[cfg(all(unix, not(test)))]
        crate::worktree_setup::stop_all().await;
        #[cfg(not(test))]
        crate::checkpoint::finish_restoring().await;
        let checkpoints = self.checkpoints.clone();
        let _ = tokio::task::spawn_blocking(move || checkpoints.flush()).await;
        let mut released = self.lease.released.subscribe();
        drop(self);
        // HTTP handlers, OAuth callbacks and crash recovery can outlive the listener.
        let _ = released.changed().await;
        tracing::info!(ms = start.elapsed().as_millis(), "server stopped");
    }

    /// Wait until the server task ends on its own (it normally never does).
    pub async fn wait(mut self) {
        if let Some(task) = self.serve_task.take() {
            let _ = task.await;
        }
        self.shutdown().await;
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        if self.begin_shutdown() {
            self.remote.shutdown();
            #[cfg(not(test))]
            {
                crate::notices::stop_watcher();
                crate::terminal::close_all();
            }
        }
    }
}

struct AppState {
    store: Arc<Store>,
    http: Client,
    news: RwLock<NewsSnapshot>,
    oauth: Arc<OAuthManager>,
    notifier: Arc<Notifier>,
    updater: Arc<updater::UpdateManager>,
    guard: security::Guard,
    checkpoints: Arc<crate::chat_recovery::ReplyCheckpoints>,
    /// Phone access over the LAN (off until the user asks for a QR; docs/REMOTE-PROTOCOL.md).
    remote: Arc<remote::Remote>,
    port: u16,
    /// Encrypts what is kept for recovery; stays the same when the API token is replaced.
    recovery_secret: String,
    journal: crate::chat_recovery::Journal,
    data_dir: PathBuf,
}

async fn bind(ip: IpAddr, port: u16, fallback: bool) -> Result<TcpListener> {
    match TcpListener::bind((ip, port)).await {
        Ok(listener) => Ok(listener),
        Err(first) if fallback && port != 0 => {
            tracing::warn!(port, kind = ?first.kind(), "preferred port unavailable; using a free port");
            TcpListener::bind((ip, 0))
                .await
                .map_err(|_| ServerError::Bind {
                    port,
                    source: first,
                })
        }
        Err(source) => Err(ServerError::Bind { port, source }),
    }
}

/// Record the chosen port so `seeagents open` / `cook` and other tools can find a
/// server that had to move off the default port.
fn write_port_file(path: &std::path::Path, addr: SocketAddr) {
    let body = serde_json::json!({
        "port": addr.port(),
        "ip": addr.ip(),
        "pid": std::process::id(),
        "version": updater::CURRENT_VERSION,
        "started_at": Utc::now().to_rfc3339(),
    });
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, body.to_string());
}

/// Base URL of a server that is (probably) running on this machine: the port recorded
/// in the data directory, else the default port.
pub fn local_server_url() -> String {
    let recorded = std::fs::read_to_string(default_data_dir().join(PORT_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|doc| {
            let port = u16::try_from(doc["port"].as_u64()?).ok()?;
            let ip: IpAddr = doc["ip"].as_str().unwrap_or("127.0.0.1").parse().ok()?;
            (ip.is_loopback() && port != 0).then_some(SocketAddr::new(ip, port))
        });
    format!(
        "http://{}",
        recorded.unwrap_or_else(|| SocketAddr::from((Ipv4Addr::LOCALHOST, DEFAULT_PORT)))
    )
}

/// Keep the file locked for the entire lifetime of the writer. Never unlink
/// the lock file: a second opener must lock the same file after a restart.
pub(crate) fn lock_data_dir(dir: &std::path::Path) -> std::io::Result<DataDirLock> {
    crate::store::create_private_dir(dir)?;
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("server.lock"))?;
    lock.try_lock().map_err(std::io::Error::from)?;
    Ok(DataDirLock(lock))
}

/// The lock of [`lock_data_dir`], given up when dropped.
pub(crate) struct DataDirLock(std::fs::File);

impl Drop for DataDirLock {
    fn drop(&mut self) {
        // Closing is not enough: a child being started may hold a copy of the file until
        // it runs its own program.
        let _ = self.0.unlock();
    }
}

/// [`lock_data_dir`], waiting a few seconds for a short-lived holder (an offline
/// `seeagents cook --refresh` saving its results) before giving up.
pub(crate) async fn lock_data_dir_waiting(dir: &std::path::Path) -> std::io::Result<DataDirLock> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match lock_data_dir(dir) {
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            other => return other,
        }
    }
}

/// The API token of the server that runs for this user (the default data directory).
pub fn local_api_token() -> Option<String> {
    security::read_token(&default_data_dir())
}

/// Why a local server could not be used with this user's token.
#[derive(Debug)]
pub enum LocalServerError {
    /// Nothing answers there (no server running).
    Unreachable,
    /// Something answers that cannot prove it holds this user's token.
    Unverified(String),
}

/// Base URL of this user's running server, after it proved (without the token being
/// sent) that it knows this user's API token. Another local account's process that
/// took over the recorded port fails the check, so the token is never sent to it.
pub async fn verified_local_server(
    client: &reqwest::Client,
    token: &str,
) -> std::result::Result<String, LocalServerError> {
    verify_server(client, local_server_url(), token).await
}

async fn verify_server(
    client: &reqwest::Client,
    url: String,
    token: &str,
) -> std::result::Result<String, LocalServerError> {
    // Only a proof made for the port this client connects to counts: a process on
    // another port that relays the challenge gets a proof for the real server's port.
    let port = reqwest::Url::parse(&url)
        .ok()
        .and_then(|u| u.port_or_known_default())
        .ok_or_else(|| LocalServerError::Unverified(format!("{url}: no port")))?;
    let challenge = security::new_challenge();
    let response = client
        .get(format!("{url}/api/health"))
        .query(&[("challenge", challenge.as_str())])
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .map_err(|e| {
            if e.is_connect() {
                LocalServerError::Unreachable
            } else {
                LocalServerError::Unverified(format!("{url}: {}", e.without_url()))
            }
        })?;
    let proof = response
        .json::<serde_json::Value>()
        .await
        .ok()
        .and_then(|v| v.get("proof").and_then(|p| p.as_str()).map(str::to_owned));
    let expected = security::server_proof(token, port, &challenge);
    match proof {
        Some(p) if crate::phone_crypto::same(p.as_bytes(), expected.as_bytes()) => Ok(url),
        _ => Err(LocalServerError::Unverified(format!(
            "{url} is not this user's SeeAgents server (or an older version); the API token was not sent"
        ))),
    }
}

/// Start the server. Returns once the port is bound and requests are being served.
pub async fn run(opts: ServerOptions) -> Result<ServerHandle> {
    if !opts.bind.is_loopback() {
        return Err(ServerError::NotLoopback(opts.bind));
    }
    let listener = bind(opts.bind, opts.port, opts.port_fallback).await?;
    let addr = listener.local_addr().map_err(|source| ServerError::Bind {
        port: opts.port,
        source,
    })?;
    let data_dir = std::path::absolute(opts.data_dir.clone().unwrap_or_else(default_data_dir))
        .map_err(ServerError::DataDir)?;
    let lease = Arc::new(DataDirLease {
        _lock: lock_data_dir_waiting(&data_dir)
            .await
            .map_err(ServerError::DataDir)?,
        released: watch::channel(()).0,
    });
    crate::schedules::init(&data_dir);
    crate::attachments::init(&data_dir);
    crate::search_index::init(&data_dir, opts.background_tasks);
    crate::worktree_setup::init(&data_dir);
    owned::open();
    crate::checkpoint::open();
    // Before anything can spawn an owned process: what the last run left behind.
    let previous_owned = owned::registry::init(&data_dir);
    if opts.log_to_file || opts.log_to_stdout {
        logging::init(
            opts.log_to_file.then_some(data_dir.as_path()),
            opts.log_to_stdout,
        );
    }

    let had_store = data_dir.join("store.json").exists();
    let store = match &opts.data_dir {
        Some(_) => Store::load_from(&data_dir),
        None => Store::load(),
    };
    let store = Arc::new(store.with_server_lease(Arc::clone(&lease)));
    let remote = remote::Remote::new(&data_dir);
    let mut current = store.settings().await;
    // Not noted by an earlier version: a store without the setting has its default, but
    // without any store nobody knows.
    if remote.was_limited().unwrap_or(!had_store) && !store.phone_scope_known().await {
        // The settings are gone, the paired phones are not.
        current.privacy.local_sessions_only = true;
        let limit = serde_json::json!({ "privacy": { "localSessionsOnly": true } });
        if store.update_settings_then(&limit, |_, _| {}).await.is_err() {
            tracing::warn!("could not save that phones see only shared sessions");
            // Saved with the next change, which must not start from the default.
            store.assume_settings(&current).await;
        }
    }
    // Phone access moved behind a switch of its own: whoever uses it keeps it.
    if current.labs.phone.is_none() && remote.in_use() {
        current.labs.phone = Some(true);
        let on = serde_json::json!({ "labs": { "phone": true } });
        if store.update_settings_then(&on, |_, _| {}).await.is_err() {
            tracing::warn!("could not save that phone access stays on");
            store.assume_settings(&current).await;
        }
    }
    settings::set_current(current.clone());

    let port = addr.port();
    BOUND_PORT.store(port, Ordering::Relaxed);

    // Before the token, which may be replaced: what is saved must stay readable.
    let (recovery_secret, journal) = match security::load_or_create_recovery_secret(&data_dir) {
        Ok(secret) => {
            let journal = crate::chat_recovery::Journal::new(&data_dir, &secret);
            (secret, journal)
        }
        Err(secret) => {
            let journal = crate::chat_recovery::Journal::for_this_run(&data_dir, &secret);
            (secret, journal)
        }
    };
    if let Err(error) = journal.check() {
        tracing::warn!(%error, "the chat recovery file could not be checked");
    }
    // Without the saved key only the old token can read that: it is not replaced yet.
    let api_token = if std::fs::symlink_metadata(data_dir.join("recovery-key")).is_ok() {
        security::load_or_create_token(&data_dir)
    } else {
        Err(std::io::Error::other("the recovery key is not saved"))
    };
    let api_token = api_token.unwrap_or_else(|error| {
        // Still safe: the token just is not shared with the CLI for this run.
        tracing::warn!(kind = ?error.kind(), "could not save the API token; using one for this run only");
        let mut bytes = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut bytes);
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    });

    let state = Arc::new(AppState {
        store,
        http: providers::build_http_client(),
        news: RwLock::new(NewsSnapshot::default()),
        oauth: Arc::new(OAuthManager::for_server(addr)),
        notifier: Arc::new(Notifier::persistent(data_dir.join("alerts-sent.json"))),
        updater: Arc::new(updater::UpdateManager::new()),
        guard: security::Guard::for_addr(addr, api_token.as_str()),
        checkpoints: Arc::new(crate::chat_recovery::ReplyCheckpoints::new(journal.clone())),
        journal,
        remote,
        recovery_secret,
        port,
        data_dir: data_dir.clone(),
    });

    if let Some(previous) = previous_owned.filter(|j| !j.records.is_empty()) {
        let lease = Arc::clone(&lease);
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            let killed = owned::registry::reconcile(previous)
                .iter()
                .filter(|(_, d)| matches!(d, owned::registry::Decision::Kill { .. }))
                .count();
            tracing::info!(killed, "owned sessions from the last run reconciled");
            // Only now may a session be resumed: its old process is gone.
            owned::registry::mark_reconciled();
        });
    } else {
        owned::registry::mark_reconciled();
    }
    crate::profiles::init(&state.data_dir);
    crate::provider_login::init(&state.data_dir, &state.store, &state.http);
    crate::gpt_accounts::init(
        &state.data_dir,
        Arc::clone(&state.store),
        state.http.clone(),
    );
    let mut background = if opts.background_tasks {
        spawn_background(&state, Arc::clone(&lease))
    } else {
        Vec::new()
    };

    let static_dir = match opts.static_dir {
        Some(dir) => std::path::absolute(dir)
            .ok()
            .filter(|d| d.join("index.html").is_file()),
        // Through a symlink on `PATH` (`~/.local/bin/seeagents`), `current_exe` is
        // the link on macOS: the binary's own location is checked too.
        None => std::env::current_exe().ok().and_then(|exe| {
            resolve_web_dist(&exe).or_else(|| resolve_web_dist(&exe.canonicalize().ok()?))
        }),
    };
    let serves_ui = static_dir.is_some();
    // Ends the live feeds on shutdown: graceful shutdown waits for open streams.
    let (closing_tx, closing_rx) = tokio::sync::watch::channel(false);
    let mut shutdown_rx = closing_rx.clone();
    let admission = closing_rx.clone();
    let app = build_router(Arc::clone(&state), static_dir.clone())
        .layer(axum::middleware::from_fn(
            move |req, next: axum::middleware::Next| {
                let mut admission = admission.clone();
                async move {
                    if *admission.borrow() {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    // Axum's connection tasks can outlive the accept loop. Give an
                    // admitted handler the drain interval even if its client stalls.
                    tokio::select! {
                        response = next.run(req) => response,
                        _ = async {
                            let _ = admission.wait_for(|closed| *closed).await;
                            tokio::time::sleep(HTTP_DRAIN).await;
                        } => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    }
                }
            },
        ))
        .layer(axum::Extension(Closing(closing_rx)));
    // Phone requests are checked against an allow-list, then served by this same router.
    state.remote.set_scope(phone_scope(&current));
    // Off under Labs, though turning it off may not have reached the phone file.
    if !current.labs.phone_on() && state.remote.status().enabled {
        let _ = state.remote.disable();
    }
    state.remote.end_left_over_tunnel().await;
    state.remote.attach(app.clone(), addr, static_dir);

    let serve_task = tokio::spawn(async move {
        // A slow response body can keep an axum connection alive after the drain
        // deadline. Only executing requests need to retain the router and its store.
        let app = Arc::new(app);
        let routes = Arc::downgrade(&app);
        let service = tower::service_fn(move |request| {
            let router = routes.upgrade();
            async move {
                match router {
                    Some(router) => tower::ServiceExt::oneshot((*router).clone(), request).await,
                    None => Ok(StatusCode::SERVICE_UNAVAILABLE.into_response()),
                }
            }
        });
        let served = axum::serve(listener, axum::ServiceExt::into_make_service(service))
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.wait_for(|closed| *closed).await;
            })
            .await;
        drop(app);
        if let Err(error) = served {
            tracing::error!(kind = ?error.kind(), "server task ended with an error");
        }
    });

    crate::desktop::update_tray_quota(&state.store.snapshot().await.accounts);
    // Warm the agent board so the first window opens on data instead of a spinner.
    // Tied to background tasks so tests and `--no-background` runs never scan logs early.
    if opts.background_tasks {
        warm_board_cache();
    }

    // Independent of optional account refresh jobs and WebView subscriptions.
    background.push(tokio::spawn(owned::live::monitor_turns()));
    let checkpoints = state.checkpoints.clone();
    let checkpoint_lease = lease.clone();
    background.push(tokio::spawn(async move {
        // Aborting this task on server shutdown (including desktop quit) drops
        // the sleep hold before the task gives up its data directory lease.
        let mut keep_awake = crate::keep_awake::monitor();
        let mut last_check = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(400)).await;
            if last_check.elapsed() >= Duration::from_secs(2) {
                keep_awake();
                last_check = Instant::now();
            }
            if checkpoints.has_sessions() {
                let checkpoints = checkpoints.clone();
                let lease = checkpoint_lease.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _lease = lease;
                    checkpoints.flush();
                })
                .await;
            }
        }
    }));
    let port_file = data_dir.join(PORT_FILE);
    write_port_file(&port_file, addr);
    tracing::info!(
        port,
        fallback = port != opts.port && opts.port != 0,
        serves_ui,
        background_tasks = opts.background_tasks,
        version = updater::CURRENT_VERSION,
        "seeagents server listening on loopback"
    );

    Ok(ServerHandle {
        addr,
        data_dir,
        lease,
        api_token: state.guard.browser_token().to_owned(),
        port_file,
        remote: Arc::clone(&state.remote),
        oauth: Arc::clone(&state.oauth),
        shutdown: Some(closing_tx),
        serve_task: Some(serve_task),
        background,
        checkpoints: state.checkpoints.clone(),
    })
}

/// Minutes since local midnight, for quiet hours.
fn local_minute_of_day() -> u32 {
    let now = chrono::Local::now();
    now.hour() * 60 + now.minute()
}

fn spawn_background(state: &Arc<AppState>, lease: Arc<DataDirLease>) -> Vec<JoinHandle<()>> {
    let mut tasks = Vec::new();

    // Notices (needs you / failed / done / prompts) for phones and ntfy / webhooks.
    crate::notices::ensure_watcher();

    // Account profiles live in this data dir; limited sessions may go on elsewhere.
    let store = Arc::clone(&state.store);
    tasks.push(crate::handoff::spawn_watcher(store, keep_choice(state)));

    // Owned sessions idle past `sessions.ownedIdleMinutes` are let go, once a minute.
    tasks.push(tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            owned::sweep().await;
        }
    }));

    // Search index of past conversations: built and kept current at low priority.
    tasks.push(crate::search_index::spawn(lease));

    // Scheduled sessions: start whatever is due, every 30 seconds.
    let keep = keep_choice(state);
    tasks.push(tokio::spawn(async move {
        loop {
            tokio::time::sleep(crate::schedules::TICK).await;
            crate::schedules::tick(&keep).await;
        }
    }));

    // Update check: 15s after boot, then every 6 hours (when `updates.auto` is on).
    {
        let st = Arc::clone(state);
        tasks.push(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(15)).await;
            loop {
                if settings::current().updates.auto {
                    let notify_on = st.store.snapshot().await.notifications.enabled;
                    st.updater.run_background_check(&st.http, notify_on).await;
                }
                tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
            }
        }));
    }

    // Startup: first news fetch, non-intrusive local discovery, first quota sync.
    {
        let st = Arc::clone(state);
        tasks.push(tokio::spawn(async move {
            let initial_news = news::fetch_news(&st.http).await;
            *st.news.write().await = initial_news;

            // Known before the first message (see `can_suggest`).
            let current = settings::current();
            if current.sessions.prompt_suggestions
                && current.provider_enabled(crate::models::ProviderKind::Claude)
                && let Some(bin) = sessions::find_cli_binary("claude")
            {
                owned::stream::can_suggest(&bin);
            }
            // Connect this computer's logins without a click. The OS credential store
            // (where Claude Code keeps its login on macOS) is read once here, when
            // `credentialVault` allows it; macOS asks the first time.
            // Cross-model delegation works without setup: keep the skill in place.
            if settings::current().auto_delegate {
                match tokio::task::spawn_blocking(|| setup::sync_delegate_skill(true)).await {
                    Ok(Ok(changed)) if !changed.is_empty() => {
                        tracing::info!(changed = changed.len(), "delegate skill installed");
                    }
                    Ok(Err(error)) => {
                        tracing::warn!(%error, "could not install the delegate skill")
                    }
                    _ => {}
                }
            }
            // The approval hook names this executable: point it at the current one
            // after an update or a move (nothing is written when it already does).
            if settings::current().phone_approvals {
                match tokio::task::spawn_blocking(|| setup::sync_approval_hook(true)).await {
                    Ok(Ok(true)) => tracing::info!("phone approval hook updated"),
                    Ok(Err(error)) => {
                        tracing::warn!(%error, "could not update the phone approval hook")
                    }
                    _ => {}
                }
            }
            if may_search(&st).await {
                let (discovered, _) = discover_enabled(&st, true, true).await;
                let (added, updated, ..) = merge_discovered(&st, discovered, false).await;
                tracing::info!(added, updated, "startup login discovery");
            }
            refresh_all_accounts(&st).await;
        }));
    }

    // Logins made later (a new `codex login`, another Claude account, Antigravity
    // opened) are picked up every 10 minutes from files and local apps only, so the
    // credential store is never asked again in the background.
    {
        let st = Arc::clone(state);
        tasks.push(tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(600)).await;
                if !may_search(&st).await {
                    continue;
                }
                let (discovered, _) = discover_enabled(&st, false, true).await;
                let known = st.store.snapshot().await;
                let new: Vec<AccountRecord> = discovered
                    .into_iter()
                    .filter(|acc| !known.accounts.iter().any(|a| a.id == acc.id))
                    .collect();
                if !new.is_empty() {
                    let (added, ..) = merge_discovered(&st, new, false).await;
                    tracing::info!(added, "new local login found");
                }
            }
        }));
    }

    // Periodic refresh. The interval comes from `refresh.quota` and is re-read every
    // tick, so a settings change applies without a restart. News: every 10 minutes.
    {
        let st = Arc::clone(state);
        tasks.push(tokio::spawn(async move {
            let mut last_quota = Instant::now();
            let mut last_news = Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                let current = settings::current();
                // Reset clock: from stored reset times, every tick, no network.
                let mut persisted = st.store.snapshot().await;
                persisted
                    .accounts
                    .retain(|a| current.provider_enabled(a.provider));
                for account in &persisted.accounts {
                    crate::pace::observe(account);
                }
                crate::desktop::update_tray_quota(&persisted.accounts);
                let n = &current.notifications;
                let low_levels: &[u8] = if n.limit_low {
                    &n.limit_low_levels
                } else {
                    &[]
                };
                if (n.reset_countdown || n.quota_evaporation || !low_levels.is_empty())
                    && !current.in_quiet_hours(local_minute_of_day())
                    && persisted.notifications.enabled
                {
                    st.notifier
                        .quota_clock(
                            &persisted.accounts,
                            chrono::Utc::now(),
                            n.reset_countdown,
                            n.quota_evaporation,
                            low_levels,
                            crate::desktop::language(),
                        )
                        .await;
                }
                let ui_active = st.guard.active_within(600);
                if last_quota.elapsed() < current.quota_interval(ui_active) {
                    continue;
                }
                last_quota = Instant::now();
                let started = Instant::now();
                refresh_all_accounts(&st).await;
                if last_news.elapsed() >= Duration::from_secs(600) {
                    last_news = Instant::now();
                    let latest = news::fetch_news(&st.http).await;
                    *st.news.write().await = latest;
                }
                tracing::debug!(
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    ui_active,
                    "background quota refresh finished"
                );
                if current.in_quiet_hours(local_minute_of_day()) {
                    continue;
                }
                let persisted = st.store.snapshot().await;
                let news_snap = st.news.read().await.clone();
                let lang = crate::desktop::language();
                let dash = advisor::build_dashboard(&persisted, news_snap, lang.code());
                let notify =
                    crate::notifier::switched_on(persisted.notifications.clone(), &current);
                st.notifier.evaluate(&dash, &notify, lang).await;
            }
        }));
    }
    tasks
}

fn build_router(state: Arc<AppState>, static_dir: Option<PathBuf>) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/meta", get(get_meta))
        .route("/diagnostics/responsiveness", get(get_responsiveness))
        .route("/settings", get(get_settings).patch(patch_settings))
        .route("/gpt/accounts", get(gpt_accounts).post(prepare_gpt_account))
        .route("/gpt/account", axum::routing::put(select_gpt_account))
        .route("/accounts/codex-selection", get(get_codex_selection))
        .route("/accounts/{id}/use", post(use_codex_account))
        .route("/accounts/selections", get(get_selections))
        .route(
            "/accounts/{provider}/use-default",
            post(reset_execution_login),
        )
        .route("/dashboard", get(get_dashboard))
        .route("/cook", get(get_cook_order))
        .route("/refresh", post(post_refresh_all))
        .route("/discover", post(post_discover))
        .route("/accounts", post(post_manual_account))
        .route("/accounts/{id}", patch(patch_account))
        .route("/accounts/{id}", delete(delete_account))
        .route("/accounts/{id}/refresh", post(post_refresh_one))
        .route("/news/refresh", post(post_refresh_news))
        .route("/promos", post(post_promo))
        .route("/promos/{id}", delete(delete_promo))
        .route("/notifications", patch(patch_notifications))
        .route("/notifications/test", post(post_test_notification))
        .route("/oauth/start", post(post_oauth_start))
        .route("/claude-login", post(post_claude_login))
        .route(
            "/claude-login/{id}",
            get(get_claude_login).delete(delete_claude_login),
        )
        .route("/oauth/sessions/{id}", get(get_oauth_session))
        .route("/oauth/sessions/{id}/code", post(post_oauth_code))
        .route("/oauth/sessions/{id}/open", post(post_oauth_open_browser))
        .route("/oauth/google/callback", get(get_google_callback))
        .route("/sessions", get(get_sessions))
        .route("/sessions/{provider}/{id}", get(get_session_detail))
        .route("/board", get(get_board))
        .route("/history", get(get_history).post(post_history))
        .route("/search", get(get_search))
        .route("/artifacts", get(get_artifacts))
        .route("/extensions", get(get_extensions))
        .route("/files/open", post(post_open_file))
        .route("/open-url", post(post_open_url))
        .route("/pull-requests", post(post_pull_requests))
        .route("/notices", get(get_notices))
        .route("/usage", get(get_usage))
        .route("/ports", get(get_ports))
        .route("/previews", get(get_previews).post(post_preview))
        .route("/previews/{port}", delete(delete_preview))
        .route("/owned", get(get_owned))
        // Images up to 10 MB arrive base64-encoded: above axum's 2 MB default.
        .route(
            "/attachments",
            post(post_attachment).layer(axum::extract::DefaultBodyLimit::max(
                crate::attachments::MAX_BYTES / 3 * 4 + 64 * 1024,
            )),
        )
        .route(
            "/attachments/file",
            post(post_file_attachment).layer(axum::extract::DefaultBodyLimit::max(
                crate::attachments::MAX_BYTES,
            )),
        )
        .route("/attachments/{name}/preview", get(get_attachment_preview))
        .route("/schedules", get(get_schedules).post(post_schedule))
        .route("/schedules/lost", get(get_lost_schedules))
        .route("/schedules/{id}", put(put_schedule).delete(delete_schedule))
        .route("/schedules/{id}/enabled", post(post_schedule_enabled))
        .route("/schedules/{id}/run", post(post_schedule_run))
        .route("/models", get(get_models))
        .route(
            "/sessions/{provider}/{id}/native-terminal",
            post(post_native_terminal),
        )
        .route("/sessions/codex/{id}/goal", post(post_codex_goal))
        .route("/permission-modes", get(get_permission_modes))
        .route(
            "/sessions/{provider}/{id}/permission-mode",
            get(get_session_permission).post(post_session_permission),
        )
        .route("/sessions/{provider}/{id}/login", get(get_session_login))
        .route("/commands", get(get_commands))
        .route(
            "/sessions/{provider}/{id}/subagents/{agent_id}",
            get(get_subagent_events),
        )
        .route("/sessions/{provider}/{id}/events", get(get_session_events))
        .route("/sessions/{provider}/{id}/export", get(get_session_export))
        .route("/sessions/{provider}/{id}/image", get(get_session_image))
        .route(
            "/sessions/{provider}/{id}/open-folder",
            post(post_open_session_folder),
        )
        .route("/sessions/{provider}/{id}/live", get(get_session_live))
        .route("/sessions/{provider}/{id}/live/ack", post(ack_live_reply))
        .route(
            "/sessions/{provider}/{id}/compact",
            post(post_session_compact),
        )
        .route(
            "/sessions/{provider}/{id}/checkpoints",
            get(get_checkpoints),
        )
        .route(
            "/sessions/{provider}/{id}/checkpoints/preview",
            post(post_checkpoint_preview),
        )
        .route("/sessions/{provider}/{id}/rewind", post(post_rewind))
        .route("/sessions/{provider}/{id}/diff", get(get_session_diff))
        .route("/sessions/{provider}/{id}/git", get(get_session_git))
        .route(
            "/sessions/{provider}/{id}/git/failed-log",
            get(get_failed_log),
        )
        .route(
            "/sessions/{provider}/{id}/git/commit",
            post(post_git_commit),
        )
        .route(
            "/sessions/{provider}/{id}/git/push",
            get(get_push_target).post(post_git_push),
        )
        .route("/sessions/{provider}/{id}/git/pr", post(post_git_pr))
        .route(
            "/sessions/{provider}/{id}/git/files",
            // It may carry the part of a diff (up to 1 MB, before JSON escapes it).
            post(post_git_files).layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route("/sessions/{provider}/{id}/git/hunk", post(post_git_hunk))
        .route(
            "/sessions/{provider}/{id}/git/pr-comments",
            get(get_git_pr_comments),
        )
        .route(
            "/sessions/{provider}/{id}/terminal",
            post(post_terminal_ticket),
        )
        .route("/terminal/ws", get(get_terminal_ws))
        .route("/terminal/ticket", post(post_folder_terminal_ticket))
        .route("/terminal/{id}", axum::routing::delete(delete_terminal))
        .route("/sessions/open", post(post_open_native_app))
        .route("/sessions/focus", post(post_focus_session))
        .route(
            "/sessions/send",
            post(post_send_session_prompt)
                .layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route("/chat-recovery/key", get(recovery_key))
        .route(
            "/chat-recovery/session/{provider}/{id}",
            get(recovery_pending),
        )
        .route("/chat-recovery/receipt/{id}", delete(recovery_ack))
        .route("/sessions/stop", post(post_stop_session_run))
        .route("/sessions/trash", post(post_trash_session))
        .route("/sessions/shell", post(post_session_shell))
        .route(
            "/sessions/new",
            post(post_start_new_session)
                .layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route(
            "/temporary-chat",
            post(crate::temporary_chat::reply)
                .layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route("/sessions/handoff", post(post_session_handoff))
        .route("/conversations", get(get_conversations))
        .route("/conversations/switch", post(switch_conversation))
        .route("/profiles", get(get_profiles))
        .route("/profiles/{id}", post(post_profile))
        .route("/pick-folder", post(post_pick_folder))
        .route(
            "/worktrees",
            get(crate::worktree_manage::get_list).post(crate::worktree_manage::post_create),
        )
        .route(
            "/worktrees/remove",
            post(crate::worktree_manage::post_remove),
        )
        .route(
            "/worktrees/pending/{id}",
            get(crate::worktree_manage::get_pending),
        )
        .route("/worktrees/prune", post(crate::worktree_manage::post_prune))
        .route("/worktrees/setup", post(crate::worktree_manage::post_setup))
        .route(
            "/worktrees/setup/{id}",
            get(crate::worktree_manage::get_setup),
        )
        .route("/setup/status", get(get_setup_status))
        .route("/setup/open-settings", post(post_open_settings))
        .route("/setup/install-cli", post(post_install_cli))
        .route("/setup/autostart", post(post_set_launch_at_login))
        .route("/setup/app-ax", post(post_parent_app_ax))
        .route("/app/quit", post(post_app_quit))
        .route("/app/update", get(get_app_update).post(post_app_update))
        .route("/app/dictation", post(post_app_dictation))
        .route("/app/window", post(post_app_window))
        .route("/update/status", get(get_update_status))
        .route("/update/check", get(get_update_check))
        .route("/update/apply", post(post_update_apply))
        .route("/update/prefs", patch(patch_update_prefs))
        .route("/remote", get(get_remote_status))
        .route("/remote/pair", post(post_remote_pair))
        .route("/remote/disable", post(post_remote_disable))
        .route("/remote/devices/{id}", delete(delete_remote_device))
        .route("/remote/relay", put(put_remote_relay))
        .route("/remote/lan", put(put_remote_lan))
        .route("/remote/direct", put(put_remote_direct))
        .route("/remote/direct/open-tailscale", post(post_open_tailscale))
        .route("/approvals", get(get_approvals))
        .route("/approvals/request", post(post_approval_request))
        .route("/approvals/{id}", post(post_approval_answer))
        .route("/auth/ticket", post(post_auth_ticket))
        .route("/auth/exchange", post(post_auth_exchange))
        .fallback(api_not_found);

    let mut app = Router::new().nest("/api", api);
    if let Some(dist) = static_dir {
        // Single-page app: unknown paths get index.html so the hash router can take over.
        let serve = ServeDir::new(&dist).fallback(ServeFile::new(dist.join("index.html")));
        app = app.fallback_service(serve);
    }
    // No CORS layer on purpose: the UI is served from this same origin.
    app.layer(axum::middleware::from_fn(cache_headers))
        .layer(axum::middleware::from_fn_with_state(
            state.guard.clone(),
            security::guard,
        ))
        .with_state(state)
}

/// `Cache-Control` per kind of response:
/// - `/api/*`: `no-store`, so session content never lands in a disk cache;
/// - `/assets/*` (content-hashed by Vite): cached for a year, immutable;
/// - everything else (`index.html`, SPA routes): `no-cache`, so an update is
///   picked up on the next load instead of running a stale UI.
async fn cache_headers(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let value = cache_control_for(req.uri().path());
    let mut res = next.run(req).await;
    res.headers_mut()
        .entry(axum::http::header::CACHE_CONTROL)
        .or_insert(axum::http::HeaderValue::from_static(value));
    res
}

fn cache_control_for(path: &str) -> &'static str {
    if path == "/api" || path.starts_with("/api/") {
        "no-store"
    } else if path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

fn error_json(
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
) -> axum::response::Response {
    (
        status,
        Json(serde_json::json!({ "error": code, "message": message.into() })),
    )
        .into_response()
}

fn gpt_response<T: serde::Serialize>(
    r: std::result::Result<T, String>,
) -> axum::response::Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => error_json(StatusCode::CONFLICT, "gpt_account", e),
    }
}
async fn get_codex_selection(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    gpt_response(crate::gpt_accounts::quota::status(
        &state.store.snapshot().await.accounts,
    ))
}
async fn get_selections(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let a = state.store.snapshot().await.accounts;
    gpt_response((|| -> std::result::Result<serde_json::Value, String> {
        Ok(
            serde_json::json!({"codex":crate::gpt_accounts::quota::status(&a)?,
        "claude":crate::provider_login::status(ProviderKind::Claude,&a)?,"antigravity":crate::provider_login::status(ProviderKind::Antigravity,&a)?}),
        )
    })())
}
async fn reset_execution_login(Path(p): Path<ProviderKind>) -> impl IntoResponse {
    if p == ProviderKind::Codex {
        gpt_response(owned::codex::switch_account(None).await)
    } else {
        gpt_response(crate::provider_login::choose(p, None).await)
    }
}
async fn use_codex_account(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let accounts = state.store.snapshot().await.accounts;
    let Some(account) = accounts.iter().find(|a| a.id == id) else {
        return error_json(
            StatusCode::NOT_FOUND,
            "gpt_account",
            "quota_account_unavailable",
        );
    };
    if account.provider != ProviderKind::Codex {
        return gpt_response(
            match crate::provider_login::choose(account.provider, Some(&id)).await {
                Ok(()) => crate::provider_login::status(
                    account.provider,
                    &state.store.snapshot().await.accounts,
                ),
                Err(e) => Err(e),
            },
        );
    }
    match crate::gpt_accounts::quota::choose(account).await {
        Ok(()) => gpt_response(crate::gpt_accounts::quota::status(
            &state.store.snapshot().await.accounts,
        )),
        Err(e) => error_json(StatusCode::CONFLICT, "gpt_account", e),
    }
}
async fn gpt_accounts() -> impl IntoResponse {
    gpt_response(crate::gpt_accounts::list())
}
async fn prepare_gpt_account() -> impl IntoResponse {
    gpt_response(crate::gpt_accounts::prepare())
}
#[derive(serde::Deserialize)]
struct GptSelection {
    id: String,
}
async fn select_gpt_account(Json(input): Json<GptSelection>) -> impl IntoResponse {
    let id = if input.id == "default" {
        None
    } else {
        match uuid::Uuid::parse_str(&input.id) {
            Ok(id) => Some(id),
            Err(_) => {
                return error_json(
                    StatusCode::BAD_REQUEST,
                    "gpt_account",
                    "Invalid GPT account",
                );
            }
        }
    };
    gpt_response(
        owned::codex::switch_account(id)
            .await
            .and_then(|()| crate::gpt_accounts::list()),
    )
}

async fn api_not_found() -> impl IntoResponse {
    error_json(StatusCode::NOT_FOUND, "not_found", "No such API route.")
}

/// `?lang=` when given, else the language chosen in settings (unless `system`), else
/// English. The advisor accepts `ko`, `en`, `ja`, `zh-CN` and falls back to `en`.
fn resolve_lang(requested: Option<&str>) -> String {
    match requested.map(str::trim).filter(|l| !l.is_empty()) {
        Some(lang) => lang.to_owned(),
        None => {
            let current = settings::current();
            if current.language == "system" {
                "en".to_owned()
            } else {
                current.language.clone()
            }
        }
    }
}

fn parse_provider(raw: &str) -> Option<ProviderKind> {
    match raw.to_ascii_lowercase().as_str() {
        "codex" => Some(ProviderKind::Codex),
        "claude" => Some(ProviderKind::Claude),
        "antigravity" => Some(ProviderKind::Antigravity),
        _ => None,
    }
}

// ------------------------------------------------------------
// Settings, meta, focus
// ------------------------------------------------------------

/// `GET /api/settings`: the full object with defaults filled in.
async fn get_settings(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(state.store.settings().await)
}

/// Whether a settings change touches anything `board::Roots::from_settings` (or the
/// board build) reads: provider switches, session roots/thresholds/probe, privacy,
/// the open panes and per-session meta (titles, archive, pins).
fn board_settings_changed(old: &Settings, new: &Settings) -> bool {
    let panes = |s: &Settings| -> Vec<(String, String)> {
        s.layout
            .panes
            .iter()
            .map(|p| (p.provider.clone(), p.id.clone()))
            .collect()
    };
    old.providers != new.providers
        || old.sessions != new.sessions
        || old.privacy != new.privacy
        || panes(old) != panes(new)
        || old.extra.get("sessionMeta") != new.extra.get("sessionMeta")
}

/// Local session mode: phones reach only the sessions shared with `/phone`.
fn phone_scope(s: &Settings) -> Option<std::collections::HashSet<String>> {
    s.privacy
        .local_sessions_only
        .then(|| s.phone_sessions.iter().cloned().collect())
}

/// Make saved settings the ones that apply, together with what phones and the board may
/// show. Runs under the store lock: in the order of the saves, also when nobody waits for
/// the answer any more.
fn settings_saved(remote: &remote::Remote, old: &Settings, new: Settings) {
    remote.set_scope(phone_scope(&new));
    settings::set_current(new.clone());
    if old.privacy.redact_secrets != new.privacy.redact_secrets {
        board::clear_caches();
    }
    // Thresholds, roots and provider toggles all shape the board. Layout saves
    // (widths, focus) do not, and dropping the cache for them throws away a board
    // being built and makes phone lookups miss until the next build.
    // Privacy changes what may be shown at all, so the old board is never served;
    // anything else keeps serving it until the rebuild replaces it.
    if old.privacy != new.privacy {
        clear_board_cache();
    } else if board_settings_changed(old, &new) {
        invalidate_board_cache();
    }
}

/// Things that have to happen outside the store when a setting changes, after
/// `settings_saved`.
/// Returns the settings that are saved but could not take effect.
async fn apply_settings_change(
    state: &AppState,
    old: &Settings,
    new: &Settings,
    asked: &serde_json::Value,
) -> Vec<&'static str> {
    let mut failed = Vec::new();
    // In effect now, but not noted for a start without the settings file.
    if state.remote.was_limited() != Some(new.privacy.local_sessions_only) {
        failed.push("privacy.localSessionsOnly");
    }
    // The same value again is asked for when it could not be applied before.
    crate::desktop::update_tray_quota(&state.store.snapshot().await.accounts);
    if old.phone_approvals != new.phone_approvals || asked.get("phoneApprovals").is_some() {
        let enabled = new.phone_approvals;
        match tokio::task::spawn_blocking(move || setup::sync_approval_hook(enabled)).await {
            Ok(Ok(_)) => tracing::info!(enabled, "phone approval hook synced"),
            other => {
                let error = other.map_or_else(|e| e.to_string(), |r| r.err().unwrap_or_default());
                tracing::warn!(%error, "could not sync the phone approval hook");
                failed.push("phoneApprovals");
            }
        }
    }
    // Turned off, nothing of it may stay open. The phones stay paired.
    if !new.labs.phone_on()
        && (old.labs.phone_on() || asked.pointer("/labs/phone").is_some())
        && state.remote.status().enabled
        && state.remote.disable().is_err()
    {
        tracing::warn!("phone access could not be turned off");
        failed.push("labs.phone");
    }
    if old.auto_delegate != new.auto_delegate || asked.get("autoDelegate").is_some() {
        let enabled = new.auto_delegate;
        match tokio::task::spawn_blocking(move || setup::sync_delegate_skill(enabled)).await {
            Ok(Ok(changed)) => {
                tracing::info!(enabled, changed = changed.len(), "delegate skill synced")
            }
            other => {
                let error = other.map_or_else(|e| e.to_string(), |r| r.err().unwrap_or_default());
                tracing::warn!(%error, "could not sync the delegate skill");
                failed.push("autoDelegate");
            }
        }
    }
    // Under the desktop shell the autostart plugin owns the login item (the shell
    // watches this setting); writing a second one here would start the app twice.
    if (old.launch_at_login != new.launch_at_login || asked.get("launchAtLogin").is_some())
        && !crate::desktop::shell_attached()
    {
        let enabled = new.launch_at_login;
        let applied =
            tokio::task::spawn_blocking(move || setup::set_launch_at_login(enabled)).await;
        if !matches!(applied, Ok(Ok(_))) {
            tracing::warn!(
                enabled,
                "launch-at-login could not be applied by the server"
            );
            failed.push("launchAtLogin");
        }
    }
    if (old.updates.auto != new.updates.auto || asked.pointer("/updates/auto").is_some())
        && let Err(error) = state
            .updater
            .set_prefs(updater::UpdatePrefsReq {
                auto_check: Some(new.updates.auto),
                auto_install_releases: Some(new.updates.auto),
            })
            .await
    {
        tracing::warn!(%error, "update preferences could not be saved");
        failed.push("updates");
    }
    failed
}

/// `PATCH /api/settings`: deep-merge a partial object, validate, save, return the full
/// object. `400` with `{ error, field, message }` when a value is not acceptable;
/// nothing is saved in that case.
async fn patch_settings(
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> axum::response::Response {
    // On its own: a client that goes away must not leave a saved setting half applied.
    tokio::spawn(save_settings(state, body))
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn save_settings(state: Arc<AppState>, body: Bytes) -> axum::response::Response {
    let patch: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "invalid_json",
                "The request body must be a JSON object.",
            );
        }
    };
    // Two changes take effect in the order they were saved in.
    static APPLYING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _applying = APPLYING.lock().await;
    let remote = Arc::clone(&state.remote);
    match state
        .store
        .update_settings_then(&patch, move |old, new| settings_saved(&remote, old, new))
        .await
    {
        Ok((old, new)) => {
            let failed = apply_settings_change(&state, &old, &new, &patch).await;
            tracing::info!(
                changed = old != new,
                keys = patch.as_object().map(|m| m.len()).unwrap_or(0),
                "settings updated"
            );
            let mut answer = serde_json::json!(new);
            if !failed.is_empty() {
                answer["notApplied"] = serde_json::json!(failed);
            }
            Json(answer).into_response()
        }
        Err(SettingsUpdateError::Invalid(error)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "invalid_settings",
                "field": error.field,
                "code": error.code,
                "message": error.message,
            })),
        )
            .into_response(),
        Err(SettingsUpdateError::Storage(cause)) => {
            tracing::error!(%cause, "settings could not be saved");
            error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_failed",
                "The settings could not be saved.",
            )
        }
    }
}

fn platform_code() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

async fn get_responsiveness(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(crate::responsiveness::recent(&state.data_dir))
}

/// `GET /api/meta`: what the UI needs before it can render anything.
async fn get_meta(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let locale = sys_locale::get_locale()
        .filter(|l| !l.trim().is_empty())
        .unwrap_or_else(|| "en".to_owned());
    let installed = tokio::task::spawn_blocking(|| {
        [
            ("claude", "claude"),
            ("codex", "codex"),
            ("antigravity", "agy"),
        ]
        .into_iter()
        .filter(|(_, cli)| sessions::find_cli_binary(cli).is_some())
        .map(|(provider, _)| provider)
        .collect::<Vec<_>>()
    })
    .await
    .ok();
    Json(serde_json::json!({
        "installed": installed,
        "cliPathsMissing": crate::settings::current().missing_cli_paths(),
        "version": updater::CURRENT_VERSION,
        "commit": updater::CURRENT_COMMIT,
        "platform": platform_code(),
        "locale": locale,
        "dataDir": state.data_dir.to_string_lossy(),
        "port": state.port,
        "recoveryRenewed": state.journal.renewed_at(),
        "languages": ["ko", "en", "ja", "zh-CN"],
    }))
}

#[derive(Deserialize)]
struct FocusReq {
    provider: String,
    id: String,
}

/// `POST /api/sessions/focus`: bring the window that owns the session to the front.
async fn post_focus_session(body: Bytes) -> impl IntoResponse {
    let Ok(req) = serde_json::from_slice::<FocusReq>(&body) else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Expected a JSON body { provider, id }.",
        );
    };
    let Some(provider) = parse_provider(&req.provider) else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "invalid_provider",
            "provider must be claude, codex or antigravity.",
        );
    };
    let id_ok = !req.id.is_empty()
        && req.id.len() <= 128
        && req
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !id_ok {
        return error_json(
            StatusCode::BAD_REQUEST,
            "invalid_id",
            "id is not a session id.",
        );
    }
    let result = focus::focus_session(provider, &req.id).await;
    tracing::info!(ok = result.ok, method = result.method, "focus requested");
    Json(result).into_response()
}

// ------------------------------------------------------------
// Existing routes
// ------------------------------------------------------------

fn resolve_web_dist(exe: &std::path::Path) -> Option<PathBuf> {
    let parent = exe.parent()?;
    let installed = parent.join("web/dist");
    if installed.join("index.html").is_file() {
        return Some(installed);
    }
    // The desktop app's own bundle: `Contents/Resources/web` on macOS, `web` beside the
    // program on Windows (`resources` in tauri.conf.json).
    let bundled = if parent.file_name().is_some_and(|n| n == "MacOS") {
        parent.parent()?.join("Resources/web")
    } else {
        parent.join("web")
    };
    if bundled.join("index.html").is_file() {
        return Some(bundled);
    }
    // A binary built in this checkout can serve the UI built alongside its
    // sources. An installed binary must never search its working directory or
    // arbitrary ancestors of its installation for pages to authenticate.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let target = parent.parent()?;
    let dist = root.join("web/dist");
    (matches!(parent.file_name()?.to_str()?, "release" | "debug")
        && (target == root.join("target") || target == root.join("src-tauri/target"))
        && dist.join("index.html").is_file())
    .then_some(dist)
}

/// Sync every enabled account of every enabled provider (`providers.*` settings).
async fn refresh_all_accounts(state: &AppState) -> bool {
    let mut saved = true;
    let snapshot = state.store.snapshot().await;
    let current = settings::current();
    for acc in snapshot.accounts {
        if !acc.enabled || !current.provider_enabled(acc.provider) {
            continue;
        }
        if let Err(error) = sync_existing_account(state, acc).await {
            tracing::warn!(%error, "could not save quota refresh");
            saved = false;
        }
    }
    crate::desktop::update_tray_quota(&state.store.snapshot().await.accounts);
    saved
}

/// One refresh per account at a time: two concurrent syncs of one OAuth login would
/// spend the same single-use refresh token, and the loser's error would stick.
pub(crate) fn account_sync_lock(id: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: std::sync::LazyLock<
        std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    > = std::sync::LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(locks.entry(id.to_owned()).or_default())
}

/// Apply a provider response only to the account version that requested it.
/// Network I/O runs outside the store lock. The comparison and replacement
/// run together under that lock and cannot recreate a deleted account.
async fn sync_existing_account(
    state: &AppState,
    before: AccountRecord,
) -> std::result::Result<bool, String> {
    let lock = account_sync_lock(&before.id);
    let _sync = lock.lock().await;
    // A refresh that finished while this one waited may have rotated the tokens.
    let Some(before) = state
        .store
        .snapshot()
        .await
        .accounts
        .into_iter()
        .find(|a| a.id == before.id)
    else {
        return Ok(false);
    };
    let mut refreshed = before.clone();
    providers::sync_account(&state.http, &mut refreshed).await;
    save_account_refresh(&state.store, &before, refreshed).await
}

pub(crate) async fn save_account_refresh(
    store: &Store,
    before: &AccountRecord,
    refreshed: AccountRecord,
) -> std::result::Result<bool, String> {
    let saved = store
        .update_account(&before.id, |current| {
            if let Some(merged) = merge_refresh(before, current, &refreshed) {
                *current = merged;
            }
        })
        .await;
    match saved {
        Ok(account) => Ok(account.is_some()),
        Err(error) => {
            // The refresh may have spent the old token: keep the new one for the next save.
            store.assume_credentials(before, refreshed).await;
            Err(error)
        }
    }
}

/// Quota nobody else saved meanwhile is replaced whatever the clock says (it can be set
/// back); otherwise the times decide. Other fields keep concurrent edits. A reconnect
/// invalidates the request.
fn merge_refresh(
    before: &AccountRecord,
    current: &AccountRecord,
    refreshed: &AccountRecord,
) -> Option<AccountRecord> {
    let (Ok(serde_json::Value::Object(base)), Ok(serde_json::Value::Object(mut mine))) =
        (serde_json::to_value(before), serde_json::to_value(current))
    else {
        return None;
    };
    let Ok(serde_json::Value::Object(theirs)) = serde_json::to_value(refreshed) else {
        return None;
    };
    if base.get("credentials") != mine.get("credentials")
        && theirs.get("credentials") != mine.get("credentials")
    {
        return None;
    }
    const QUOTA: [&str; 4] = [
        "windows",
        "last_synced_at",
        "last_error",
        "failed_sync_started_at",
    ];
    let asked = refreshed.last_synced_at != before.last_synced_at
        || refreshed.failed_sync_started_at != before.failed_sync_started_at;
    let untouched = QUOTA.iter().all(|key| base.get(*key) == mine.get(*key));
    for (key, value) in theirs {
        let take = if QUOTA.contains(&key.as_str()) {
            asked && untouched
        } else {
            base.get(&key) == mine.get(&key)
        };
        if take {
            mine.insert(key, value);
        }
    }
    let mut merged: AccountRecord = serde_json::from_value(serde_json::Value::Object(mine)).ok()?;
    if asked && !untouched {
        merged.needs_reconnect = current.needs_reconnect;
        merged.merge_quota(refreshed);
        // An older version saves a failure without its time. One that appeared meanwhile stays.
        if merged.last_error.is_none()
            && current.failed_sync_started_at.is_none()
            && current.last_error != before.last_error
        {
            merged.last_error.clone_from(&current.last_error);
        }
    }
    Some(merged)
}

// Phone access (src/remote.rs). These routes live on the loopback API, behind the
// usual guard: only this machine can turn phone access on, make a QR or drop a phone.

#[derive(Deserialize)]
struct RelayReq {
    url: Option<String>,
}

/// Set or clear the relay that lets a phone reach this computer away from home.
async fn put_remote_relay(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RelayReq>,
) -> axum::response::Response {
    match state.remote.set_relay(req.url) {
        Ok(()) => Json(state.remote.status()).into_response(),
        Err(e) => e.into_response(),
    }
}

#[derive(Deserialize)]
struct LanReq {
    allow: bool,
}

/// Allow or stop phone access on the local network (plain HTTP; off by default).
async fn put_remote_lan(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LanReq>,
) -> axum::response::Response {
    match state.remote.set_lan_http(req.allow).await {
        Ok(()) => Json(state.remote.status()).into_response(),
        Err(e) => e.into_response(),
    }
}

#[derive(Deserialize)]
struct DirectReq {
    on: bool,
}

/// Let phones reach this computer directly through Tailscale Funnel, or stop that.
async fn put_remote_direct(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DirectReq>,
) -> axum::response::Response {
    if req.on && !state.store.settings().await.labs.phone_on() {
        return phone_lab_off();
    }
    match state.remote.set_direct(req.on).await {
        Ok(()) => Json(state.remote.status()).into_response(),
        Err(e) => e.into_response(),
    }
}

/// Bring up the Tailscale app, where the user signs in.
async fn post_open_tailscale() -> axum::response::Response {
    match tokio::task::spawn_blocking(crate::direct::open_app).await {
        Ok(true) => Json(serde_json::json!({ "ok": true })).into_response(),
        _ => error_json(
            StatusCode::NOT_FOUND,
            "tailscale_not_opened",
            "The Tailscale app could not be opened.",
        ),
    }
}

/// Permission requests waiting for an answer (desktop UI and paired phones).
async fn get_approvals() -> impl IntoResponse {
    Json(crate::approvals::pending())
}

/// From `seeagents approve-hook` (loopback only: not in the phone allow-list). Waits
/// for an answer while the user is away and a phone is paired; otherwise returns at once.
async fn post_approval_request(
    State(state): State<Arc<AppState>>,
    Json(req): Json<crate::approvals::HookRequest>,
) -> impl IntoResponse {
    let has_phone = state.remote.has_devices()
        && settings::current().phone_approvals
        && state.remote.phone_sees(&req.provider, &req.session_id);
    let (reply, _) = crate::approvals::request(req, has_phone).await;
    Json(serde_json::json!({ "decision": reply.decision, "answers": reply.answers }))
}

#[derive(Deserialize)]
struct ApprovalAnswer {
    decision: crate::approvals::Decision,
    /// For a question: question text → chosen label(s).
    #[serde(default)]
    answers: Option<std::collections::BTreeMap<String, String>>,
}

async fn post_approval_answer(
    Path(id): Path<String>,
    Json(req): Json<ApprovalAnswer>,
) -> axum::response::Response {
    let reply = crate::approvals::Reply {
        decision: req.decision,
        answers: req.answers,
    };
    match crate::approvals::answer_result(&id, reply).await {
        crate::approvals::AnswerResult::Delivered => {
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        crate::approvals::AnswerResult::DeliveryFailed => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({"error":"delivery_failed"})),
        )
            .into_response(),
        crate::approvals::AnswerResult::NotFound => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error":"not_found"})),
        )
            .into_response(),
    }
}

async fn get_remote_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(state.remote.status())
}

/// Phone access is a lab feature: nothing turns it on before that switch is on.
fn phone_lab_off() -> axum::response::Response {
    error_json(
        StatusCode::CONFLICT,
        "phone_lab_off",
        "Phone access is an experiment. Turn it on in Settings → Labs first.",
    )
}

async fn post_remote_pair(State(state): State<Arc<AppState>>) -> axum::response::Response {
    if !state.store.settings().await.labs.phone_on() {
        return phone_lab_off();
    }
    match state.remote.start_pairing().await {
        Ok(offer) => Json(offer).into_response(),
        Err(e) => e.into_response(),
    }
}

async fn post_remote_disable(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.remote.disable() {
        Ok(()) => Json(state.remote.status()).into_response(),
        Err(e) => e.into_response(),
    }
}

async fn delete_remote_device(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> axum::response::Response {
    match state.remote.revoke(&id) {
        Ok(true) => Json(state.remote.status()).into_response(),
        Ok(false) => error_json(
            StatusCode::NOT_FOUND,
            "device_not_found",
            "No such paired phone.",
        ),
        Err(e) => e.into_response(),
    }
}

/// Dev servers opened to paired phones (src/previews.rs), and whether one could be.
async fn get_previews(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(crate::previews::overview(&state.remote).await)
}

#[derive(Deserialize)]
struct PreviewReq {
    port: u16,
    #[serde(default = "one_hour")]
    hours: u64,
}

fn one_hour() -> u64 {
    1
}

async fn post_preview(
    State(state): State<Arc<AppState>>,
    Json(req): Json<PreviewReq>,
) -> axum::response::Response {
    match crate::previews::allow(&state.remote, req.port, req.hours).await {
        Ok(()) => Json(crate::previews::overview(&state.remote).await).into_response(),
        Err(e) => error_json(e.status(), e.code(), e.message()),
    }
}

async fn delete_preview(
    State(state): State<Arc<AppState>>,
    Path(port): Path<u16>,
) -> impl IntoResponse {
    // Ended already (its time ran out) is as good.
    state.remote.previews.end(port);
    Json(crate::previews::overview(&state.remote).await)
}

/// `POST /api/auth/ticket` (token required): a single-use ticket for a browser URL.
async fn post_auth_ticket(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ticket": state.guard.issue_ticket(),
        "expires_in": security::TICKET_TTL.as_secs(),
    }))
}

#[derive(Deserialize)]
struct ExchangeReq {
    ticket: String,
}

/// `POST /api/auth/exchange {ticket}` (no token): the token, once per ticket.
async fn post_auth_exchange(
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> axum::response::Response {
    let ticket = serde_json::from_slice::<ExchangeReq>(&body)
        .map(|r| r.ticket)
        .unwrap_or_default();
    match state.guard.redeem_ticket(&ticket) {
        Some(token) => Json(serde_json::json!({ "token": token })).into_response(),
        None => error_json(
            StatusCode::UNAUTHORIZED,
            "bad_ticket",
            "The ticket is unknown, used or expired.",
        ),
    }
}

#[derive(Deserialize, Default)]
struct HealthQuery {
    challenge: Option<String>,
}

async fn health(
    State(state): State<Arc<AppState>>,
    Query(q): Query<HealthQuery>,
) -> impl IntoResponse {
    let mut body = serde_json::json!({
        "ok": true,
        "app": "seeagents",
        "version": updater::CURRENT_VERSION,
        "commit": updater::CURRENT_COMMIT,
        "port": state.port,
    });
    // Lets local clients check who they talk to before they send the token.
    if let Some(challenge) = q
        .challenge
        .filter(|c| (16..=128).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        body["proof"] = security::server_proof(state.guard.token(), state.port, &challenge).into();
    }
    Json(body)
}

#[derive(Deserialize, Default)]
struct LangQuery {
    lang: Option<String>,
}

async fn get_dashboard(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LangQuery>,
) -> impl IntoResponse {
    let lang = resolve_lang(q.lang.as_deref());
    let lang = lang.as_str();
    let persisted = state.store.snapshot().await;
    let news_snap = state.news.read().await.clone();
    let dashboard = advisor::build_dashboard(&persisted, news_snap, lang);
    Json(dashboard)
}

#[derive(Deserialize, Default)]
struct CookQuery {
    json: Option<String>,
    task: Option<String>,
    full: Option<String>,
    lang: Option<String>,
}

async fn get_cook_order(
    State(state): State<Arc<AppState>>,
    Query(q): Query<CookQuery>,
) -> impl IntoResponse {
    let lang = resolve_lang(q.lang.as_deref());
    let lang = lang.as_str();
    let persisted = state.store.snapshot().await;
    let news_snap = state.news.read().await.clone();
    let dashboard = advisor::build_dashboard(&persisted, news_snap, lang);
    let is_full = matches!(q.full.as_deref(), Some("1") | Some("true") | Some("yes"));
    if q.json.as_deref() == Some("1") {
        return Json(mcp::quota_json(&dashboard, q.task.as_deref(), is_full)).into_response();
    }
    if is_full {
        mcp::format_full_status_text(&dashboard, q.task.as_deref(), lang).into_response()
    } else {
        mcp::format_cook_order_text(&dashboard, q.task.as_deref(), lang).into_response()
    }
}

async fn post_refresh_all(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LangQuery>,
) -> impl IntoResponse {
    let lang = resolve_lang(q.lang.as_deref());
    let lang = lang.as_str();
    // A manual refresh may follow an `agy` sign-in.
    providers::antigravity::allow_agy_retry();
    if !refresh_all_accounts(&state).await {
        return error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "refresh_failed",
            "Could not save all refreshed accounts.",
        );
    }
    let latest_news = news::fetch_news(&state.http).await;
    *state.news.write().await = latest_news;
    let persisted = state.store.snapshot().await;
    let news_snap = state.news.read().await.clone();
    Json(advisor::build_dashboard(&persisted, news_snap, lang)).into_response()
}

#[derive(Deserialize, Default)]
struct DiscoverReq {
    #[serde(default)]
    include_keychain: bool,
    #[serde(default)]
    lang: Option<String>,
}

/// Add newly found local logins and refresh the credentials of known ones, keeping
/// what the user set by hand (label, billing, notes, banked resets).
/// `asked`: the user started this search; otherwise accounts they removed stay out.
/// Counts the logins added, updated, not saved, and left out because the list has the
/// account in another way (or, unasked, because it was removed).
async fn merge_discovered(
    state: &AppState,
    discovered: Vec<AccountRecord>,
    asked: bool,
) -> (usize, usize, usize, usize) {
    let mut added = 0usize;
    let mut updated = 0usize;
    let mut unsaved = 0usize;
    let mut known = 0usize;
    for acc in discovered {
        let merged = if asked {
            state.store.merge_discovered_account(acc).await
        } else {
            state.store.merge_found_account(acc).await
        };
        match merged {
            Ok(Some(true)) => added += 1,
            Ok(Some(false)) => updated += 1,
            Ok(None) => known += 1,
            Err(error) => {
                tracing::warn!(%error, "discovered account could not be saved");
                unsaved += 1;
            }
        }
    }
    (added, updated, unsaved, known)
}

/// The logins found but not read, counted by provider and reason. Nothing else about them
/// leaves the server.
fn skipped_logins(skipped: &[(ProviderKind, providers::SkipReason)]) -> Vec<serde_json::Value> {
    let mut counts: Vec<(_, usize)> = Vec::new();
    for login in skipped {
        match counts.iter_mut().find(|(l, _)| *l == login) {
            Some((_, count)) => *count += 1,
            None => counts.push((login, 1)),
        }
    }
    counts
        .into_iter()
        .map(|((provider, reason), count)| {
            serde_json::json!({ "provider": provider, "reason": reason, "count": count })
        })
        .collect()
}

/// Emails of the Claude accounts whose sign-in folder a search says nothing about: those
/// removed from the list, whose folder stays, and those whose card asks for a new sign-in.
fn settled_claude_logins(
    accounts: &[AccountRecord],
    removed: &[crate::models::RemovedLogin],
) -> Vec<String> {
    let claude = || {
        accounts
            .iter()
            .filter(|a| a.provider == ProviderKind::Claude)
    };
    let listed = |email: &str| {
        claude().any(|a| {
            a.email
                .as_deref()
                .is_some_and(|e| e.eq_ignore_ascii_case(email))
        })
    };
    let gone = removed
        .iter()
        .filter(|r| r.provider == ProviderKind::Claude)
        .filter_map(|r| r.email.clone())
        .filter(|email| !listed(email));
    claude()
        .filter(|a| a.needs_reconnect)
        .filter_map(|a| a.email.clone())
        .chain(gone)
        .collect()
}

/// Logins are only searched for in the background once the user connected an account or
/// asked for a search that found one: a first start reads none by itself.
async fn may_search(state: &AppState) -> bool {
    !state.store.snapshot().await.accounts.is_empty()
}

/// Local logins, as `POST /api/discover` finds them (provider switches applied;
/// the OS credential store only when `credentialVault` is on and `keychain` asked).
/// `skip_known`: leave the quota of already stored accounts to the periodic refresh
/// (background discovery); a search the user asked for reads every login.
async fn discover_enabled(
    state: &AppState,
    keychain: bool,
    skip_known: bool,
) -> (
    Vec<AccountRecord>,
    Vec<(ProviderKind, providers::SkipReason)>,
) {
    let current = settings::current();
    let include_keychain = keychain && current.credential_vault;
    // A search the user asks for brings back accounts removed earlier; one on its own does not.
    let saved = state.store.snapshot().await;
    let settled = settled_claude_logins(&saved.accounts, &saved.removed_logins);
    let (known, removed) = if skip_known {
        (saved.accounts, saved.removed_logins)
    } else {
        Default::default()
    };
    let (mut found, skipped) = providers::discover_local_accounts(
        &state.http,
        include_keychain,
        &known,
        &removed,
        &settled,
    )
    .await;
    found.retain(|acc| !removed.iter().any(|r| r.matches(acc)));
    (found, skipped)
}

async fn post_discover(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LangQuery>,
    body: Option<Json<DiscoverReq>>,
) -> impl IntoResponse {
    let (include_keychain, body_lang) = match body {
        Some(Json(b)) => (b.include_keychain, b.lang),
        None => (true, None),
    };
    let lang = resolve_lang(body_lang.as_deref().or(q.lang.as_deref()));
    let lang = lang.as_str();
    // `credentialVault` off = never touch the OS credential store; `providers.*` off = skip.
    // The user asked for this search: agy may be asked again after a sign-in.
    providers::antigravity::allow_agy_retry();
    let (discovered, skipped) = discover_enabled(&state, include_keychain, false).await;
    let (added, updated, unsaved, known) = merge_discovered(&state, discovered, true).await;

    let persisted = state.store.snapshot().await;
    let news_snap = state.news.read().await.clone();
    Json(serde_json::json!({
        "added": added,
        "updated": updated,
        "unsaved": unsaved,
        "known": known,
        "skipped": skipped_logins(&skipped),
        "dashboard": advisor::build_dashboard(&persisted, news_snap, lang),
    }))
}

#[derive(Deserialize)]
struct CreateManualAccountReq {
    provider: ProviderKind,
    label: String,
    email: Option<String>,
    plan: Option<String>,
    native_app_note: Option<String>,
    #[serde(default)]
    task_tags: Vec<String>,
    #[serde(default)]
    billing: BillingInfo,
    session_remaining: Option<f64>,
    session_resets_at: Option<DateTime<Utc>>,
    weekly_remaining: Option<f64>,
    weekly_resets_at: Option<DateTime<Utc>>,
    #[serde(default)]
    manual_banked_resets: Vec<BankedResetCredit>,
}

async fn post_manual_account(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateManualAccountReq>,
) -> impl IntoResponse {
    let mut windows = Vec::new();
    if let Some(rem) = req.session_remaining {
        let r = rem.clamp(0.0, 100.0);
        windows.push(QuotaWindow {
            id: "manual-session".into(),
            label: "Session (5h)".into(),
            remaining_percent: Some(r),
            used_percent: Some(100.0 - r),
            window_seconds: Some(5 * 3600),
            resets_at: req.session_resets_at,
            extra_note: None,
        });
    }
    if let Some(rem) = req.weekly_remaining {
        let r = rem.clamp(0.0, 100.0);
        windows.push(QuotaWindow {
            id: "manual-weekly".into(),
            label: "Weekly (7d)".into(),
            remaining_percent: Some(r),
            used_percent: Some(100.0 - r),
            window_seconds: Some(7 * 86400),
            resets_at: req.weekly_resets_at,
            extra_note: None,
        });
    }

    let account = AccountRecord {
        id: format!("manual-{}", uuid::Uuid::new_v4()),
        provider: req.provider,
        source: AccountSource::Manual,
        label: req.label,
        email: req.email,
        plan: req.plan,
        native_app_note: req.native_app_note,
        task_tags: if req.task_tags.is_empty() {
            req.provider.default_task_tags()
        } else {
            req.task_tags
        },
        billing: req.billing,
        manual_banked_resets: req.manual_banked_resets,
        api_banked_resets: vec![],
        windows,
        extra_credits_balance: None,
        profile_stats: None,
        last_synced_at: Some(Utc::now()),
        last_error: None,
        failed_sync_started_at: None,
        needs_reconnect: false,
        enabled: true,
        credentials: None,
    };

    match state.store.upsert_account(account).await {
        Ok(saved) => {
            crate::desktop::update_tray_quota(&state.store.snapshot().await.accounts);
            (
                StatusCode::CREATED,
                Json(serde_json::json!({ "id": saved.id })),
            )
                .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct PatchAccountReq {
    label: Option<String>,
    plan: Option<String>,
    native_app_note: Option<String>,
    task_tags: Option<Vec<String>>,
    enabled: Option<bool>,
    billing: Option<BillingInfo>,
    manual_banked_resets: Option<Vec<BankedResetCredit>>,
    /// Optional quick manual override for session/weekly remaining %
    session_remaining: Option<f64>,
    session_resets_at: Option<DateTime<Utc>>,
    weekly_remaining: Option<f64>,
    weekly_resets_at: Option<DateTime<Utc>>,
}

async fn patch_account(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<PatchAccountReq>,
) -> impl IntoResponse {
    let res = state
        .store
        .update_account(&id, |acc| {
            if let Some(l) = req.label {
                acc.label = l;
            }
            if let Some(p) = req.plan {
                acc.plan = if p.trim().is_empty() { None } else { Some(p) };
            }
            if let Some(n) = req.native_app_note {
                acc.native_app_note = if n.trim().is_empty() { None } else { Some(n) };
            }
            if let Some(tags) = req.task_tags {
                acc.task_tags = tags;
            }
            if let Some(e) = req.enabled {
                acc.enabled = e;
            }
            if let Some(b) = req.billing {
                acc.billing = b;
            }
            if let Some(br) = req.manual_banked_resets {
                acc.manual_banked_resets = br;
            }
            if req.session_remaining.is_some() || req.session_resets_at.is_some() {
                let remaining = req.session_remaining.map(|r| r.clamp(0.0, 100.0));
                if let Some(w) = acc.windows.iter_mut().find(|w| {
                    w.label.to_lowercase().contains("session") || w.window_seconds == Some(18000)
                }) {
                    if let Some(r) = remaining {
                        w.remaining_percent = Some(r);
                        w.used_percent = Some(100.0 - r);
                    }
                    if req.session_resets_at.is_some() {
                        w.resets_at = req.session_resets_at;
                    }
                } else {
                    acc.windows.push(QuotaWindow {
                        id: "manual-session".into(),
                        label: "Session (5h)".into(),
                        remaining_percent: remaining,
                        used_percent: remaining.map(|r| 100.0 - r),
                        window_seconds: Some(18000),
                        resets_at: req.session_resets_at,
                        extra_note: None,
                    });
                }
            }
            if req.weekly_remaining.is_some() || req.weekly_resets_at.is_some() {
                let remaining = req.weekly_remaining.map(|r| r.clamp(0.0, 100.0));
                if let Some(w) = acc.windows.iter_mut().find(|w| {
                    w.label.to_lowercase().contains("weekly") || w.window_seconds == Some(604800)
                }) {
                    if let Some(r) = remaining {
                        w.remaining_percent = Some(r);
                        w.used_percent = Some(100.0 - r);
                    }
                    if req.weekly_resets_at.is_some() {
                        w.resets_at = req.weekly_resets_at;
                    }
                } else {
                    acc.windows.push(QuotaWindow {
                        id: "manual-weekly".into(),
                        label: "Weekly (7d)".into(),
                        remaining_percent: remaining,
                        used_percent: remaining.map(|r| 100.0 - r),
                        window_seconds: Some(604800),
                        resets_at: req.weekly_resets_at,
                        extra_note: None,
                    });
                }
            }
            if req.session_remaining.is_some() || req.weekly_remaining.is_some() {
                acc.last_synced_at = Some(Utc::now());
            }
        })
        .await;

    match res {
        Ok(Some(_)) => {
            crate::desktop::update_tray_quota(&state.store.snapshot().await.accounts);
            StatusCode::OK.into_response()
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn delete_account(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> axum::response::Response {
    // On its own: a client that goes away must not leave it half done.
    match tokio::spawn(remove_account(state, id)).await {
        Ok(answer) => answer,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// The account of `p` that sessions started from here run on, `None` for the CLI's own login.
fn runs_on(p: ProviderKind) -> std::result::Result<Option<String>, String> {
    match p {
        ProviderKind::Codex => crate::gpt_accounts::selected_account(),
        _ => crate::provider_login::selection(p),
    }
}

async fn remove_account(state: Arc<AppState>, id: String) -> axum::response::Response {
    let accounts = state.store.snapshot().await.accounts;
    let Some(account) = accounts.into_iter().find(|a| a.id == id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Only a login of the same provider can go along, so only its selection matters.
    let p = account.provider;
    let in_use = match runs_on(p) {
        Ok(selected) => selected,
        // Sessions may run on this one, or on one that would go along with it.
        Err(error) => {
            tracing::warn!(%error, "could not read which account sessions run on");
            return error_json(
                StatusCode::CONFLICT,
                "gpt_account",
                "quota_account_unreadable",
            );
        }
    };
    let selected = in_use.as_ref() == Some(&id);
    if selected {
        // Without it no session of this provider could start: back to the CLI's own login.
        let reset = match p {
            ProviderKind::Codex => owned::codex::switch_account(None).await,
            _ => crate::provider_login::choose(p, None).await,
        };
        if let Err(e) = reset {
            return error_json(StatusCode::CONFLICT, "gpt_account", e);
        }
    }
    match state.store.delete_account(&id, in_use.as_slice()).await {
        Ok(removed) if removed.is_empty() => StatusCode::NOT_FOUND.into_response(),
        Ok(removed) => {
            for id in &removed {
                crate::provider_login::forget(id);
                crate::gpt_accounts::quota::forget(id);
            }
            crate::desktop::update_tray_quota(&state.store.snapshot().await.accounts);
            StatusCode::OK.into_response()
        }
        Err(e) => {
            // It is still there: sessions go on running on it.
            if selected {
                let back = match p {
                    ProviderKind::Codex => crate::gpt_accounts::quota::choose(&account).await,
                    _ => crate::provider_login::choose(p, Some(&id)).await,
                };
                if let Err(error) = back {
                    tracing::warn!(%error, "sessions run on the CLI's own login now");
                }
            }
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response()
        }
    }
}

async fn post_refresh_one(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<LangQuery>,
) -> impl IntoResponse {
    let lang = resolve_lang(q.lang.as_deref());
    let lang = lang.as_str();
    let snap = state.store.snapshot().await;
    let Some(acc) = snap.accounts.into_iter().find(|a| a.id == id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // A switched-off provider is not contacted (docs/API.md, `providers.*`).
    if !settings::current().provider_enabled(acc.provider) {
        return error_json(
            StatusCode::CONFLICT,
            "provider_disabled",
            "This provider is turned off in the settings.",
        );
    }
    if acc.id == providers::antigravity::AGY_ACCOUNT_ID {
        providers::antigravity::allow_agy_retry();
    }
    match sync_existing_account(&state, acc).await {
        Ok(true) => {
            crate::desktop::update_tray_quota(&state.store.snapshot().await.accounts);
        }
        Ok(false) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => {
            return error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                "refresh_failed",
                "Could not save the refreshed account.",
            );
        }
    }
    let persisted = state.store.snapshot().await;
    let news_snap = state.news.read().await.clone();
    Json(advisor::build_dashboard(&persisted, news_snap, lang)).into_response()
}

async fn post_refresh_news(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let latest = news::fetch_news(&state.http).await;
    *state.news.write().await = latest.clone();
    Json(latest)
}

#[derive(Deserialize)]
struct CreatePromoReq {
    provider: Option<ProviderKind>,
    title: String,
    description: String,
    event_type: String,
    expires_at: Option<DateTime<Utc>>,
    url: Option<String>,
}

async fn post_promo(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreatePromoReq>,
) -> impl IntoResponse {
    let event = PromoEvent {
        id: uuid::Uuid::new_v4().to_string(),
        provider: req.provider,
        title: req.title,
        description: req.description,
        event_type: req.event_type,
        starts_at: Some(Utc::now()),
        expires_at: req.expires_at,
        url: req.url,
        active: true,
    };
    match state.store.add_promo_event(event).await {
        Ok(ev) => (StatusCode::CREATED, Json(ev)).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn delete_promo(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    match state.store.delete_promo_event(&id).await {
        Ok(true) => StatusCode::OK.into_response(),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn patch_notifications(
    State(state): State<Arc<AppState>>,
    Json(req): Json<crate::store::NotificationPatch>,
) -> impl IntoResponse {
    match state.store.update_notifications(req).await {
        Ok(saved) => (StatusCode::OK, Json(saved)).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn post_test_notification(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.notifier.send_test(crate::desktop::language()).await {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct StartOAuthReq {
    provider: ProviderKind,
    label: Option<String>,
}

async fn post_oauth_start(
    State(state): State<Arc<AppState>>,
    Json(req): Json<StartOAuthReq>,
) -> impl IntoResponse {
    // Where the official agy CLI is installed it signs in and reads the quota; no new
    // Google login is made with Antigravity's own OAuth client.
    if req.provider == ProviderKind::Antigravity && providers::antigravity::agy_installed() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Sign in with the agy CLI (run `agy`), then search for local logins."
            })),
        )
            .into_response();
    }
    match state
        .oauth
        .start(
            req.provider,
            req.label,
            Arc::clone(&state.store),
            state.http.clone(),
        )
        .await
    {
        Ok(view) => (StatusCode::OK, Json(view)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

/// "Add a Claude account": make an empty CLI home and open a terminal running
/// Claude Code's own `claude auth login` in it. SeeAgents never sees the sign-in;
/// it reads the saved login afterwards like any other local one.
async fn post_claude_login() -> impl IntoResponse {
    let (id, dir) = match crate::profiles::start_login() {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response();
        }
    };
    let command = crate::profiles::command(&dir, "auth login");
    let cli_found = sessions::find_cli_binary("claude").is_some();
    let opened = cli_found && crate::platform::open_terminal(&command);
    Json(serde_json::json!({
        "id": id,
        "command": command,
        "cli_found": cli_found,
        "opened": opened,
    }))
    .into_response()
}

/// Poll a sign-in from [`post_claude_login`]. Once the CLI has saved a login,
/// the account is read, synced and saved, and `status` is `completed`.
async fn get_claude_login(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let Some(dir) = crate::profiles::login_dir(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let email = match crate::profiles::login_email(&dir) {
        Ok(Some(email)) => email,
        Ok(None) => return Json(serde_json::json!({ "status": "waiting" })).into_response(),
        Err(code) => return error_json(StatusCode::FORBIDDEN, code, "credentialVault is off"),
    };
    let keychain = settings::current().credential_vault;
    let mut found = Vec::new();
    let (logins, _) = providers::claude::discover_local_all(keychain, &[], &[]).await;
    for mut acc in logins {
        providers::sync_account(&state.http, &mut acc).await;
        found.push(acc);
    }
    let (mut added, mut saved, mut by_hand) = (0usize, false, false);
    for acc in found {
        let signed_in = acc
            .email
            .as_deref()
            .is_some_and(|e| e.eq_ignore_ascii_case(&email));
        // An account of that name saved earlier proves nothing about this login.
        let merged = if signed_in {
            state.store.merge_signed_in_account(acc.clone()).await
        } else {
            state.store.merge_found_account(acc.clone()).await
        };
        match merged {
            Ok(None) if signed_in => {
                // Known already. One entered by hand has no login to run sessions with.
                let usable = state.store.snapshot().await.accounts.iter().any(|a| {
                    a.source != crate::models::AccountSource::Manual
                        && crate::models::same_login(a, &acc)
                });
                saved |= usable;
                by_hand |= !usable;
            }
            Ok(result) => {
                added += usize::from(result == Some(true));
                saved |= signed_in;
            }
            Err(error) => tracing::warn!(%error, "discovered account could not be saved"),
        }
    }
    if by_hand && !saved {
        return Json(serde_json::json!({ "status": "by_hand", "email": email })).into_response();
    }
    // Signed in, but the account could not be read or saved: the next poll tries again.
    if !saved {
        tracing::warn!("a new Claude login could not be read or saved yet");
        return Json(serde_json::json!({ "status": "waiting" })).into_response();
    }
    Json(serde_json::json!({
        "status": "completed",
        "email": email,
        "added": added,
    }))
    .into_response()
}

/// Cancel a sign-in that has not finished; its empty folder is removed.
async fn delete_claude_login(Path(id): Path<String>) -> impl IntoResponse {
    crate::profiles::drop_login(&id);
    StatusCode::NO_CONTENT
}

async fn get_oauth_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    match state.oauth.get(&id).await {
        Some(view) => (StatusCode::OK, Json(view)).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct SubmitCodeReq {
    code: String,
}

async fn post_oauth_code(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<SubmitCodeReq>,
) -> impl IntoResponse {
    match state
        .oauth
        .submit_manual_code(&id, &req.code, &state.store, &state.http)
        .await
    {
        Ok(acc) => (
            StatusCode::OK,
            Json(serde_json::json!({ "account_id": acc.id, "label": acc.label })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct OpenBrowserReq {
    browser: String, // "firefox" | "chrome" | "default"
}

async fn post_oauth_open_browser(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<OpenBrowserReq>,
) -> impl IntoResponse {
    let Some(session) = state.oauth.get(&id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "oauth_session_not_found" })),
        )
            .into_response();
    };
    match platform::open_url_in_browser(&session.auth_url, req.browser.as_str()) {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "browser_open_failed", "message": e })),
        )
            .into_response(),
    }
}

async fn get_google_callback(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let Some(st) = params.get("state") else {
        return Html(strip_http_header(
            &state
                .oauth
                .callback_html(false, "The state parameter is missing."),
        ));
    };
    let code = if params.contains_key("error") {
        Err("Authorization was declined.")
    } else {
        params
            .get("code")
            .map(String::as_str)
            .filter(|code| !code.is_empty())
            .ok_or("No authorization code was returned.")
    };
    match state
        .oauth
        .complete_google_callback(code, st, &state.store, &state.http)
        .await
    {
        Ok(acc) => Html(strip_http_header(&state.oauth.callback_html(
            true,
            &format!(
                "Antigravity account ({}) connected. You can return to SeeAgents.",
                acc.label
            ),
        ))),
        Err(e) => Html(strip_http_header(
            &state
                .oauth
                .callback_html(false, &format!("Could not connect Antigravity: {e}")),
        )),
    }
}

fn strip_http_header(raw: &str) -> String {
    raw.split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_else(|| raw.to_owned())
}

#[derive(Deserialize, Default)]
struct SessionsQuery {
    limit: Option<usize>,
}

#[derive(Deserialize, Default)]
struct CommandsQuery {
    provider: Option<String>,
    cwd: Option<String>,
    session_id: Option<String>,
}

/// What `/` offers in the composer for one agent and folder.
async fn get_commands(Query(q): Query<CommandsQuery>) -> impl IntoResponse {
    // No provider: Claude (older clients). An unknown one gets no commands, not Claude's.
    let Some(provider) = q
        .provider
        .as_deref()
        .map_or(Some(ProviderKind::Claude), parse_provider)
    else {
        return Json(Vec::new());
    };
    let mut list =
        tokio::task::spawn_blocking(move || sessions::slash_commands(provider, q.cwd.as_deref()))
            .await
            .unwrap_or_default();
    if let Some(id) = q.session_id.filter(|id| sessions::is_session_id(id)) {
        let advertised = match provider {
            ProviderKind::Claude => sessions::owned::stream::claude_commands(&id).await,
            ProviderKind::Antigravity => sessions::owned::acp::commands(&id).await,
            ProviderKind::Codex => Vec::new(),
        };
        let names: std::collections::HashSet<_> =
            advertised.iter().map(|c| c.name.as_str()).collect();
        list.retain(|c| c.kind == "app" || !names.contains(c.name.as_str()));
        list.extend(advertised);
    }
    if settings::current().privacy.local_sessions_only {
        list.retain(|c| c.kind != "native" && !sessions::shared_session_command(&c.name));
    }
    Json(list)
}

/// Every permission mode each CLI offers (`sessions::perm`).
async fn get_permission_modes() -> impl IntoResponse {
    Json(sessions::perm::catalog())
}

/// A session's permission picks.
async fn get_session_permission(
    Path((provider, id)): Path<(String, String)>,
) -> axum::response::Response {
    let Some(provider) = parse_provider(&provider) else {
        return error_json(StatusCode::BAD_REQUEST, "bad_provider", "Unknown provider");
    };
    match sessions::permission_state(provider, &id) {
        Ok(s) => Json(s).into_response(),
        Err(e) => error_json(StatusCode::BAD_REQUEST, "bad_request", e),
    }
}

/// Which login a session runs on (`profiles::SessionLogin`).
async fn get_session_login(
    State(state): State<Arc<AppState>>,
    Path((provider, id)): Path<(String, String)>,
) -> axum::response::Response {
    let Some(provider) = parse_provider(&provider) else {
        return error_json(StatusCode::BAD_REQUEST, "bad_provider", "Unknown provider");
    };
    use crate::provider_login::{Run, saved_login_of};
    let accounts = state.store.snapshot().await.accounts;
    let login = tokio::task::spawn_blocking(move || {
        let saved = saved_login_of(Run::Session, provider);
        crate::profiles::login_of(provider, &id, saved.as_deref(), &accounts)
    });
    match login.await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(login) => Json(login).into_response(),
        Err(e) => bad_request(e),
    }
}

/// Pick a session's permission mode: the running process switches at once when the
/// CLI can, else the next message runs with it.
async fn post_session_permission(
    Path((provider, id)): Path<(String, String)>,
    Json(req): Json<sessions::SetPermissionReq>,
) -> axum::response::Response {
    let Some(provider) = parse_provider(&provider) else {
        return error_json(StatusCode::BAD_REQUEST, "bad_provider", "Unknown provider");
    };
    match sessions::set_permission_mode(provider, &id, req).await {
        Ok(s) => Json(s).into_response(),
        Err(e) => error_json(StatusCode::BAD_REQUEST, "bad_request", e),
    }
}

/// Models and efforts the composer can switch to.
async fn get_models() -> impl IntoResponse {
    Json(
        tokio::task::spawn_blocking(sessions::available_models)
            .await
            .ok(),
    )
}

#[derive(Deserialize, Default)]
struct SearchQuery {
    q: Option<String>,
    refresh: Option<bool>,
    limit: Option<usize>,
}

/// Full-text search across past sessions' messages.
async fn get_search(Query(q): Query<SearchQuery>) -> impl IntoResponse {
    let query = q.q.unwrap_or_default();
    let limit = q.limit.unwrap_or(40);
    let refresh = q.refresh.unwrap_or(true);
    let page = tokio::task::spawn_blocking(move || crate::library::search(&query, limit, refresh))
        .await
        .unwrap_or(crate::library::SearchPage {
            hits: Vec::new(),
            partial: true,
            more: false,
            indexing: false,
        });
    Json(page)
}

#[derive(Deserialize)]
struct ArtifactsQuery {
    days: Option<u64>,
    limit: Option<usize>,
    q: Option<String>,
    page: Option<bool>,
}

/// Files agents wrote recently: a plain array, or with `page=true` an object that also
/// says whether the list is cut.
async fn get_artifacts(Query(q): Query<ArtifactsQuery>) -> axum::response::Response {
    let days = q.days.unwrap_or(14);
    let limit = q.limit.unwrap_or(300);
    let query = q.q.unwrap_or_default();
    let page = tokio::task::spawn_blocking(move || crate::library::artifacts(days, &query, limit))
        .await
        .unwrap_or_default();
    if q.page == Some(true) {
        Json(page).into_response()
    } else {
        Json(page.items).into_response()
    }
}

/// Skills and plugins installed for each agent.
async fn get_extensions() -> impl IntoResponse {
    Json(
        tokio::task::spawn_blocking(crate::library::extensions)
            .await
            .unwrap_or_default(),
    )
}

#[derive(Deserialize)]
struct OpenFileReq {
    path: String,
    #[serde(default)]
    reveal: bool,
}

/// Open (or show in Finder) a file the artifacts / plugins lists returned.
async fn post_open_file(Json(req): Json<OpenFileReq>) -> axum::response::Response {
    match tokio::task::spawn_blocking(move || crate::library::open_listed(&req.path, req.reveal))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct AttachmentReq {
    /// base64 (a `data:` URL prefix is fine).
    data: String,
}

async fn get_attachment_preview(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> axum::response::Response {
    let dir = state.data_dir.join("attachments");
    image_response(move || crate::attachments::preview(&dir, &name)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageQuery {
    path: PathBuf,
}

async fn get_session_image(
    session: std::result::Result<Path<(String, String)>, axum::extract::rejection::PathRejection>,
    query: std::result::Result<Query<ImageQuery>, axum::extract::rejection::QueryRejection>,
) -> axum::response::Response {
    let (Ok(Path((provider, id))), Ok(Query(query))) = (session, query) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(cwd) = remote::board_cwd(&provider.to_ascii_lowercase(), &id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    image_response(move || crate::attachments::session_preview(cwd.as_ref(), &query.path)).await
}

async fn image_response(
    decode: impl FnOnce() -> Option<String> + Send + 'static,
) -> axum::response::Response {
    static DECODERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let permit = DECODERS
        .acquire()
        .await
        .expect("preview semaphore stays open");
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        decode()
    })
    .await
    {
        Ok(Some(data)) => (
            [("cache-control", "no-store")],
            Json(serde_json::json!({ "data": data })),
        )
            .into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct AttachmentFilename {
    name: String,
}

async fn post_file_attachment(
    State(state): State<Arc<AppState>>,
    Query(file): Query<AttachmentFilename>,
    body: Bytes,
) -> axum::response::Response {
    let dir = state.data_dir.join("attachments");
    match tokio::task::spawn_blocking(move || {
        crate::attachments::save_document(&dir, &file.name, &body)
    })
    .await
    {
        Ok(Ok(path)) => Json(serde_json::json!({ "path": path })).into_response(),
        Ok(Err(e)) => error_json(StatusCode::BAD_REQUEST, "attachment_failed", e),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Save an image to hand to an agent; answers its path.
async fn post_attachment(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AttachmentReq>,
) -> axum::response::Response {
    let dir = state.data_dir.join("attachments");
    match tokio::task::spawn_blocking(move || crate::attachments::save_in(&dir, &req.data)).await {
        Ok(Ok(path)) => {
            Json(serde_json::json!({ "path": path.display().to_string() })).into_response()
        }
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// TCP ports listening on this computer, with the folder of the process (dev servers).
/// The agent processes and sessions SeeAgents runs itself ("running in SeeAgents").
async fn get_owned() -> impl IntoResponse {
    Json(owned::list())
}

async fn get_ports() -> impl IntoResponse {
    Json(
        tokio::task::spawn_blocking(crate::ports::listening)
            .await
            .unwrap_or_default(),
    )
}

#[derive(Deserialize)]
struct UsageQuery {
    days: Option<u64>,
    #[serde(default)]
    details: bool,
}

/// Tokens and API-equivalent cost per day, model and project, from local logs.
async fn get_usage(Query(q): Query<UsageQuery>) -> impl IntoResponse {
    let days = q.days.unwrap_or(30);
    let report = tokio::task::spawn_blocking(move || crate::usage::detailed_report(days))
        .await
        .unwrap_or_default();
    if q.details {
        Json(report).into_response()
    } else {
        Json(report.rows).into_response()
    }
}

#[derive(Deserialize)]
struct NoticesQuery {
    since: Option<u64>,
}

/// What phones were told about after `since` (to list missed notifications).
async fn get_notices(Query(q): Query<NoticesQuery>) -> impl IntoResponse {
    let (notices, last) = crate::notices::since(q.since.unwrap_or(0));
    Json(serde_json::json!({ "notices": notices, "last": last }))
}

#[derive(Deserialize)]
struct OpenUrlReq {
    url: String,
}

/// Open a web address an agent mentioned in the default browser (http/https only).
#[derive(Deserialize)]
struct PullRequestsReq {
    urls: Vec<String>,
}

/// Title, state and size of the pull requests on a session's card, through `gh`.
async fn post_pull_requests(Json(req): Json<PullRequestsReq>) -> impl IntoResponse {
    let found = crate::pull_requests::summaries(&req.urls).await;
    Json(serde_json::json!({ "pull_requests": found }))
}

async fn post_open_url(Json(req): Json<OpenUrlReq>) -> axum::response::Response {
    // Open exactly what was checked (the parsed form), not the raw string.
    let parsed = (req.url.len() <= 2048)
        .then(|| url::Url::parse(&req.url).ok())
        .flatten()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
    let Some(u) = parsed else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "bad_url" })),
        )
            .into_response();
    };
    match tokio::task::spawn_blocking(move || platform::open_url(u.as_str()))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

fn schedule_result<T: serde::Serialize>(
    r: std::result::Result<T, String>,
) -> axum::response::Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) if e == "not_found" => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn get_schedules() -> axum::response::Response {
    // "No schedules" would hide that the saved ones could not be read.
    if let Some(error) = crate::schedules::load_error() {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("Saved schedules could not be read: {error}") })),
        )
            .into_response();
    }
    Json(
        tokio::task::spawn_blocking(crate::schedules::list)
            .await
            .unwrap_or_default(),
    )
    .into_response()
}

/// What to tell the user when some of the saved schedules could not be read.
async fn get_lost_schedules() -> impl IntoResponse {
    Json(serde_json::json!({ "lost": crate::schedules::lost() }))
}

async fn post_schedule(
    Json(input): Json<crate::schedules::ScheduleInput>,
) -> axum::response::Response {
    if let Err(e) = crate::schedules::check_continued(&input).await {
        return bad_request(e);
    }
    schedule_result(
        tokio::task::spawn_blocking(move || crate::schedules::create(input))
            .await
            .unwrap_or_else(|e| Err(e.to_string())),
    )
}

async fn put_schedule(
    Path(id): Path<String>,
    Json(input): Json<crate::schedules::ScheduleInput>,
) -> axum::response::Response {
    if input.enabled
        && let Err(e) = crate::schedules::check_continued(&input).await
    {
        return bad_request(e);
    }
    schedule_result(
        tokio::task::spawn_blocking(move || crate::schedules::update(&id, input))
            .await
            .unwrap_or_else(|e| Err(e.to_string())),
    )
}

async fn delete_schedule(Path(id): Path<String>) -> axum::response::Response {
    schedule_result(
        tokio::task::spawn_blocking(move || {
            crate::schedules::delete(&id).map(|()| serde_json::json!({ "ok": true }))
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string())),
    )
}

#[derive(Deserialize)]
struct EnabledReq {
    enabled: bool,
}

async fn post_schedule_enabled(
    Path(id): Path<String>,
    Json(req): Json<EnabledReq>,
) -> axum::response::Response {
    if req.enabled
        && let Err(e) = crate::schedules::check_continued_saved(&id).await
    {
        return bad_request(e);
    }
    schedule_result(
        tokio::task::spawn_blocking(move || crate::schedules::set_enabled(&id, req.enabled))
            .await
            .unwrap_or_else(|e| Err(e.to_string())),
    )
}

/// Where the sessions started by a schedule or a handoff leave their model, effort and
/// speed.
fn keep_choice(state: &Arc<AppState>) -> crate::schedules::Keep {
    let state = Arc::clone(state);
    Arc::new(move |patch| {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let remote = Arc::clone(&state.remote);
            let saved = state.store.update_settings_then(&patch, move |old, new| {
                settings_saved(&remote, old, new);
            });
            if let Err(error) = saved.await {
                tracing::warn!(?error, "could not save the model of a started session");
            }
        });
    })
}

async fn post_schedule_run(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> axum::response::Response {
    // On its own: a client that goes away must not leave it marked as starting.
    let keep = keep_choice(&state);
    let run = tokio::spawn(async move { crate::schedules::run_now(&id, &keep).await });
    schedule_result(run.await.unwrap_or_else(|e| Err(e.to_string())))
}

#[derive(Deserialize)]
struct HistoryQuery {
    #[serde(default)]
    hide_agent_runs: bool,
    folder: Option<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    past: bool,
    q: Option<String>,
    provider: Option<String>,
    limit: Option<usize>,
}

/// Every past session on this computer (not only the board's window), newest first.
async fn get_history(Query(q): Query<HistoryQuery>) -> impl IntoResponse {
    history_page(q).await
}

async fn post_history(Json(q): Json<HistoryQuery>) -> impl IntoResponse {
    history_page(q).await
}

async fn history_page(q: HistoryQuery) -> impl IntoResponse {
    let query = q.q.unwrap_or_default();
    let provider = q
        .provider
        .filter(|p| matches!(p.as_str(), "claude" | "codex" | "antigravity"));
    let limit = q.limit.unwrap_or(60);
    let page = tokio::task::spawn_blocking(move || {
        crate::board::history::history_filtered(
            &query,
            provider.as_deref(),
            limit,
            q.past,
            q.folder.as_deref(),
            &q.exclude,
            q.hide_agent_runs,
        )
    })
    .await
    .unwrap_or(crate::board::history::HistoryPage {
        items: Vec::new(),
        total: 0,
    });
    Json(page)
}

async fn get_sessions(Query(q): Query<SessionsQuery>) -> impl IntoResponse {
    let limit = q.limit.unwrap_or(40).clamp(1, 100);
    let list = tokio::task::spawn_blocking(move || {
        let mut list = sessions::list_unified_sessions(limit);
        list.iter_mut().for_each(redact_summary);
        list
    })
    .await
    .unwrap_or_default();
    Json(list)
}

/// The legacy session routes show transcript text too: the same secret masking as
/// the board (`privacy.redactSecrets`) applies to it.
fn redact_summary(s: &mut sessions::SessionSummary) {
    use board::redact::redact;
    s.title = redact(&s.title);
    for text in [&mut s.last_user_message, &mut s.last_assistant_message]
        .into_iter()
        .flatten()
    {
        *text = redact(text);
    }
}

fn redact_detail(d: &mut sessions::SessionDetail) {
    redact_summary(&mut d.summary);
    for m in &mut d.messages {
        m.text = board::redact::redact(&m.text);
    }
    if let Some(e) = &mut d.last_run_error {
        *e = board::redact::redact(e);
    }
}

async fn get_session_detail(Path((provider_str, id)): Path<(String, String)>) -> impl IntoResponse {
    let Some(provider) = parse_provider(&provider_str) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid provider" })),
        )
            .into_response();
    };
    let res = tokio::task::spawn_blocking(move || {
        let mut detail = sessions::get_session_detail(provider, &id)?;
        redact_detail(&mut detail);
        Some(detail)
    })
    .await
    .ok()
    .flatten();
    match res {
        Some(detail) => Json(detail).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "session not found" })),
        )
            .into_response(),
    }
}

async fn post_open_native_app(Json(req): Json<sessions::OpenNativeAppReq>) -> impl IntoResponse {
    match sessions::open_native_app(req).await {
        Ok(resp) => Json(resp).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct ComposerSend {
    #[serde(flatten)]
    prompt: sessions::SendSessionPromptReq,
    receipt: Option<crate::chat_recovery::Receipt>,
}

fn recovery(state: &AppState) -> crate::chat_recovery::Journal {
    state.journal.clone()
}

async fn recovery_key(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let key = crate::chat_recovery::key(&state.recovery_secret, b"seeagents-browser-drafts-v1");
    (
        [("cache-control", "no-store")],
        Json(serde_json::json!({"key":crate::phone_crypto::b64(&key)})),
    )
}

async fn recovery_pending(
    State(state): State<Arc<AppState>>,
    Path((provider, id)): Path<(String, String)>,
) -> impl IntoResponse {
    let journal = recovery(&state);
    match tokio::task::spawn_blocking(move || {
        journal.pending(&format!("{}:{id}", provider.to_ascii_lowercase()))
    })
    .await
    {
        Ok(Ok(list)) => ([("cache-control", "no-store")], Json(list)).into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn recovery_ack(
    State(state): State<Arc<AppState>>,
    Path(id): Path<uuid::Uuid>,
) -> impl IntoResponse {
    let journal = recovery(&state);
    match tokio::task::spawn_blocking(move || journal.acknowledge(id)).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The refusal of a message whose attachments were removed since (`attachments::init`),
/// before an agent gets their paths.
async fn attachments_missing(state: &AppState, prompt: &str) -> Option<serde_json::Value> {
    let (dir, prompt) = (state.data_dir.join("attachments"), prompt.to_owned());
    let files = tokio::task::spawn_blocking(move || crate::attachments::missing(&dir, &prompt))
        .await
        .unwrap_or_default();
    (!files.is_empty())
        .then(|| serde_json::json!({ "error": "attachment_missing", "files": files }))
}

async fn send_tracked_prompt(
    state: &AppState,
    req: sessions::SendSessionPromptReq,
) -> std::result::Result<sessions::SendSessionPromptResp, sessions::StartFailed> {
    let provider = req.provider;
    let session = req.session_id.clone();
    if owned::owns(provider, &session) {
        state.checkpoints.track(provider, &session);
    }
    let response = sessions::try_send_prompt(req).await?;
    let target = response.session_id.as_deref().unwrap_or(&session);
    if response.auto_sent && owned::owns(provider, target) {
        state.checkpoints.track(provider, target);
    }
    Ok(response)
}

/// `sent: false`: refused before the agent got it, so it may be sent again.
fn send_failure(e: sessions::StartFailed) -> serde_json::Value {
    let mut body = serde_json::json!({ "error": e.message });
    if !e.uncertain {
        body["sent"] = false.into();
    }
    body
}

async fn post_send_session_prompt(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ComposerSend>,
) -> axum::response::Response {
    use crate::chat_recovery::Claim;
    let json = |code, body| (code, Json(body)).into_response();
    let error = |code, msg: &str| json(code, serde_json::json!({"error":msg}));
    let prompt = req.prompt;
    let Some(receipt) = req.receipt else {
        if let Some(body) = attachments_missing(&state, &prompt.prompt).await {
            return json(StatusCode::BAD_REQUEST, body);
        }
        return match send_tracked_prompt(&state, prompt).await {
            Ok(resp) => Json(resp).into_response(),
            Err(e) => json(StatusCode::BAD_REQUEST, send_failure(e)),
        };
    };
    if !sessions::is_session_id(&prompt.session_id) || prompt.prompt.trim().is_empty() {
        return error(StatusCode::BAD_REQUEST, "invalid message");
    }
    let journal = recovery(&state);
    let id = receipt.id;
    let session = format!(
        "{}:{}",
        match prompt.provider {
            ProviderKind::Claude => "claude",
            ProviderKind::Codex => "codex",
            ProviderKind::Antigravity => "antigravity",
        },
        prompt.session_id
    );
    let claimed = tokio::task::spawn_blocking(move || {
        let result = journal.claim(&receipt, &session, &prompt);
        (result, journal, session, prompt)
    })
    .await;
    let Ok((claim, journal, session, prompt)) = claimed else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "recovery storage unavailable",
        );
    };
    match claim {
        Ok(Claim::Unconfirmed) => return error(StatusCode::CONFLICT, "delivery not confirmed"),
        Ok(Claim::Previous(code, body)) => {
            return json(
                StatusCode::from_u16(code).unwrap_or(StatusCode::CONFLICT),
                body,
            );
        }
        Err(e) => {
            let mut body = serde_json::json!({ "error": "could not reserve message receipt" });
            // The id of another request says nothing about what became of that one.
            if e != crate::chat_recovery::OTHER_REQUEST {
                body["sent"] = false.into();
            }
            return json(StatusCode::CONFLICT, body);
        }
        Ok(Claim::New) => {}
    }
    // A disconnected WebView must not cancel recording the provider's receipt.
    let task = tokio::spawn(async move {
        // Only now: the files of a message that did go out may be gone since.
        let sent = match attachments_missing(&state, &prompt.prompt).await {
            Some(body) => Err((body, false)),
            None => send_tracked_prompt(&state, prompt).await.map_err(|e| {
                let uncertain = e.uncertain;
                (send_failure(e), uncertain)
            }),
        };
        let (code, body, target) = match sent {
            // Certainly not handed over: nothing to confirm, and the id may be used again.
            Err((body, false)) => {
                let released = tokio::task::spawn_blocking(move || journal.release(id)).await;
                if !matches!(released, Ok(Ok(()))) {
                    tracing::warn!("could not release the receipt of a refused message");
                }
                return Some((StatusCode::BAD_REQUEST, body));
            }
            Ok(r) => {
                let target = r
                    .session_id
                    .as_ref()
                    .map(|id| format!("{}:{id}", session.split_once(':').unwrap().0))
                    .unwrap_or(session);
                (StatusCode::OK, serde_json::json!(r), target)
            }
            Err((body, _)) => (StatusCode::BAD_REQUEST, body, session),
        };
        let saved = tokio::task::spawn_blocking(move || {
            journal
                .finish(id, &target, code.as_u16(), &body)
                .map(|_| body)
        })
        .await
        .ok()?
        .ok()?;
        Some((code, saved))
    });
    match task.await {
        Ok(Some((code, body))) => json(code, body),
        _ => error(StatusCode::SERVICE_UNAVAILABLE, "delivery not confirmed"),
    }
}

/// The composer's `!command` mode: run one shell command in the session folder.
async fn post_session_shell(Json(req): Json<sessions::ShellReq>) -> impl IntoResponse {
    match sessions::run_shell(req).await {
        Ok(resp) => Json(resp).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct TrashSessionReq {
    provider: String,
    id: String,
}

/// Move a session's transcript to the OS Trash (restorable there).
async fn post_trash_session(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TrashSessionReq>,
) -> axum::response::Response {
    // To the end, also when the page that asked is gone by then.
    tokio::spawn(
        async move { trash_session(&state.data_dir, state.checkpoints.clone(), req).await },
    )
    .await
    .unwrap_or_else(|e| {
        error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "trash_failed",
            e.to_string(),
        )
    })
}

/// One request at a time moves a session: another one finds it whole or gone.
fn trash_lock(provider: &str, id: &str) -> Arc<tokio::sync::Mutex<()>> {
    type Locks = HashMap<String, Arc<tokio::sync::Mutex<()>>>;
    static LOCKS: std::sync::LazyLock<std::sync::Mutex<Locks>> =
        std::sync::LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    locks.entry(format!("{provider}:{id}")).or_default().clone()
}

async fn trash_session(
    data_dir: &std::path::Path,
    checkpoints: Arc<crate::chat_recovery::ReplyCheckpoints>,
    req: TrashSessionReq,
) -> axum::response::Response {
    let (provider, id) = (req.provider.clone(), req.id.clone());
    let lock = trash_lock(&provider, &id);
    let _held = lock.lock().await;
    let prepared = match tokio::task::spawn_blocking(move || {
        board::prepare_session_trash(&req.provider, &req.id)
    })
    .await
    {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(e)) => return error_json(StatusCode::BAD_REQUEST, "trash_failed", e),
        Err(e) => {
            return error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                "trash_failed",
                e.to_string(),
            );
        }
    };
    let kind = parse_provider(&provider);
    let cleanup = match kind {
        Some(p) => crate::checkpoint::cleanup_location(p, &id).await,
        None => crate::checkpoint::Cleanup::Nothing,
    };
    // A session SeeAgents runs itself goes with its process (tree): a stop only
    // ends the turn and keeps the process for the next message.
    if let Some(p) = kind
        && !owned::close(p, &id).await
    {
        return error_json(
            StatusCode::CONFLICT,
            "session_still_running",
            "Could not stop the session before moving its transcript to Trash.",
        );
    }
    let result = tokio::task::spawn_blocking(move || prepared.apply())
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    match result {
        Ok(moved) => {
            use crate::checkpoint::Cleanup;
            let checkpoints_left = match (kind, cleanup) {
                (Some(p), Cleanup::At(repo)) => !crate::checkpoint::forget(&repo, p, &id).await,
                (_, Cleanup::Lost) => true,
                _ => false,
            };
            let key = format!("{provider}:{id}");
            let gone = kind.map(|provider| crate::conversations::Segment {
                provider,
                id: id.clone(),
            });
            let dir = data_dir.to_path_buf();
            let _ = tokio::task::spawn_blocking(move || {
                // Should this fail, `conversations::list` finds the log gone later.
                if let Some(Err(e)) = gone.map(|gone| crate::conversations::release(&dir, &gone)) {
                    tracing::warn!(error = %e, "the earlier part of a conversation is not free yet");
                }
                checkpoints.forget(&key)
            })
            .await;
            forget_board_session(&provider, &id);
            Json(serde_json::json!({
                "ok": true,
                "moved": moved.len(),
                "checkpoints_left": checkpoints_left,
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct CheckpointQuery {
    #[serde(default)]
    cwd: Option<String>,
}

/// A session's turn checkpoints (`checkpoint`).
async fn get_checkpoints(
    Path((provider, id)): Path<(String, String)>,
    Query(q): Query<CheckpointQuery>,
) -> axum::response::Response {
    let Some(provider) = parse_provider(&provider) else {
        return error_json(StatusCode::NOT_FOUND, "not_found", "No such provider.");
    };
    Json(crate::checkpoint::list(provider, &id, q.cwd.as_deref()).await).into_response()
}

#[derive(Deserialize)]
struct CheckpointPreviewReq {
    n: u32,
    #[serde(default)]
    cwd: Option<String>,
}

/// What rewinding the files to a checkpoint would change.
async fn post_checkpoint_preview(
    Path((provider, id)): Path<(String, String)>,
    Json(req): Json<CheckpointPreviewReq>,
) -> axum::response::Response {
    let Some(provider) = parse_provider(&provider) else {
        return error_json(StatusCode::NOT_FOUND, "not_found", "No such provider.");
    };
    match crate::checkpoint::preview(provider, &id, req.n, req.cwd.as_deref()).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => error_json(StatusCode::BAD_REQUEST, &e, e.clone()),
    }
}

/// Rewind a session's files to a checkpoint, its conversation to a message, or both.
async fn post_rewind(
    Path((provider, id)): Path<(String, String)>,
    Json(req): Json<crate::checkpoint::RewindReq>,
) -> axum::response::Response {
    let Some(provider) = parse_provider(&provider) else {
        return error_json(StatusCode::NOT_FOUND, "not_found", "No such provider.");
    };
    // On its own: a page that goes away must not leave files half restored.
    let result = tokio::spawn(async move { crate::checkpoint::rewind(provider, &id, req).await })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    invalidate_board_cache();
    match result {
        Ok(r) => Json(r).into_response(),
        Err(e) if e == "session_busy" => error_json(StatusCode::CONFLICT, &e, e.clone()),
        Err(e) => error_json(StatusCode::BAD_REQUEST, &e, e.clone()),
    }
}

async fn post_native_terminal(
    Path((provider, id)): Path<(String, String)>,
) -> axum::response::Response {
    let Some(provider) = parse_provider(&provider) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match sessions::native_terminal(provider, &id).await {
        Ok(reply) => Json(reply).into_response(),
        Err(e) => error_json(StatusCode::CONFLICT, "cli_unavailable", e),
    }
}

async fn post_codex_goal(
    Path(id): Path<String>,
    Json(command): Json<sessions::GoalCommand>,
) -> axum::response::Response {
    match sessions::codex_goal(&id, command).await {
        Ok(result) => Json(result).into_response(),
        Err(e) => error_json(StatusCode::CONFLICT, "goal_failed", e),
    }
}

/// Summarise (compact) a session SeeAgents runs, now.
async fn post_session_compact(
    Path((provider, id)): Path<(String, String)>,
) -> axum::response::Response {
    let Some(provider) = parse_provider(&provider) else {
        return error_json(StatusCode::NOT_FOUND, "not_found", "No such provider.");
    };
    if !sessions::is_session_id(&id) {
        return error_json(StatusCode::BAD_REQUEST, "bad_id", "Invalid session id.");
    }
    match sessions::owned::compact::now(provider, &id).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => error_json(StatusCode::CONFLICT, "not_compacted", &e),
    }
}

async fn post_stop_session_run(Json(req): Json<sessions::StopSessionRunReq>) -> impl IntoResponse {
    let result = sessions::stop_session_run(req).await;
    let status = if result.ok {
        StatusCode::OK
    } else {
        StatusCode::BAD_GATEWAY
    };
    (status, Json(result))
}

/// Ask the system folder picker for a folder (new session, schedules).
async fn post_pick_folder() -> axum::response::Response {
    match crate::platform::pick_folder("SeeAgents").await {
        Ok(path) => Json(serde_json::json!({ "path": path })).into_response(),
        Err(e) => error_json(StatusCode::NOT_IMPLEMENTED, "no_picker", e),
    }
}

#[derive(Deserialize)]
struct NewSessionRequest {
    #[serde(flatten)]
    session: sessions::StartNewSessionReq,
    auto_send: Option<bool>,
    /// The same id for a repeated request: the session is started once.
    receipt: Option<uuid::Uuid>,
}

async fn post_start_new_session(
    State(state): State<Arc<AppState>>,
    Json(req): Json<NewSessionRequest>,
) -> axum::response::Response {
    // One task from the receipt to its result: a caller that disconnects on the way must
    // not leave a receipt nobody settles, nor a session nobody tracks.
    tokio::spawn(start_new_session(state, req))
        .await
        .unwrap_or_else(|_| start_unconfirmed("Session launch interrupted"))
}

/// Nobody can say whether the session runs.
fn start_unconfirmed(why: impl Into<String>) -> axum::response::Response {
    error_json(StatusCode::CONFLICT, "start_unconfirmed", why)
}

/// How long a repeated request waits for the start it repeats.
const START_WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });

/// The receipt of a start that is going on; one at a time.
struct Starting(uuid::Uuid);

impl Starting {
    fn all() -> std::sync::MutexGuard<'static, std::collections::HashSet<uuid::Uuid>> {
        static ALL: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<uuid::Uuid>>> =
            std::sync::LazyLock::new(Default::default);
        ALL.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `None`: it still goes on after [`START_WAIT`].
    async fn wait(id: uuid::Uuid) -> Option<Self> {
        let until = tokio::time::Instant::now() + START_WAIT;
        while !Self::all().insert(id) {
            if tokio::time::Instant::now() >= until {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Some(Self(id))
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        Self::all().remove(&self.0);
    }
}

async fn start_new_session(
    state: Arc<AppState>,
    req: NewSessionRequest,
) -> axum::response::Response {
    use crate::chat_recovery::{Claim, NEW_SESSION};
    if req.auto_send == Some(false) {
        return bad_request("Automatic submission is disabled for this request.".into());
    }
    let (mut req, receipt) = (req.session, req.receipt);
    let journal = recovery(&state);
    let _starting = match receipt {
        Some(id) => match Starting::wait(id).await {
            Some(mine) => Some(mine),
            // Not over: the same request can be repeated.
            None => return error_json(StatusCode::CONFLICT, "start_pending", String::new()),
        },
        None => None,
    };
    if let Some(id) = receipt {
        let journal = journal.clone();
        let claimed = tokio::task::spawn_blocking(move || (journal.claim_start(id, &req), req));
        let claim;
        (claim, req) = match claimed.await {
            Ok(done) => done,
            Err(_) => {
                return error_json(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "recovery_unavailable",
                    String::new(),
                );
            }
        };
        match claim {
            Ok(Claim::New) => {}
            Ok(Claim::Previous(code, body)) => {
                let code = StatusCode::from_u16(code).unwrap_or(StatusCode::OK);
                return (code, Json(body)).into_response();
            }
            // Nobody knows how it ended.
            Ok(Claim::Unconfirmed) => return start_unconfirmed(""),
            // Changed since it was first asked for: that one may have started.
            Err(error) if error == crate::chat_recovery::OTHER_REQUEST => {
                return start_unconfirmed("");
            }
            // Nothing started now; whether it did before is not known. Asking again finds out.
            Err(error) => {
                tracing::error!(%error, "a session start could not be recorded");
                return error_json(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "recovery_unavailable",
                    String::new(),
                );
            }
        }
    }
    // Only now: the account and files of a start that went well may be gone since.
    let missing = attachments_missing(&state, &req.prompt).await;
    let account = req.account.clone();
    let account = crate::handoff::check_account(&state.store, req.provider, account.as_deref());
    let started = match account.await {
        _ if missing.is_some() => Err("attachment_missing".into()),
        Ok(_) => sessions::try_start_session(req).await,
        Err(e) => Err(e.into()),
    };
    if let Ok(resp) = &started
        && let Some(id) = &resp.session_id
    {
        state.checkpoints.track(resp.provider, id);
    }
    if let Some(id) = receipt {
        let body = started.as_ref().ok().map(|r| serde_json::json!(r));
        let uncertain = started.as_ref().is_err_and(|e| e.uncertain);
        let noted = tokio::task::spawn_blocking(move || match body {
            Some(body) => journal.finish(id, NEW_SESSION, 200, &body),
            None if uncertain => Ok(()),
            None => journal.release(id),
        })
        .await;
        if !matches!(noted, Ok(Ok(()))) {
            tracing::warn!("the start of a new session could not be recorded");
        }
    }
    if let Some(body) = missing {
        return (StatusCode::BAD_REQUEST, Json(body)).into_response();
    }
    match started {
        Ok(resp) => Json(resp).into_response(),
        Err(e) if e.uncertain => start_unconfirmed(e.message),
        Err(e) => bad_request(e.message),
    }
}

fn bad_request(e: String) -> axum::response::Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": e })),
    )
        .into_response()
}

async fn get_conversations(State(state): State<Arc<AppState>>) -> axum::response::Response {
    let dir = state.data_dir.clone();
    match tokio::task::spawn_blocking(move || crate::conversations::list(&dir)).await {
        Ok(Ok(list)) => Json(list).into_response(),
        Ok(Err(e)) => bad_request(e),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn switch_conversation(
    State(state): State<Arc<AppState>>,
    Json(req): Json<crate::conversations::SwitchReq>,
) -> axum::response::Response {
    // A WebView reload must not cancel an in-flight transition between prepare and commit.
    match tokio::spawn(crate::conversations::switch(state.data_dir.clone(), req)).await {
        Ok(Ok(link)) => {
            invalidate_board_cache();
            Json(link).into_response()
        }
        Ok(Err(e)) => bad_request(e),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `POST /api/sessions/handoff`: continue a session stopped at a limit on another
/// account (`handoff`).
async fn post_session_handoff(
    State(state): State<Arc<AppState>>,
    Json(req): Json<crate::handoff::HandoffReq>,
) -> axum::response::Response {
    // On its own: a client that goes away must not leave the session started but not
    // noted as the continuation.
    let keep = keep_choice(&state);
    let run = tokio::spawn(async move { crate::handoff::handoff(&state.store, req, &keep).await });
    match run.await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(r) => Json(r).into_response(),
        Err(e) => bad_request(e),
    }
}

async fn get_profiles(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(crate::handoff::profile_views(&state.store).await)
}

async fn post_profile(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> axum::response::Response {
    match crate::handoff::create_profile(&state.store, &id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => bad_request(e),
    }
}

/// Setup status probes the filesystem (CLI symlinks, skills, launch agent), so it runs
/// on the blocking pool.
async fn setup_status(state: &AppState) -> setup::SetupStatus {
    let persisted = state.store.snapshot().await;
    tokio::task::spawn_blocking(move || setup::build_setup_status(&persisted))
        .await
        .unwrap_or_else(|_| setup::build_setup_status(&PersistedStore::default()))
}

async fn get_setup_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(setup_status(&state).await)
}

async fn post_open_settings(Json(req): Json<setup::OpenSettingsReq>) -> impl IntoResponse {
    match setup::open_macos_settings(&req.pane).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn post_install_cli(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let installed = tokio::task::spawn_blocking(setup::install_cli_and_skills)
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    match installed {
        Ok((cli_path, skills_installed)) => Json(serde_json::json!({
            "ok": true,
            "cli_path": cli_path,
            "skills_installed": skills_installed,
            "status": setup_status(&state).await,
        }))
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

/// `POST /api/app/quit`: ask the desktop shell to quit (tray popover "Quit").
/// `{ ok: false }` when the server runs without a shell; it keeps running then.
#[derive(Deserialize)]
struct WindowReq {
    /// `<provider>:<id>`
    session: String,
    x: Option<f64>,
    y: Option<f64>,
}

/// Open one session in a window of its own (desktop app only; `ok: false` in a browser).
async fn post_app_window(Json(req): Json<WindowReq>) -> impl IntoResponse {
    let valid = req.session.split_once(':').is_some_and(|(p, id)| {
        p.bytes().all(|c| c.is_ascii_lowercase())
            && parse_provider(p).is_some()
            && !id.is_empty()
            && id.len() <= 200
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    });
    if !valid {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid session" })),
        )
            .into_response();
    }
    let at = req
        .x
        .zip(req.y)
        .filter(|(x, y)| x.is_finite() && y.is_finite());
    let ok = crate::desktop::request_window(crate::desktop::WindowRequest {
        session: req.session,
        at,
    });
    Json(serde_json::json!({ "ok": ok })).into_response()
}

/// `POST /api/app/dictation`: the microphone button in the desktop app.
async fn post_app_dictation() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": crate::desktop::request_dictation().await }))
}

async fn post_app_quit() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": crate::desktop::request_quit() }))
}

/// `GET /api/app/update`: the update the desktop app has downloaded and what a restart
/// would stop, or `null`.
async fn get_app_update() -> impl IntoResponse {
    let (sessions, terminals) = crate::desktop::stopped_by_restart();
    Json(crate::desktop::app_update().map(|update| {
        serde_json::json!({
            "version": update.version,
            "phase": update.phase,
            "sessions": sessions,
            "terminals": terminals,
        })
    }))
}

/// `POST /api/app/update`: install it and restart the app.
async fn post_app_update() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": crate::desktop::request_update() }))
}

async fn post_set_launch_at_login(
    State(state): State<Arc<AppState>>,
    Json(req): Json<setup::LaunchAtLoginReq>,
) -> impl IntoResponse {
    let requested = req.enabled;
    let applied = if crate::desktop::shell_attached() {
        // The shell applies `settings.launchAtLogin` itself; never write a second login item.
        Ok(crate::settings::current().launch_at_login)
    } else {
        tokio::task::spawn_blocking(move || setup::set_launch_at_login(requested))
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    };
    match applied {
        Ok(enabled) => Json(serde_json::json!({
            "ok": true,
            "launch_at_login": enabled,
            "status": setup_status(&state).await,
        }))
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn post_parent_app_ax(Json(req): Json<setup::ParentAxReq>) -> impl IntoResponse {
    setup::set_parent_app_accessibility(req.trusted);
    Json(serde_json::json!({ "ok": true, "trusted": req.trusted }))
}

#[derive(Deserialize, Default)]
struct UpdateCheckQuery {
    force: Option<String>,
}

async fn get_update_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(state.updater.status().await)
}

async fn get_update_check(
    State(state): State<Arc<AppState>>,
    Query(q): Query<UpdateCheckQuery>,
) -> impl IntoResponse {
    let force = matches!(q.force.as_deref(), Some("1") | Some("true") | Some("yes"));
    let mut status = state.updater.check_for_updates(&state.http, force).await;
    // The desktop app looks itself; what it finds is downloaded and offered as a restart.
    if force && let Some(found) = crate::desktop::check_update().await {
        match found {
            Ok(version) => {
                status.last_error = None;
                status.update_available = version.is_some();
                status.latest_version =
                    Some(version.unwrap_or_else(|| updater::CURRENT_VERSION.to_owned()));
            }
            Err(error) => status.last_error = Some(error),
        }
    }
    Json(status)
}

async fn post_update_apply(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.updater.apply_update(&state.http).await {
        Ok(st) => Json(st).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn patch_update_prefs(
    State(state): State<Arc<AppState>>,
    Json(req): Json<updater::UpdatePrefsReq>,
) -> impl IntoResponse {
    match state.updater.set_prefs(req).await {
        Ok(status) => Json(status).into_response(),
        Err(error) => error_json(StatusCode::INTERNAL_SERVER_ERROR, "storage_failed", &error),
    }
}

#[derive(Deserialize, Default)]
struct BoardQuery {
    /// `all=1` also returns finished sessions older than `sessions.doneHideMinutes`.
    all: Option<String>,
}

/// A board this young is served as is; an older one is served immediately while a
/// single background rebuild refreshes it (stale-while-revalidate).
const BOARD_FRESH: Duration = Duration::from_millis(800);
/// How long a request without any cached board waits for the first build.
const BOARD_FIRST_BUILD_WAIT: Duration = Duration::from_secs(120);

/// Private access index built from exactly the sessions in the serialized board.
/// The unredacted paths never go into the HTTP response.
#[derive(Default)]
pub(crate) struct BoardAccess {
    pub(crate) sessions: HashMap<String, HashMap<String, Option<String>>>,
    pub(crate) folders: std::collections::HashSet<String>,
}

impl BoardAccess {
    fn from_snapshot(board: &board::BoardSnapshot) -> Self {
        let mut access = Self::default();
        let groups = &board.groups;
        for session in groups
            .running
            .iter()
            .chain(&groups.needs)
            .chain(&groups.failed)
            .chain(&groups.unknown)
            .chain(&groups.stopped)
            .chain(&groups.done)
        {
            access
                .sessions
                .entry(session.provider.to_owned())
                .or_default()
                .insert(session.id.clone(), session.actual_cwd.clone());
            // Folder-only requests are restricted to paths shown on the board.
            if let Some(cwd) = &session.cwd {
                access.folders.insert(cwd.clone());
            }
        }
        access
    }

    pub(crate) fn session(&self, provider: &str, id: &str) -> Option<Option<String>> {
        self.sessions.get(provider)?.get(id).cloned()
    }
    pub(crate) fn cwd(&self, provider: &str, id: &str) -> Option<String> {
        self.session(provider, id).flatten()
    }
}

#[derive(Clone, Default)]
struct CachedBoard {
    body: Bytes,
    access: Arc<BoardAccess>,
}

/// Last serialized board per `all` flag (index 0 = default, 1 = `all=1`).
#[derive(Default)]
struct BoardCache {
    last: [Option<(Instant, CachedBoard)>; 2],
    building: [bool; 2],
    /// The cached board is known to be out of date: still served, never fresh.
    stale: [bool; 2],
    /// Bumped by every invalidation; a build that saw an older value is out of date.
    generation: u64,
    /// Bumped when cached boards must not be served at all (privacy changes).
    cleared: u64,
    /// Sessions removed since the last up-to-date build, kept out of older builds.
    forgotten: Vec<(String, String)>,
}

static BOARD_CACHE: std::sync::LazyLock<std::sync::Mutex<BoardCache>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(BoardCache::default()));

/// A build was thrown away because the cached boards were cleared meanwhile.
const BOARD_DISCARDED: &str = "board settings changed during build";

/// Mark cached boards out of date, e.g. after a setting that changes their content.
/// Readers keep getting the previous board until a rebuild replaces it.
fn invalidate_board_cache() {
    if let Ok(mut cache) = BOARD_CACHE.lock() {
        cache.stale = [true, true];
        cache.generation = cache.generation.wrapping_add(1);
    }
}

/// Drop cached boards entirely, for changes that make serving the old one wrong
/// (e.g. secret redaction): readers wait for the next build instead.
fn clear_board_cache() {
    if let Ok(mut cache) = BOARD_CACHE.lock() {
        cache.last = [None, None];
        cache.stale = [true, true];
        cache.generation = cache.generation.wrapping_add(1);
        cache.cleared = cache.cleared.wrapping_add(1);
    }
}

/// Remove one session from the cached boards right away (it was trashed), and keep
/// it out of any build that started before, until a newer build replaces them.
fn forget_board_session(provider: &str, id: &str) {
    let forgotten = [(provider.to_owned(), id.to_owned())];
    let bodies = match BOARD_CACHE.lock() {
        Ok(mut cache) => {
            cache.forgotten.extend(forgotten.iter().cloned());
            cache.stale = [true, true];
            cache.generation = cache.generation.wrapping_add(1);
            cache
                .last
                .iter()
                .map(|slot| slot.as_ref().map(|(_, board)| board.body.clone()))
                .collect::<Vec<_>>()
        }
        Err(_) => return,
    };
    // Parse outside the lock, then swap in only if no rebuild replaced the body.
    for (index, body) in bodies.into_iter().enumerate() {
        let Some(body) = body else { continue };
        let Some(patched) = board_without_sessions(&body, &forgotten) else {
            continue;
        };
        if let Ok(mut cache) = BOARD_CACHE.lock()
            && let Some((_, board)) = cache.last[index].as_mut()
            && board.body == body
        {
            board.body = patched;
        }
    }
}

/// The serialized board without the given (provider, id) sessions, with its counts
/// adjusted. None when nothing was removed or the body is not a board.
fn board_without_sessions(body: &[u8], removed: &[(String, String)]) -> Option<Bytes> {
    let mut board: serde_json::Value = serde_json::from_slice(body).ok()?;
    let (mut sessions, mut subagents) = (0u64, 0u64);
    for group in ["running", "needs", "failed", "stopped", "unknown", "done"] {
        let Some(list) = board
            .get_mut("groups")
            .and_then(|groups| groups.get_mut(group))
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        let before = list.len() as u64;
        list.retain(|session| {
            let gone = removed.iter().any(|(provider, id)| {
                session["provider"].as_str() == Some(provider.as_str())
                    && session["id"].as_str() == Some(id.as_str())
            });
            if gone {
                subagents += session["subagents"]
                    .as_array()
                    .map_or(0, |a| a.len() as u64);
            }
            !gone
        });
        let gone = before - list.len() as u64;
        if gone > 0 {
            sessions += gone;
            if let Some(count) = board.pointer_mut(&format!("/counts/{group}")) {
                *count = count.as_u64().unwrap_or(0).saturating_sub(gone).into();
            }
        }
    }
    if sessions == 0 {
        return None;
    }
    for (field, by) in [("total_sessions", sessions), ("total_subagents", subagents)] {
        if let Some(count) = board.get_mut(field) {
            *count = count.as_u64().unwrap_or(0).saturating_sub(by).into();
        }
    }
    serde_json::to_vec(&board).ok().map(Bytes::from)
}

/// Start building the default board in the background unless one is already building.
fn warm_board_cache() {
    let start = match BOARD_CACHE.lock() {
        Ok(mut cache) if !cache.building[0] && cache.last[0].is_none() => {
            cache.building[0] = true;
            true
        }
        _ => false,
    };
    if start {
        tokio::spawn(async {
            if let Err(e) = rebuild_board(0).await {
                tracing::warn!(error = %e, "initial board build failed");
            }
        });
    }
}

fn board_json(body: Bytes) -> axum::response::Response {
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

/// Build one board off the async runtime and store it in the cache.
async fn rebuild_board(index: usize) -> std::result::Result<Bytes, String> {
    let include_old_done = index == 1;
    rebuild_board_with(index, move || {
        let board = board::build_board(include_old_done);
        let access = Arc::new(BoardAccess::from_snapshot(&board));
        let body = serde_json::to_vec(&board).map_err(|e| e.to_string())?;
        Ok(CachedBoard {
            body: Bytes::from(body),
            access,
        })
    })
    .await
}

/// Run `build` on the blocking pool, then store its result and clear `building`.
async fn rebuild_board_with<F>(index: usize, build: F) -> std::result::Result<Bytes, String>
where
    F: FnOnce() -> std::result::Result<CachedBoard, String> + Send + 'static,
{
    let (generation, cleared) = {
        let cache = BOARD_CACHE.lock().map_err(|e| e.to_string())?;
        (cache.generation, cache.cleared)
    };
    let mut built = tokio::task::spawn_blocking(build)
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    if let Ok(mut cache) = BOARD_CACHE.lock() {
        cache.building[index] = false;
        if cache.cleared != cleared {
            return Err(BOARD_DISCARDED.into());
        }
        if let Ok(board) = &mut built {
            // Invalidated meanwhile: still at least as new as the cached board, so
            // publish it, but without trashed sessions and marked for another rebuild.
            let up_to_date = cache.generation == generation;
            if !up_to_date && let Some(body) = board_without_sessions(&board.body, &cache.forgotten)
            {
                board.body = body;
            }
            cache.last[index] = Some((Instant::now(), board.clone()));
            cache.stale[index] = !up_to_date;
            let pending =
                (0..2).any(|i| cache.stale[i] && (cache.last[i].is_some() || cache.building[i]));
            if up_to_date && !pending {
                cache.forgotten.clear();
            }
        }
    }
    built.map(|board| board.body)
}

/// Whether the cached board can be served without starting a rebuild.
fn board_is_fresh(cache: &BoardCache, index: usize) -> bool {
    !cache.stale[index]
        && cache.last[index]
            .as_ref()
            .is_some_and(|(built, _)| built.elapsed() < BOARD_FRESH)
}

/// Return the existing snapshot immediately, starting at most one background
/// rebuild per flag. The callback is also injectable for isolated cache tests.
fn cached_board_with(
    cache: &std::sync::Mutex<BoardCache>,
    index: usize,
    rebuild: impl FnOnce(),
) -> Option<CachedBoard> {
    let (cached, start_rebuild) = {
        let mut cache = cache.lock().ok()?;
        let cached = cache.last[index].clone();
        let start = !board_is_fresh(&cache, index) && !cache.building[index];
        if start {
            cache.building[index] = true;
        }
        (cached, start)
    };
    if start_rebuild {
        rebuild();
    }
    cached.map(|(_, body)| body)
}

fn start_board_rebuild(index: usize) {
    tokio::spawn(async move {
        if let Err(e) = rebuild_board(index).await {
            tracing::warn!(error = %e, "background board rebuild failed");
        }
    });
}

fn cached_board_for(index: usize) -> Option<CachedBoard> {
    cached_board_with(&BOARD_CACHE, index, || start_board_rebuild(index))
}

/// The oldest a watched board gets while nothing needs it, and how often it is looked at.
const BOARD_IDLE: Duration = Duration::from_secs(10);
const BOARD_LOOK: Duration = Duration::from_secs(2);

fn watched_board_with(
    cache: &std::sync::Mutex<BoardCache>,
    needed: impl FnOnce(&Bytes) -> bool,
    rebuild: impl FnOnce(),
) -> Option<Bytes> {
    let young = {
        let cache = cache.lock().ok()?;
        cache.last[0]
            .as_ref()
            .filter(|(built, _)| !cache.stale[0] && built.elapsed() + BOARD_LOOK <= BOARD_IDLE)
            .map(|(_, board)| board.body.clone())
    };
    if let Some(body) = young
        && !needed(&body)
    {
        return Some(body);
    }
    cached_board_with(cache, 0, rebuild).map(|board| board.body)
}

/// The default board for the loops that only watch it (tray, notices). Like the other
/// readers they get the cached one; a rebuild starts at every look while `needed` says
/// so of that board, and otherwise only every [`BOARD_IDLE`].
pub(crate) fn watched_board(needed: impl FnOnce(&Bytes) -> bool) -> Option<Bytes> {
    watched_board_with(&BOARD_CACHE, needed, || start_board_rebuild(0))
}

/// The default board for in-process callers: the cached body, refreshed in the
/// background when it is older than BOARD_FRESH. Never waits for a build;
/// None until the first board exists.
pub(crate) async fn cached_board() -> Option<Bytes> {
    cached_board_for(0).map(|board| board.body)
}

/// Phone authorization and session folder lookup use the same cached generation
/// as the board response, with no log reads or process probes on the request path.
pub(crate) fn cached_board_access() -> Option<Arc<BoardAccess>> {
    #[cfg(not(test))]
    {
        cached_board_for(0).map(|board| board.access)
    }
    #[cfg(test)]
    {
        BOARD_CACHE.lock().ok()?.last[0]
            .as_ref()
            .map(|(_, board)| board.access.clone())
    }
}

fn board_not_ready() -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({ "error": "board is still being built" })),
    )
        .into_response()
}

fn phone_board_response(body: Option<Bytes>) -> axum::response::Response {
    body.map(board_json).unwrap_or_else(board_not_ready)
}

/// Agent board: sessions grouped by status, each with subagent summaries and a
/// de-duplicated token estimate. Read-only over the local agent logs.
///
/// Rebuilding can take seconds on a large log history, so once one board exists
/// requests never wait for a rebuild: they get the last board and at most one
/// background rebuild runs per flag.
async fn get_board(
    Query(q): Query<BoardQuery>,
    phone: Option<Extension<security::InProcess>>,
) -> impl IntoResponse {
    let include_old_done = matches!(q.all.as_deref(), Some("1") | Some("true") | Some("yes"));
    let index = usize::from(include_old_done);
    // Phone RPCs must not wait for the initial scan of local histories.
    // Return a retryable 503 until a snapshot exists, then serve even stale data.
    if phone.is_some() {
        return phone_board_response(cached_board_for(index).map(|board| board.body));
    }
    let deadline = Instant::now() + BOARD_FIRST_BUILD_WAIT;
    loop {
        let (cached, start_rebuild) = match BOARD_CACHE.lock() {
            Ok(mut cache) => {
                let cached = cache.last[index].clone();
                let start = !board_is_fresh(&cache, index) && !cache.building[index];
                if start {
                    cache.building[index] = true;
                }
                (cached, start)
            }
            Err(_) => (None, true),
        };

        if let Some((_, board)) = cached {
            if start_rebuild {
                tokio::spawn(async move {
                    if let Err(e) = rebuild_board(index).await {
                        tracing::warn!(error = %e, "background board rebuild failed");
                    }
                });
            }
            return board_json(board.body);
        }

        if start_rebuild {
            // Detached: if this client disconnects, axum drops this handler, but the
            // build must still finish and clear `building`, or every later request
            // would wait on a build that never completes.
            let built = tokio::spawn(rebuild_board(index))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            match built {
                Ok(body) => return board_json(body),
                // The cache was cleared mid-build: build again rather than fail.
                Err(e) if e == BOARD_DISCARDED && Instant::now() < deadline => continue,
                Err(e) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({ "error": e })),
                    )
                        .into_response();
                }
            }
        }

        // Another request is building the first board: wait for it, and start the
        // next build ourselves if that one ends without a board.
        if Instant::now() >= deadline {
            return board_not_ready();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Redacted event list (newest 400) of one subagent transcript.
async fn get_subagent_events(
    Path((provider, id, agent_id)): Path<(String, String, String)>,
) -> impl IntoResponse {
    let result =
        tokio::task::spawn_blocking(move || board::subagent_events(&provider, &id, &agent_id))
            .await;
    match result {
        Ok(Some(detail)) => Json(detail).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "subagent not found" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize, Default)]
struct EventsQuery {
    #[serde(default)]
    verify: bool,
    offset: Option<u64>,
    index: Option<usize>,
    start: Option<usize>,
    hash: Option<String>,
    /// `next_before` of the page below; omit for the newest page.
    before: Option<u64>,
    /// 1..=400 (default 400).
    limit: Option<usize>,
}

/// One page (newest first request, then `?before=`) of a session's own transcript as
/// redacted events: what a workspace pane renders.
#[derive(Deserialize)]
struct GitQuery {
    /// Only what the folder itself says: GitHub is not asked.
    #[serde(default)]
    local: bool,
}

/// Branch, pull request and CI checks of the session's folder.
async fn get_session_git(
    Path((provider, id)): Path<(String, String)>,
    Query(q): Query<GitQuery>,
) -> axum::response::Response {
    match crate::review::git_status(&provider.to_ascii_lowercase(), &id, q.local).await {
        Ok(s) => Json(s).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct FailedLogQuery {
    run: String,
}

/// The end of a failed CI run's log, to hand to the agent.
async fn get_failed_log(
    Path((provider, id)): Path<(String, String)>,
    Query(q): Query<FailedLogQuery>,
) -> axum::response::Response {
    match crate::review::failed_log(&provider.to_ascii_lowercase(), &id, &q.run).await {
        Ok(log) => Json(serde_json::json!({ "log": log })).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct CommitReq {
    message: String,
    branch: Option<String>,
    commit: Option<String>,
    /// Commit only what is staged (default: everything in the folder).
    #[serde(default)]
    staged_only: bool,
}

fn git_result<T: serde::Serialize>(r: std::result::Result<T, String>) -> axum::response::Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => {
            // It may name files, addresses or what a hook printed.
            let e = if settings::current().privacy.redact_secrets {
                crate::board::redact::redact(&e)
            } else {
                e
            };
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response()
        }
    }
}

async fn post_git_commit(
    Path((provider, id)): Path<(String, String)>,
    Json(req): Json<CommitReq>,
) -> axum::response::Response {
    // On its own: a client that goes away must not leave everything staged.
    let commit = tokio::spawn(async move {
        let provider = provider.to_ascii_lowercase();
        let from = match (req.branch.as_deref(), req.commit.as_deref()) {
            (None, None) => None,
            (Some(branch), Some(commit)) => Some((branch, commit)),
            _ => return Err("branch_and_commit".into()),
        };
        crate::review::commit(&provider, &id, &req.message, req.staged_only, from).await
    });
    let made = commit.await.unwrap_or_else(|e| Err(e.to_string()));
    git_result(made.map(|sha| serde_json::json!({ "commit": sha })))
}

async fn get_push_target(Path((provider, id)): Path<(String, String)>) -> axum::response::Response {
    git_result(crate::review::push_target(&provider.to_ascii_lowercase(), &id).await)
}

async fn post_git_push(
    Path((provider, id)): Path<(String, String)>,
    Json(confirmed): Json<crate::review::PushTarget>,
) -> axum::response::Response {
    git_result(
        crate::review::push(&provider.to_ascii_lowercase(), &id, &confirmed)
            .await
            .map(|()| serde_json::json!({ "ok": true })),
    )
}

#[derive(Deserialize)]
struct PrReq {
    title: String,
    #[serde(default)]
    body: String,
    /// The branch and commit the user confirmed; refused when they are no longer current.
    branch: Option<String>,
    commit: Option<String>,
}

async fn post_git_pr(
    Path((provider, id)): Path<(String, String)>,
    Json(req): Json<PrReq>,
) -> axum::response::Response {
    let from = match (req.branch.as_deref(), req.commit.as_deref()) {
        (None, None) => None,
        (Some(branch), Some(commit)) => Some((branch, commit)),
        // Half of what was confirmed confirms nothing.
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "branch_and_commit" })),
            )
                .into_response();
        }
    };
    git_result(
        crate::review::create_pr(
            &provider.to_ascii_lowercase(),
            &id,
            from,
            &req.title,
            &req.body,
        )
        .await
        .map(|url| serde_json::json!({ "url": url })),
    )
}

#[derive(Deserialize)]
struct GitFilesReq {
    /// `stage` | `unstage` | `discard`
    action: String,
    paths: Vec<String>,
    /// These files' part of the diff the user saw, and the `area` it was asked for with:
    /// refused when it is no longer the same.
    shown: Option<String>,
    area: Option<String>,
    /// `stamp` of files as `/diff` listed them, by path: refused when one was saved since.
    #[serde(default)]
    stamps: crate::git_ops::Stamps,
}

/// Stage, unstage or discard (a copy to the Trash first) whole files.
async fn post_git_files(
    Path((provider, id)): Path<(String, String)>,
    Json(req): Json<GitFilesReq>,
) -> axum::response::Response {
    let area = crate::review::Area::parse(req.area.as_deref());
    let shown = req.shown.as_deref().map(|shown| (area, shown));
    let provider = provider.to_ascii_lowercase();
    let GitFilesReq {
        action,
        paths,
        stamps,
        ..
    } = &req;
    git_result(crate::git_ops::files(&provider, &id, action, paths, shown, stamps).await)
}

#[derive(Deserialize)]
struct GitHunkReq {
    action: String,
    path: String,
    /// The hunk as shown (header and lines); it must match the current diff.
    hunk: String,
}

/// Stage, unstage or discard one hunk.
async fn post_git_hunk(
    Path((provider, id)): Path<(String, String)>,
    Json(req): Json<GitHunkReq>,
) -> axum::response::Response {
    git_result(
        crate::git_ops::hunk(
            &provider.to_ascii_lowercase(),
            &id,
            &req.action,
            &req.path,
            &req.hunk,
        )
        .await,
    )
}

/// The current branch's pull request review comments (`gh`).
async fn get_git_pr_comments(
    Path((provider, id)): Path<(String, String)>,
) -> axum::response::Response {
    git_result(crate::git_ops::pr_comments(&provider.to_ascii_lowercase(), &id).await)
}

/// Open only the recorded directory of a local desktop session, never a
/// caller-supplied path (or a redacted path from the public board).
async fn post_open_session_folder(
    Path((provider, id)): Path<(String, String)>,
    phone: Option<Extension<security::InProcess>>,
) -> axum::response::Response {
    if phone.is_some() {
        return error_json(StatusCode::FORBIDDEN, "forbidden", "desktop only");
    }
    let cwd = crate::remote::board_cwd(&provider.to_ascii_lowercase(), &id).await;
    let Some(path) = cwd.as_deref().and_then(crate::terminal::checked_dir) else {
        return error_json(
            StatusCode::NOT_FOUND,
            "not_found",
            "session folder not found",
        );
    };
    match tokio::task::spawn_blocking(move || open::that_detached(path)).await {
        Ok(Ok(())) => Json(serde_json::json!({"ok": true})).into_response(),
        _ => error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "open_failed",
            "could not open folder",
        ),
    }
}

/// A single-use ticket for a terminal in the session's folder.
async fn post_terminal_ticket(
    Path((provider, id)): Path<(String, String)>,
) -> axum::response::Response {
    let provider = provider.to_ascii_lowercase();
    // Legacy Codex drawers can name a rollout instead of its recorded thread.
    let mut native = crate::terminal::native_ticket(&provider, &id);
    if native.is_none()
        && provider == "codex"
        && sessions::is_session_id(&id)
        && crate::terminal::has_native_codex()
    {
        let alias = id.clone();
        if let Ok(Ok(recorded)) = tokio::task::spawn_blocking(move || {
            sessions::recorded_session_id(ProviderKind::Codex, &alias)
        })
        .await
        {
            native = crate::terminal::native_ticket(&provider, &recorded);
        }
    }
    if let Some((ticket, term)) = native {
        return Json(serde_json::json!({ "ticket": ticket, "term": term })).into_response();
    }
    // Canonical folder: the board cache and the transcript fallback can spell the
    // same folder differently (casing, `\\?\` prefix, separators), and the shell
    // already running under this id must match it on the next attach.
    let cwd = crate::remote::board_cwd(&provider, &id).await;
    match cwd.and_then(|cwd| crate::terminal::session_ticket(&provider, &id, &cwd)) {
        Some((ticket, term)) => {
            Json(serde_json::json!({ "ticket": ticket, "term": term })).into_response()
        }
        _ => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "not_found" })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct FolderTerminalReq {
    /// `term-…`, chosen by the page; the same id attaches to the same shell again.
    id: String,
    cwd: String,
}

/// A single-use ticket for a terminal of its own in a folder (a terminal tab). The
/// folder must be an existing directory given as an absolute path.
async fn post_folder_terminal_ticket(
    Json(req): Json<FolderTerminalReq>,
) -> axum::response::Response {
    if !req.id.starts_with("term-") || !crate::terminal::valid_id(&req.id) {
        return error_json(StatusCode::BAD_REQUEST, "bad_id", "invalid terminal id");
    }
    match crate::terminal::checked_dir(&req.cwd) {
        Some(cwd) => Json(serde_json::json!({
            "ticket": crate::terminal::issue(req.id.clone(), cwd),
            "term": req.id,
        }))
        .into_response(),
        None => error_json(StatusCode::BAD_REQUEST, "bad_folder", "not a folder"),
    }
}

/// End a terminal (its tab or drawer was closed).
async fn delete_terminal(Path(id): Path<String>) -> axum::response::Response {
    if !crate::terminal::valid_id(&id) {
        return error_json(StatusCode::BAD_REQUEST, "bad_id", "invalid terminal id");
    }
    Json(serde_json::json!({ "closed": tokio::task::spawn_blocking(move || crate::terminal::close(&id)).await.unwrap_or(false) })).into_response()
}

#[derive(Deserialize)]
struct TerminalQuery {
    ticket: String,
}

/// The terminal stream (ticket instead of the token, see `security::token_exempt`).
async fn get_terminal_ws(
    ws: axum::extract::ws::WebSocketUpgrade,
    Query(q): Query<TerminalQuery>,
) -> axum::response::Response {
    match crate::terminal::redeem(&q.ticket) {
        Some(ticket) => ws.on_upgrade(move |socket| crate::terminal::serve(socket, ticket)),
        None => (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "bad_ticket" })),
        )
            .into_response(),
    }
}

/// What a session changed in its folder (`git diff HEAD` + new files).
#[derive(Deserialize, Default)]
struct DiffQuery {
    /// `unstaged` | `staged`; everything against `HEAD` when absent.
    area: Option<String>,
}

async fn get_session_diff(
    Path((provider, id)): Path<(String, String)>,
    Query(q): Query<DiffQuery>,
    phone: Option<Extension<security::InProcess>>,
) -> axum::response::Response {
    let area = crate::review::Area::parse(q.area.as_deref());
    let provider = provider.to_ascii_lowercase();
    // Keep phone diff access bounded to the cached board even though local desktop
    // actions can resolve a session's recorded folder outside that cache.
    let result = if phone.is_some() {
        match cached_board_access().and_then(|board| board.cwd(&provider, &id)) {
            Some(cwd) => crate::review::review_dir_area(&cwd, area).await,
            None => Err("not_found".into()),
        }
    } else {
        crate::review::review_session(&provider, &id, area).await
    };
    match result {
        Ok(r) => Json(r).into_response(),
        Err(e) if e == "not_found" => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

/// Set when the server shuts down.
#[derive(Clone)]
struct Closing(tokio::sync::watch::Receiver<bool>);

#[derive(serde::Deserialize)]
struct LiveQuery {
    #[serde(default)]
    snapshot: bool,
}

pub(crate) fn public_live_snapshot(mut snap: owned::live::Snapshot) -> owned::live::Snapshot {
    if board::redact::is_enabled() {
        redact_live_text(&mut snap);
    }
    snap
}

#[derive(Deserialize)]
struct ReplyAck {
    generation: uuid::Uuid,
    version: u64,
}

async fn ack_live_reply(
    State(state): State<Arc<AppState>>,
    Path((provider, id)): Path<(String, String)>,
    Json(ack): Json<ReplyAck>,
) -> axum::response::Response {
    if parse_provider(&provider).is_none() || !sessions::is_session_id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let journal = recovery(&state);
    // Replies are kept under the lower-case name.
    let provider = provider.to_ascii_lowercase();
    match tokio::task::spawn_blocking(move || {
        journal.acknowledge_reply(&format!("{provider}:{id}"), ack.generation, ack.version)
    })
    .await
    {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn recoverable_snapshot(
    journal: &crate::chat_recovery::Journal,
    session: &str,
    snap: owned::live::Snapshot,
) -> owned::live::Snapshot {
    let snap = public_live_snapshot(snap);
    if snap.version != 0 && snap.text.is_empty() {
        return snap;
    }
    let journal = journal.clone();
    let session = session.to_owned();
    let observed = chrono::Utc::now().timestamp_micros();
    let fallback = snap.clone();
    match tokio::task::spawn_blocking(move || {
        if snap.version == 0 {
            if let Some(saved) = journal.restore_reply(&session)? {
                return Ok(public_live_snapshot(saved));
            }
        } else {
            journal.save_reply(&session, &snap, observed)?;
        }
        Ok::<_, String>(snap)
    })
    .await
    {
        Ok(Ok(snap)) => snap,
        _ => {
            tracing::warn!("Live reply journal unavailable");
            fallback
        }
    }
}

/// `GET /api/sessions/{provider}/{id}/live`: Server-Sent Events, one `live::Snapshot`
/// JSON per change of an owned session (the current one first), at most five a second.
/// Not a session of ours: the snapshot just stays empty, so the pane can keep waiting.
async fn get_session_live(
    State(state): State<Arc<AppState>>,
    axum::Extension(Closing(closing)): axum::Extension<Closing>,
    Path((provider, id)): Path<(String, String)>,
    Query(query): Query<LiveQuery>,
) -> axum::response::Response {
    use crate::sessions::owned::live;
    use axum::response::sse::{Event, KeepAlive, Sse};
    // The journal keys sessions by the lowercase provider (`parse_provider` accepts any case).
    let session = format!("{}:{id}", provider.to_ascii_lowercase());
    let journal = recovery(&state);
    let Some(provider) = parse_provider(&provider) else {
        return error_json(StatusCode::NOT_FOUND, "not_found", "No such provider.");
    };
    if !sessions::is_session_id(&id) {
        return error_json(StatusCode::BAD_REQUEST, "bad_id", "Invalid session id.");
    }
    if owned::owns(provider, &id) {
        state.checkpoints.track(provider, &id);
    }
    let rx = live::subscribe(provider, &id);
    if query.snapshot {
        let current = rx.borrow().clone();
        let snap = recoverable_snapshot(&journal, &session, current).await;
        return (
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(snap),
        )
            .into_response();
    }
    let stream = futures_util::stream::unfold(
        (rx, closing, true, journal, session),
        |(mut rx, mut closing, first, journal, session)| async move {
            if !first {
                tokio::select! {
                    changed = rx.changed() => changed.ok()?,
                    _ = closing.wait_for(|c| *c) => return None,
                }
                // Coalesce a burst of deltas into one frame.
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            let current = rx.borrow_and_update().clone();
            let snap = recoverable_snapshot(&journal, &session, current).await;
            // Always send the current full state, even if Last-Event-ID matches:
            // the previous connection may have ended inside its final frame.
            let event = Event::default()
                .id(format!("{}:{}", snap.generation, snap.version))
                .json_data(&snap)
                .unwrap_or_default();
            Some((
                Ok::<_, std::convert::Infallible>(event),
                (rx, closing, false, journal, session),
            ))
        },
    );
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

/// Operate on the outgoing copy. While the reply is still streaming, hold back the
/// word being written: a secret's first characters may only become recognizable
/// (and masked) once the rest of it has arrived.
pub(crate) fn redact_live_text(snap: &mut owned::live::Snapshot) {
    if let Some(user) = &mut snap.user {
        user.text = board::redact::redact_always(&user.text);
    }
    if !snap.message_complete
        && ((snap.running && !snap.done) || snap.end_reason == Some("interrupted"))
    {
        hold_partial_word(&mut snap.text);
    }
    snap.text = board::redact::redact_always(&snap.text);
    if let Some(next) = &mut snap.suggestion {
        *next = board::redact::redact_always(next);
    }
    for step in snap.plan.iter_mut().flatten() {
        step.text = board::redact::redact_always(&step.text);
    }
    for tool in &mut snap.running_tools {
        tool.name = board::redact::redact_always(&tool.name);
        if let Some(message) = &mut tool.message {
            *message = board::redact::redact_always(message);
        }
    }
}

pub(crate) fn hold_partial_word(text: &mut String) {
    let end = text
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    text.truncate(end);
}

fn events_etag(etag: &str, redacting: bool) -> String {
    format!(
        "{}-{}\"",
        etag.trim_end_matches('"'),
        if redacting { "r" } else { "p" }
    )
}

async fn get_session_export(Path((provider, id)): Path<(String, String)>) -> impl IntoResponse {
    use axum::http::header;
    let result = tokio::task::spawn_blocking(move || {
        let settings = settings::current();
        board::export::session(
            &board::Roots::from_settings(&settings),
            owned::registry::data_dir().as_deref(),
            &provider.to_ascii_lowercase(),
            &id,
            settings.privacy.mask,
        )
    })
    .await;
    match result {
        Ok(Ok(Some(export))) => (
            [
                (header::CONTENT_TYPE, "text/markdown; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    &format!("attachment; filename=\"{}\"", export.filename),
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            export.body,
        )
            .into_response(),
        Ok(Ok(None)) => error_json(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "No such session.",
        ),
        _ => error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "The transcript could not be exported.",
        ),
    }
}

async fn get_session_events(
    Path((provider, id)): Path<(String, String)>,
    Query(q): Query<EventsQuery>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    let provider = provider.to_ascii_lowercase();
    if let Some(offset) = q.offset {
        let (Some(index), Some(start), Some(hash)) = (q.index, q.start, q.hash) else {
            return error_json(
                StatusCode::BAD_REQUEST,
                "bad_cursor",
                "Invalid message cursor.",
            );
        };
        let chunk = tokio::task::spawn_blocking(move || {
            let path = board::transcript_path(&provider, &id)?;
            board::transcript::reply_chunk(&path, offset, index, &hash, start)
        })
        .await;
        return match chunk {
            Ok(Some(body)) => (
                [(axum::http::header::CACHE_CONTROL, "no-store")],
                Json(body),
            )
                .into_response(),
            _ => error_json(
                StatusCode::NOT_FOUND,
                "record_changed",
                "Message unavailable.",
            ),
        };
    }
    let limit = q.limit.unwrap_or(400);
    let before = q.before;
    let result = tokio::task::spawn_blocking(move || {
        board::session_events_json(&provider, &id, before, limit, q.verify)
            .ok_or_else(|| board::session_gone(&provider, &id))
    })
    .await;
    match result {
        Ok(Ok((etag, body))) => {
            use axum::http::header;
            // A page read before redaction was turned on must not be revalidated
            // with `304` once it is on: the validator names the redaction state.
            let etag = events_etag(&etag, board::redact::is_enabled());
            // Polled every second or so: an unchanged transcript costs one header.
            let unchanged = headers
                .get(header::IF_NONE_MATCH)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
            let mut res = if unchanged {
                StatusCode::NOT_MODIFIED.into_response()
            } else {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    body.as_ref().clone(),
                )
                    .into_response()
            };
            if let Ok(v) = axum::http::HeaderValue::from_str(&etag) {
                res.headers_mut().insert(header::ETAG, v);
            }
            res.headers_mut().insert(
                header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-cache"),
            );
            res
        }
        Ok(Err(true)) => error_json(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "No such session.",
        ),
        Ok(Err(false)) => error_json(
            StatusCode::NOT_FOUND,
            "session_unreachable",
            "The log of this session cannot be reached now.",
        ),
        Err(_) => error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "The transcript could not be read.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[cfg(unix)]
    #[tokio::test]
    async fn drawer_reattaches_to_a_running_native_terminal_even_on_a_cold_board() {
        use crate::terminal;
        let _gate = crate::sessions::owned::test_gate::slot().await;
        let id = uuid::Uuid::new_v4().to_string();
        let term = terminal::native_id("claude", &id);
        let mut command = portable_pty::CommandBuilder::new("/bin/cat");
        command.env_clear();
        terminal::open_native(&term, &std::env::temp_dir(), command).unwrap();
        let drawer = || post_terminal_ticket(Path(("claude".into(), id.clone())));
        let response = drawer().await;
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert!(terminal::close(&term));
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["term"], term);
        assert_eq!(drawer().await.status(), StatusCode::NOT_FOUND);
        assert!(!terminal::native_open("claude", &id));
    }

    /// Status and body of an answer.
    #[cfg(unix)]
    async fn answered(response: axum::response::Response) -> (u16, Value) {
        let status = response.status().as_u16();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        (status, serde_json::from_slice(&body.unwrap()).unwrap())
    }

    #[cfg(unix)]
    fn write_log(path: &std::path::Path, rows: &[Value]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: String = rows.iter().map(|row| format!("{row}\n")).collect();
        std::fs::write(path, text).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_claude_sign_in_uses_the_cli_named_in_settings() {
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        // Only named, never run: tests open no terminal.
        let bin = dirs::home_dir().unwrap().join("it's mine");
        std::fs::write(&bin, "").unwrap();
        let mut settings = crate::Settings::default();
        settings.sessions.claude_path = Some(bin.to_string_lossy().into_owned());
        settings::set_current(settings);
        let (status, body) = answered(post_claude_login().await.into_response()).await;
        assert_eq!((status, &body["cli_found"]), (200, &json!(true)));
        let command = body["command"].as_str().unwrap();
        let quoted = bin.display().to_string().replace('\'', r"'\''");
        assert!(
            command.ends_with(&format!(" '{quoted}' auth login")),
            "{command}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_withdrawn_limit_continuation_is_not_switched_on_again() {
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        use crate::schedules;
        let home = dirs::home_dir().unwrap();
        let log = |id: &str| home.join(format!(".claude/projects/p/{id}.jsonl"));
        let row = |kind: &str, text: &str, second: u32| {
            json!({"type": kind, "cwd": "/w", "uuid": uuid::Uuid::new_v4(),
                "timestamp": format!("2026-12-01T10:00:{second:02}Z"),
                "message": {"role": kind, "content": [{"type": "text", "text": text}]}})
        };
        let [old, next] = [(); 2].map(|()| uuid::Uuid::new_v4().to_string());
        let mut rows = vec![row("user", "go", 1), row("assistant", "limit", 2)];
        write_log(&log(&old), &rows);
        write_log(&log(&next), &rows);

        schedules::init(&home);
        let input = |name: &str, prompt: &str, enabled: bool| {
            let at = Utc::now() + chrono::Duration::hours(1);
            Json(
                serde_json::from_value::<schedules::ScheduleInput>(json!({
                    "name": name, "provider": "claude", "cwd": home, "prompt": prompt,
                    "when": {"kind": "once", "at": at}, "enabled": enabled,
                    "resume": {"session_id": old},
                }))
                .unwrap(),
            )
        };
        let limit = "Continue where you left off before the usage limit stopped you.";
        let id = |answer: &(u16, Value)| answer.1["id"].as_str().unwrap().to_owned();
        let mine = id(&answered(post_schedule(input("limit", limit, true)).await).await);
        let other = id(&answered(post_schedule(input("other", "Check", true)).await).await);

        // The work goes on in another session.
        let events = board::session_events("claude", &old, None, 200).unwrap();
        let last = events.events.last().unwrap();
        let link = crate::profiles::Continuation {
            next: next.clone(),
            account: "a".into(),
            source_email: None,
            source_marker: Some(format!("{}:{}:{}", last.offset, last.index, last.timestamp)),
            cwd: "/w".into(),
        };
        crate::profiles::record_continuation(&old, link).unwrap();
        schedules::withdraw_limit(ProviderKind::Claude, &old).unwrap();

        let switch = async |id: &str, enabled| {
            let id = Path(id.to_owned());
            answered(post_schedule_enabled(id, Json(EnabledReq { enabled })).await).await
        };
        let save = async |name: &str, enabled| {
            answered(put_schedule(Path(mine.clone()), input(name, limit, enabled)).await).await
        };
        let refused = (400, json!("already_continued"));
        let (status, body) = switch(&mine, true).await;
        assert_eq!((status, body["error"].clone()), refused);
        let (status, body) = save("later", true).await;
        assert_eq!((status, body["error"].clone()), refused);
        let shown = || {
            let all = schedules::list().into_iter().map(|v| v.schedule);
            all.into_iter().find(|s| s.id == mine).unwrap()
        };
        assert!(!shown().enabled);
        assert_eq!(shown().last_error.as_deref(), Some("already_continued"));

        // Everything that sends nothing by itself still works, and so do other schedules.
        assert_eq!(switch(&mine, false).await.0, 200);
        assert_eq!(save("renamed", false).await.0, 200);
        assert_eq!((shown().name.as_str(), shown().enabled), ("renamed", false));
        for enabled in [false, true] {
            assert_eq!(switch(&other, enabled).await.0, 200);
        }
        // Run by hand it is tried. Nothing is sent here: the agent is off.
        let mut off = crate::Settings::default();
        off.providers.claude = false;
        settings::set_current(off);
        let keep: schedules::Keep = Arc::new(|_| {});
        let run = schedules::run_now(&mine, &keep).await.unwrap().schedule;
        assert!(run.last_error.unwrap().contains("turned off in Settings"));
        settings::set_current(crate::Settings::default());

        // The user wrote in the old session again: a limit it stops at now is another one.
        rows.push(row("user", "go on here", 3));
        write_log(&log(&old), &rows);
        assert_eq!(switch(&mine, true).await.0, 200);
        assert_eq!(save("again", true).await.0, 200);
        assert!(shown().enabled);
    }

    /// Move a session of the empty test home to its trash.
    #[cfg(unix)]
    async fn trash(provider: &str, id: &str) -> (u16, Value) {
        let data = crate::store::default_data_dir();
        let journal = crate::chat_recovery::Journal::new(&data, "token");
        let checkpoints = Arc::new(crate::chat_recovery::ReplyCheckpoints::new(journal));
        let req = TrashSessionReq {
            provider: provider.to_owned(),
            id: id.to_owned(),
        };
        answered(trash_session(&data, checkpoints, req).await).await
    }

    #[cfg(unix)]
    fn write_links(chain: &[(&str, &str)], pending: bool) {
        let links: Vec<_> = chain
            .windows(2)
            .map(|pair| {
                let segment =
                    |(provider, id): (&str, &str)| json!({"provider": provider, "id": id});
                json!({"from": segment(pair[0]), "to": segment(pair[1]), "source_id": pair[0].1,
                    "title": "Fix the login", "marker": format!("to-{}", pair[1].1),
                    "started_at": 0, "pending": pending})
            })
            .collect();
        let data = crate::store::default_data_dir();
        std::fs::create_dir_all(&data).unwrap();
        let text = serde_json::to_vec(&links).unwrap();
        std::fs::write(data.join("conversation-links.json"), text).unwrap();
    }

    /// `from>to` of every link kept, with the marker of the summary `to` starts with.
    #[cfg(unix)]
    fn links(list: Vec<crate::conversations::Link>) -> Vec<String> {
        list.iter()
            .map(|l| format!("{}>{} {}", l.source_id, l.to.id, l.marker))
            .collect()
    }

    /// The summary a switched conversation starts with never names it, nor is it a message
    /// of the user. Neither does a title the agent made up; the user's own name does.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_switched_conversation_goes_by_the_title_kept_with_its_link() {
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        let home = dirs::home_dir().unwrap();
        let data = crate::store::default_data_dir();
        std::fs::create_dir_all(&data).unwrap();
        let _ = crate::sessions::owned::registry::init(&data);
        let brief = |marker: &str| {
            format!(
                "[SeeAgents handoff {marker}]\nContinue this chat's work.\n\nWorking folder: /w\n\n\
                 User: Repair the zebra parser\n\nAgent: Done"
            )
        };
        let now = chrono::Utc::now().to_rfc3339();
        let codex = |id: &str, text: String| {
            let rows = [
                json!({"type": "session_meta", "timestamp": now, "payload": {"id": id, "cwd": "/w"}}),
                json!({"type": "event_msg", "timestamp": now,
                    "payload": {"type": "user_message", "message": text}}),
                json!({"type": "response_item", "timestamp": now, "payload": {"type": "message",
                    "role": "user", "content": [{"type": "input_text", "text": text}]}}),
            ];
            let day = home.join(".codex/sessions/2026/12/25");
            write_log(
                &day.join(format!("rollout-2026-12-25T10-00-00-{id}.jsonl")),
                &rows,
            );
        };
        let claude = |id: &str, text: String, name: Option<&str>| {
            let mut rows = vec![
                json!({"type": "user", "cwd": "/w", "sessionId": id, "timestamp": now,
                "message": {"role": "user", "content": text}}),
            ];
            rows.push(json!({"type": "ai-title", "aiTitle": "Made up"}));
            rows.extend(name.map(|n| json!({"type": "custom-title", "customTitle": n})));
            write_log(&home.join(format!(".claude/projects/p/{id}.jsonl")), &rows);
        };
        let chain = [("claude", "a-1"), ("codex", "b-1"), ("antigravity", "agy1")];
        write_links(&chain, false);
        let named = ["b-1", "own"].map(|id| json!({"id": id, "thread_name": "Made up"}));
        write_log(&home.join(".codex/session_index.jsonl"), &named);
        codex("own", "Never switched".into());
        codex("b-1", brief("to-b-1"));
        codex("lost", brief("unknown"));
        claude("a-1", "Fix the login".into(), None);
        claude("named", brief("to-b-1"), Some("My name"));
        // A title the CLI made of the summary itself is none.
        claude(
            "echo",
            brief("to-b-1"),
            Some("[SeeAgents handoff to-b-1] Contin…"),
        );
        let agy = home.join(".gemini/antigravity-cli/brain/agy1/.system_generated/logs");
        write_log(
            &agy.join("transcript.jsonl"),
            &[
                json!({"type": "USER_INPUT", "source": "USER_EXPLICIT", "created_at": now,
                "content": brief("to-agy1")}),
            ],
        );
        let db = home.join(".gemini/antigravity-cli/conversation_summaries.db");
        let db = rusqlite::Connection::open(db).unwrap();
        db.execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id text, title text, status text,
                 not_fully_idle numeric, killed numeric, workspace_uris text,
                 parent_conversation_id text, last_modified_time datetime);
             INSERT INTO conversation_summaries
                 VALUES ('agy1', 'Made up', '', 0, 0, '', '', '2026-12-25 10:00:00+00:00');",
        )
        .unwrap();
        drop(db);
        let expected = [
            ("a-1", "Made up"),
            ("agy1", "Fix the login"),
            ("b-1", "Fix the login"),
            ("echo", "Fix the login"),
            ("lost", "Repair the zebra parser"),
            ("named", "My name"),
            ("own", "Made up"),
        ];
        let check = |place: &str, mut titles: Vec<(String, String)>| {
            titles.sort();
            let titles: Vec<_> = titles.iter().map(|(i, t)| (&**i, &**t)).collect();
            assert_eq!(titles, expected, "{place}");
        };

        let board = serde_json::to_value(board::build_board(true)).unwrap();
        let shown = board.to_string();
        assert!(!shown.contains("SeeAgents handoff"), "{shown}");
        let groups = board["groups"].as_object().unwrap().values();
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        let rows = groups.flat_map(|g| g.as_array().unwrap());
        check(
            "board",
            rows.map(|s| (text(&s["id"]), text(&s["title"]))).collect(),
        );
        let history = board::history::history("", None, 20, false).items;
        check(
            "history",
            history.into_iter().map(|h| (h.id, h.title)).collect(),
        );

        let listed = crate::sessions::list_unified_sessions(20);
        check(
            "sessions",
            listed
                .into_iter()
                .map(|s| (s.resume_id.unwrap_or(s.id), s.title))
                .collect(),
        );

        let roots = board::Roots::from_settings(&settings::current());
        let mut exported = Vec::new();
        for (id, _) in expected {
            let provider = match id {
                "agy1" => "antigravity",
                "b-1" | "lost" | "own" => "codex",
                _ => "claude",
            };
            let export = board::export::session(&roots, Some(&data), provider, id, false);
            let body = export.unwrap().unwrap().body;
            let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
            let text = String::from_utf8(bytes.to_vec()).unwrap();
            let title = text.lines().next().unwrap().trim_start_matches("# ");
            exported.push((id.to_owned(), title.to_owned()));
        }
        check("export", exported);
        let scan = |query: &str| {
            crate::library::search_from(&roots, query, 20, Duration::from_secs(5)).hits
        };
        assert!(scan("zebra").is_empty() && scan("handoff").is_empty());
        // An index of an earlier version is read once more, and only once.
        crate::search_index::init(&data, true);
        crate::search_index::run_pass(&roots).unwrap();
        let file = data.join(crate::search_index::FILE_NAME);
        let old = rusqlite::Connection::open(&file).unwrap();
        old.execute_batch(
            "UPDATE sessions SET title = '[SeeAgents handoff to-b-1]'; PRAGMA user_version = 6;",
        )
        .unwrap();
        drop(old);
        assert_eq!(crate::search_index::run_pass(&roots).unwrap().read, 7);
        assert_eq!(crate::search_index::run_pass(&roots).unwrap().read, 0);
        let find = |query: &str| {
            let page = crate::search_index::search(&roots, query, 20, false);
            page.unwrap().hits
        };
        assert!(find("zebra").is_empty() && find("handoff").is_empty());
        check(
            "search",
            find("date:7d")
                .into_iter()
                .map(|h| (h.id, h.title))
                .collect(),
        );
    }

    /// Checkpoints are kept in the repository, not in the folder of the session.
    #[cfg(unix)]
    #[tokio::test]
    async fn checkpoints_of_a_removed_worktree_go_with_their_session() {
        use crate::worktree::own_git;
        if crate::keep_awake::run_in_empty_home() || own_git::ran_apart() {
            return;
        }
        let home = dirs::home_dir().unwrap();
        let (_temp, repo) = own_git::repo(&[("a.txt", "a")]);
        let refs = || {
            let all = [
                "for-each-ref",
                "--format=%(refname:lstrip=4)",
                "refs/seeagents",
            ];
            own_git::sh(&repo, &all)
        };
        let session = |id: &str, cwd: &std::path::Path| {
            let row = json!({"type": "user", "cwd": cwd, "sessionId": id,
                "timestamp": chrono::Utc::now().to_rfc3339(),
                "message": {"role": "user", "content": "hi"}});
            write_log(&home.join(format!(".claude/projects/p/{id}.jsonl")), &[row]);
            for n in ["1", "2"] {
                let name = format!("refs/seeagents/checkpoints/claude/{id}/{n}");
                own_git::sh(&repo, &["update-ref", &name, "HEAD"]);
            }
        };
        let tree = crate::worktree::create(&repo, "fix", None).await.unwrap();
        session("gone-1", &tree);
        session("gone-2", &tree.join("src"));
        session("lost", &home.join("elsewhere/tree"));
        own_git::sh(
            &repo,
            &["worktree", "remove", "--force", tree.to_str().unwrap()],
        );

        let answer = |left: bool| {
            (
                200,
                json!({"ok": true, "moved": 1, "checkpoints_left": left}),
            )
        };
        assert_eq!(trash("claude", "gone-1").await, answer(false));
        assert_eq!(refs(), "gone-2/1\ngone-2/2\nlost/1\nlost/2");
        assert_eq!(trash("claude", "gone-2").await, answer(false));
        assert_eq!(refs(), "lost/1\nlost/2");
        // Nothing the app knows leads to the repository.
        assert_eq!(trash("claude", "lost").await, answer(true));
        assert_eq!(refs(), "lost/1\nlost/2");
        // A folder without a repository never had any.
        let plain = home.join("plain");
        std::fs::create_dir(&plain).unwrap();
        session("plain", &plain);
        assert_eq!(trash("claude", "plain").await, answer(false));
    }

    /// The home folder with a session whose folder is gone, and a board that knows others.
    #[cfg(unix)]
    fn gone_session(id: &str, others: &[PathBuf]) -> PathBuf {
        let home = dirs::home_dir().unwrap();
        let row = json!({"type": "user", "cwd": home.join("gone/tree"), "sessionId": id,
            "timestamp": chrono::Utc::now().to_rfc3339(),
            "message": {"role": "user", "content": "hi"}});
        let log = home.join(format!(".claude/projects/p/{id}.jsonl"));
        write_log(&log, &[row]);
        let mut access = BoardAccess::default();
        let claude = access.sessions.entry("claude".into()).or_default();
        for (i, dir) in others.iter().enumerate() {
            let cwd = dir.to_str().unwrap().to_owned();
            claude.insert(format!("other-{i}"), Some(cwd));
        }
        let board = CachedBoard {
            access: Arc::new(access),
            ..Default::default()
        };
        BOARD_CACHE.lock().unwrap().last[0] = Some((Instant::now(), board));
        log
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_repository_is_searched_once_for_the_checkpoints_of_a_removed_folder() {
        use crate::worktree::own_git;
        if crate::keep_awake::run_in_empty_home() || own_git::ran_apart() {
            return;
        }
        let (_temp, repo) = own_git::repo(&[("a.txt", "a")]);
        std::fs::create_dir(repo.join("a")).unwrap();
        std::fs::create_dir(repo.join("b")).unwrap();
        let tree = crate::worktree::create(&repo, "fix", None).await.unwrap();
        let known = [repo.clone(), repo.join("a"), repo.join("b"), tree];
        let log = gone_session("many", &known);
        let runs = dirs::home_dir().unwrap().join("runs");
        std::fs::create_dir(&runs).unwrap();
        let target = ["config", "--global", "trace2.eventTarget"];
        own_git::sh(&repo, &[&target[..], &[runs.to_str().unwrap()]].concat());
        let (status, body) = trash("claude", "many").await;
        assert_eq!((status, &body["checkpoints_left"]), (200, &json!(true)));
        assert!(!log.exists());
        let listed = std::fs::read_dir(&runs)
            .unwrap()
            .filter(|run| {
                let run = std::fs::read_to_string(run.as_ref().unwrap().path());
                run.unwrap().contains("for-each-ref")
            })
            .count();
        assert_eq!(listed, 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_session_goes_to_the_trash_while_git_hangs_and_only_once() {
        use crate::worktree::own_git;
        if crate::keep_awake::run_in_empty_home() || own_git::ran_apart() {
            return;
        }
        let home = dirs::home_dir().unwrap();
        // Git waits forever for the rest of the configuration of these.
        let stuck = [home.join("stuck-1"), home.join("stuck-2")];
        for dir in &stuck {
            std::fs::create_dir(dir).unwrap();
            own_git::sh(dir, &["init"]);
            own_git::sh(dir, &["config", "include.path", "pipe"]);
            let pipe = std::process::Command::new("mkfifo")
                .arg(dir.join(".git/pipe"))
                .status();
            assert!(pipe.unwrap().success());
        }
        let log = gone_session("slow", &stuck);
        let start = Instant::now();
        let first = tokio::spawn(trash("claude", "slow"));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let second = trash("claude", "slow").await;
        assert!(start.elapsed() < Duration::from_secs(9));
        // It was only looked at once the first was through.
        assert!(first.is_finished() && second.0 == 400, "{second:?}");
        let (status, body) = first.await.unwrap();
        assert_eq!((status, &body["checkpoints_left"]), (200, &json!(true)));
        assert!(!log.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_earlier_part_of_a_conversation_is_free_once_the_later_one_is_gone() {
        use crate::conversations::{check_writer, list, load};
        use crate::models::ProviderKind::{Claude, Codex};
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        let home = dirs::home_dir().unwrap();
        let data = crate::store::default_data_dir();
        std::fs::create_dir_all(&data).unwrap();
        let _ = crate::sessions::owned::registry::init(&data);
        let project = home.join(".claude/projects/p");
        let claude = |id: &str| project.join(format!("{id}.jsonl"));
        let codex = |id: &str| {
            let day = home.join(".codex/sessions/2026/12/25");
            day.join(format!("rollout-2026-12-25T10-00-00-{id}.jsonl"))
        };
        let chain = [("claude", "a-1"), ("codex", "b-1"), ("claude", "c-1")];
        let write_all = || {
            let said = json!({"type": "user", "message": {"role": "user", "content": "hi"}});
            write_log(&claude("a-1"), std::slice::from_ref(&said));
            write_log(&claude("c-1"), std::slice::from_ref(&said));
            write_log(
                &codex("b-1"),
                &[json!({"type": "session_meta", "payload": {"id": "b-1"}})],
            );
            write_log(&claude("other"), &[]);
            write_log(&codex("other"), &[]);
            write_links(&chain, false);
        };
        let kept = || links(load(&data).unwrap());
        let whole = ["a-1>b-1 to-b-1", "b-1>c-1 to-c-1"];

        // A failed move changes nothing.
        write_all();
        std::fs::write(home.join(".Trash"), "").unwrap();
        std::fs::create_dir_all(home.join(".local/share")).unwrap();
        std::fs::write(home.join(".local/share/Trash"), "").unwrap();
        assert_eq!(trash("claude", "c-1").await.0, 400);
        assert_eq!(kept(), whole);
        assert!(check_writer(Codex, "b-1", None).is_err());
        std::fs::remove_file(home.join(".Trash")).unwrap();
        std::fs::remove_file(home.join(".local/share/Trash")).unwrap();

        // The last of three: the one before it is the end again.
        assert_eq!(trash("claude", "c-1").await.0, 200);
        assert_eq!(kept(), ["a-1>b-1 to-b-1"]);
        check_writer(Codex, "b-1", None).unwrap();
        assert!(check_writer(Claude, "a-1", None).is_err());
        assert_eq!(trash("codex", "b-1").await.0, 200);
        assert_eq!(kept(), [""; 0]);
        check_writer(Claude, "a-1", None).unwrap();

        // The one in the middle: the others stay one conversation.
        write_all();
        assert_eq!(trash("codex", "b-1").await.0, 200);
        assert_eq!(kept(), ["a-1>c-1 to-c-1"]);
        assert!(check_writer(Claude, "a-1", None).is_err());
        assert_eq!(links(list(&data).unwrap()), kept());

        // Its log cleaned up by the CLI, but only when it is certainly gone.
        write_all();
        let aside = home.join("aside");
        std::fs::rename(&project, &aside).unwrap();
        assert_eq!(links(list(&data).unwrap()), whole);
        std::fs::rename(&aside, &project).unwrap();
        assert_eq!(links(list(&data).unwrap()), whole);
        std::fs::remove_file(claude("c-1")).unwrap();
        assert_eq!(links(list(&data).unwrap()), ["a-1>b-1 to-b-1"]);
        assert_eq!(kept(), ["a-1>b-1 to-b-1"]);
        // A part just started may not have its log yet.
        let mut fresh = load(&data).unwrap();
        fresh[0].started_at = chrono::Utc::now().timestamp();
        std::fs::remove_file(codex("b-1")).unwrap();
        let file = data.join("conversation-links.json");
        std::fs::write(&file, serde_json::to_vec(&fresh).unwrap()).unwrap();
        assert_eq!(list(&data).unwrap().len(), 1);
    }

    /// Only a session that is certainly gone may be called that: the archive drops it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_log_that_cannot_be_reached_is_not_called_gone() {
        use std::os::unix::fs::PermissionsExt;
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        let home = dirs::home_dir().unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let ask = async |provider: &str| {
            let query = Query(serde_json::from_value(json!({})).unwrap());
            let path = Path((provider.to_owned(), id.clone()));
            let answer = get_session_events(path, query, Default::default()).await;
            let (status, body) = answered(answer.into_response()).await;
            assert_eq!(status, 404);
            body["error"].as_str().unwrap().to_owned()
        };
        let (gone, unreachable) = ("session_not_found", "session_unreachable");
        // No session folder at all.
        assert_eq!(ask("claude").await, unreachable);
        assert_eq!(ask("codex").await, unreachable);

        let project = home.join(".claude/projects/p");
        write_log(&project.join("other.jsonl"), &[]);
        write_log(&home.join(".codex/sessions/2026/12/25/other.jsonl"), &[]);
        assert_eq!(ask("claude").await, gone);
        assert_eq!(ask("codex").await, gone);
        // The log of a conversation there is only an export of it.
        assert_eq!(ask("antigravity").await, unreachable);

        // A profile nothing ran on yet has no session folder. That says nothing.
        let (_, profile) = crate::profiles::start_login().unwrap();
        assert_eq!(ask("claude").await, gone);
        std::fs::remove_dir_all(profile).unwrap();
        assert_eq!(ask("claude").await, unreachable);
        crate::profiles::start_login().unwrap();
        std::fs::remove_dir_all(crate::profiles::homes().remove(0).parent().unwrap()).unwrap();
        assert_eq!(ask("claude").await, gone);

        // A folder that cannot be read.
        let mode = |mode| std::fs::set_permissions(&project, PermissionsExt::from_mode(mode));
        mode(0o000).unwrap();
        assert_eq!(ask("claude").await, unreachable);
        mode(0o700).unwrap();
        assert_eq!(ask("claude").await, gone);

        // Codex moved the log to its own archive.
        let name = format!("rollout-2026-12-25T10-00-00-{id}.jsonl");
        let archived = home.join(".codex/archived_sessions").join(name);
        write_log(&archived, &[]);
        assert_eq!(ask("codex").await, unreachable);
        std::fs::remove_file(&archived).unwrap();
        assert_eq!(ask("codex").await, gone);

        // An extra folder on a drive: not connected, an empty mount point, connected.
        let drive = home.join("drive");
        let mut settings = crate::Settings::default();
        settings.sessions.extra_claude_roots = vec![drive.display().to_string()];
        settings.sessions.extra_codex_roots = settings.sessions.extra_claude_roots.clone();
        settings::set_current(settings);
        for connected in [false, true] {
            if connected {
                std::fs::create_dir(&drive).unwrap();
            }
            assert_eq!(ask("claude").await, unreachable, "{connected}");
            assert_eq!(ask("codex").await, unreachable, "{connected}");
        }
        write_log(&drive.join("p/other.jsonl"), &[]);
        assert_eq!(ask("claude").await, gone);
        assert_eq!(ask("codex").await, gone);

        let mut off = crate::Settings::default();
        off.providers.claude = false;
        settings::set_current(off);
        assert_eq!(ask("claude").await, unreachable);
    }

    #[tokio::test]
    async fn export_unknown_session_is_not_found() {
        let path = Path(("antigravity".to_string(), uuid::Uuid::new_v4().to_string()));
        let response = get_session_export(path).await.into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn new_session_request_keeps_permission_picks() {
        for (provider, picks) in [
            ("claude", json!({"mode":"plan"})),
            (
                "codex",
                json!({"approval":"untrusted","sandbox":"read-only"}),
            ),
            ("antigravity", json!({"mode":"accept-edits"})),
        ] {
            let req: NewSessionRequest = serde_json::from_value(json!({
                "provider": provider, "prompt": "first", "permission": picks,
            }))
            .unwrap();
            let permission = req.session.permission.unwrap();
            assert_eq!(serde_json::to_value(&permission).unwrap(), picks);
            assert!(sessions::perm::clean(req.session.provider, &permission).is_ok());
        }
    }

    #[tokio::test]
    async fn a_repeated_start_waits_for_the_first_and_needs_no_account_again() {
        let (server, dir) = start("start-again").await;
        let url = format!("{}/api/sessions/new", server.url());
        let client = authed(&server);
        let ask = async |receipt: uuid::Uuid| {
            let session = json!({ "provider": "claude", "prompt": "hi", "account": "gone" });
            let mut body = session.clone();
            body["receipt"] = json!(receipt);
            let post = client.post(&url).header("X-SeeAgents", "1").json(&body);
            let answer = post.send().await.unwrap();
            (
                answer.status().as_u16(),
                answer.json::<serde_json::Value>().await.unwrap(),
            )
        };
        let receipt = uuid::Uuid::new_v4();
        // Refused, and not remembered as started.
        assert_eq!(ask(receipt).await.0, 400);
        assert_eq!(ask(receipt).await.0, 400);
        let first = Starting::wait(receipt).await.unwrap();
        let (status, body) = ask(receipt).await;
        assert_eq!((status, &body["error"]), (409, &json!("start_pending")));
        // It went well; the account was removed after that.
        let secret = security::load_or_create_recovery_secret(&dir).unwrap();
        let journal = crate::chat_recovery::Journal::new(&dir, &secret);
        let session: sessions::StartNewSessionReq = serde_json::from_value(
            json!({ "provider": "claude", "prompt": "hi", "account": "gone" }),
        )
        .unwrap();
        journal.claim_start(receipt, &session).unwrap();
        let done = json!({ "ok": true, "session_id": "s" });
        journal
            .finish(receipt, crate::chat_recovery::NEW_SESSION, 200, &done)
            .unwrap();
        drop(first);
        assert_eq!(ask(receipt).await, (200, done));
        // Changed since: the first one may have started, so this one is not just refused.
        let changed = client
            .post(&url)
            .header("X-SeeAgents", "1")
            .json(&json!({ "provider": "claude", "prompt": "changed", "receipt": receipt }));
        let changed = changed.send().await.unwrap();
        assert_eq!(changed.status().as_u16(), 409);
        assert_eq!(json_of(changed).await["error"], "start_unconfirmed");
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_message_is_not_sent_with_an_attachment_that_is_gone() {
        let (server, dir) = start("attachment-gone").await;
        let files = dir.join("attachments");
        let save = |name: &str| crate::attachments::save_document(&files, name, b"x").unwrap();
        let (gone, kept) = (save("report [1].pdf"), save("notes.txt"));
        std::fs::remove_file(&gone).unwrap();
        let prompt = format!(
            "look\n\n[Attached file: {}]\n[Attached file: {}]",
            kept.display(),
            gone.display()
        );
        let name = gone.file_name().unwrap().to_str().unwrap();
        let refused =
            json!({ "error": "attachment_missing", "files": [{ "name": name, "index": 2 }] });
        // Whatever gets past the check must not reach a real CLI: it is refused for its
        // folder and account, and a send for `auto_send` before that.
        let id = uuid::Uuid::new_v4();
        let message = json!({ "provider": "claude", "session_id": id, "account": "gone",
            "prompt": prompt, "cwd": dir.join("missing") });
        for route in ["send", "new"] {
            for receipt in [None, Some(uuid::Uuid::new_v4())] {
                let mut body = message.clone();
                if route == "send" {
                    body["auto_send"] = json!(false);
                }
                if let Some(id) = receipt {
                    body["receipt"] = if route == "send" {
                        json!({ "id": id, "at": 1 })
                    } else {
                        json!(id)
                    };
                }
                let answer = authed(&server)
                    .post(format!("{}/api/sessions/{route}", server.url()))
                    .header("X-SeeAgents", "1")
                    .json(&body)
                    .send();
                let answer = answer.await.unwrap();
                assert_eq!(answer.status(), 400, "{route}");
                assert_eq!(json_of(answer).await, refused, "{route} {receipt:?}");
            }
        }
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_refused_message_says_it_was_not_sent_and_may_be_sent_again() {
        let (server, dir) = start("send-refused").await;
        let secret = security::load_or_create_recovery_secret(&dir).unwrap();
        let journal = crate::chat_recovery::Journal::new(&dir, &secret);
        let session = uuid::Uuid::new_v4().to_string();
        let receipt = uuid::Uuid::new_v4();
        // `auto_send: false` is refused before a CLI is looked for.
        for with_receipt in [false, true, true] {
            let mut body = json!({ "provider": "claude", "session_id": session,
                "prompt": "hi", "auto_send": false });
            if with_receipt {
                body["receipt"] = json!({ "id": receipt, "at": 1 });
            }
            let answer = authed(&server)
                .post(format!("{}/api/sessions/send", server.url()))
                .header("X-SeeAgents", "1")
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status(), 400);
            assert_eq!(
                json_of(answer).await,
                json!({ "error": "Automatic submission is disabled for this request.", "sent": false })
            );
            // Nothing to ask the user about after a restart.
            assert!(
                journal
                    .pending(&format!("claude:{session}"))
                    .unwrap()
                    .is_empty()
            );
        }
        // Not kept as the answer to this id: the message may go out with it now.
        let again: sessions::SendSessionPromptReq = serde_json::from_value(
            json!({ "provider": "claude", "session_id": session, "prompt": "hi", "join": true }),
        )
        .unwrap();
        let receipt = serde_json::from_value(json!({ "id": receipt, "at": 1 })).unwrap();
        assert!(matches!(
            journal.claim(&receipt, &format!("claude:{session}"), &again),
            Ok(crate::chat_recovery::Claim::New)
        ));
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_damaged_recovery_file_blocks_no_start_and_is_reported() {
        let dir = temp_dir("damaged-recovery");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("chat-recovery.sqlite3"), b"damaged beyond repair").unwrap();
        let server = run(quiet(&dir)).await.expect("server starts");
        let http = authed(&server);
        let meta = http.get(format!("{}/api/meta", server.url())).send().await;
        let renewed = json_of(meta.unwrap()).await["recoveryRenewed"].as_u64();
        let ask = async |receipt: uuid::Uuid| {
            let answer = http
                .post(format!("{}/api/sessions/new", server.url()))
                .header("X-SeeAgents", "1")
                .json(&json!({ "provider": "claude", "prompt": "hi", "account": "gone", "receipt": receipt }))
                .send();
            answer.await.unwrap().status().as_u16()
        };
        let made = |at| uuid::Builder::from_unix_timestamp_millis(at, &[7; 10]).into_uuid();
        let renewed = renewed.expect("said when");
        // Refused for its account, as ever; the one from before may have started.
        assert_eq!(ask(made(renewed + 1)).await, 400);
        assert_eq!(ask(made(renewed - 1)).await, 409);
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn phones_stay_limited_when_the_settings_are_lost() {
        let (mut server, dir) = start("lost-scope").await;
        for limited in [true, false] {
            let url = format!("{}/api/settings", server.url());
            let saved = authed(&server)
                .patch(&url)
                .header("X-SeeAgents", "1")
                .json(&json!({ "privacy": { "localSessionsOnly": limited } }))
                .send()
                .await
                .unwrap();
            assert!(saved.status().is_success());
            server.shutdown().await;
            std::fs::remove_file(dir.join("store.json")).unwrap();
            server = run(quiet(&dir)).await.expect("server starts");
            let url = format!("{}/api/settings", server.url());
            let now = json_of(authed(&server).get(&url).send().await.unwrap()).await;
            assert_eq!(now["privacy"]["localSessionsOnly"], limited);
        }
        // Paired with an earlier version, which did not note the limit elsewhere.
        for lost in [true, false] {
            server.shutdown().await;
            let file = dir.join("remote.json");
            let mut saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            saved.as_object_mut().unwrap().remove("limited");
            saved["devices"] = json!([{ "id": "p_0123456789abcdef", "name": "Phone",
                "key": "", "paired_at": "2026-01-01T00:00:00Z", "via": "relay" }]);
            std::fs::write(&file, saved.to_string()).unwrap();
            if lost {
                let _ = std::fs::remove_file(dir.join("store.json"));
            } else {
                std::fs::write(dir.join("store.json"), "{}").unwrap();
            }
            server = run(quiet(&dir)).await.expect("server starts");
            let url = format!("{}/api/settings", server.url());
            let now = json_of(authed(&server).get(&url).send().await.unwrap()).await;
            assert_eq!(now["privacy"]["localSessionsOnly"], lost);
            assert_eq!(
                now["labs"]["phone"], true,
                "paired phones keep their access"
            );
        }
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_start_whose_caller_left_can_be_asked_for_again() {
        let (server, dir) = start("start-left").await;
        let url = format!("{}/api/sessions/new", server.url());
        let client = authed(&server);
        // Refused for its folder, so nothing is launched.
        let ask = |receipt: uuid::Uuid| {
            client
                .post(&url)
                .header("X-SeeAgents", "1")
                .json(&json!({
                    "provider": "claude", "prompt": "hi", "receipt": receipt,
                    "cwd": dir.join("missing"),
                }))
                .send()
        };
        for wait in [1, 2, 4, 8, 16] {
            let receipt = uuid::Uuid::new_v4();
            let _ = tokio::time::timeout(Duration::from_millis(wait), ask(receipt)).await;
            let mut status = 0;
            for _ in 0..100 {
                status = ask(receipt).await.unwrap().status().as_u16();
                if status != 409 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(status, 400, "left after {wait} ms");
        }
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn layout_only_settings_changes_keep_the_board_cache() {
        let old = Settings::default();
        let mut new = old.clone();
        new.layout.sizes = vec![5000, 5000];
        new.layout.focus = 1;
        new.layout.sidebar_open = false;
        new.theme = "dark".into();
        assert!(!board_settings_changed(&old, &new));

        let mut panes = old.clone();
        panes.layout.panes.push(settings::PaneRef {
            provider: "claude".into(),
            id: "a".into(),
            cwd: None,
        });
        assert!(board_settings_changed(&old, &panes));
        let mut stale = old.clone();
        stale.sessions.stale_minutes += 1;
        assert!(board_settings_changed(&old, &stale));
        let mut meta = old.clone();
        meta.extra
            .insert("sessionMeta".into(), json!({"claude:a": {"title": "x"}}));
        assert!(board_settings_changed(&old, &meta));
    }

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("seeagents-server-{tag}-{}", uuid::Uuid::new_v4()))
    }

    fn quiet(data_dir: &std::path::Path) -> ServerOptions {
        ServerOptions {
            port: 0,
            data_dir: Some(data_dir.to_path_buf()),
            background_tasks: false,
            log_to_file: false,
            log_to_stdout: false,
            ..ServerOptions::default()
        }
    }

    /// A server on a free port with its own empty data directory and no background
    /// jobs: nothing here reads real accounts or talks to the network.
    async fn start(tag: &str) -> (ServerHandle, PathBuf) {
        let dir = temp_dir(tag);
        let handle = run(quiet(&dir)).await.expect("server starts");
        (handle, dir)
    }

    fn http() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    /// A client that sends this server's API token, like the UI and the CLI do.
    fn authed(server: &ServerHandle) -> reqwest::Client {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", server.api_token()).parse().unwrap(),
        );
        reqwest::Client::builder()
            .no_proxy()
            .default_headers(headers)
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn partial_notifications_and_reset_only_account_patches() {
        let (server, dir) = start("partial-patches").await;
        let url = server.url();
        let http = authed(&server);
        let resp = http
            .patch(format!("{url}/api/notifications"))
            .header("x-seeagents", "1")
            .json(&json!({"enabled":false,"renewal_d3":false}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let resp = http
            .patch(format!("{url}/api/notifications"))
            .header("x-seeagents", "1")
            .json(&json!({"banked_expiry_24h":false}))
            .send()
            .await
            .unwrap();
        let body = json_of(resp).await;
        for key in ["enabled", "renewal_d3", "banked_expiry_24h"] {
            assert_eq!(body[key], false);
        }
        assert_eq!(body["session_recovery"], true);

        let created = http
            .post(format!("{url}/api/accounts"))
            .header("x-seeagents", "1")
            .json(&json!({"provider":"codex","label":"fixture","session_remaining":75}))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), 201);
        let id = json_of(created).await["id"].as_str().unwrap().to_owned();
        let reset = "2030-01-02T03:04:05Z";
        let resp = http
            .patch(format!("{url}/api/accounts/{id}"))
            .header("x-seeagents", "1")
            .json(&json!({"session_resets_at":reset,"weekly_resets_at":reset}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let saved = Store::load_from(&dir).snapshot().await;
        let account = saved.accounts.iter().find(|a| a.id == id).unwrap();
        let at = DateTime::parse_from_rfc3339(reset)
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(account.windows[0].remaining_percent, Some(75.0));
        assert_eq!(account.windows[0].resets_at, Some(at));
        assert_eq!(account.windows[1].remaining_percent, None);
        assert_eq!(account.windows[1].resets_at, Some(at));
        // No process is looked up or launched when auto_send is disabled.
        let resp = http
            .post(format!("{url}/api/sessions/new"))
            .header("x-seeagents", "1")
            .json(&json!({"provider":"codex","prompt":"fixture","auto_send":false}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 400);
        assert!(
            json_of(resp).await["error"]
                .as_str()
                .unwrap()
                .contains("disabled")
        );
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn api_needs_this_users_token_and_pages_cannot_be_framed() {
        let (server, dir) = start("token").await;
        let url = server.url();
        // The token is in the data directory, owner-only.
        let cli_token = security::read_token(&dir).unwrap();
        assert_ne!(cli_token, server.api_token());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(security::token_path(&dir))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Without it: reads and writes are refused (another OS user on loopback).
        let anon = http();
        for (method, path) in [
            (reqwest::Method::GET, "/api/board"),
            (reqwest::Method::GET, "/api/settings"),
            (reqwest::Method::POST, "/api/sessions/shell"),
            (reqwest::Method::POST, "/api/auth/ticket"),
        ] {
            let resp = anon
                .request(method.clone(), format!("{url}{path}"))
                .header("X-SeeAgents", "1")
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 401, "{method} {path}");
            assert_eq!(resp.headers()["x-frame-options"], "DENY");
            assert_eq!(json_of(resp).await["error"], "unauthorized");
        }
        let wrong = anon
            .get(format!("{url}/api/settings"))
            .bearer_auth("0".repeat(64))
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), 401);
        // Health stays open (is it running?), and carries no secrets.
        let health = anon.get(format!("{url}/api/health")).send().await.unwrap();
        assert_eq!(health.status(), 200);
        let csp: Vec<_> = health
            .headers()
            .get_all("content-security-policy")
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        assert!(csp.iter().any(|v| v == "frame-ancestors 'none'"), "{csp:?}");
        // With it: allowed.
        let authed = authed(&server);
        let ok = authed
            .get(format!("{url}/api/settings"))
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        // `seeagents open`: a single-use ticket is traded for the token.
        let ticket = json_of(
            authed
                .post(format!("{url}/api/auth/ticket"))
                .header("X-SeeAgents", "1")
                .send()
                .await
                .unwrap(),
        )
        .await["ticket"]
            .as_str()
            .unwrap()
            .to_owned();
        let exchange = |ticket: String| {
            anon.post(format!("{url}/api/auth/exchange"))
                .header("X-SeeAgents", "1")
                .json(&json!({ "ticket": ticket }))
                .send()
        };
        let first = exchange(ticket.clone()).await.unwrap();
        assert_eq!(first.status(), 200);
        assert_eq!(json_of(first).await["token"], server.api_token());
        assert_eq!(exchange(ticket).await.unwrap().status(), 401);
        assert_eq!(exchange("nope".into()).await.unwrap().status(), 401);
        // Only the CLI token survives a restart.
        let token = server.api_token().to_owned();
        server.shutdown().await;
        let again = run(quiet(&dir)).await.unwrap();
        for (credential, status) in [(token, 401), (cli_token, 200)] {
            let response = anon
                .get(format!("{}/api/settings", again.url()))
                .bearer_auth(credential)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), status);
        }
        again.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn live_feed_streams_snapshots_with_the_token_only() {
        use crate::sessions::owned::live;
        let (server, dir) = start("live").await;
        let url = server.url();
        let id = "0f0e0d0c-0b0a-4909-8807-060504030201";
        let path = format!("{url}/api/sessions/claude/{id}/live");
        assert_eq!(http().get(&path).send().await.unwrap().status(), 401);
        let mut resp = authed(&server).get(&path).send().await.unwrap();
        assert_eq!(resp.status(), 200);
        assert!(
            resp.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("text/event-stream")
        );
        async fn snapshot(resp: &mut reqwest::Response, read: &mut String) -> (String, Value) {
            loop {
                if let Some(end) = read.find("\n\n") {
                    let frame: String = read.drain(..end + 2).collect();
                    if let Some(data) = frame.lines().find_map(|l| l.strip_prefix("data:")) {
                        let id = frame
                            .lines()
                            .find_map(|l| l.strip_prefix("id:"))
                            .unwrap()
                            .trim();
                        return (id.to_owned(), serde_json::from_str(data.trim()).unwrap());
                    }
                    continue;
                }
                // Generous: a busy test machine can take a while to open the database.
                let chunk = tokio::time::timeout(Duration::from_secs(30), resp.chunk())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                read.push_str(&String::from_utf8_lossy(&chunk));
            }
        }
        let mut read = String::new();
        // The current (empty) snapshot comes at once, then each change.
        let (_, first) = snapshot(&mut resp, &mut read).await;
        assert_eq!(first["text"], "");
        live::sent(ProviderKind::Claude, id, "hi");
        live::apply(
            ProviderKind::Claude,
            id,
            live::Ev::Append {
                seg: None,
                text: "hello\n".into(),
            },
        );
        let (cursor, next) = snapshot(&mut resp, &mut read).await;
        assert_eq!(next["user"]["text"], "hi");
        assert_eq!(next["text"], "hello\n");
        assert_eq!(next["running"], true);
        assert_eq!(
            cursor,
            format!(
                "{}:{}",
                next["generation"].as_str().unwrap(),
                next["version"]
            )
        );
        drop(resp);
        live::apply(
            ProviderKind::Claude,
            id,
            live::Ev::Append {
                seg: None,
                text: "the final sentence".into(),
            },
        );
        live::apply(ProviderKind::Claude, id, live::Ev::End);
        let mut resp = authed(&server)
            .get(&path)
            .header("Last-Event-ID", cursor)
            .send()
            .await
            .unwrap();
        let (cursor, done) = snapshot(&mut resp, &mut String::new()).await;
        assert_eq!(done["text"], "hello\nthe final sentence");
        assert_eq!(done["done"], true);
        assert_eq!(done["end_reason"], "completed");
        assert_eq!(done["generation"], next["generation"]);
        assert_eq!(
            cursor,
            format!(
                "{}:{}",
                done["generation"].as_str().unwrap(),
                done["version"]
            )
        );
        let single = authed(&server)
            .get(format!("{path}?snapshot=true"))
            .send()
            .await
            .unwrap();
        assert_eq!(single.headers()["cache-control"], "no-store");
        assert_eq!(json_of(single).await, done);
        // An open feed does not hold up shutdown.
        let drain_feed = async { while resp.chunk().await.unwrap().is_some() {} };
        // Measure the feed independently of unrelated fake processes in this test binary.
        let (drained, ()) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(2), drain_feed),
            server.shutdown(),
        );
        drained.expect("live feed did not close on shutdown");
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn json_of(resp: reqwest::Response) -> Value {
        resp.json::<Value>().await.unwrap()
    }

    #[tokio::test]
    async fn health_proves_the_token_without_revealing_it() {
        let (server, dir) = start("proof").await;
        let client = http();
        let url = server.url();
        let token = security::read_token(&dir).unwrap();
        assert_eq!(
            verify_server(&client, url.clone(), &token).await.unwrap(),
            url
        );
        // A server that does not know this token (another user's) is not trusted.
        assert!(matches!(
            verify_server(&client, url.clone(), &"0".repeat(64)).await,
            Err(LocalServerError::Unverified(_))
        ));
        let plain: Value = client
            .get(format!("{url}/api/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(plain.get("proof").is_none());
        let port = server.port();
        server.shutdown().await;
        // A new client: a pooled keep-alive connection to the stopped server fails
        // as a broken request, not as a refused connection.
        assert!(matches!(
            verify_server(&http(), format!("http://127.0.0.1:{port}"), &token).await,
            Err(LocalServerError::Unreachable)
        ));
        std::fs::remove_dir_all(dir).ok();
    }

    /// A process on another port that passes the challenge on to the real server
    /// gets a proof for the real server's port, which the client does not accept.
    #[tokio::test]
    async fn a_relayed_health_proof_is_not_trusted() {
        let (server, dir) = start("proof-relay").await;
        let token = security::read_token(&dir).unwrap();
        let real = server.url();
        let relay = Router::new().route(
            "/api/health",
            get(move |Query(q): Query<HealthQuery>| {
                let real = real.clone();
                async move {
                    let body: Value = http()
                        .get(format!("{real}/api/health"))
                        .query(&[("challenge", q.challenge.unwrap_or_default())])
                        .send()
                        .await
                        .unwrap()
                        .json()
                        .await
                        .unwrap();
                    assert!(body.get("proof").is_some());
                    Json(body)
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_url = format!("http://{}", listener.local_addr().unwrap());
        let relay_task = tokio::spawn(async move {
            let _ = axum::serve(listener, relay).await;
        });
        assert!(matches!(
            verify_server(&http(), relay_url, &token).await,
            Err(LocalServerError::Unverified(_))
        ));
        relay_task.abort();
        server.shutdown().await;
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn legacy_session_routes_mask_secrets() {
        let summary = sessions::SessionSummary {
            id: "s".into(),
            resume_id: None,
            provider: ProviderKind::Claude,
            provider_name: "Claude".into(),
            title: "use token=fixture1234".into(),
            project: None,
            cwd: None,
            last_user_message: Some("password: fixture1234".into()),
            last_assistant_message: None,
            updated_at: Utc::now(),
            status: "idle".into(),
            message_count: 1,
            model: None,
            native_app: String::new(),
        };
        let mut detail = sessions::SessionDetail {
            summary,
            messages: vec![sessions::SessionMessage {
                role: "user".into(),
                text: "token=fixture1234".into(),
                timestamp: None,
                model: None,
            }],
            active_run: false,
            last_run_error: None,
        };
        redact_detail(&mut detail);
        let all = serde_json::to_string(&detail).unwrap();
        assert!(!all.contains("fixture1234"), "{all}");
    }

    #[test]
    fn events_etag_names_the_redaction_state() {
        let on = events_etag("\"1f-2a-ff\"", true);
        let off = events_etag("\"1f-2a-ff\"", false);
        assert_eq!(on, "\"1f-2a-ff-r\"");
        assert_ne!(on, off);
    }

    #[test]
    fn live_redaction_waits_for_a_complete_line_and_masks_the_prompt() {
        let mut snap = owned::live::Snapshot::default();
        snap.running = true;
        snap.user = Some(owned::live::UserMsg {
            text: "token=fixture1234".into(),
            at: 1,
        });
        snap.text = "ready\ntoken=fi".into();
        let mut outgoing = snap.clone();
        redact_live_text(&mut outgoing);
        assert_eq!(outgoing.text, "ready\n");
        let mut words = snap.clone();
        words.text = "one two thr".into();
        redact_live_text(&mut words);
        assert_eq!(words.text, "one two ");
        assert_eq!(outgoing.user.unwrap().text, "token=[REDACTED]");

        snap.text.push_str("xture1234");
        snap.done = true;
        redact_live_text(&mut snap);
        assert_eq!(snap.text, "ready\ntoken=[REDACTED]");
    }

    #[tokio::test]
    async fn refresh_does_not_overwrite_edits_or_restore_a_deleted_account() {
        let dir = temp_dir("refresh");
        let store = Store::load_from(&dir);
        let before: AccountRecord = serde_json::from_value(json!({
            "id": "fixture", "provider": "codex", "source": "manual",
            "label": "original", "enabled": true
        }))
        .unwrap();
        store.upsert_account(before.clone()).await.unwrap();
        let mut result = before.clone();
        result.plan = Some("refreshed".into());
        save_account_refresh(&store, &before, result.clone())
            .await
            .unwrap();
        assert_eq!(store.snapshot().await.accounts[0].plan, result.plan);

        store
            .update_account(&before.id, |a| {
                a.enabled = false;
                a.label = "edited".into();
            })
            .await
            .unwrap();
        save_account_refresh(&store, &before, result.clone())
            .await
            .unwrap();
        let current = store.snapshot().await.accounts.remove(0);
        assert!(!current.enabled);
        assert_eq!(current.label, "edited");
        store.delete_account(&before.id, &[]).await.unwrap();
        assert!(!save_account_refresh(&store, &before, result).await.unwrap());
        assert!(store.snapshot().await.accounts.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn skipped_logins_are_counted_by_provider_and_reason() {
        use providers::SkipReason::*;
        let (claude, agy) = (ProviderKind::Claude, ProviderKind::Antigravity);
        assert_eq!(
            json!(skipped_logins(&[
                (agy, Unreachable),
                (claude, Expired),
                (claude, CredentialStore),
                (claude, Expired),
            ])),
            json!([
                { "provider": "antigravity", "reason": "unreachable", "count": 1 },
                { "provider": "claude", "reason": "expired", "count": 2 },
                { "provider": "claude", "reason": "credential_store", "count": 1 },
            ])
        );
    }

    #[test]
    fn a_removed_or_refused_claude_account_is_settled() {
        let account = |provider: &str, email: &str, needs_reconnect: bool| -> AccountRecord {
            serde_json::from_value(json!({
                "id": email, "provider": provider, "source": "local_auto", "label": email,
                "enabled": true, "email": email, "needs_reconnect": needs_reconnect,
            }))
            .unwrap()
        };
        let removed: Vec<crate::models::RemovedLogin> = serde_json::from_value(json!([
            {"id": "1", "provider": "claude", "email": "gone@example.org"},
            {"id": "2", "provider": "claude", "email": "Works@example.org"},
            {"id": "3", "provider": "codex", "email": "codex@example.org"},
            {"id": "4", "provider": "claude"},
        ]))
        .unwrap();
        let accounts = [
            account("claude", "works@example.org", false),
            account("claude", "refused@example.org", true),
            account("codex", "other@example.org", true),
        ];
        assert_eq!(
            settled_claude_logins(&accounts, &removed),
            ["refused@example.org", "gone@example.org"]
        );
    }

    #[tokio::test]
    async fn refreshes_of_one_account_take_turns() {
        let first = account_sync_lock("fixture-sync-lock");
        let _held = first.lock().await;
        assert!(account_sync_lock("fixture-sync-lock").try_lock().is_err());
        assert!(account_sync_lock("fixture-sync-other").try_lock().is_ok());
    }

    #[tokio::test]
    async fn a_label_edit_during_refresh_keeps_the_rotated_token() {
        let dir = temp_dir("refresh-merge");
        let store = Store::load_from(&dir);
        let before: AccountRecord = serde_json::from_value(json!({
            "id": "fixture", "provider": "codex", "source": "manual", "label": "original",
            "enabled": true, "needs_reconnect": true,
            "credentials": {"refresh_token": "old", "access_token": "a1"}
        }))
        .unwrap();
        store.upsert_account(before.clone()).await.unwrap();
        // A session renewed the refused login: no quota was read.
        let mut result = before.clone();
        result.needs_reconnect = false;
        let creds = result.credentials.as_mut().unwrap();
        creds.refresh_token = Some("rotated".into());
        creds.access_token = Some("a2".into());
        result.plan = Some("plus".into());
        store
            .update_account(&before.id, |a| a.label = "edited".into())
            .await
            .unwrap();
        save_account_refresh(&store, &before, result.clone())
            .await
            .unwrap();
        let current = store.snapshot().await.accounts.remove(0);
        assert_eq!(current.label, "edited");
        assert_eq!(current.plan.as_deref(), Some("plus"));
        assert!(!current.needs_reconnect);
        let creds = current.credentials.unwrap();
        assert_eq!(creds.refresh_token.as_deref(), Some("rotated"));

        // Reconnected meanwhile (other credentials): the refresh is dropped.
        let stored = store.snapshot().await.accounts.remove(0);
        store
            .update_account(&before.id, |a| {
                a.credentials.as_mut().unwrap().refresh_token = Some("reconnected".into());
            })
            .await
            .unwrap();
        let mut late = stored.clone();
        late.plan = Some("pro".into());
        save_account_refresh(&store, &stored, late).await.unwrap();
        let current = store.snapshot().await.accounts.remove(0);
        assert_eq!(current.plan.as_deref(), Some("plus"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_rotated_token_outlives_a_full_disk() {
        let dir = temp_dir("refresh-full");
        let store = Store::load_from(&dir);
        let before: AccountRecord = serde_json::from_value(json!({
            "id": "fixture", "provider": "codex", "source": "o_auth", "label": "original",
            "enabled": true, "credentials": {"refresh_token": "old"}
        }))
        .unwrap();
        store.upsert_account(before.clone()).await.unwrap();
        let with_token = |base: &AccountRecord, token: &str| {
            let mut account = base.clone();
            account.credentials.as_mut().unwrap().refresh_token = Some(token.into());
            account
        };
        async fn token(store: &Store) -> String {
            let account = store.snapshot().await.accounts.remove(0);
            account.credentials.unwrap().refresh_token.unwrap()
        }
        // The file cannot be replaced: a folder is in its place.
        let (path, saved) = (dir.join("store.json"), dir.join("saved.json"));
        let fill = || {
            std::fs::rename(&path, &saved).unwrap();
            std::fs::create_dir(&path).unwrap();
        };
        let free = || {
            std::fs::remove_dir(&path).unwrap();
            std::fs::rename(&saved, &path).unwrap();
        };
        fill();
        let mut read = with_token(&before, "rotated");
        read.plan = Some("plus".into());
        assert!(save_account_refresh(&store, &before, read).await.is_err());
        assert_eq!(token(&store).await, "rotated");
        let kept = store.snapshot().await.accounts.remove(0);
        assert_eq!(kept.plan, None, "only the login");
        // The next refresh starts from it.
        let next = with_token(&kept, "rotated again");
        assert!(save_account_refresh(&store, &kept, next).await.is_err());
        free();
        assert_eq!(token(&Store::load_from(&dir)).await, "old");
        store
            .update_notifications(serde_json::from_value(json!({})).unwrap())
            .await
            .unwrap();
        assert_eq!(token(&Store::load_from(&dir)).await, "rotated again");

        // Connected again while the refresh ran: the refresh has the older login.
        let asked = store.snapshot().await.accounts.remove(0);
        store
            .upsert_account(with_token(&asked, "reconnected"))
            .await
            .unwrap();
        fill();
        let late = with_token(&asked, "late");
        assert!(save_account_refresh(&store, &asked, late).await.is_err());
        assert_eq!(token(&store).await, "reconnected");
        // A removal that could not be saved leaves the account, with its newest login.
        assert!(store.delete_account("fixture", &[]).await.is_err());
        let current = store.snapshot().await.accounts.remove(0);
        let last = with_token(&current, "last");
        assert!(save_account_refresh(&store, &current, last).await.is_err());
        assert_eq!(token(&store).await, "last");
        free();
        store.delete_account("fixture", &[]).await.unwrap();
        fill();
        let gone = with_token(&current, "gone");
        assert!(!save_account_refresh(&store, &current, gone).await.unwrap());
        assert!(store.snapshot().await.accounts.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn data_directory_has_one_writer_until_shutdown() {
        async fn assert_contended(dir: &std::path::Path) {
            // Advance the startup retry deadline without spending five real seconds.
            tokio::time::pause();
            let result = run(quiet(dir)).await;
            tokio::time::resume();
            assert!(
                matches!(result, Err(ServerError::DataDir(e)) if e.kind() == std::io::ErrorKind::WouldBlock)
            );
        }

        let (first, dir) = start("single-writer").await;
        assert_contended(&dir).await;
        assert!(lock_data_dir(&dir).is_err());
        let recorded: Value =
            serde_json::from_slice(&std::fs::read(dir.join(PORT_FILE)).unwrap()).unwrap();
        assert_eq!(recorded["port"], first.port());
        // A callback can still own the directory after its listener has closed.
        let callback = Arc::clone(&first.lease);
        let mut stopping = tokio::spawn(first.shutdown());
        assert!(
            tokio::time::timeout(Duration::from_millis(25), &mut stopping)
                .await
                .is_err()
        );
        assert!(lock_data_dir(&dir).is_err());
        drop(callback);
        stopping.await.unwrap();
        let offline_writer = lock_data_dir(&dir).unwrap();
        assert_contended(&dir).await;
        // As a child being started does for a moment.
        let copy = offline_writer.0.try_clone().unwrap();
        drop(offline_writer);
        drop(lock_data_dir(&dir).unwrap());
        drop(copy);
        run(quiet(&dir)).await.unwrap().shutdown().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn installed_ui_is_resolved_only_relative_to_its_binary() {
        let dir = temp_dir("ui");
        let bin = dir.join("install/bin");
        let exe = bin.join("seeagents");
        let unrelated = dir.join("web/dist");
        std::fs::create_dir_all(&unrelated).unwrap();
        std::fs::write(unrelated.join("index.html"), "unrelated").unwrap();
        assert_eq!(resolve_web_dist(&exe), None);
        let bundled = bin.join("web/dist");
        std::fs::create_dir_all(&bundled).unwrap();
        std::fs::write(bundled.join("index.html"), "bundled").unwrap();
        assert_eq!(resolve_web_dist(&exe), Some(bundled));
        // The desktop app's bundle, as each system lays it out.
        for (program, web) in [
            (
                "App.app/Contents/MacOS/seeagents",
                "App.app/Contents/Resources/web",
            ),
            ("win/seeagents.exe", "win/web"),
        ] {
            let web = dir.join(web);
            std::fs::create_dir_all(&web).unwrap();
            std::fs::write(web.join("index.html"), "app").unwrap();
            assert_eq!(resolve_web_dist(&dir.join(program)), Some(web));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn board_access_keeps_private_cwd_out_of_the_response() {
        let dir = temp_dir("board-access");
        let projects = dir.join("projects");
        let file = projects.join("rollout.jsonl");
        std::fs::create_dir_all(&projects).unwrap();
        std::fs::write(
            &file,
            json!({"type":"session_meta","payload":{"id":"fixture","cwd":"/fixture/private","timestamp":"2026-01-01T00:00:00Z"}}).to_string() + "\n",
        ).unwrap();
        let mut snapshot = board::build_board_from(
            &board::Roots {
                codex_sessions: Some(projects),
                ..board::Roots::default()
            },
            std::time::SystemTime::now(),
            &board::process::ProcessSnapshot::unreliable(),
            false,
        );
        let groups = &mut snapshot.groups;
        let session = groups
            .running
            .iter_mut()
            .chain(&mut groups.needs)
            .chain(&mut groups.failed)
            .chain(&mut groups.unknown)
            .chain(&mut groups.stopped)
            .chain(&mut groups.done)
            .find(|s| s.id == "fixture")
            .unwrap();
        assert_eq!(session.actual_cwd.as_deref(), Some("/fixture/private"));
        // Simulate redaction without changing the shared redaction settings.
        session.cwd = Some("/fixture/[REDACTED]".into());
        let access = BoardAccess::from_snapshot(&snapshot);
        assert_eq!(
            access.cwd("codex", "fixture").as_deref(),
            Some("/fixture/private")
        );
        assert!(access.cwd("claude", "fixture").is_none());
        assert!(access.folders.contains("/fixture/[REDACTED]"));
        assert!(!access.folders.contains("/fixture/private"));
        let body = serde_json::to_string(&snapshot).unwrap();
        assert!(!body.contains("/fixture/private"));
        assert!(!body.contains("actual_cwd"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn session_image_hides_unknown_sessions_and_invalid_queries() {
        use tower::ServiceExt;
        let route = Router::new().route("/sessions/{provider}/{id}/image", get(get_session_image));
        for query in ["?path=out%2Fchart.png", "", "?path=chart.png&cwd=/"] {
            let req = axum::http::Request::builder()
                .uri(format!(
                    "/sessions/codex/missing-image-fixture/image{query}"
                ))
                .body(axum::body::Body::empty())
                .unwrap();
            let response = route.clone().oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            assert!(
                axum::body::to_bytes(response.into_body(), 0)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[tokio::test]
    async fn open_session_folder_is_local_only_and_requires_a_recorded_directory() {
        let missing = || Path(("claude".to_owned(), "missing-archive-fixture".to_owned()));
        assert_eq!(
            post_open_session_folder(missing(), Some(Extension(security::InProcess)))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_open_session_folder(missing(), None).await.status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn phone_board_returns_immediately_while_a_build_is_pending() {
        let cache = std::sync::Mutex::new(BoardCache::default());
        for index in 0..2 {
            let first = cached_board_with(&cache, index, || {});
            assert_eq!(
                phone_board_response(first.map(|board| board.body)).status(),
                503
            );
            assert!(cache.lock().unwrap().building[index]);
            let pending = cached_board_with(&cache, index, || panic!("duplicate rebuild"));
            assert_eq!(
                phone_board_response(pending.map(|board| board.body)).status(),
                503
            );

            let stale = Bytes::from_static(b"{}");
            {
                let mut cache = cache.lock().unwrap();
                cache.last[index] = Some((
                    Instant::now() - BOARD_FRESH,
                    CachedBoard {
                        body: stale.clone(),
                        ..CachedBoard::default()
                    },
                ));
                cache.building[index] = false;
            }
            let stale_result = cached_board_with(&cache, index, || {});
            assert_eq!(stale_result.as_ref().map(|board| &board.body), Some(&stale));
            assert_eq!(
                phone_board_response(stale_result.map(|board| board.body)).status(),
                200
            );
            assert!(cache.lock().unwrap().building[index]);
            let pending = cached_board_with(&cache, index, || panic!("duplicate rebuild"));
            assert_eq!(pending.map(|board| board.body), Some(stale));
        }
    }

    #[test]
    fn a_board_nobody_needs_is_rebuilt_every_ten_seconds_and_otherwise_at_once() {
        let cache = std::sync::Mutex::new(BoardCache::default());
        let look = |age: Option<u64>, stale: bool, needed: bool| {
            {
                let mut cache = cache.lock().unwrap();
                *cache = BoardCache::default();
                cache.stale[0] = stale;
                cache.last[0] = age.map(|age| {
                    let board = CachedBoard {
                        body: Bytes::from_static(b"{}"),
                        ..CachedBoard::default()
                    };
                    (Instant::now() - Duration::from_secs(age), board)
                });
            }
            let mut started = 0;
            let body = watched_board_with(&cache, |_| needed, || started += 1);
            assert_eq!(body.is_some(), age.is_some());
            started
        };
        for age in [2, 4, 6] {
            assert_eq!(look(Some(age), false, false), 0, "{age} s old");
        }
        // The next look, two seconds on, would be later than ten.
        assert_eq!(look(Some(9), false, false), 1);
        assert_eq!(look(Some(2), false, true), 1, "needed again");
        assert_eq!(look(Some(2), true, false), 1, "a changed setting");
        assert_eq!(look(None, false, false), 1, "the first board");
    }

    /// Regression (QA H2): an invalidated board is still served while the rebuild
    /// runs, instead of readers getting 503 until a full build finishes.
    #[test]
    fn an_invalidated_board_is_served_while_one_rebuild_runs() {
        let cache = std::sync::Mutex::new(BoardCache::default());
        let old = Bytes::from_static(b"{\"old\":true}");
        {
            let mut cache = cache.lock().unwrap();
            cache.last[0] = Some((
                Instant::now(),
                CachedBoard {
                    body: old.clone(),
                    ..CachedBoard::default()
                },
            ));
            cache.stale[0] = true; // what invalidate_board_cache does
        }
        let mut started = 0;
        let served = cached_board_with(&cache, 0, || started += 1);
        assert_eq!(served.map(|board| board.body), Some(old.clone()));
        assert_eq!(started, 1, "a young but stale board still starts a rebuild");
        let again = cached_board_with(&cache, 0, || panic!("duplicate rebuild"));
        assert_eq!(again.map(|board| board.body), Some(old));
    }

    #[test]
    fn a_trashed_session_leaves_the_serialized_board_with_its_counts() {
        let board = serde_json::json!({
            "counts": { "running": 1, "needs": 0, "failed": 0, "stopped": 0, "done": 2 },
            "total_sessions": 3,
            "total_subagents": 2,
            "groups": {
                "running": [{ "provider": "claude", "id": "keep", "subagents": [] }],
                "needs": [], "failed": [], "stopped": [],
                "done": [
                    { "provider": "claude", "id": "gone", "subagents": [{}, {}] },
                    { "provider": "codex", "id": "gone", "subagents": [] }
                ]
            }
        });
        let body = serde_json::to_vec(&board).unwrap();
        let removed = [("claude".to_owned(), "gone".to_owned())];
        let patched: serde_json::Value =
            serde_json::from_slice(&board_without_sessions(&body, &removed).unwrap()).unwrap();
        assert_eq!(patched["groups"]["done"].as_array().unwrap().len(), 1);
        assert_eq!(patched["groups"]["done"][0]["provider"], "codex");
        assert_eq!(patched["counts"]["done"], 1);
        assert_eq!(patched["total_sessions"], 2);
        assert_eq!(patched["total_subagents"], 0);
        let other = [("claude".to_owned(), "missing".to_owned())];
        assert!(board_without_sessions(&body, &other).is_none());
    }

    /// A build that started before a session was trashed must not bring it back.
    #[tokio::test]
    async fn a_build_older_than_a_trash_publishes_without_that_session() {
        const ID: &str = "trashed-during-build-fixture";
        let body = serde_json::to_vec(&serde_json::json!({
            "counts": { "running": 0, "needs": 0, "failed": 0, "stopped": 0, "done": 1 },
            "total_sessions": 1,
            "total_subagents": 0,
            "groups": { "running": [], "needs": [], "failed": [], "stopped": [],
                "done": [{ "provider": "claude", "id": ID, "subagents": [] }] }
        }))
        .unwrap();
        // Other tests share BOARD_CACHE and may clear it mid-build; only that retries.
        for _ in 0..20 {
            let body = body.clone();
            let result = rebuild_board_with(1, move || {
                forget_board_session("claude", ID);
                Ok(CachedBoard {
                    body: Bytes::from(body),
                    ..CachedBoard::default()
                })
            })
            .await;
            match result {
                Err(e) if e == BOARD_DISCARDED => continue,
                result => {
                    let result = result.expect("a soft invalidation keeps the build");
                    assert!(!String::from_utf8_lossy(&result).contains(ID));
                    return;
                }
            }
        }
        panic!("the build was discarded every time");
    }

    #[tokio::test]
    async fn a_cleared_build_cannot_return_or_publish_its_old_board() {
        let result = rebuild_board_with(0, || {
            clear_board_cache();
            Ok(CachedBoard {
                body: Bytes::from_static(b"before the settings change"),
                ..CachedBoard::default()
            })
        })
        .await;
        assert!(result.is_err());
        assert!(BOARD_CACHE.lock().unwrap().last[0].is_none());
    }

    /// Regression: a client that disconnects while the first board is building must
    /// not leave `building` stuck, or every later request waits until it times out.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_dropped_board_request_still_finishes_the_build() {
        const INDEX: usize = 1;
        {
            let mut cache = BOARD_CACHE.lock().unwrap();
            cache.last[INDEX] = None;
            cache.building[INDEX] = true;
        }
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = Arc::clone(&finished);
        // The handler's shape: a detached build awaited by the request.
        let request = tokio::spawn(async move {
            let _ = tokio::spawn(rebuild_board_with(INDEX, move || {
                let _ = wait.recv_timeout(Duration::from_secs(5));
                done.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(CachedBoard {
                    body: Bytes::from_static(b"{}"),
                    ..CachedBoard::default()
                })
            }))
            .await;
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        request.abort(); // the client went away mid-build
        release.send(()).unwrap();

        // Other tests share BOARD_CACHE and may invalidate the stored result at any time,
        // so only check what this test is about: the build ran and released `building`.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let building = BOARD_CACHE.lock().unwrap().building[INDEX];
            if finished.load(std::sync::atomic::Ordering::SeqCst) && !building {
                break;
            }
            assert!(Instant::now() < deadline, "the build was abandoned");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        invalidate_board_cache();
    }

    #[test]
    fn cache_control_matches_the_kind_of_response() {
        assert_eq!(cache_control_for("/api/board"), "no-store");
        assert_eq!(cache_control_for("/api"), "no-store");
        assert_eq!(
            cache_control_for("/assets/index-abc.js"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(cache_control_for("/"), "no-cache");
        assert_eq!(cache_control_for("/settings"), "no-cache");
    }

    /// Phone access is off until asked for, and turning it on is a guarded write.
    #[tokio::test]
    async fn phone_access_is_off_by_default_and_needs_the_client_header() {
        let (server, dir) = start("remote").await;
        let url = server.url();
        let http = authed(&server);
        let status = json_of(http.get(format!("{url}/api/remote")).send().await.unwrap()).await;
        assert_eq!(status["enabled"], false);
        assert_eq!(status["lan_http"], false, "plain-http LAN access is opt-in");
        assert_eq!(status["devices"].as_array().map(Vec::len), Some(0));
        // An experiment: nothing turns it on before the switch under Labs.
        for (method, path) in [("POST", "pair"), ("PUT", "direct")] {
            let refused = http
                .request(method.parse().unwrap(), format!("{url}/api/remote/{path}"))
                .header("x-seeagents", "1")
                .json(&json!({ "on": true }))
                .send()
                .await
                .unwrap();
            assert_eq!(refused.status(), 409);
            assert_eq!(json_of(refused).await["error"], "phone_lab_off");
        }
        let lab = async |on: bool| {
            let saved = http
                .patch(format!("{url}/api/settings"))
                .header("x-seeagents", "1")
                .json(&json!({ "labs": { "phone": on } }))
                .send()
                .await
                .unwrap();
            assert_eq!(json_of(saved).await["labs"]["phone"], on);
        };
        lab(true).await;
        // Without a relay and without opting in, nothing listens on the network.
        let refused = http
            .post(format!("{url}/api/remote/pair"))
            .header("x-seeagents", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), 409);
        assert_eq!(json_of(refused).await["error"], "lan_http_off");
        let status = json_of(http.get(format!("{url}/api/remote")).send().await.unwrap()).await;
        assert_eq!(status["address"], Value::Null);
        let opted = http
            .put(format!("{url}/api/remote/lan"))
            .header("x-seeagents", "1")
            .json(&json!({ "allow": false }))
            .send()
            .await
            .unwrap();
        assert_eq!(opted.status(), 200);
        assert_eq!(json_of(opted).await["lan_http"], false);
        let _ = http
            .post(format!("{url}/api/remote/disable"))
            .header("x-seeagents", "1")
            .send()
            .await;

        // Switching the experiment off also ends phone access.
        for (path, body) in [
            ("relay", json!({ "url": "https://relay.invalid" })),
            ("pair", Value::Null),
        ] {
            let method = if path == "pair" { "POST" } else { "PUT" };
            let done = http
                .request(method.parse().unwrap(), format!("{url}/api/remote/{path}"))
                .header("x-seeagents", "1")
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(done.status(), 200, "{path}");
        }
        let status = json_of(http.get(format!("{url}/api/remote")).send().await.unwrap()).await;
        assert_eq!(status["enabled"], true);
        lab(false).await;

        let unmarked = http
            .post(format!("{url}/api/remote/pair"))
            .send()
            .await
            .unwrap();
        assert_eq!(unmarked.status(), 403);
        let status = json_of(http.get(format!("{url}/api/remote")).send().await.unwrap()).await;
        assert_eq!(status["enabled"], false);

        let missing = http
            .delete(format!("{url}/api/remote/devices/nope"))
            .header("x-seeagents", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), 404);
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn host_header_must_be_this_servers_loopback_address() {
        let (server, dir) = start("host").await;
        let (port, url) = (server.port(), server.url());
        assert!(server.addr().ip().is_loopback());
        let http = authed(&server);

        let ok = http.get(format!("{url}/api/health")).send().await.unwrap();
        assert_eq!(ok.status(), 200);
        assert_eq!(ok.headers()["x-content-type-options"], "nosniff");
        assert_eq!(ok.headers()["cache-control"], "no-store");
        let body = json_of(ok).await;
        assert_eq!(
            (body["ok"].as_bool(), body["port"].as_u64()),
            (Some(true), Some(port as u64))
        );

        let localhost = http
            .get(format!("{url}/api/health"))
            .header("Host", format!("localhost:{port}"))
            .send()
            .await
            .unwrap();
        assert_eq!(localhost.status(), 200);

        // DNS rebinding: the attacker's name resolves to 127.0.0.1 but the Host header gives it away.
        for host in [
            "evil.example".to_owned(),
            format!("evil.example:{port}"),
            format!("127.0.0.1.evil.example:{port}"),
            format!("127.0.0.1:{}", port.wrapping_add(1).max(1)),
            "localhost".to_owned(),
        ] {
            let resp = http
                .get(format!("{url}/api/health"))
                .header("Host", &host)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 403, "{host}");
            assert_eq!(json_of(resp).await["error"], "forbidden_host");
        }
        // Also for pages and static files, not only the API.
        let page = http
            .get(format!("{url}/"))
            .header("Host", "evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(page.status(), 403);

        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn writes_need_the_client_header_and_there_is_no_cors() {
        let (server, dir) = start("header").await;
        let url = server.url();
        let http = authed(&server);

        // A cross-site form post has no way to add the header.
        let blocked = http
            .patch(format!("{url}/api/settings"))
            .header("Content-Type", "text/plain")
            .body("{\"theme\":\"dark\"}")
            .send()
            .await
            .unwrap();
        assert_eq!(blocked.status(), 403);
        assert_eq!(json_of(blocked).await["error"], "missing_client_header");
        let still_default = json_of(
            http.get(format!("{url}/api/settings"))
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(still_default["theme"], "system");

        for (method, path) in [
            (reqwest::Method::POST, "/api/sessions/focus"),
            (reqwest::Method::POST, "/api/discover"),
            (reqwest::Method::DELETE, "/api/accounts/x"),
            (reqwest::Method::PATCH, "/api/notifications"),
        ] {
            let resp = http
                .request(method.clone(), format!("{url}{path}"))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 403, "{method} {path}");
        }
        let wrong_value = http
            .patch(format!("{url}/api/settings"))
            .header("X-SeeAgents", "true")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong_value.status(), 403);

        // With the header the same request goes through.
        let allowed = http
            .patch(format!("{url}/api/settings"))
            .header("X-SeeAgents", "1")
            .body("{\"theme\":\"dark\"}")
            .send()
            .await
            .unwrap();
        assert_eq!(allowed.status(), 200);

        // No CORS: a preflight is refused and no response ever carries an allow-origin header.
        let preflight = http
            .request(reqwest::Method::OPTIONS, format!("{url}/api/settings"))
            .header("Origin", "https://evil.example")
            .header("Access-Control-Request-Method", "PATCH")
            .header("Access-Control-Request-Headers", "x-seeagents")
            .send()
            .await
            .unwrap();
        assert_eq!(preflight.status(), 403);
        assert!(
            preflight
                .headers()
                .get("access-control-allow-origin")
                .is_none()
        );
        let read = http
            .get(format!("{url}/api/settings"))
            .header("Origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(read.status(), 200);
        assert!(read.headers().get("access-control-allow-origin").is_none());

        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn settings_merge_validate_and_survive_a_restart() {
        let dir = temp_dir("settings");
        let server = run(quiet(&dir)).await.unwrap();
        let url = server.url();
        let http = authed(&server);
        let patch = |body: Value| {
            http.patch(format!("{url}/api/settings"))
                .header("X-SeeAgents", "1")
                .json(&body)
                .send()
        };

        let defaults = json_of(
            http.get(format!("{url}/api/settings"))
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(defaults, Settings::default().to_value());

        let merged = patch(json!({
            "clock": "12h",
            "sessions": { "boardHours": 48 },
            "layout": { "panes": [ { "provider": "claude", "id": "abc" } ], "sidebarOpen": false }
        }))
        .await
        .unwrap();
        assert_eq!(merged.status(), 200);
        let merged = json_of(merged).await;
        assert_eq!(merged["clock"], "12h");
        assert_eq!(merged["sessions"]["boardHours"], 48);
        assert_eq!(merged["sessions"]["staleMinutes"], 30);
        assert_eq!(merged["layout"]["panes"][0]["id"], "abc");
        assert_eq!(merged["layout"]["sidebarOpen"], false);
        assert_eq!(merged["layout"]["view"], "split");

        // Bad values: 400, the field is named, and nothing is saved.
        for (body, field) in [
            (json!({ "clock": "13h" }), "clock"),
            (
                json!({ "sessions": { "boardHours": 0 } }),
                "sessions.boardHours",
            ),
            (
                json!({ "sessions": { "staleMinutes": "soon" } }),
                "sessions.staleMinutes",
            ),
            (
                json!({ "clock": "24h", "privacy": { "telemetry": true } }),
                "privacy.telemetry",
            ),
            (json!({ "refresh": { "quota": 7 } }), "refresh.quota"),
        ] {
            let resp = patch(body.clone()).await.unwrap();
            assert_eq!(resp.status(), 400, "{body}");
            let error = json_of(resp).await;
            assert_eq!(error["error"], "invalid_settings");
            assert_eq!(error["field"], field);
        }
        for raw in ["{ not json", "[1,2]", "\"dark\"", ""] {
            let resp = http
                .patch(format!("{url}/api/settings"))
                .header("X-SeeAgents", "1")
                .body(raw)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 400, "{raw}");
        }
        let after = json_of(
            http.get(format!("{url}/api/settings"))
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(after, merged);

        // Restart on the same data directory: the settings are still there.
        server.shutdown().await;
        let server = run(quiet(&dir)).await.unwrap();
        let reloaded = json_of(
            authed(&server)
                .get(format!("{}/api/settings", server.url()))
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(reloaded, merged);
        // Put the process-wide settings back for other tests.
        settings::set_current(Settings::default());
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn meta_and_focus_follow_the_contract() {
        let (server, dir) = start("meta").await;
        let url = server.url();
        let http = authed(&server);

        let meta = json_of(http.get(format!("{url}/api/meta")).send().await.unwrap()).await;
        assert_eq!(meta["version"], env!("CARGO_PKG_VERSION"));
        assert!(matches!(
            meta["platform"].as_str(),
            Some("windows" | "macos" | "linux")
        ));
        assert_eq!(meta["port"].as_u64(), Some(server.port() as u64));
        assert!(!meta["locale"].as_str().unwrap().is_empty());
        assert_eq!(
            PathBuf::from(meta["dataDir"].as_str().unwrap()),
            server.data_dir().to_path_buf()
        );

        // Input validation happens before any log or process is looked at.
        for (body, code) in [
            (
                json!({ "provider": "gpt", "id": "abc" }),
                "invalid_provider",
            ),
            (
                json!({ "provider": "claude", "id": "../../etc" }),
                "invalid_id",
            ),
            (json!({ "provider": "claude", "id": "" }), "invalid_id"),
            (json!({ "provider": "claude" }), "invalid_request"),
            (json!("claude"), "invalid_request"),
        ] {
            let resp = http
                .post(format!("{url}/api/sessions/focus"))
                .header("X-SeeAgents", "1")
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 400, "{body}");
            assert_eq!(json_of(resp).await["error"], code);
        }

        let missing = http
            .get(format!("{url}/api/no/such/route"))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), 404);
        assert_eq!(json_of(missing).await["error"], "not_found");

        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn falls_back_to_a_free_port_and_reports_it() {
        // Occupy a port, then ask for exactly that one.
        let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let busy_port = taken.local_addr().unwrap().port();
        let dir = temp_dir("port");

        let strict = run(ServerOptions {
            port: busy_port,
            port_fallback: false,
            ..quiet(&dir)
        })
        .await;
        match strict {
            Err(ServerError::Bind { port, .. }) => assert_eq!(port, busy_port),
            other => panic!("expected a bind error, got {other:?}"),
        }

        let server = run(ServerOptions {
            port: busy_port,
            ..quiet(&dir)
        })
        .await
        .unwrap();
        assert_ne!(server.port(), busy_port);
        assert_ne!(server.port(), 0);
        let health = http()
            .get(format!("{}/api/health", server.url()))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), 200);

        // The chosen port is recorded for the CLI, and removed again on shutdown.
        let port_file = dir.join(PORT_FILE);
        let recorded: Value =
            serde_json::from_str(&std::fs::read_to_string(&port_file).unwrap()).unwrap();
        assert_eq!(recorded["port"].as_u64(), Some(server.port() as u64));
        let url = server.url();
        server.shutdown().await;
        assert!(!port_file.exists());
        assert!(
            http()
                .get(format!("{url}/api/health"))
                .send()
                .await
                .is_err()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn only_loopback_can_be_bound() {
        let dir = temp_dir("bind");
        let result = run(ServerOptions {
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            ..quiet(&dir)
        })
        .await;
        assert!(matches!(result, Err(ServerError::NotLoopback(_))));
        assert!(!dir.exists(), "nothing is created before the address check");
    }

    #[tokio::test]
    async fn serves_the_web_ui_from_the_static_dir_with_spa_fallback() {
        let dir = temp_dir("static");
        let dist = dir.join("dist");
        std::fs::create_dir_all(dist.join("assets")).unwrap();
        std::fs::write(
            dist.join("index.html"),
            "<!doctype html><title>SeeAgents</title>",
        )
        .unwrap();
        std::fs::write(dist.join("assets/app.js"), "console.log(1)").unwrap();
        let server = run(ServerOptions {
            static_dir: Some(dist),
            ..quiet(&dir.join("data"))
        })
        .await
        .unwrap();
        let url = server.url();
        let http = authed(&server);
        for path in ["/", "/index.html", "/settings", "/deep/link/route"] {
            let resp = http.get(format!("{url}{path}")).send().await.unwrap();
            assert_eq!(
                resp.headers()["cache-control"],
                "no-cache",
                "{path} must be revalidated so updates show up"
            );
            assert!(
                resp.text()
                    .await
                    .unwrap()
                    .contains("<title>SeeAgents</title>"),
                "{path}"
            );
        }
        let asset = http
            .get(format!("{url}/assets/app.js"))
            .send()
            .await
            .unwrap();
        assert!(
            asset.headers()["cache-control"]
                .to_str()
                .unwrap()
                .contains("immutable")
        );
        assert_eq!(asset.text().await.unwrap(), "console.log(1)");
        // API misses stay JSON 404s instead of falling through to index.html.
        let api = http.get(format!("{url}/api/unknown")).send().await.unwrap();
        assert_eq!(api.status(), 404);
        assert_eq!(api.headers()["cache-control"], "no-store");
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn language_falls_back_to_english() {
        assert_eq!(resolve_lang(Some("ja")), "ja");
        assert_eq!(resolve_lang(Some("  ")), resolve_lang(None));
        assert_eq!(parse_provider("Claude"), Some(ProviderKind::Claude));
        assert_eq!(parse_provider("gpt"), None);
        assert!(matches!(platform_code(), "windows" | "macos" | "linux"));
    }

    /// Read-only smoke test over the REAL local agent logs, so it is opt-in:
    /// `cargo test -- --ignored board_routes`. Asserts shapes only and prints nothing.
    #[tokio::test]
    #[ignore = "reads the real ~/.claude and ~/.codex logs (read-only)"]
    async fn board_routes_respond_over_http() {
        let (server, dir) = start("board").await;
        let addr = server.addr();
        let http = authed(&server);
        let resp = http
            .get(format!("http://{addr}/api/board?all=1"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let board: serde_json::Value = resp.json().await.unwrap();
        for key in [
            "generated_at",
            "counts",
            "groups",
            "writer_detection",
            "tokens_are_estimates",
            "hidden_done",
        ] {
            assert!(board.get(key).is_some(), "missing key {key}");
        }
        for group in ["running", "needs", "failed", "stopped", "unknown", "done"] {
            assert!(board["groups"][group].is_array());
            assert!(board["counts"][group].is_u64());
            for session in board["groups"][group].as_array().unwrap() {
                if group != "needs" {
                    assert!(session["needs"].is_null());
                }
                for line in session["events"].as_array().unwrap() {
                    assert!(matches!(
                        line["kind"].as_str(),
                        Some("message" | "command" | "result" | "file" | "add" | "remove" | "tool")
                    ));
                }
            }
        }

        // First subagent on the board (if any) must be retrievable, bounded to 400 events.
        let first = ["running", "needs", "failed", "stopped", "done"]
            .iter()
            .find_map(|group| {
                board["groups"][*group].as_array()?.iter().find_map(|s| {
                    let agent = s["subagents"].as_array()?.first()?;
                    Some((
                        s["provider"].as_str()?.to_owned(),
                        s["id"].as_str()?.to_owned(),
                        agent["agent_id"].as_str()?.to_owned(),
                    ))
                })
            });
        if let Some((provider, id, agent)) = first {
            let url = format!("http://{addr}/api/sessions/{provider}/{id}/subagents/{agent}");
            let resp = http.get(url).send().await.unwrap();
            assert_eq!(resp.status(), 200);
            let detail: serde_json::Value = resp.json().await.unwrap();
            assert!(detail["events"].as_array().unwrap().len() <= 400);
            assert!(detail["summary"].is_object());
        }
        let missing = http
            .get(format!(
                "http://{addr}/api/sessions/claude/no-such-session/subagents/none"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), 404);
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }
}
