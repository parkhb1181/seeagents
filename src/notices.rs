//! What paired phones are told about: a session that needs the user, failed or finished,
//! and permission prompts or questions waiting for an answer.
//!
//! The last 50 notices are kept in memory so a phone that opens the app later can list
//! what it missed (`GET /api/notices?since=<seq>`). Which of them also wake the phone
//! with a push is decided by the `phoneNotify` settings and whether the user is at the
//! computer right now.

use chrono::{DateTime, Utc};
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const KEEP: usize = 50;
/// The same session (or prompt) does not push twice within this long.
pub const COOLDOWN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A session waits for the user (input or a choice in its own window).
    Needs,
    /// A permission prompt or question waits in SeeAgents.
    Approval,
    Failed,
    Done,
}

#[derive(Debug, Clone, Serialize)]
pub struct Notice {
    /// Increases by one per notice (per process run).
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub kind: Kind,
    /// `provider:id` of the session, when it is about one.
    pub key: Option<String>,
    pub project: Option<String>,
    /// The session's title, or what the prompt asks (short).
    pub title: String,
}

#[derive(Default)]
struct Log {
    seq: u64,
    list: VecDeque<Notice>,
    last_push: HashMap<String, Instant>,
}

fn log() -> &'static Mutex<Log> {
    static L: OnceLock<Mutex<Log>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(Log::default()))
}

/// Record a notice; returns it with its sequence number.
pub fn record(kind: Kind, key: Option<String>, project: Option<String>, title: &str) -> Notice {
    let mut l = log().lock().unwrap_or_else(|e| e.into_inner());
    l.seq += 1;
    let n = Notice {
        seq: l.seq,
        at: Utc::now(),
        kind,
        key,
        project: project.map(|p| p.chars().take(60).collect()),
        title: crate::board::redact::summary(title, 120),
    };
    l.list.push_back(n.clone());
    while l.list.len() > KEEP {
        l.list.pop_front();
    }
    n
}

/// Notices after `since` (oldest first), and the newest sequence number.
pub fn since(since: u64) -> (Vec<Notice>, u64) {
    let l = log().lock().unwrap_or_else(|e| e.into_inner());
    (
        l.list.iter().filter(|n| n.seq > since).cloned().collect(),
        l.seq,
    )
}

/// Whether this kind of notice should wake the phone, by the user's choices.
pub fn wanted(kind: Kind, prefs: &crate::settings::PhoneNotify) -> bool {
    match kind {
        Kind::Needs => prefs.needs,
        Kind::Approval => prefs.approvals,
        Kind::Failed => prefs.failed,
        Kind::Done => prefs.done,
    }
}

/// `false` when `dedupe` pushed within [`COOLDOWN`]; otherwise remembers it.
pub fn reserve_push(dedupe: &str) -> bool {
    let mut l = log().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    l.last_push
        .retain(|_, at| now.duration_since(*at) < COOLDOWN);
    if l.last_push.contains_key(dedupe) {
        return false;
    }
    l.last_push.insert(dedupe.to_owned(), now);
    true
}

/// Whether the user is away from this computer (no input for two minutes). Unknown
/// (not macOS) counts as away, so phones are not silenced on other systems.
pub async fn user_away() -> bool {
    crate::approvals::idle_seconds()
        .await
        .is_none_or(|s| s >= crate::approvals::AWAY_AFTER.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_fifty_in_order() {
        let (_, start) = since(u64::MAX);
        for i in 0..60 {
            record(
                Kind::Done,
                Some(format!("claude:t{i}")),
                None,
                &format!("task {i}"),
            );
        }
        let (all, last) = since(start);
        assert!(last >= start + 60);
        let mine: Vec<&Notice> = all
            .iter()
            .filter(|n| n.title.starts_with("task "))
            .collect();
        assert!(mine.len() <= KEEP);
        assert!(mine.windows(2).all(|w| w[0].seq < w[1].seq));
        assert_eq!(mine.last().unwrap().title, "task 59");
        let (newer, _) = since(last);
        assert!(newer.is_empty());
    }

    #[test]
    fn the_same_thing_pushes_once_per_cooldown() {
        assert!(reserve_push("claude:cool-1"));
        assert!(!reserve_push("claude:cool-1"));
        assert!(reserve_push("claude:cool-2"));
    }

    #[test]
    fn preferences_pick_the_kinds() {
        let prefs = crate::settings::PhoneNotify::default();
        assert!(wanted(Kind::Needs, &prefs));
        assert!(wanted(Kind::Approval, &prefs));
        assert!(wanted(Kind::Failed, &prefs));
        assert!(
            !wanted(Kind::Done, &prefs),
            "finished sessions are off by default"
        );
    }
}
