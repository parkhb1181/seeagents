//! One registry of the agent processes SeeAgents runs itself, kept on disk
//! (`<data dir>/owned.json`) so a restart after a crash can find and end the ones
//! left behind, and nothing else.
//!
//! Each process is recorded with what identifies it beyond its pid: the start time
//! the OS reports and a random spawn token passed in its environment
//! (`SEEAGENTS_SPAWN_TOKEN`). A pid alone can be reused by an unrelated program.
//!
//! Follows Orca (stablyai/orca, MIT): src/shared/agent-session/lifecycle/agent-session-record.ts,
//! src/main/provider-process/provider-ownership-journal.ts.

use super::key;
use crate::models::ProviderKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, OnceLock};

pub const FILE: &str = "owned.json";
pub const TOKEN_ENV: &str = "SEEAGENTS_SPAWN_TOKEN";
pub const OWNED_ENV: &str = "SEEAGENTS_OWNED";
/// Registry key of the shared Codex app-server process (its threads point at it).
pub const CODEX_SERVER: &str = "codex:app-server";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Starting,
    Running,
    Idle,
    Exited,
    Failed,
}

impl State {
    pub fn live(self) -> bool {
        matches!(self, State::Starting | State::Running | State::Idle)
    }
}

/// What a record stands for: a session with its own process (Claude, agy), the
/// shared Codex server, or a Codex thread held by that server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Session,
    Server,
    Thread,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub key: String,
    pub provider: ProviderKind,
    pub session_id: String,
    pub role: Role,
    /// Threads: the record of the process holding them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
    /// Process group (the child leads its own, so it equals `pid` on Unix).
    #[serde(default)]
    pub pgid: Option<u32>,
    /// Seconds since the epoch, as the OS reports it.
    #[serde(default)]
    pub process_started_at: Option<u64>,
    #[serde(default)]
    pub spawn_token: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    pub state: State,
    #[serde(default)]
    evicting: bool,
    /// Background tasks run in the process, which would end with it.
    #[serde(skip)]
    held: bool,
    /// Unix milliseconds.
    pub last_used: i64,
    #[serde(default)]
    pub last_error: Option<String>,
}

impl Record {
    pub fn new(provider: ProviderKind, session_id: &str, role: Role) -> Record {
        Record {
            key: match role {
                Role::Server => CODEX_SERVER.to_owned(),
                _ => key(provider, session_id),
            },
            provider,
            session_id: session_id.to_owned(),
            role,
            host: None,
            pid: None,
            pgid: None,
            process_started_at: None,
            spawn_token: None,
            cwd: None,
            state: State::Starting,
            evicting: false,
            held: false,
            last_used: now_ms(),
            last_error: None,
        }
    }

    /// A turn or background tasks run in it, or its first turn is about to.
    pub(super) fn at_work(&self) -> bool {
        self.held || matches!(self.state, State::Running | State::Starting)
    }

    /// A process SeeAgents started: fills in the identity read back from the OS.
    pub fn with_process(mut self, pid: u32, token: &str) -> Record {
        self.pid = Some(pid);
        self.pgid = cfg!(unix).then_some(pid);
        self.process_started_at = start_time(pid);
        self.spawn_token = Some(token.to_owned());
        self
    }

    pub fn with_cwd(mut self, cwd: Option<&Path>) -> Record {
        self.cwd = cwd.map(|p| p.display().to_string());
        self
    }

    /// Holds a process of its own (counts against the cap).
    fn is_process(&self) -> bool {
        self.role != Role::Thread && self.pid.is_some() && (self.state.live() || self.evicting)
    }
}

/// What is on disk: the records, and the app that wrote them.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Journal {
    pub version: u32,
    #[serde(default)]
    pub owner_pid: Option<u32>,
    #[serde(default)]
    pub owner_started_at: Option<u64>,
    #[serde(default)]
    pub records: Vec<Record>,
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// A fresh spawn token (128 random bits, hex).
pub fn new_token() -> String {
    let mut bytes = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Start time of a process in seconds since the epoch, from the OS.
pub fn start_time(pid: u32) -> Option<u64> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut sys = System::new();
    let target = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[target]),
        true,
        ProcessRefreshKind::nothing(),
    );
    sys.process(target).map(|p| p.start_time())
}

// ---- the registry ----

static RECORDS: LazyLock<Mutex<BTreeMap<String, Record>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static PATH: OnceLock<PathBuf> = OnceLock::new();
// Serialize durable ownership mutations, independent of the read/state lock.
static SAVE: Mutex<()> = Mutex::new(());
static OWNER_STARTED: OnceLock<Option<u64>> = OnceLock::new();

fn records() -> std::sync::MutexGuard<'static, BTreeMap<String, Record>> {
    RECORDS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the registry is kept, and what the previous run left there. Called once at
/// server start, before any owned process is spawned.
pub fn init(data_dir: &Path) -> Option<Journal> {
    let main = data_dir.join(FILE);
    let read = |p: &Path| {
        std::fs::read_to_string(p)
            .ok()
            .and_then(|raw| serde_json::from_str::<Journal>(&raw).ok())
    };
    // Another SeeAgents (a CLI server next to the app) that still runs keeps its
    // journal: this one writes its own, so neither overwrites the other's records.
    let previous = read(&main);
    let path = if previous.as_ref().is_some_and(owner_alive) {
        data_dir.join(format!("owned-{}.json", std::process::id()))
    } else {
        main.clone()
    };
    // Journals of other instances that are gone now: theirs to reconcile too.
    let mut all = previous.filter(|j| !owner_alive(j)).unwrap_or_default();
    let mut imported = Vec::new();
    if let Ok(dir) = std::fs::read_dir(data_dir) {
        for e in dir.flatten() {
            let p = e.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with("owned-")
                && name.ends_with(".json")
                && let Some(j) = read(&p)
                && !owner_alive(&j)
            {
                all.records.extend(j.records);
                if p != path {
                    imported.push(p);
                }
            }
        }
    }
    let _save = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = PATH.set(path.clone());
    // Kept in the journal until reconciliation decides them, so a crash before
    // then does not lose them.
    if let Ok(mut prev) = PREVIOUS.lock() {
        *prev = all.records.clone();
    }
    if !all.records.is_empty() {
        RECONCILED.send_replace(false);
    }
    let snapshot = records().clone();
    if !imported.is_empty() && PATH.get() == Some(&path) && persist(&snapshot) {
        for source in imported {
            let _ = std::fs::remove_file(source);
        }
    }
    (!all.records.is_empty()).then_some(all)
}

/// Records the last run left, until `reconcile` has decided them.
static PREVIOUS: LazyLock<Mutex<Vec<Record>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// Set once the last run's processes are decided; spawning waits for it, so a
/// session is never resumed while its old process may still write it.
/// Follows Orca (stablyai/orca, MIT): src/main/runtime/agent-session/ownership/agent-session-lease-adjudication.ts
static RECONCILED: LazyLock<tokio::sync::watch::Sender<bool>> =
    LazyLock::new(|| tokio::sync::watch::channel(false).0);

/// The last run's processes are decided (or there were none).
pub fn mark_reconciled() {
    if !PREVIOUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
    {
        return;
    }
    RECONCILED.send_replace(true);
    let _save = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    let snapshot = records().clone();
    persist(&snapshot);
}

/// Wait (at most `limit`) until `mark_reconciled`.
pub async fn wait_reconciled(limit: std::time::Duration) -> bool {
    let mut rx = RECONCILED.subscribe();
    tokio::time::timeout(limit, rx.wait_for(|done| *done))
        .await
        .is_ok_and(|r| r.is_ok())
}

/// SeeAgents' data folder, once the server has set the registry up.
pub fn data_dir() -> Option<PathBuf> {
    PATH.get().and_then(|p| p.parent()).map(Path::to_path_buf)
}

fn persist(map: &BTreeMap<String, Record>) -> bool {
    let Some(path) = PATH.get() else { return false };
    let me = std::process::id();
    let journal = Journal {
        version: 1,
        owner_pid: Some(me),
        owner_started_at: *OWNER_STARTED.get_or_init(|| start_time(me)),
        records: {
            let mut all: Vec<Record> = map.values().cloned().collect();
            if let Ok(prev) = PREVIOUS.lock() {
                all.extend(prev.iter().cloned());
            }
            all
        },
    };
    let Ok(text) = serde_json::to_string_pretty(&journal) else {
        return false;
    };
    // Owner-only and atomic, like store.json.
    if let Err(error) = crate::store::write_private(path, text.as_bytes()) {
        tracing::warn!(kind = ?error.kind(), "could not save owned.json");
        return false;
    }
    true
}

fn change<T>(f: impl FnOnce(&mut BTreeMap<String, Record>) -> T) -> T {
    // Retain synchronous durability for process identity (crash recovery), but
    // never keep the registry's read/memory lock over fsync or OS queries.
    let _save = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    let (out, snapshot) = {
        let mut map = records();
        let before = map.clone();
        let out = f(&mut map);
        (out, (*map != before).then(|| map.clone()))
    };
    if let Some(snapshot) = snapshot {
        persist(&snapshot);
    }
    out
}

/// Add or replace a record. The caller's admission guard covers its spawn
/// until the record is registered; renaming a pending record consumes no guard.
pub fn put(rec: Record) {
    change(|m| {
        m.insert(rec.key.clone(), rec);
    });
}

/// Replace a temporary spawn entry in one mutation, never exposing a free
/// slot between the provisional and named records of the same process.
pub(super) fn register_pending(pending: &str, rec: Record) {
    change(|m| {
        m.remove(pending);
        m.insert(rec.key.clone(), rec);
    });
}

static RESERVED: Mutex<usize> = Mutex::new(0);

pub(super) struct Reservation;

impl Drop for Reservation {
    fn drop(&mut self) {
        *RESERVED.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
    }
}

/// Atomically decide whether a new spawn fits. Reservations belong to the
/// actual caller and are returned even on errors or cancelled futures.
/// `keep`: a process that turned out to be in use after all; it is not to be let go.
pub(super) fn admit(max: usize, keep: Option<&str>) -> Result<Reservation, Room> {
    let mut reserved = RESERVED.lock().unwrap_or_else(|e| e.into_inner());
    let mut records = list();
    for r in records.iter_mut().filter(|r| Some(r.key.as_str()) == keep) {
        r.evicting = true;
    }
    match room_with(&records, max, *reserved) {
        Room::Free => {
            *reserved += 1;
            Ok(Reservation)
        }
        other => Err(other),
    }
}

pub fn remove(key: &str) {
    change(|m| {
        m.remove(key);
    });
}

/// The process `pid` behind `key` ended. A newer process under the same key is kept.
/// Its group is kept: only the leader is known to be gone, and what it started may
/// still run there (`end_leftover_groups` checks before ending any of it).
pub fn exited(key: &str, pid: u32, error: Option<String>) {
    change(|m| {
        if let Some(rec) = m.get_mut(key).filter(|r| r.pid == Some(pid)) {
            rec.state = if error.is_some() {
                State::Failed
            } else {
                State::Exited
            };
            rec.last_error = error;
            rec.evicting = false;
            rec.pid = None;
            // `forget_ended` counts from the exit, not from the last turn: what the
            // process left in its group is still known for a while.
            rec.last_used = now_ms();
        }
    });
}

/// A released process still occupies its slot until it actually exits.
pub(super) fn evicting(key: &str, pid: u32) {
    change(|m| {
        if let Some(rec) = m.get_mut(key).filter(|r| r.pid == Some(pid)) {
            rec.evicting = true;
            rec.state = State::Exited;
        }
    });
}

/// Do not resume the same transcript until an evicted writer has actually gone.
pub(super) fn eviction_pending(key: &str) -> bool {
    records().get(key).is_some_and(|r| r.evicting)
}

/// The process `pid` behind `key` was told to end but may still run: it no longer
/// counts as held (nor against the cap), and its identity stays in the journal until
/// `exited`, so a crash meanwhile still leaves it to the next run to end.
pub fn ending(key: &str, pid: u32) {
    change(|m| {
        if let Some(rec) = m.get_mut(key).filter(|r| r.pid == Some(pid)) {
            rec.evicting = false;
            rec.state = State::Exited;
        }
    });
}

/// A turn started or ended in the session.
pub fn set_busy(key: &str, busy: bool) {
    if let Some(rec) = records().get_mut(key).filter(|r| r.state.live()) {
        rec.state = if busy { State::Running } else { State::Idle };
        rec.last_used = now_ms();
    }
}

/// Whether background tasks run in the session's process (the cap then keeps it).
pub(super) fn set_held(key: &str, held: bool) {
    if let Some(rec) = records().get_mut(key) {
        rec.held = held;
    }
}

pub fn set_error(key: &str, msg: &str) {
    if let Some(rec) = records().get_mut(key) {
        rec.last_error = Some(msg.chars().take(400).collect());
    }
}

pub fn clear_error(key: &str) {
    if let Some(rec) = records().get_mut(key) {
        rec.last_error = None;
    }
}

/// Threads of a host, removed with it.
pub fn remove_threads_of(host: &str) {
    change(|m| m.retain(|_, r| r.host.as_deref() != Some(host)));
}

/// Note use of a record (keeps the least-recently-used order right).
pub fn touch(key: &str) {
    if let Some(rec) = records().get_mut(key) {
        rec.last_used = now_ms();
    }
}

/// Forget every record but those of processes in `running` (app shutdown): what
/// could not be seen to end stays in the journal for the next run to end.
/// `keep_groups`: the groups left behind were not all ended, so the records of
/// ended processes whose group is known stay too.
pub fn clear_except(running: &[u32], keep_groups: bool) {
    change(|m| {
        m.retain(|_, r| {
            r.pid.is_some_and(|p| running.contains(&p))
                || (keep_groups && r.pid.is_none() && r.pgid.is_some())
        })
    });
}

pub fn get(key: &str) -> Option<Record> {
    records().get(key).cloned()
}

pub fn list() -> Vec<Record> {
    records().values().cloned().collect()
}

/// Whether SeeAgents holds this session now.
pub fn owns(key: &str) -> bool {
    records()
        .get(key)
        .is_some_and(|r| r.role != Role::Server && r.state.live())
}

/// Ended records older than this leave the registry (the sweep).
/// A process told to end and not seen to end yet (`ending`) still has its pid and
/// stays, so a crash meanwhile leaves it to the next run.
pub fn forget_ended(older_than_ms: i64) {
    let cutoff = now_ms() - older_than_ms;
    let expired = list()
        .into_iter()
        .filter(|r| {
            !r.state.live() && (r.pid.is_none() || r.role == Role::Thread) && r.last_used < cutoff
        })
        .filter(|r| !owned_group_alive(r))
        .collect::<Vec<_>>();
    change(|m| {
        for r in expired {
            if m.get(&r.key) == Some(&r) {
                m.remove(&r.key);
            }
        }
    });
}

// ---- cap: what to let go of first ----

#[derive(Debug, PartialEq)]
pub enum Room {
    /// There is room for one more process.
    Free,
    /// Let go of this record's process first.
    Evict(String),
    /// Every process is busy, or has background tasks running.
    Full,
}

/// Whether one more owned process fits under `max`; if not, the least recently used
/// process with no turn or background task running (a server counts as busy while any of
/// its threads is).
/// Follows Orca (stablyai/orca, MIT): src/main/daemon/admission/terminal-spawn-gate.ts
#[cfg(test)]
pub fn room(records: &[Record], max: usize) -> Room {
    room_with(records, max, 0)
}

/// `room` with `pending` spawns already promised room.
pub fn room_with(records: &[Record], max: usize, pending: usize) -> Room {
    let procs: Vec<&Record> = records.iter().filter(|r| r.is_process()).collect();
    if procs.len() + pending < max {
        return Room::Free;
    }
    let busy = |r: &Record| {
        r.evicting
            || match r.role {
                // A server still starting (its handshake) is never evicted from under the
                // send that started it.
                Role::Server => {
                    r.state == State::Starting
                        || records.iter().any(|t| {
                            t.host.as_deref() == Some(r.key.as_str()) && t.state == State::Running
                        })
                }
                _ => r.held || r.state == State::Running || r.state == State::Starting,
            }
    };
    procs
        .into_iter()
        .filter(|r| !busy(r))
        .min_by_key(|r| r.last_used)
        .map_or(Room::Full, |r| Room::Evict(r.key.clone()))
}

/// The error a caller gets when every owned process is busy.
pub fn full_error(max: usize) -> String {
    format!(
        "SeeAgents is already running {max} agent sessions (sessions.ownedMax) and all are busy or have background tasks running; stop one or wait for it to finish"
    )
}

// ---- restart reconciliation ----

/// What the OS says about a pid now.
#[derive(Debug, Clone, PartialEq)]
pub struct Observed {
    pub start_time: u64,
    /// The process environment carries the record's spawn token.
    pub has_token: bool,
    /// Unix: its process group now.
    pub pgid: Option<u32>,
}

#[derive(Debug, PartialEq)]
pub enum Decision {
    /// Verified ours: end it (its whole process group when `group`).
    Kill { pid: u32, group: bool },
    /// Gone, reused or unverifiable: forget the record, touch nothing.
    Drop(&'static str),
}

/// Decide what to do with a record left by the previous run. Only a process whose
/// start time matches and whose environment carries the spawn token is ended.
/// Follows Orca (stablyai/orca, MIT): src/main/provider-process/provider-group-orphan-guard.ts
pub fn decide(rec: &Record, seen: Option<&Observed>) -> Decision {
    let (Some(pid), Some(token), Some(started)) =
        (rec.pid, rec.spawn_token.as_ref(), rec.process_started_at)
    else {
        return Decision::Drop("no process recorded");
    };
    if token.is_empty() || pid <= 1 {
        return Decision::Drop("no process recorded");
    }
    let Some(seen) = seen else {
        return Decision::Drop("gone");
    };
    // Same clock source both times; one second of slack for rounding.
    if seen.start_time.abs_diff(started) > 1 {
        return Decision::Drop("pid reused");
    }
    if !seen.has_token {
        return Decision::Drop("spawn token missing");
    }
    // The group is ours only when it is still the one the child leads.
    let group = rec.pgid.is_some_and(|g| g == pid && seen.pgid == Some(g));
    Decision::Kill { pid, group }
}

/// Whether the app that wrote `journal` is still running (then its processes are not
/// orphans).
fn owner_alive(journal: &Journal) -> bool {
    let (Some(pid), Some(started)) = (journal.owner_pid, journal.owner_started_at) else {
        return false;
    };
    pid != std::process::id() && start_time(pid).is_some_and(|s| s.abs_diff(started) <= 1)
}

/// Look at `pid` with its environment (to find `token`) and process group.
fn observe(pid: u32, token: &str) -> Option<Observed> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new();
    let target = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[target]),
        true,
        ProcessRefreshKind::nothing().with_environ(UpdateKind::Always),
    );
    let p = sys.process(target)?;
    if p.status() == ProcessStatus::Zombie {
        return None;
    }
    let want = format!("{TOKEN_ENV}={token}");
    let has_token = p
        .environ()
        .iter()
        .any(|e| e.to_str() == Some(want.as_str()));
    Some(Observed {
        start_time: p.start_time(),
        has_token,
        pgid: pgid_of(pid),
    })
}

#[cfg(unix)]
fn pgid_of(pid: u32) -> Option<u32> {
    let out = std::process::Command::new("ps")
        .args(["-o", "pgid=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

#[cfg(not(unix))]
fn pgid_of(_pid: u32) -> Option<u32> {
    None
}

/// Whether `pid` still runs (a zombie does not count).
pub fn alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
    let mut sys = System::new();
    let target = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[target]),
        true,
        ProcessRefreshKind::nothing(),
    );
    sys.process(target)
        .is_some_and(|p| p.status() != ProcessStatus::Zombie)
}

/// Send `sig` (`TERM` / `KILL`, `0` only asks) to `pid`, or to its whole group with
/// `group`. No command is run for it on Unix: that fails when the app is out of file
/// descriptors, and the process would then pass for gone.
pub fn signal(pid: u32, group: bool, sig: &str) -> bool {
    #[cfg(unix)]
    {
        let sig = match sig {
            "0" => 0,
            "TERM" => libc::SIGTERM,
            "KILL" => libc::SIGKILL,
            _ => return false,
        };
        // 0 is our own group and -1 every process there is.
        let Some(pid) = i32::try_from(pid).ok().filter(|pid| *pid > 1) else {
            return false;
        };
        // SAFETY: kill takes two integers and touches no memory of ours.
        unsafe { libc::kill(if group { -pid } else { pid }, sig) == 0 }
    }
    #[cfg(windows)]
    {
        // No process groups to speak of: the tree, forcefully (there is no TERM).
        let _ = (group, sig);
        use crate::platform::Hidden;
        std::process::Command::new("taskkill")
            .hidden()
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

/// Processes still in process group `pgid` after its leader is gone (a background
/// dev server, an MCP server, a wrapper's native child). The group counts as ours
/// only when one member started no earlier than our process and carries our spawn
/// token (system binaries such as /bin/sh do not show their environment on macOS,
/// the agents' own binaries do).
/// Follows Orca (stablyai/orca, MIT): src/main/provider-process/provider-group-orphan-guard.ts
#[cfg(unix)]
pub fn group_is_ours(pgid: u32, token: &str, started: u64) -> bool {
    let Ok(out) = std::process::Command::new("pgrep")
        .args(["-g", &pgid.to_string()])
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().parse::<u32>().ok())
        .filter_map(|pid| observe(pid, token))
        .any(|o| o.pgid == Some(pgid) && o.has_token && o.start_time.saturating_add(1) >= started)
}

#[cfg(not(unix))]
pub fn group_is_ours(_pgid: u32, _token: &str, _started: u64) -> bool {
    false
}

fn owned_group_alive(r: &Record) -> bool {
    matches!((r.pgid, r.spawn_token.as_deref(), r.process_started_at),
        (Some(g), Some(token), Some(start)) if g > 1 && !token.is_empty() && group_is_ours(g, token, start))
}

/// Groups of `records` whose members outlived their leader, verified ours: all are
/// sent TERM together, then after one grace period KILL goes to those still verified
/// ours (a group emptied meanwhile is not signalled again).
pub fn end_leftover_groups(records: &[Record]) {
    let mut groups: Vec<(u32, &str, u64)> = Vec::new();
    for r in records {
        if let (Some(pgid), Some(token), Some(started)) =
            (r.pgid, r.spawn_token.as_deref(), r.process_started_at)
            && pgid > 1
            && !token.is_empty()
            && !groups.iter().any(|g| g.0 == pgid)
            && group_is_ours(pgid, token, started)
        {
            tracing::info!(key = %r.key, pgid, "ending what was left of an owned process group");
            signal(pgid, true, "TERM");
            groups.push((pgid, token, started));
        }
    }
    if groups.is_empty() {
        return;
    }
    std::thread::sleep(std::time::Duration::from_millis(800));
    for (pgid, token, started) in groups {
        if group_is_ours(pgid, token, started) {
            signal(pgid, true, "KILL");
        }
    }
}

fn current_decision(rec: &Record) -> Decision {
    let seen = match (rec.pid, rec.spawn_token.as_deref()) {
        (Some(pid), Some(token)) if rec.role != Role::Thread => observe(pid, token),
        _ => None,
    };
    decide(rec, seen.as_ref())
}

/// End the processes the previous run left behind, verified one by one; everything
/// else is only forgotten. Blocking (up to a few seconds per survivor of SIGTERM).
/// Follows Orca (stablyai/orca, MIT): src/main/runtime/agent-session/ownership/agent-session-restart-reconciliation.ts
pub fn reconcile(previous: Journal) -> Vec<(Record, Decision)> {
    if owner_alive(&previous) {
        tracing::warn!("owned.json belongs to a SeeAgents that still runs; left alone");
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut pending = previous.records;
    loop {
        let mut retry = Vec::new();
        for rec in pending {
            let decision = current_decision(&rec);
            if let Decision::Kill { pid, group } = decision {
                signal(pid, group, "TERM");
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                while alive(pid) && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                if let Decision::Kill { pid, group } = current_decision(&rec) {
                    signal(pid, group, "KILL");
                }
            }
            // A verified leader may have gone while members of its group still run.
            let check_group = rec.pid.is_none()
                || matches!(
                    decision,
                    Decision::Kill { group: true, .. } | Decision::Drop("gone")
                );
            if check_group {
                end_leftover_groups(std::slice::from_ref(&rec));
            }
            if matches!(current_decision(&rec), Decision::Kill { .. })
                || (check_group && owned_group_alive(&rec))
            {
                retry.push(rec);
            } else {
                out.push((rec, decision));
            }
        }
        *PREVIOUS.lock().unwrap_or_else(|e| e.into_inner()) = retry.clone();
        if retry.is_empty() || super::CLOSING.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        tracing::warn!(
            remaining = retry.len(),
            "owned processes still alive; retrying recovery"
        );
        std::thread::sleep(std::time::Duration::from_secs(1));
        pending = retry;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(key: &str, state: State, last_used: i64) -> Record {
        let mut r = Record::new(ProviderKind::Claude, key, Role::Session);
        r.pid = Some(100 + last_used as u32);
        r.state = state;
        r.last_used = last_used;
        r
    }

    #[test]
    fn journal_round_trips() {
        let dir = std::env::temp_dir().join(format!("seeagents-owned-{}", new_token()));
        let mut r = Record::new(ProviderKind::Codex, "t-1", Role::Thread);
        r.host = Some(CODEX_SERVER.into());
        let mut s = Record::new(ProviderKind::Codex, "app-server", Role::Server);
        s.pid = Some(42);
        s.pgid = Some(42);
        s.process_started_at = Some(1_700_000_000);
        s.spawn_token = Some("ab".into());
        s.cwd = Some("/w".into());
        let journal = Journal {
            version: 1,
            owner_pid: Some(7),
            owner_started_at: Some(1),
            records: vec![s.clone(), r.clone()],
        };
        let path = dir.join(FILE);
        crate::store::write_private(&path, serde_json::to_string(&journal).unwrap().as_bytes())
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        let back: Journal = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, journal);
        assert_eq!(back.records[0].key, CODEX_SERVER);
        assert_eq!(back.records[1].key, "codex:t-1");
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["records"][0]["state"], "starting");
        assert_eq!(v["records"][0]["role"], "server");
        assert_eq!(v["records"][0]["provider"], "codex");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reconciliation_kills_only_verified_processes() {
        let mut r = Record::new(ProviderKind::Claude, "s", Role::Session);
        r.pid = Some(500);
        r.pgid = Some(500);
        r.process_started_at = Some(1000);
        r.spawn_token = Some("tok".into());
        let seen = |start, has_token, pgid| Observed {
            start_time: start,
            has_token,
            pgid,
        };
        assert_eq!(
            decide(&r, Some(&seen(1000, true, Some(500)))),
            Decision::Kill {
                pid: 500,
                group: true
            }
        );
        // Moved to another group: only the process itself.
        assert_eq!(
            decide(&r, Some(&seen(1001, true, Some(1)))),
            Decision::Kill {
                pid: 500,
                group: false
            }
        );
        assert_eq!(decide(&r, None), Decision::Drop("gone"));
        assert_eq!(
            decide(&r, Some(&seen(2000, true, Some(500)))),
            Decision::Drop("pid reused")
        );
        assert_eq!(
            decide(&r, Some(&seen(1000, false, Some(500)))),
            Decision::Drop("spawn token missing")
        );
        let mut no_token = r.clone();
        no_token.spawn_token = None;
        assert_eq!(
            decide(&no_token, Some(&seen(1000, true, Some(500)))),
            Decision::Drop("no process recorded")
        );
        let mut thread = Record::new(ProviderKind::Codex, "t", Role::Thread);
        thread.host = Some(CODEX_SERVER.into());
        assert_eq!(decide(&thread, None), Decision::Drop("no process recorded"));
    }

    #[test]
    fn the_cap_lets_go_of_the_least_recently_used_idle_process() {
        let list = vec![
            rec("a", State::Idle, 30),
            rec("b", State::Running, 10),
            rec("c", State::Idle, 20),
        ];
        assert_eq!(room(&list, 4), Room::Free);
        assert_eq!(room(&list, 3), Room::Evict("claude:c".into()));
        let mut ending = rec("ending", State::Exited, 0);
        ending.evicting = true;
        assert_eq!(
            room(&[ending, rec("other", State::Idle, 1)], 2),
            Room::Evict("claude:other".into())
        );
        let busy = vec![rec("a", State::Running, 1), rec("b", State::Starting, 2)];
        assert_eq!(room(&busy, 2), Room::Full);
        // Background tasks go on in an idle process.
        let mut held = rec("held", State::Idle, 0);
        held.held = true;
        let both = [held.clone(), rec("other", State::Idle, 1)];
        assert_eq!(room(&both, 2), Room::Evict("claude:other".into()));
        assert_eq!(room(&[held], 1), Room::Full);
        // Ended records and threads do not count.
        let mut gone = rec("d", State::Exited, 1);
        gone.pid = None;
        assert_eq!(room(&[gone], 1), Room::Free);
        // A server is busy while one of its threads runs a turn.
        let mut server = Record::new(ProviderKind::Codex, "app-server", Role::Server);
        server.pid = Some(9);
        server.state = State::Idle;
        server.last_used = 0;
        let mut thread = Record::new(ProviderKind::Codex, "t", Role::Thread);
        thread.host = Some(CODEX_SERVER.into());
        thread.state = State::Running;
        let list = vec![server.clone(), thread.clone(), rec("a", State::Idle, 50)];
        assert_eq!(room(&list, 2), Room::Evict("claude:a".into()));
        thread.state = State::Idle;
        let list = vec![server, thread, rec("a", State::Idle, 50)];
        assert_eq!(room(&list, 2), Room::Evict(CODEX_SERVER.into()));
    }

    #[tokio::test]
    async fn records_of_processes_still_ending_are_not_forgotten() {
        // Out of a server test's shutdown, which clears the registry.
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let mut ending = rec("ending-old", State::Exited, 0);
        ending.key = "claude:ending-old".into();
        let mut gone = rec("gone-old", State::Exited, 0);
        gone.key = "claude:gone-old".into();
        gone.pid = None;
        gone.pgid = Some(4242);
        change(|m| {
            m.insert(ending.key.clone(), ending.clone());
            m.insert(gone.key.clone(), gone.clone());
        });
        forget_ended(10 * 60 * 1000);
        assert!(
            get(&ending.key).is_some(),
            "a process told to end was forgotten"
        );
        assert!(get(&gone.key).is_none());
        // Its exit restarts the clock: the group it left is known for a while.
        exited(&ending.key, ending.pid.unwrap(), None);
        forget_ended(10 * 60 * 1000);
        assert!(get(&ending.key).is_some());
        remove(&ending.key);
    }

    #[test]
    fn an_ending_process_keeps_its_identity_and_an_exited_one_its_group() {
        let key = format!("claude:ending-{}", new_token());
        let mut r = Record::new(ProviderKind::Claude, &key[7..], Role::Session);
        r.pid = Some(4242);
        r.pgid = Some(4242);
        r.state = State::Idle;
        put(r);
        ending(&key, 4242);
        let r = get(&key).unwrap();
        // No longer held nor counted, but still in the journal for the next run.
        assert!(!r.state.live() && !r.is_process());
        assert_eq!((r.pid, r.pgid), (Some(4242), Some(4242)));
        exited(&key, 4242, None);
        let r = get(&key).unwrap();
        assert_eq!((r.pid, r.pgid), (None, Some(4242)));
        remove(&key);
    }
}
