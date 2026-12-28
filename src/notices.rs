//! What paired phones are told about: a session that needs the user, failed or finished,
//! and permission prompts or questions waiting for an answer.
//!
//! The last 50 notices are kept in memory so a phone that opens the app later can list
//! what it missed (`GET /api/notices?since=<seq>`). Which of them also wake the phone
//! with a push is decided by the `phoneNotify` settings and whether the user is at the
//! computer right now.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const KEEP: usize = 50;
/// The same session (or prompt) does not push twice within this long.
pub const COOLDOWN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A session waits for the user (input or a choice in its own window).
    Needs,
    /// A permission prompt or question waits in SeeAgents.
    Approval,
    Failed,
    Done,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// For an approval: the id of the waiting request (to answer it from a push).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<String>,
    #[serde(skip)]
    is_question: bool,
}

impl Notice {
    pub(crate) fn protect_text(&mut self, privacy: crate::settings::PrivacySettings) {
        crate::board::redact::phone_text(&mut self.title, privacy);
        if let Some(project) = &mut self.project {
            crate::board::redact::phone_text(project, privacy);
        }
    }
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
    record_with(kind, key, project, title, None, false)
}

/// [`record`] with the id of the approval it is about.
fn record_with(
    kind: Kind,
    key: Option<String>,
    project: Option<String>,
    title: &str,
    approval: Option<String>,
    is_question: bool,
) -> Notice {
    let mut l = log().lock().unwrap_or_else(|e| e.into_inner());
    l.seq += 1;
    let n = Notice {
        seq: l.seq,
        at: Utc::now(),
        kind,
        key,
        project: project.map(|p| p.chars().take(60).collect()),
        title: crate::board::redact::summary(title, 120),
        approval,
        is_question,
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
    let mut notices: Vec<_> = l.list.iter().filter(|n| n.seq > since).cloned().collect();
    let last = l.seq;
    drop(l);
    let privacy = crate::settings::current().privacy;
    for n in &mut notices {
        n.protect_text(privacy);
    }
    (notices, last)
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

/// Whether this notice may reach the phone or ntfy / webhook: a kind the user wants,
/// from a project that is not muted.
pub fn push_allowed(n: &Notice, prefs: &crate::settings::PhoneNotify) -> bool {
    wanted(n.kind, prefs)
        && !n.project.as_deref().is_some_and(|p| {
            prefs.muted_projects.iter().any(|m| {
                m.trim().chars().take(60).collect::<String>().to_lowercase()
                    == p.trim().to_lowercase()
            })
        })
}

/// When an approval and a generic Needs notice describe the same session,
/// push the more informative approval instead. Both stay in notice history.
pub fn phone_candidates<'a>(
    fresh: &'a [Notice],
    prefs: &crate::settings::PhoneNotify,
) -> Vec<&'a Notice> {
    let wanted: Vec<_> = fresh.iter().filter(|n| push_allowed(n, prefs)).collect();
    let pending: std::collections::HashSet<String> = if prefs.approvals {
        crate::approvals::pending()
            .iter()
            .map(|a| format!("{}:{}", a.provider, a.session_id))
            .collect()
    } else {
        Default::default()
    };
    wanted
        .iter()
        .copied()
        .filter(|n| {
            n.kind != Kind::Needs
                || (!n.key.as_ref().is_some_and(|key| pending.contains(key))
                    && !wanted
                        .iter()
                        .any(|a| a.kind == Kind::Approval && a.key.is_some() && a.key == n.key))
        })
        .collect()
}

/// Inside the quiet hours, when the phone keeps them (local time).
pub fn quiet_now(s: &crate::settings::Settings) -> bool {
    use chrono::Timelike;
    let now = chrono::Local::now();
    s.phone_notify.quiet_hours && s.in_quiet_hours(now.hour() * 60 + now.minute())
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
    // In tests it would read every real log of the computer they run on.
    #[cfg(not(test))]
    ensure_watcher();
    channel().subscribe()
}

/// Each session's last observed state, its newest finished turn then (or when it was
/// first seen without one), and when that was.
type Seen = HashMap<String, (crate::desktop::SessionState, Option<DateTime<Utc>>, Instant)>;

fn new_session_state(previous: Option<&Seen>, session: &crate::desktop::SessionBrief) -> bool {
    previous.is_some_and(|seen| {
        seen.get(&session.key())
            .is_none_or(|(state, turn, _)| *state != session.state || session.ended_since(*turn))
    })
}

fn watcher() -> &'static Mutex<Option<tokio::task::JoinHandle<()>>> {
    static WATCHER: Mutex<Option<tokio::task::JoinHandle<()>>> = Mutex::new(None);
    &WATCHER
}

/// Stop the process-wide watcher with the embedded server, allowing a fresh run.
#[cfg(not(test))]
pub fn stop_watcher() {
    if let Some(task) = watcher().lock().unwrap_or_else(|e| e.into_inner()).take() {
        task.abort();
    }
}

/// One loop per process: watch the board and pending prompts every two seconds,
/// record notices, tell subscribers (phones), and send them out (ntfy / webhook).
pub fn ensure_watcher() {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    let mut task = watcher().lock().unwrap_or_else(|e| e.into_inner());
    if task.as_ref().is_some_and(|t| !t.is_finished()) {
        return;
    }
    *task = Some(tokio::spawn(async {
        use crate::desktop::SessionState as S;
        let mut last_states = None;
        // Keep the last observed state when a session is temporarily hidden.
        let mut seen = Seen::new();
        let mut last_filters: Option<std::sync::Arc<crate::settings::Settings>> = None;
        let mut last_approvals: std::collections::HashSet<String> = Default::default();
        let mut first = true;
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let mut changed = false;
            let mut fresh = Vec::new();
            if let Some(brief) = crate::desktop::board().await {
                let filters = crate::settings::current();
                // Expanding the visible history or re-enabling a provider exposes
                // old cards, not new finished/failed work.
                let filter_changed = last_filters.as_ref().is_some_and(|old| {
                    old.providers != filters.providers
                        || old.sessions.board_hours != filters.sessions.board_hours
                        || old.sessions.done_hide_minutes != filters.sessions.done_hide_minutes
                        || old.sessions.extra_claude_roots != filters.sessions.extra_claude_roots
                        || old.sessions.extra_codex_roots != filters.sessions.extra_codex_roots
                });
                let now: HashMap<_, _> = brief
                    .sessions
                    .iter()
                    .map(|s| (s.key(), (s.state, s.turn_at)))
                    .collect();
                if last_states.as_ref() != Some(&now) {
                    changed = true;
                    for s in &brief.sessions {
                        let kind = match s.state {
                            S::Needs => Kind::Needs,
                            S::Failed => Kind::Failed,
                            S::Done => Kind::Done,
                            _ => continue,
                        };
                        if (!filter_changed || seen.contains_key(&s.key()))
                            && new_session_state(last_states.as_ref().map(|_| &seen), s)
                        {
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
                last_filters = Some(filters);
                let at = Instant::now();
                // The maximum board history is 30 days. Keep observations through
                // that window, including temporarily disabled providers.
                seen.retain(|_, (_, _, last)| {
                    at.duration_since(*last) < Duration::from_secs(30 * 86400)
                });
                for s in &brief.sessions {
                    let before = seen.get(&s.key()).and_then(|(_, turn, _)| *turn);
                    let turn = s.turn_at.or(before).or(brief.generated_at);
                    seen.insert(s.key(), (s.state, turn, at));
                }
            }
            let pending = crate::approvals::pending();
            let ids: std::collections::HashSet<String> =
                pending.iter().map(|a| a.id.clone()).collect();
            if !first {
                for a in pending.iter().filter(|a| !last_approvals.contains(&a.id)) {
                    let question = a.questions.as_ref().and_then(|questions| questions.first());
                    let what = question
                        .map(|q| q.question.clone())
                        .unwrap_or_else(|| format!("{}: {}", a.tool, a.detail));
                    fresh.push(record_with(
                        Kind::Approval,
                        Some(format!("{}:{}", a.provider, a.session_id)),
                        a.project.clone(),
                        &what,
                        Some(a.id.clone()),
                        question.is_some(),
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
    }));
}

/// The notices that go to ntfy or a webhook, as another company may see them.
fn external_notices(fresh: &[Notice], s: &crate::settings::Settings) -> Vec<Notice> {
    phone_candidates(fresh, &s.phone_notify)
        .into_iter()
        .cloned()
        .map(|mut n| {
            n.protect_text(s.privacy);
            n
        })
        .collect()
}

/// `ntfy` / `webhook` from the `externalNotify` settings: the notices the user wants,
/// while away (unless `whenActive`). Errors are logged, never retried.
async fn send_external(fresh: &[Notice]) {
    let s = crate::settings::current();
    let ext = &s.external_notify;
    if s.privacy.local_sessions_only || ext.kind == "off" || ext.url.trim().is_empty() {
        return;
    }
    let wanted: Vec<Notice> = external_notices(fresh, &s);
    if wanted.is_empty() || quiet_now(&s) || !(s.phone_notify.when_active || user_away().await) {
        return;
    }
    let Some(url) = ext.destination() else {
        return;
    };
    let Ok(http) = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return;
    };
    let req = if ext.kind == "ntfy" {
        let first = &wanted[0];
        let lang = crate::desktop::language();
        let label = lang.pick(match first.kind {
            Kind::Needs => ["응답 필요", "Needs input", "入力待ち", "需要回应"],
            Kind::Approval if first.is_question => [
                "답변 필요",
                "Question to answer",
                "質問への回答待ち",
                "有问题待回答",
            ],
            Kind::Approval => [
                "권한 요청",
                "Permission request",
                "権限リクエスト",
                "权限请求",
            ],
            Kind::Failed => ["실패", "Failed", "失敗", "失败"],
            Kind::Done => ["완료", "Finished", "完了", "已完成"],
        });
        let title = format!(
            "SeeAgents - {} {}",
            first.project.as_deref().unwrap_or(""),
            label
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
            body = label.to_owned();
        }
        http.post(url)
            .header("Title", title.trim().to_owned())
            .header("Tags", "robot")
            .body(body)
    } else {
        let notices: Vec<_> = wanted
            .iter()
            .map(|n| {
                let mut n = n.clone();
                n.approval = None;
                n
            })
            .collect();
        http.post(url)
            .json(&serde_json::json!({ "source": "seeagents", "notices": notices }))
    };
    // Preferences may change while checking whether the user is away.
    if crate::settings::current().privacy.local_sessions_only {
        return;
    }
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

    fn brief(state: crate::desktop::SessionState, turn: i64) -> crate::desktop::SessionBrief {
        crate::desktop::SessionBrief {
            provider: "claude".into(),
            id: "one".into(),
            state,
            project: None,
            title: None,
            turn_at: DateTime::from_timestamp(turn, 0),
            folder: String::new(),
            updated_at: None,
        }
    }

    fn seen(s: &crate::desktop::SessionBrief) -> Seen {
        HashMap::from([(s.key(), (s.state, s.turn_at, Instant::now()))])
    }

    #[test]
    fn another_company_gets_no_email_address_when_they_are_hidden() {
        let notice = Notice {
            seq: 1,
            at: Utc::now(),
            kind: Kind::Failed,
            key: None,
            project: Some("me@example.com".into()),
            title: "mail me@example.com".into(),
            approval: None,
            is_question: false,
        };
        let mut s = crate::settings::Settings::default();
        s.phone_notify.failed = true;
        s.privacy.mask = true;
        let sent = external_notices(&[notice], &s);
        assert_eq!(sent.len(), 1);
        assert!(!sent[0].title.contains("me@example.com"));
        assert!(!sent[0].project.as_ref().unwrap().contains("me@example.com"));
    }

    #[test]
    fn the_first_board_is_quiet_and_new_sessions_then_notify_once() {
        use crate::desktop::SessionState::*;
        for state in [Needs, Failed, Done] {
            let session = brief(state, 1);
            assert!(!new_session_state(None, &session));
            assert!(new_session_state(Some(&HashMap::new()), &session));
            assert!(!new_session_state(Some(&seen(&session)), &session));
        }
    }

    #[test]
    fn a_turn_that_came_and_went_between_two_looks_is_told() {
        use crate::desktop::SessionState::*;
        for state in [Failed, Done] {
            let before = seen(&brief(state, 1));
            assert!(new_session_state(Some(&before), &brief(state, 2)));
            // An older or unknown turn is not a new one.
            assert!(!new_session_state(Some(&before), &brief(state, 0)));
            let mut unknown = brief(state, 2);
            unknown.turn_at = None;
            assert!(!new_session_state(Some(&before), &unknown));
            assert!(!new_session_state(Some(&seen(&unknown)), &brief(state, 2)));
        }
        // A message sent into a turn that still waits is not a second question.
        assert!(!new_session_state(
            Some(&seen(&brief(Needs, 1))),
            &brief(Needs, 2)
        ));
    }

    #[test]
    fn returning_hidden_session_does_not_notify_until_its_state_changes() {
        use crate::desktop::SessionState::*;
        // The visible snapshot may be empty while the observation survives.
        let hidden = seen(&brief(Done, 1));
        assert!(!new_session_state(Some(&hidden), &brief(Done, 1)));
        assert!(new_session_state(Some(&hidden), &brief(Failed, 1)));
        let mut new = brief(Needs, 1);
        new.id = "new".into();
        assert!(new_session_state(Some(&hidden), &new));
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

    #[test]
    fn muted_projects_never_push() {
        let prefs = crate::settings::PhoneNotify {
            muted_projects: vec!["Side-Project".into()],
            ..Default::default()
        };
        let n = |project: Option<&str>| Notice {
            seq: 1,
            at: Utc::now(),
            kind: Kind::Needs,
            key: None,
            project: project.map(str::to_owned),
            title: String::new(),
            approval: None,
            is_question: false,
        };
        assert!(!push_allowed(&n(Some("side-project")), &prefs));
        assert!(push_allowed(&n(Some("main-app")), &prefs));
        assert!(push_allowed(&n(None), &prefs));
    }

    #[test]
    fn approval_push_takes_priority_over_generic_needs_for_same_session() {
        let notice = |kind, key: &str| Notice {
            seq: 1,
            at: Utc::now(),
            kind,
            key: Some(key.into()),
            project: None,
            title: String::new(),
            approval: None,
            is_question: false,
        };
        let fresh = [
            notice(Kind::Needs, "same"),
            notice(Kind::Approval, "same"),
            notice(Kind::Needs, "other"),
        ];
        let prefs = crate::settings::PhoneNotify::default();
        assert_eq!(
            phone_candidates(&fresh, &prefs)
                .iter()
                .map(|n| n.kind)
                .collect::<Vec<_>>(),
            [Kind::Approval, Kind::Needs]
        );
        let prefs = crate::settings::PhoneNotify {
            approvals: false,
            ..prefs
        };
        assert_eq!(phone_candidates(&fresh, &prefs).len(), 2);
    }

    #[test]
    fn quiet_hours_hold_phone_pushes_only_when_kept() {
        let mut s = crate::settings::Settings::default();
        s.notifications.quiet_hours.enabled = true;
        s.notifications.quiet_hours.start = "00:00".into();
        s.notifications.quiet_hours.end = "23:59".into();
        use chrono::Timelike;
        let now = chrono::Local::now();
        let inside = now.hour() * 60 + now.minute() < 23 * 60 + 59;
        assert_eq!(quiet_now(&s), inside);
        s.phone_notify.quiet_hours = false;
        assert!(!quiet_now(&s));
    }
}
