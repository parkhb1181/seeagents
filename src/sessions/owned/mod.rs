//! Sessions SeeAgents keeps running itself, like Orca does with its own agents:
//! a follow-up goes straight to a process SeeAgents holds instead of a new CLI run
//! each time, and no window comes forward.
//!
//! - Claude Code and Antigravity (`agy`): one long-lived stream-json process per
//!   session (`stream`).
//! - Codex: one shared `codex app-server` speaking JSON-RPC over stdio, holding every
//!   thread SeeAgents drives (`codex`).
//!
//! The conversations stay the providers' own records, so the board shows them like
//! any other session; `owns` tells it which ones are ours.

pub mod codex;
pub mod live;
pub mod stream;

use super::run_tracker;
use crate::models::ProviderKind;
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

/// Run-tracker key of a session, the same one `send_prompt_to_session` uses.
fn key(provider: ProviderKind, id: &str) -> String {
    let prefix = match provider {
        ProviderKind::Claude => "claude",
        ProviderKind::Codex => "codex",
        ProviderKind::Antigravity => "antigravity",
    };
    format!("{prefix}:{id}")
}

/// Keys of the sessions held now, readable without awaiting (the board asks while
/// it is built).
static KEYS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn mark(provider: ProviderKind, id: &str) {
    if let Ok(mut k) = KEYS.lock() {
        k.insert(key(provider, id));
    }
}

fn unmark(provider: ProviderKind, id: &str) {
    if let Ok(mut k) = KEYS.lock() {
        k.remove(&key(provider, id));
    }
}

/// Whether SeeAgents is running this session itself.
pub fn owns(provider: ProviderKind, id: &str) -> bool {
    KEYS.lock()
        .map(|k| k.contains(&key(provider, id)))
        .unwrap_or(false)
}

fn set_busy(provider: ProviderKind, id: &str, busy: bool) {
    if let Ok(mut g) = run_tracker().lock() {
        g.running.insert(key(provider, id), busy);
    }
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
}

fn clear_error(provider: ProviderKind, id: &str) {
    if let Ok(mut g) = run_tracker().lock() {
        g.last_error.remove(&key(provider, id));
        g.cancelled.remove(&key(provider, id));
    }
}

/// Stop the current turn of an owned session. `false` when it is not ours (or, for
/// Codex, nothing is running), so the caller tries its other ways.
pub async fn stop(provider: ProviderKind, id: &str) -> bool {
    match provider {
        ProviderKind::Codex => codex::stop(id).await,
        _ => stream::stop(provider, id).await,
    }
}

/// Ends every owned process (app shutdown).
#[allow(dead_code)]
pub async fn stop_all() {
    stream::stop_all().await;
    codex::shutdown().await;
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
