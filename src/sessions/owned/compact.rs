//! Summarising (compacting) big conversations SeeAgents runs, so a long session
//! does not carry its whole history into the next message.
//!
//! Like Claude Code's idle compaction: a conversation idle for
//! `sessions.compactIdleMinutes` with at least `sessions.compactMinTokens` of context
//! in use (never under 100k) is summarised once; the next message resets that.
//! Claude gets `/compact` on its stdin, Codex `thread/compact/start`. Antigravity has
//! no way to ask for it, so it is left alone. The size is read from the transcript
//! (the input of the latest model request).

use super::{codex, key, stream};
use crate::board::tokens::{ContextUse, LogKind, scan_file_cached};
use crate::models::ProviderKind;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// Never summarise a conversation smaller than this.
const FLOOR: u64 = 100_000;

/// Sessions already summarised since their last message (`provider:id`).
static DONE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// A message went to the session: it may be summarised again later.
pub(super) fn forget(k: &str) {
    if let Ok(mut d) = DONE.lock() {
        d.remove(k);
    }
}

pub(super) fn mark(k: &str) {
    if let Ok(mut d) = DONE.lock() {
        d.insert(k.to_owned());
    }
}

fn done(k: &str) -> bool {
    DONE.lock().map(|d| d.contains(k)).unwrap_or(false)
}

/// Summarise an owned session now (the pane's "summarise now").
pub async fn now(provider: ProviderKind, id: &str) -> Result<(), String> {
    match provider {
        ProviderKind::Claude => stream::compact(id, false, None).await?,
        ProviderKind::Codex => codex::compact(id, false, None).await?,
        ProviderKind::Antigravity => {
            return Err("Antigravity cannot summarise a conversation on request".into());
        }
    }
    Ok(())
}

/// The idle check, run every minute from the owned sweep.
pub(super) async fn sweep() {
    let (enabled, minutes, tokens) = {
        let s = &crate::settings::current().sessions;
        (s.auto_compact, s.compact_idle_minutes, s.compact_min_tokens)
    };
    // A completed summary need only be remembered while its conversation is held.
    let live: HashSet<_> = super::registry::list()
        .into_iter()
        .filter(|r| r.state.live())
        .map(|r| r.key)
        .collect();
    if let Ok(mut done) = DONE.lock() {
        done.retain(|k| live.contains(k));
    }
    if !enabled {
        return;
    }
    let after = Duration::from_secs(u64::from(minutes.max(1)) * 60);
    let min = u64::from(tokens).max(FLOOR);

    for (k, idle) in stream::idle_sessions().await {
        let Some(id) = k.strip_prefix("claude:") else {
            continue;
        };
        if idle < after || done(&k) {
            continue;
        }
        if !context_blocking(ProviderKind::Claude, id)
            .await
            .is_some_and(|c| big_enough(c, min))
        {
            continue;
        }
        tracing::info!(key = %k, "summarising an idle owned session");
        // Idle long enough still: a short turn may have ended since it was listed.
        match stream::compact(id, true, Some(after)).await {
            Ok(()) => {}
            Err(e) => tracing::warn!(key = %k, error = %e, "could not summarise"),
        }
    }
    for (thread, idle) in codex::idle_threads() {
        let k = key(ProviderKind::Codex, &thread);
        if idle < after || done(&k) {
            continue;
        }
        if !context_blocking(ProviderKind::Codex, &thread)
            .await
            .is_some_and(|c| big_enough(c, min))
        {
            continue;
        }
        tracing::info!(key = %k, "summarising an idle owned codex thread");
        match codex::compact(&thread, true, Some(after)).await {
            Ok(()) => {}
            Err(e) => tracing::warn!(key = %k, error = %e, "could not summarise"),
        }
    }
}

/// Worth a summary: at least `min` in use, or 60% of a smaller window (a 200k
/// Claude window compacts itself near its end, so 200k would never be reached),
/// never under `FLOOR`.
fn big_enough(c: ContextUse, min: u64) -> bool {
    let of_window = c.window.saturating_mul(6) / 10;
    let need = if of_window > 0 {
        min.min(of_window)
    } else {
        min
    };
    c.used >= need.max(FLOOR)
}

/// `context_of` off the async runtime (it reads and walks files).
async fn context_blocking(provider: ProviderKind, id: &str) -> Option<ContextUse> {
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || context_of(provider, &id))
        .await
        .ok()
        .flatten()
}

/// How full the session's context is, from its transcript.
fn context_of(provider: ProviderKind, id: &str) -> Option<ContextUse> {
    match provider {
        ProviderKind::Claude => {
            let path = crate::sessions::workdirs::transcript(id)?;
            scan_file_cached(LogKind::Claude, &path).context
        }
        ProviderKind::Codex => {
            let root = dirs::home_dir()?.join(".codex").join("sessions");
            let path = find_rollout(&root, id, 4)?;
            scan_file_cached(LogKind::Codex, &path).context
        }
        ProviderKind::Antigravity => None,
    }
}

/// `rollout-…-<id>.jsonl` under `~/.codex/sessions/<y>/<m>/<d>/`, newest days first.
fn find_rollout(dir: &Path, id: &str, depth: u8) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    entries.reverse();
    for p in entries {
        if p.is_dir() {
            if depth > 0
                && let Some(found) = find_rollout(&p, id, depth - 1)
            {
                return Some(found);
            }
        } else if p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(&format!("{id}.jsonl")))
        {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_until_the_next_message() {
        let k = "claude:test-compact-done";
        assert!(!done(k));
        mark(k);
        assert!(done(k));
        forget(k);
        assert!(!done(k));
    }

    #[test]
    fn finds_a_rollout_by_id() {
        let base = std::env::temp_dir().join(format!("rollouts-{}", std::process::id()));
        let day = base.join("2026/12/01");
        std::fs::create_dir_all(&day).unwrap();
        let f = day.join("rollout-2026-12-01T10-00-00-abc-123.jsonl");
        std::fs::write(&f, "").unwrap();
        assert_eq!(find_rollout(&base, "abc-123", 4), Some(f));
        assert_eq!(find_rollout(&base, "zzz", 4), None);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn threshold_follows_the_window() {
        let c = |used, window| ContextUse { used, window };
        // 200k window: 60% = 120k is enough, though the setting says 200k.
        assert!(big_enough(c(130_000, 200_000), 200_000));
        assert!(!big_enough(c(110_000, 200_000), 200_000));
        // 1M window: the setting applies.
        assert!(!big_enough(c(150_000, 1_000_000), 200_000));
        assert!(big_enough(c(210_000, 1_000_000), 200_000));
        // Never under the floor.
        assert!(!big_enough(c(90_000, 120_000), 100_000));
    }
}
