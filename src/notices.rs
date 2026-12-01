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

/// What the watcher saw in one tick.
#[derive(Debug, Clone)]
pub struct Update {
    /// The board or the pending prompts changed (phones refresh).
    pub changed: bool,
    /// New notices (already recorded).
    pub fresh: Vec<Notice>,
}

fn channel() -> &'static tokio::sync::broadcast::Sender<Update> {
    static C: OnceLock<tokio::sync::broadcast::Sender<Update>> = OnceLock::new();
    C.get_or_init(|| tokio::sync::broadcast::channel(64).0)
}

/// Board changes and new notices; starts the watcher if it is not running yet.
pub fn subscribe() -> tokio::sync::broadcast::Receiver<Update> {
    ensure_watcher();
    channel().subscribe()
}

fn new_session_state(
    previous: Option<&HashMap<String, crate::desktop::SessionState>>,
    key: &str,
    state: crate::desktop::SessionState,
) -> bool {
    previous.is_some_and(|states| states.get(key) != Some(&state))
}

/// One loop per process: watch the board and pending prompts every two seconds,
/// record notices, tell subscribers (phones), and send them out (ntfy / webhook).
pub fn ensure_watcher() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() || tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    tokio::spawn(async {
        use crate::desktop::SessionState as S;
        let mut last_states: Option<HashMap<String, S>> = None;
        let mut last_approvals: std::collections::HashSet<String> = Default::default();
        let mut first = true;
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let mut changed = false;
            let mut fresh = Vec::new();
            if let Some(brief) = crate::desktop::board().await {
                let now: HashMap<String, S> =
                    brief.sessions.iter().map(|s| (s.key(), s.state)).collect();
                if last_states.as_ref() != Some(&now) {
                    changed = true;
                    for s in &brief.sessions {
                        let kind = match s.state {
                            S::Needs => Kind::Needs,
                            S::Failed => Kind::Failed,
                            S::Done => Kind::Done,
                            _ => continue,
                        };
                        if new_session_state(last_states.as_ref(), &s.key(), s.state) {
                            fresh.push(record(
                                kind,
                                Some(s.key()),
                                s.project.clone(),
                                s.title.as_deref().unwrap_or(""),
                            ));
                        }
                    }
                    last_states = Some(now);
                }
            }
            let pending = crate::approvals::pending();
            let ids: std::collections::HashSet<String> =
                pending.iter().map(|a| a.id.clone()).collect();
            if !first {
                for a in pending.iter().filter(|a| !last_approvals.contains(&a.id)) {
                    let what = a
                        .questions
                        .as_ref()
                        .and_then(|q| q.first())
                        .map(|q| q.question.clone())
                        .unwrap_or_else(|| format!("{}: {}", a.tool, a.detail));
                    fresh.push(record(
                        Kind::Approval,
                        Some(format!("{}:{}", a.provider, a.session_id)),
                        a.project.clone(),
                        &what,
                    ));
                }
            }
            if ids != last_approvals {
                changed = true;
                last_approvals = ids;
            }
            first = false;
            if !fresh.is_empty() {
                // A slow webhook must not hold up phones.
                let out = fresh.clone();
                tokio::spawn(async move { send_external(&out).await });
            }
            if changed || !fresh.is_empty() {
                let _ = channel().send(Update { changed, fresh });
            }
        }
    });
}

/// `ntfy` / `webhook` from the `externalNotify` settings: the notices the user wants,
/// while away (unless `whenActive`). Errors are logged, never retried.
async fn send_external(fresh: &[Notice]) {
    let s = crate::settings::current();
    let ext = &s.external_notify;
    if ext.kind == "off" || ext.url.trim().is_empty() {
        return;
    }
    let wanted: Vec<&Notice> = fresh
        .iter()
        .filter(|n| wanted(n.kind, &s.phone_notify))
        .collect();
    if wanted.is_empty() || !(s.phone_notify.when_active || user_away().await) {
        return;
    }
    let Ok(url) = url::Url::parse(ext.url.trim()) else {
        return;
    };
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
    if url.scheme() != "https" && !(url.scheme() == "http" && local) {
        return;
    }
    let Ok(http) = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return;
    };
    let label = |k: Kind| match k {
        Kind::Needs => "needs you",
        Kind::Approval => "asks for permission",
        Kind::Failed => "failed",
        Kind::Done => "finished",
    };
    let req = if ext.kind == "ntfy" {
        let first = wanted[0];
        let title = format!(
            "SeeAgents - {} {}",
            first.project.as_deref().unwrap_or(""),
            label(first.kind)
        );
        // No control characters in a header (a folder name could carry one).
        let title: String = title.chars().filter(|c| !c.is_control()).collect();
        // Header values are ASCII: anything else (a Korean folder name) goes RFC 2047-encoded.
        let title = if title.is_ascii() {
            title
        } else {
            use base64::Engine;
            format!(
                "=?UTF-8?B?{}?=",
                base64::engine::general_purpose::STANDARD.encode(title.trim())
            )
        };
        let mut body = wanted
            .iter()
            .map(|n| n.title.clone())
            .collect::<Vec<_>>()
            .join("\n");
        if body.trim().is_empty() {
            body = label(first.kind).to_owned();
        }
        http.post(url)
            .header("Title", title.trim().to_owned())
            .header("Tags", "robot")
            .body(body)
    } else {
        http.post(url)
            .json(&serde_json::json!({ "source": "seeagents", "notices": wanted }))
    };
    match req.send().await {
        Ok(r) if r.status().is_success() => {
            tracing::info!(n = wanted.len(), "external notification sent")
        }
        Ok(r) => tracing::warn!(status = %r.status(), "external notification refused"),
        Err(e) => tracing::warn!(error = %e.without_url(), "external notification failed"),
    }
}

/// Whether the user is away from this computer (no input for two minutes). Unknown
/// counts as away, so phones are not silenced on other systems.
pub async fn user_away() -> bool {
    crate::approvals::idle_seconds()
        .await
        .is_none_or(|s| s >= crate::approvals::AWAY_AFTER.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_board_is_quiet_and_new_sessions_then_notify_once() {
        use crate::desktop::SessionState::*;
        for state in [Needs, Failed, Done] {
            assert!(!new_session_state(None, "new", state));
            assert!(new_session_state(Some(&HashMap::new()), "new", state));
            let previous = HashMap::from([("new".to_owned(), state)]);
            assert!(!new_session_state(Some(&previous), "new", state));
        }
    }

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
