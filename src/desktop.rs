//! What the desktop shell (`src-tauri`) needs from the backend beyond [`crate::run`]:
//! a compact view of the agent board for the tray icon and notifications, the UI
//! language, and hand-overs (launch at login, theme changes, quit).
//!
//! Nothing here carries transcript text: a [`SessionBrief`] is ids, a status and the
//! project folder name.

use crate::{board::status::Status, i18n::Lang, server, settings};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

static SHELL_ATTACHED: AtomicBool = AtomicBool::new(false);
static QUIT: Notify = Notify::const_new();
static THEME_CHANGED: Notify = Notify::const_new();

/// Tell the backend a desktop shell is hosting it. From then on the shell owns
/// "launch at login" (the backend stops writing its own login item) and
/// `POST /api/app/quit` is forwarded to [`quit_requested`].
pub fn attach_shell() {
    SHELL_ATTACHED.store(true, Ordering::Relaxed);
}

pub fn shell_attached() -> bool {
    SHELL_ATTACHED.load(Ordering::Relaxed)
}

/// Ask the shell to quit. `false` when no shell is attached (nothing happens then).
pub(crate) fn request_quit() -> bool {
    let attached = shell_attached();
    if attached {
        QUIT.notify_one();
    }
    attached
}

/// Resolves when the web UI asked to quit the app (`POST /api/app/quit`).
pub async fn quit_requested() {
    QUIT.notified().await;
}

/// Wake the shell after a new theme preference has been published. There is no
/// native appearance to update when the backend runs on its own.
pub(crate) fn notify_theme_changed() {
    if shell_attached() {
        THEME_CHANGED.notify_one();
    }
}

/// The shell reads the latest preference after waking, so changes can coalesce.
pub async fn theme_changed() {
    THEME_CHANGED.notified().await;
}

/// A session the web UI wants in a window of its own (dragged out, or "Open in new window").
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRequest {
    /// `<provider>:<id>`
    pub session: String,
    /// Where the pointer was released, in screen points; `None` = let the shell choose.
    pub at: Option<(f64, f64)>,
}

static WINDOW_QUEUE: std::sync::Mutex<Vec<WindowRequest>> = std::sync::Mutex::new(Vec::new());
static WINDOW_READY: Notify = Notify::const_new();

/// Queue a new session window for the shell. `false` when no shell is attached
/// (a browser then opens the window itself).
pub(crate) fn request_window(req: WindowRequest) -> bool {
    if !shell_attached() {
        return false;
    }
    if let Ok(mut queue) = WINDOW_QUEUE.lock() {
        queue.push(req);
    }
    WINDOW_READY.notify_one();
    true
}

/// The next session window the web UI asked for.
pub async fn next_window_request() -> WindowRequest {
    loop {
        if let Some(req) = WINDOW_QUEUE
            .lock()
            .ok()
            .and_then(|mut q| (!q.is_empty()).then(|| q.remove(0)))
        {
            return req;
        }
        WINDOW_READY.notified().await;
    }
}

/// Status of one session, most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SessionState {
    Needs,
    Failed,
    Running,
    Stopped,
    Unknown,
    Done,
}

impl From<Status> for SessionState {
    fn from(status: Status) -> Self {
        match status {
            Status::Needs => SessionState::Needs,
            Status::Failed => SessionState::Failed,
            Status::Running => SessionState::Running,
            Status::Unknown => SessionState::Unknown,
            Status::Stopped => SessionState::Stopped,
            Status::Done => SessionState::Done,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBrief {
    /// `claude` | `codex`
    pub provider: String,
    pub id: String,
    pub state: SessionState,
    /// Project folder name (never a transcript line).
    pub project: Option<String>,
    /// The session's title (phone notices only; sealed end to end).
    pub title: Option<String>,
}

impl SessionBrief {
    /// `provider:id`, the key the web UI uses in `#/?open=<key>` and in the saved layout.
    pub fn key(&self) -> String {
        format!("{}:{}", self.provider, self.id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardBrief {
    pub sessions: Vec<SessionBrief>,
}

impl BoardBrief {
    pub fn count(&self, state: SessionState) -> usize {
        self.sessions.iter().filter(|s| s.state == state).count()
    }
}

#[derive(Deserialize)]
struct RawSession {
    id: String,
    provider: String,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawGroups {
    running: Vec<RawSession>,
    needs: Vec<RawSession>,
    failed: Vec<RawSession>,
    unknown: Vec<RawSession>,
    stopped: Vec<RawSession>,
    done: Vec<RawSession>,
}

#[derive(Deserialize)]
struct RawBoard {
    groups: RawGroups,
}

fn folder_name(raw: &RawSession) -> Option<String> {
    let named = raw
        .project
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let from_cwd = || {
        raw.cwd
            .as_deref()
            .and_then(|cwd| cwd.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next())
            .map(str::trim)
            .filter(|p| !p.is_empty())
    };
    named.or_else(from_cwd).map(|name| {
        // A folder name in a toast: keep it short.
        name.chars().take(60).collect()
    })
}

/// Reduce a serialized `/api/board` body to what the shell needs.
pub fn brief_from_board_json(body: &[u8]) -> Option<BoardBrief> {
    let raw: RawBoard = serde_json::from_slice(body).ok()?;
    let groups = [
        (SessionState::Needs, raw.groups.needs),
        (SessionState::Failed, raw.groups.failed),
        (SessionState::Running, raw.groups.running),
        (SessionState::Stopped, raw.groups.stopped),
        (SessionState::Unknown, raw.groups.unknown),
        (SessionState::Done, raw.groups.done),
    ];
    let sessions = groups
        .into_iter()
        .flat_map(|(state, list)| {
            list.into_iter().map(move |raw| SessionBrief {
                project: folder_name(&raw),
                title: raw
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(|t| t.chars().take(120).collect()),
                provider: raw.provider,
                id: raw.id,
                state,
            })
        })
        .collect();
    Some(BoardBrief { sessions })
}

/// The current agent board, straight from the server's cache (the same
/// stale-while-revalidate board `GET /api/board` serves). `None` until the first
/// board has been built.
pub async fn board() -> Option<BoardBrief> {
    let body = server::cached_board().await?;
    brief_from_board_json(&body)
}

/// UI language: the `language` setting, or the OS language when it is `system`.
pub fn language() -> Lang {
    let settings = settings::current();
    if settings.language == "system" {
        Lang::parse(&sys_locale::get_locale().unwrap_or_default())
    } else {
        Lang::parse(&settings.language)
    }
}

/// The text of a desktop notice, without emails when `mask` (`privacy.mask`) is on.
pub fn notice_text(text: &str, mask: bool) -> String {
    if mask {
        crate::board::redact::mask_emails(text)
    } else {
        text.to_owned()
    }
}

/// A credential-free summary for the menu bar. Select the most depleted headline
/// window among enabled, unique accounts; a weekly-only plan stays weekly-only.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayQuota {
    pub provider: String,
    pub weekly: bool,
    pub remaining: u8,
    valid_until: Option<chrono::DateTime<chrono::Utc>>,
    pub resets_at: Option<chrono::DateTime<chrono::Utc>>,
}

static TRAY_QUOTA: std::sync::Mutex<Option<TrayQuota>> = std::sync::Mutex::new(None);

pub(crate) fn update_tray_quota(accounts: &[crate::models::AccountRecord]) {
    let quota = select_tray_quota(accounts, chrono::Utc::now(), &settings::current());
    if let Ok(mut state) = TRAY_QUOTA.lock() {
        *state = quota;
    }
}

fn select_tray_quota(
    accounts: &[crate::models::AccountRecord],
    now: chrono::DateTime<chrono::Utc>,
    settings: &crate::Settings,
) -> Option<TrayQuota> {
    use crate::models::listed_login;
    accounts
        .iter()
        .filter(|a| {
            crate::advisor::quota_eligible(a, now)
                && settings.provider_enabled(a.provider)
                && listed_login(a, accounts)
        })
        .filter_map(|a| {
            let valid = |w: &&crate::models::QuotaWindow| {
                w.remaining_percent.is_some()
                    && w.resets_at.is_none_or(|r| r > now)
                    && !w.id.starts_with("codex-add-")
                    && !w.id.starts_with("agy-m-")
                    && !w.id.starts_with("claude-limit-")
                    && !w.id.starts_with("seven_day_")
            };
            // Antigravity: the model pool that still works, not an exhausted one.
            let pool = crate::advisor::usable_pool(&a.windows);
            let five = pool
                .iter()
                .copied()
                .filter(valid)
                .find(|w| w.window_seconds.is_some_and(|s| s <= 21600));
            let week = pool
                .iter()
                .copied()
                .filter(valid)
                .find(|w| w.window_seconds.is_some_and(|s| s >= 518400));
            let w = five.or(week)?;
            Some(TrayQuota {
                provider: a.provider.display_name().to_owned(),
                weekly: five.is_none(),
                valid_until: crate::advisor::last_reading_until(a),
                remaining: w.remaining_percent?.clamp(0.0, 100.0).round() as u8,
                resets_at: w.resets_at,
            })
        })
        .min_by_key(|q| q.remaining)
}

pub fn tray_quota() -> Option<TrayQuota> {
    TRAY_QUOTA
        .lock()
        .ok()
        .and_then(|q| q.clone())
        .filter(|q| q.valid_until.is_none_or(|t| t > chrono::Utc::now()))
        .filter(|q| q.resets_at.is_none_or(|r| r > chrono::Utc::now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_uses_weekly_when_only_model_scoped_five_hour_is_available() {
        let now = chrono::Utc::now();
        let account: crate::models::AccountRecord = serde_json::from_value(serde_json::json!({
            "id":"test","provider":"codex","source":"manual","label":"Codex","enabled":true,
            "windows":[
                {"id":"codex-primary","label":"Weekly","remaining_percent":30,"window_seconds":604800,"resets_at":now+chrono::Duration::days(2)},
                {"id":"codex-add-0-p","label":"Spark Session","remaining_percent":5,"window_seconds":18000,"resets_at":now+chrono::Duration::hours(2)}
            ]
        })).unwrap();
        let mut account = account;
        let select = |a: &crate::models::AccountRecord, at| {
            select_tray_quota(std::slice::from_ref(a), at, &crate::Settings::default())
        };
        let quota = select(&account, now).unwrap();
        assert!(quota.weekly);
        assert_eq!(quota.remaining, 30);
        account.last_synced_at = Some(now);
        account.last_error = Some("HTTP 401".into());
        assert!(select(&account, now).is_none());
        account.last_error = Some("HTTP 429".into());
        let shown = select(&account, now).unwrap();
        assert_eq!(shown.valid_until, Some(now + chrono::Duration::hours(3)));
        assert!(select(&account, now + chrono::Duration::minutes(175)).is_some());
        assert!(select(&account, now + chrono::Duration::hours(3)).is_none());
    }

    #[test]
    fn board_json_is_reduced_to_ids_states_and_folder_names() {
        let body = serde_json::json!({
            "generated_at": "2026-01-01T00:00:00Z",
            "groups": {
                "running": [{ "id": "a", "provider": "claude", "project": "web", "title": "secret words" }],
                "needs": [{ "id": "b", "provider": "codex", "project": null, "cwd": "C:\\work\\api\\" }],
                "failed": [],
                "done": [{ "id": "c", "provider": "claude", "project": " ", "cwd": "/home/u/tool" }]
            }
        });
        let brief = brief_from_board_json(body.to_string().as_bytes()).unwrap();
        assert_eq!(brief.sessions.len(), 3);
        // Most urgent first.
        assert_eq!(brief.sessions[0].key(), "codex:b");
        assert_eq!(brief.sessions[0].state, SessionState::Needs);
        assert_eq!(brief.sessions[0].project.as_deref(), Some("api"));
        assert_eq!(brief.sessions[1].project.as_deref(), Some("web"));
        assert_eq!(brief.sessions[2].project.as_deref(), Some("tool"));
        assert_eq!(brief.count(SessionState::Running), 1);
        assert_eq!(brief.count(SessionState::Stopped), 0);
        assert!(brief_from_board_json(b"not json").is_none());
    }

    #[test]
    fn quit_is_only_forwarded_to_an_attached_shell() {
        // No shell in unit tests: the request is refused and nothing is queued.
        assert!(!shell_attached());
        assert!(!request_quit());
    }
}
