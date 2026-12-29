//! Sessions SeeAgents keeps running itself:
//! a follow-up goes straight to a process SeeAgents holds instead of a new CLI run
//! each time, and no window comes forward.
//!
//! - Claude Code: one long-lived stream-json process per session (`stream`).
//! - Antigravity: one long-lived `agy acp` per conversation, over ACP (`acp`), so its
//!   approvals and questions are answered in SeeAgents. When ACP cannot be used the
//!   stream-json `agy` process (`stream`) is the fallback.
//! - Codex: one shared `codex app-server` speaking JSON-RPC over stdio, holding every
//!   thread SeeAgents drives (`codex`).
//!
//! The conversations stay the providers' own records, so the board shows them like
//! any other session; `owns` tells it which ones are ours.

pub mod acp;
pub mod codex;
pub mod compact;
pub mod live;
pub mod registry;
pub mod stream;

use super::run_tracker;
use crate::models::ProviderKind;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Serialized, bounded stdin writes. Approval replies wait for the pipe write
/// (including flush), not merely admission to the queue.
type WireMessage = (String, Option<tokio::sync::oneshot::Sender<bool>>);

#[derive(Clone)]
struct Wire {
    tx: tokio::sync::mpsc::Sender<WireMessage>,
    task: tokio::task::AbortHandle,
    failed: tokio::sync::watch::Receiver<bool>,
}

impl Wire {
    fn send(&self, line: String) -> Result<(), ()> {
        self.tx.try_send((line, None)).map_err(|_| {
            self.close();
        })
    }

    fn enqueue_confirmed(&self, line: String) -> Option<tokio::sync::oneshot::Receiver<bool>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.tx
            .try_send((line, Some(tx)))
            .map_err(|_| self.close())
            .ok()?;
        Some(rx)
    }

    fn close(&self) {
        self.task.abort();
    }

    async fn failure(&self) {
        let mut failed = self.failed.clone();
        let _ = failed.wait_for(|f| *f).await;
    }
}

fn writer(mut stdin: tokio::process::ChildStdin) -> Wire {
    use tokio::io::AsyncWriteExt;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<WireMessage>(32);
    let (failure, failed) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        while let Some((line, receipt)) = rx.recv().await {
            let ok = tokio::time::timeout(Duration::from_secs(5), async {
                stdin.write_all(line.as_bytes()).await?;
                stdin.flush().await
            })
            .await
            .is_ok_and(|r| r.is_ok());
            if let Some(r) = receipt {
                let _ = r.send(ok);
            }
            if !ok {
                drop(rx);
                failure.send_replace(true);
                break;
            }
        }
    })
    .abort_handle();
    Wire { tx, task, failed }
}

/// Cap each wire frame before parsing. The partially read bytes stay in `buf`
/// if the child-exit select cancels a read, just as with read_until.
pub(super) async fn read_frame(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
    buf: &mut Vec<u8>,
) -> std::io::Result<usize> {
    use tokio::io::AsyncBufReadExt;
    const MAX: usize = 16 * 1024 * 1024;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(buf.len());
        }
        let (n, end) = match available.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (available.len(), false),
        };
        if buf.len() + n > MAX {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "agent frame exceeds 16 MiB",
            ));
        }
        buf.extend_from_slice(&available[..n]);
        reader.consume(n);
        if end {
            return Ok(buf.len());
        }
    }
}

/// Set by `stop_all`, until a server starts in this process again: no owned process
/// is spawned meanwhile.
static CLOSING: AtomicBool = AtomicBool::new(false);

/// A server starts (again) in this process: owned processes may be spawned.
pub fn open() {
    // Tests share the process and undo their own shutdown.
    if cfg!(not(test)) {
        CLOSING.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
pub(crate) mod test_gate;

/// Run-tracker key of a session, the same one `try_send_prompt` uses.
pub(crate) fn key(provider: ProviderKind, id: &str) -> String {
    let prefix = match provider {
        ProviderKind::Claude => "claude",
        ProviderKind::Codex => "codex",
        ProviderKind::Antigravity => "antigravity",
    };
    format!("{prefix}:{id}")
}

/// Whether SeeAgents is running this session itself.
pub fn owns(provider: ProviderKind, id: &str) -> bool {
    registry::owns(&key(provider, id))
}

/// SeeAgents runs this session and no turn of it is running now (the board's own
/// reading of the transcript can lag behind, or never see an interrupted turn end).
pub fn owned_idle(provider: ProviderKind, id: &str) -> bool {
    owns(provider, id) && !is_busy(provider, id)
}

/// Mark a command as an owned child: its own process group (so it and whatever it
/// starts can be ended together, and only them) and a spawn token in its
/// environment that proves it is ours after a restart. Returns the token.
fn own(cmd: &mut tokio::process::Command) -> String {
    let token = registry::new_token();
    cmd.env(registry::TOKEN_ENV, &token)
        .env(registry::OWNED_ENV, "1");
    #[cfg(unix)]
    cmd.process_group(0);
    token
}

/// End an owned process with its process group (Unix) or tree (Windows).
async fn terminate(pid: u32) {
    let _ = tokio::task::spawn_blocking(move || registry::signal(pid, cfg!(unix), "TERM")).await;
}

fn set_busy(provider: ProviderKind, id: &str, busy: bool) {
    if let Ok(mut g) = run_tracker().lock() {
        g.running.insert(key(provider, id), busy);
    }
    registry::set_busy(&key(provider, id), busy);
}

fn is_busy(provider: ProviderKind, id: &str) -> bool {
    run_tracker()
        .lock()
        .map(|g| *g.running.get(&key(provider, id)).unwrap_or(&false))
        .unwrap_or(false)
}

fn set_error(provider: ProviderKind, id: &str, msg: &str) {
    if let Ok(mut g) = run_tracker().lock() {
        g.last_error
            .insert(key(provider, id), msg.chars().take(400).collect());
        g.error_at
            .insert(key(provider, id), std::time::SystemTime::now());
    }
    registry::set_error(&key(provider, id), msg);
}

fn clear_error(provider: ProviderKind, id: &str) {
    if let Ok(mut g) = run_tracker().lock() {
        g.last_error.remove(&key(provider, id));
        g.error_at.remove(&key(provider, id));
        g.cancelled.remove(&key(provider, id));
    }
    registry::clear_error(&key(provider, id));
}

fn max_owned() -> usize {
    crate::settings::current().sessions.owned_max.max(1) as usize
}

/// Make room under `sessions.ownedMax` for one more owned process, letting go of the
/// least recently used idle one when needed. `held`: the stream map when the caller
/// already holds its lock.
async fn make_room(
    held: Option<&mut std::collections::HashMap<String, stream::Owned>>,
) -> Result<registry::Reservation, String> {
    if CLOSING.load(Ordering::SeqCst) {
        return Err("SeeAgents is shutting down".into());
    }
    // Never spawn while the last run's processes are undecided: one of them may
    // still be writing the session about to be resumed.
    if !registry::wait_reconciled(Duration::from_secs(20)).await {
        return Err(
            "SeeAgents is still cleaning up after its last run; try again in a moment".into(),
        );
    }
    if CLOSING.load(Ordering::SeqCst) {
        return Err("SeeAgents is shutting down".into());
    }
    let max = max_owned();
    let mut held = held;
    // One eviction, then a fresh look: a let-go that did not happen (the session
    // became busy meanwhile) must not count as room.
    let mut keep = Vec::new();
    // As many as there can be over a limit that was lowered meanwhile.
    for _ in 0..registry::list().len().max(3) {
        match registry::admit(max, &keep) {
            Ok(reservation) => return Ok(reservation),
            Err(registry::Room::Full) => return Err(registry::full_error(max)),
            Err(registry::Room::Evict(k)) if k == registry::CODEX_SERVER => {
                tracing::info!("owned cap reached; letting go of the idle codex app-server");
                if !codex::close_if_idle().await {
                    // It still waits for an answer, say: another idle session goes instead.
                    keep.push(k);
                }
            }
            Err(registry::Room::Evict(k)) => {
                tracing::info!(key = %k, "owned cap reached; letting go of an idle session");
                let pid = if let Some(id) = k.strip_prefix("antigravity:")
                    && acp::holds(id).await
                {
                    acp::release(&k).await
                } else {
                    match held.as_deref_mut() {
                        Some(map) => stream::release(map, &k, false),
                        None => stream::release(&mut *stream::OWNED.lock().await, &k, false),
                    }
                };
                if let Some(pid) = pid {
                    terminate(pid).await;
                    // The leader must actually stop before its slot is reused.
                    if !wait_gone(vec![pid], Duration::from_secs(1))
                        .await
                        .is_empty()
                    {
                        return Err(registry::full_error(max));
                    }
                    registry::ending(&k, pid);
                } else {
                    // In use after all (a setting is being changed there, say).
                    keep.push(k);
                }
            }
            Err(registry::Room::Free) => unreachable!(),
        }
    }
    match registry::admit(max, &keep) {
        Ok(reservation) => Ok(reservation),
        _ => Err(registry::full_error(max)),
    }
}

/// Distinguish a session we don't own from an owned stop that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopResult {
    NotOwned,
    Stopped,
    Failed,
}

pub async fn stop(provider: ProviderKind, id: &str) -> StopResult {
    match provider {
        ProviderKind::Codex => codex::stop_result(id).await,
        ProviderKind::Antigravity => match acp::stop_result(id).await {
            StopResult::NotOwned if stream::stop(provider, id).await => StopResult::Stopped,
            result => result,
        },
        ProviderKind::Claude => {
            if stream::stop(provider, id).await {
                StopResult::Stopped
            } else {
                StopResult::NotOwned
            }
        }
    }
}

/// Detach under the session-map lock, so a turn or approval that arrived after
/// the account picker checked the board can never be interrupted by a switch.
pub(crate) async fn release_for_switch(provider: ProviderKind, id: &str) -> Result<(), String> {
    let k = key(provider, id);
    let mut pid = None;
    if provider == ProviderKind::Antigravity {
        pid = acp::release(&k).await;
    }
    if pid.is_none() {
        // The user chose another account: its background tasks go too.
        pid = stream::release(&mut *stream::OWNED.lock().await, &k, true);
    }
    if let Some(pid) = pid {
        terminate(pid).await;
        if !wait_gone(vec![pid], Duration::from_secs(3))
            .await
            .is_empty()
        {
            return Err("quota_account_busy".into());
        }
    } else if registry::get(&k).is_some_and(|r| r.state.live()) {
        return Err("quota_account_busy".into());
    }
    Ok(())
}

pub async fn release_for_cli(provider: ProviderKind, id: &str) -> Result<(), String> {
    if provider == ProviderKind::Codex {
        return codex::release_for_cli(id).await;
    }
    if owns(provider, id) {
        if is_busy(provider, id)
            || crate::approvals::waiting(super::cli_name_for_board(provider), id)
        {
            return Err("Finish the current turn before opening the CLI".into());
        }
        if !close(provider, id).await {
            return Err("Could not release the current session".into());
        }
    }
    Ok(())
}

/// End the process SeeAgents runs session `id` in, mid-turn too: the session is
/// going to the trash, so nothing may keep writing (or, on Windows, holding open)
/// its transcript. Stop only ends a turn and keeps the process for the next
/// message; this is what lets it go. Codex threads share one app-server, so the
/// running turn is interrupted and the thread let go of. Waits a moment for the exit; `false` when a
/// process of ours still runs after that.
pub async fn close(provider: ProviderKind, id: &str) -> bool {
    let pid = match provider {
        ProviderKind::Codex => {
            if is_busy(provider, id) && codex::stop_result(id).await == StopResult::Failed {
                return false;
            }
            if !codex::let_go(id, Duration::from_secs(3)).await {
                return false;
            }
            None
        }
        ProviderKind::Antigravity => match acp::close(id).await {
            Some(pid) => Some(pid),
            None => stream::close(provider, id).await,
        },
        ProviderKind::Claude => stream::close(provider, id).await,
    };
    // A process the registry still holds for the session though no reader does.
    let pid = match pid {
        Some(pid) => Some(pid),
        None => {
            let k = key(provider, id);
            let orphan = tokio::task::spawn_blocking({
                let k = k.clone();
                move || registry::get(&k).and_then(|r| orphan_pid(&r))
            })
            .await
            .ok()
            .flatten();
            if let Some(pid) = orphan {
                terminate(pid).await;
                registry::ending(&k, pid);
            }
            orphan
        }
    };
    match pid {
        Some(pid) => wait_gone(vec![pid], Duration::from_secs(3))
            .await
            .is_empty(),
        None => true,
    }
}

/// The pid of a session's own live process per its record, only while that pid
/// still names the process started for it (same OS start time).
fn orphan_pid(rec: &registry::Record) -> Option<u32> {
    let pid = rec.pid?;
    (rec.role == registry::Role::Session
        && rec.state.live()
        && rec.process_started_at.is_some()
        && registry::start_time(pid) == rec.process_started_at)
        .then_some(pid)
}

/// Let go of sessions idle past `sessions.ownedIdleMinutes` (never one in a turn).
/// Runs every minute from the server.
/// Follows Orca (stablyai/orca, MIT): src/main/runtime/agent-session/termination/structured-agent-session-idle-sweep.ts
pub async fn sweep() {
    let minutes = crate::settings::current()
        .sessions
        .owned_idle_minutes
        .max(1);
    let limit = Duration::from_secs(u64::from(minutes) * 60);
    // Summarise big idle conversations before any is let go.
    compact::sweep().await;
    stream::sweep(limit).await;
    acp::sweep(limit).await;
    codex::sweep(limit).await;
    let _ = tokio::task::spawn_blocking(|| registry::forget_ended(10 * 60 * 1000)).await;
}

/// Ends every owned process (app shutdown), gracefully and within about 3 seconds:
/// Claude turns are interrupted and every stream-json stdin closed, Antigravity turns
/// cancelled and the `agy acp` processes and the Codex server get SIGTERM; whatever still
/// runs after a grace period is signalled, then killed. No owned process is spawned
/// once this has begun, and only the records of processes seen to end are forgotten:
/// one still running (or not reached before the caller gave up) is left in the
/// journal for the next run to end.
pub async fn stop_all() {
    // Server tests shut down in the same binary as the fake-process tests: this
    // waits until none of those holds a process, and keeps them out meanwhile.
    #[cfg(test)]
    let _gate = test_gate::closing().await;
    // The app quits after this: requests still finishing (the server drains them
    // after this returns) must not start another process. Tests open again once
    // this is done (or given up on): a server started later in the same process
    // may spawn.
    #[cfg(test)]
    struct Closing;
    #[cfg(test)]
    impl Drop for Closing {
        fn drop(&mut self) {
            CLOSING.store(false, Ordering::SeqCst);
        }
    }
    CLOSING.store(true, Ordering::SeqCst);
    #[cfg(test)]
    let _closing = Closing;
    let before = registry::list();
    // At once: a Codex handshake in progress must not hold up the others.
    // One that is held up is not waited for: its processes are in the registry and are
    // ended with the late ones below.
    let (streams, acps, server) = tokio::join!(
        close_within("stream", stream::close_all()),
        close_within("acp", acp::close_all()),
        close_within("codex", codex::close()),
    );
    let server = server.flatten();
    let (streams, acps) = (streams.unwrap_or_default(), acps.unwrap_or_default());
    let mut pids = streams;
    pids.extend(acps);
    pids.extend(server);
    // A spawn admitted just before the shutdown began that registered after its
    // provider was closed: no provider let go of it, so it is signalled here.
    let late: Vec<u32> = registry::list()
        .iter()
        .filter(|r| r.role != registry::Role::Thread)
        .filter_map(|r| r.pid)
        .filter(|p| !pids.contains(p))
        .collect();
    for &pid in &late {
        terminate(pid).await;
    }
    pids.extend(late);
    let left = wait_gone(pids.clone(), Duration::from_millis(1500)).await;
    for &pid in &left {
        terminate(pid).await;
    }
    let left = wait_gone(left, Duration::from_millis(800)).await;
    for pid in left {
        let _ =
            tokio::task::spawn_blocking(move || registry::signal(pid, cfg!(unix), "KILL")).await;
    }
    // What the agents started and left behind in their groups (dev servers,
    // MCP servers) once the agents themselves are gone.
    let mut groups = before;
    groups.extend(registry::list());
    let groups_ended = tokio::time::timeout(
        Duration::from_millis(1500),
        tokio::task::spawn_blocking(move || registry::end_leftover_groups(&groups)),
    )
    .await
    .is_ok();
    // Also a process that registered after the pids were gathered (a spawn already
    // past `make_room`): still running, it stays in the journal for the next run.
    pids.extend(
        registry::list()
            .iter()
            .filter(|r| r.role != registry::Role::Thread)
            .filter_map(|r| r.pid)
            .filter(|p| !pids.contains(p))
            .collect::<Vec<_>>(),
    );
    let running = wait_gone(pids, Duration::ZERO).await;
    registry::clear_except(&running, !groups_ended);
}

/// The longest one kind of session may take to let go of its processes when the app ends.
const CLOSE_WITHIN: Duration = Duration::from_secs(2);

async fn close_within<T>(what: &str, closing: impl Future<Output = T>) -> Option<T> {
    let closed = tokio::time::timeout(CLOSE_WITHIN, closing).await.ok();
    if closed.is_none() {
        tracing::warn!(
            what,
            "sessions were not let go of in time; ending their processes"
        );
    }
    closed
}

/// The pids still running after `grace`.
async fn wait_gone(pids: Vec<u32>, grace: Duration) -> Vec<u32> {
    let deadline = Instant::now() + grace;
    loop {
        let left = tokio::task::spawn_blocking({
            let pids = pids.clone();
            move || pids.into_iter().filter(|p| registry::alive(*p)).collect()
        })
        .await
        .unwrap_or_else(|_| pids.clone());
        let left: Vec<u32> = left;
        if left.is_empty() || Instant::now() >= deadline {
            return left;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// One owned session or process, for `GET /api/owned`.
#[derive(Debug, Serialize)]
pub struct OwnedView {
    pub provider: ProviderKind,
    pub session_id: String,
    pub role: registry::Role,
    pub state: registry::State,
    pub pid: Option<u32>,
    pub cwd: Option<String>,
    /// Unix seconds, from the OS.
    pub started_at: Option<u64>,
    /// Unix milliseconds.
    pub last_used: i64,
    pub last_error: Option<String>,
}

/// Sessions with a turn or background tasks running, a question open or a goal to go on with.
pub fn working() -> usize {
    registry::list()
        .iter()
        .filter(|r| {
            r.role != registry::Role::Server
                && (r.at_work()
                    || crate::approvals::waiting(
                        super::cli_name_for_board(r.provider),
                        &r.session_id,
                    )
                    || r.provider == ProviderKind::Codex && codex::has_goal(&r.session_id))
        })
        .count()
}

/// Sessions on their way that are not listed yet: a server whose handshake is not done,
/// or one asked to open a thread.
pub fn starting() -> usize {
    codex::OPENING
        .load(Ordering::Relaxed)
        .max(servers_starting())
}

fn servers_starting() -> usize {
    registry::list()
        .iter()
        .filter(|r| r.role == registry::Role::Server && r.state == registry::State::Starting)
        .count()
}

pub fn list() -> Vec<OwnedView> {
    registry::list()
        .into_iter()
        .map(|r| OwnedView {
            provider: r.provider,
            session_id: r.session_id,
            role: r.role,
            state: r.state,
            pid: r.pid,
            cwd: r.cwd,
            started_at: r.process_started_at,
            last_used: r.last_used,
            last_error: r.last_error,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_are_bounded_and_partial_final_frames_survive() {
        use tokio::io::BufReader;
        let mut reader = BufReader::new(&b"one\ntwo"[..]);
        let mut buf = Vec::new();
        assert_eq!(read_frame(&mut reader, &mut buf).await.unwrap(), 4);
        assert_eq!(buf, b"one\n");
        buf.clear();
        assert_eq!(read_frame(&mut reader, &mut buf).await.unwrap(), 3);
        assert_eq!(buf, b"two");
        buf.clear();
        let mut huge = BufReader::new(tokio::io::repeat(b'x'));
        assert!(read_frame(&mut huge, &mut buf).await.is_err());
        assert!(buf.len() <= 16 * 1024 * 1024);
    }

    #[tokio::test]
    async fn clearing_a_session_error_updates_both_views() {
        let _slot = test_gate::slot().await;
        let provider = ProviderKind::Claude;
        let id = "clear-error-regression";
        let k = key(provider, id);
        registry::put(registry::Record::new(provider, id, registry::Role::Session));
        set_error(provider, id, "failed");
        assert!(registry::get(&k).unwrap().last_error.is_some());
        clear_error(provider, id);
        assert!(registry::get(&k).unwrap().last_error.is_none());
        assert!(!run_tracker().lock().unwrap().last_error.contains_key(&k));
        registry::remove(&k);
    }

    #[tokio::test]
    async fn closing_a_trashed_session_ends_its_process() {
        let _slot = test_gate::slot().await;
        let provider = ProviderKind::Claude;
        let id = "close-on-trash-regression";
        let k = key(provider, id);
        let mut cmd = if cfg!(windows) {
            let mut c = tokio::process::Command::new("ping");
            c.args(["-n", "60", "127.0.0.1"]);
            c
        } else {
            let mut c = tokio::process::Command::new("sleep");
            c.arg("60");
            c
        };
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let token = own(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id().unwrap();
        let mut rec =
            registry::Record::new(provider, id, registry::Role::Session).with_process(pid, &token);
        rec.state = registry::State::Idle;
        assert_eq!(orphan_pid(&rec), Some(pid));
        registry::put(rec);

        close(provider, id).await;
        let exited = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
        let _ = child.start_kill();
        registry::remove(&k);
        assert!(exited.is_ok(), "the session's process outlived the trash");
        assert!(!owns(provider, id));
    }

    #[test]
    fn only_a_live_session_process_of_ours_is_an_orphan() {
        let pid = std::process::id();
        let mut rec = registry::Record::new(ProviderKind::Claude, "x", registry::Role::Session)
            .with_process(pid, "t");
        rec.state = registry::State::Idle;
        assert_eq!(orphan_pid(&rec), Some(pid));
        let mut thread = rec.clone();
        thread.role = registry::Role::Thread;
        assert_eq!(orphan_pid(&thread), None);
        let mut ended = rec.clone();
        ended.state = registry::State::Exited;
        assert_eq!(orphan_pid(&ended), None);
        let mut reused = rec;
        reused.process_started_at = reused.process_started_at.map(|t| t + 1000);
        assert_eq!(orphan_pid(&reused), None);
    }

    #[test]
    fn keys_match_the_run_tracker() {
        assert_eq!(key(ProviderKind::Claude, "a"), "claude:a");
        assert_eq!(key(ProviderKind::Codex, "a"), "codex:a");
        assert_eq!(key(ProviderKind::Antigravity, "a"), "antigravity:a");
    }

    #[test]
    fn nothing_is_owned_until_started() {
        let id = "00000000-0000-0000-0000-000000000000";
        assert!(!owns(ProviderKind::Claude, id));
        assert!(!owns(ProviderKind::Codex, id));
        assert!(!owns(ProviderKind::Antigravity, id));
    }
}
