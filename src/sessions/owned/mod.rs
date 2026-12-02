//! Sessions SeeAgents keeps running itself, like Orca does with its own agents:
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

/// Set while `stop_all` runs: no owned process is spawned meanwhile.
static CLOSING: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
pub(crate) mod test_gate;

/// Run-tracker key of a session, the same one `send_prompt_to_session` uses.
fn key(provider: ProviderKind, id: &str) -> String {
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
    }
    registry::set_error(&key(provider, id), msg);
}

fn clear_error(provider: ProviderKind, id: &str) {
    if let Ok(mut g) = run_tracker().lock() {
        g.last_error.remove(&key(provider, id));
        g.cancelled.remove(&key(provider, id));
    }
}

fn max_owned() -> usize {
    crate::settings::current().sessions.owned_max.max(1) as usize
}

/// Make room under `sessions.ownedMax` for one more owned process, letting go of the
/// least recently used idle one when needed. `held`: the stream map when the caller
/// already holds its lock.
async fn make_room(
    held: Option<&mut std::collections::HashMap<String, stream::Owned>>,
) -> Result<(), String> {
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
    let max = max_owned();
    let mut held = held;
    // One eviction, then a fresh look: a let-go that did not happen (the session
    // became busy meanwhile) must not count as room.
    for _ in 0..2 {
        match registry::room_with(&registry::list(), max, registry::reserved()) {
            registry::Room::Free => {
                registry::reserve();
                return Ok(());
            }
            registry::Room::Full => return Err(registry::full_error(max)),
            registry::Room::Evict(k) if k == registry::CODEX_SERVER => {
                tracing::info!("owned cap reached; letting go of the idle codex app-server");
                if !codex::close_if_idle().await {
                    return Err(registry::full_error(max));
                }
            }
            registry::Room::Evict(k) => {
                tracing::info!(key = %k, "owned cap reached; letting go of an idle session");
                if let Some(id) = k.strip_prefix("antigravity:")
                    && acp::holds(id).await
                {
                    acp::release(&k).await;
                } else {
                    match held.as_deref_mut() {
                        Some(map) => stream::release(map, &k),
                        None => stream::release(&mut *stream::OWNED.lock().await, &k),
                    }
                }
            }
        }
    }
    match registry::room_with(&registry::list(), max, registry::reserved()) {
        registry::Room::Free => {
            registry::reserve();
            Ok(())
        }
        _ => Err(registry::full_error(max)),
    }
}

/// Stop the current turn of an owned session. `false` when it is not ours (or, for
/// Codex, nothing is running), so the caller tries its other ways.
pub async fn stop(provider: ProviderKind, id: &str) -> bool {
    match provider {
        ProviderKind::Codex => codex::stop(id).await,
        ProviderKind::Antigravity => acp::stop(id).await || stream::stop(provider, id).await,
        ProviderKind::Claude => stream::stop(provider, id).await,
    }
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
    registry::forget_ended(10 * 60 * 1000);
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
    let (streams, acps, server) =
        tokio::join!(stream::close_all(), acp::close_all(), codex::close());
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

/// The pids still running after `grace`.
async fn wait_gone(pids: Vec<u32>, grace: Duration) -> Vec<u32> {
    let deadline = Instant::now() + grace;
    loop {
        let left = tokio::task::spawn_blocking({
            let pids = pids.clone();
            move || pids.into_iter().filter(|p| registry::alive(*p)).collect()
        })
        .await
        .unwrap_or_default();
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
