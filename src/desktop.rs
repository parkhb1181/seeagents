//! What the desktop shell (`src-tauri`) needs from the backend beyond [`crate::run`]:
//! a compact view of the agent board for the tray icon and notifications, the UI
//! language, and hand-overs (launch at login, theme changes, quit).
//!
//! Nothing here carries transcript text: a [`SessionBrief`] is ids, a status and the
//! project folder name.

use crate::{board::status::Status, i18n::Lang, server, settings};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, oneshot};

static SHELL_ATTACHED: AtomicBool = AtomicBool::new(false);
static QUIT: Notify = Notify::const_new();
static DICTATION: Notify = Notify::const_new();
static DICTATION_ASKED: std::sync::Mutex<Option<oneshot::Sender<bool>>> =
    std::sync::Mutex::new(None);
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

/// How far a downloaded app update is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdatePhase {
    /// Downloaded and checked: a restart installs it.
    Ready,
    Installing,
    /// The last try did not work; it can be tried again.
    Failed,
}

/// The app update the shell has downloaded (`GET /api/app/update`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppUpdate {
    pub version: String,
    pub phase: UpdatePhase,
}

impl AppUpdate {
    /// Begin installing. `false` while that is already under way.
    fn begin(&mut self) -> bool {
        let free = self.phase != UpdatePhase::Installing;
        self.phase = UpdatePhase::Installing;
        free
    }
}

static UPDATE: std::sync::Mutex<Option<AppUpdate>> = std::sync::Mutex::new(None);
static UPDATE_ASKED: Notify = Notify::const_new();

/// The shell says what became of its update; `None` when it has none.
pub fn set_app_update(update: Option<AppUpdate>) {
    if let Ok(mut slot) = UPDATE.lock() {
        *slot = update;
    }
}

/// What a restart would stop: sessions at work here (or starting, or whose worktree is
/// being set up), commands run with `!`, and open terminals.
pub fn stopped_by_restart() -> (usize, usize) {
    (
        crate::sessions::owned::working()
            + crate::sessions::owned::starting()
            + crate::sessions::shells_running()
            + crate::worktree_setup::running_count(),
        crate::terminal::open_count(),
    )
}

pub(crate) fn app_update() -> Option<AppUpdate> {
    UPDATE.lock().ok()?.clone()
}

/// Ask the shell to install the downloaded update and restart. `false` when there is
/// none, or when it is being installed already.
pub(crate) fn request_update() -> bool {
    let begun = shell_attached()
        && UPDATE
            .lock()
            .is_ok_and(|mut slot| slot.as_mut().is_some_and(AppUpdate::begin));
    if begun {
        UPDATE_ASKED.notify_one();
    }
    begun
}

/// What a check for a new version found: its number, `None` when this one is the newest.
pub type UpdateCheck = Result<Option<String>, String>;
/// The shell's update loop runs, so a check can be asked for.
static CHECKS: AtomicBool = AtomicBool::new(false);
static CHECK: Notify = Notify::const_new();
static CHECK_ASKED: std::sync::Mutex<Vec<oneshot::Sender<UpdateCheck>>> =
    std::sync::Mutex::new(Vec::new());

/// Ask the shell to look for a new version now. `None` when no shell looks for updates
/// (or it does not answer).
pub(crate) async fn check_update() -> Option<UpdateCheck> {
    if !CHECKS.load(Ordering::Relaxed) {
        return None;
    }
    let (done, found) = oneshot::channel();
    CHECK_ASKED.lock().ok()?.push(done);
    CHECK.notify_one();
    tokio::time::timeout(Duration::from_secs(30), found)
        .await
        .ok()?
        .ok()
}

/// The shell looks for updates from now on when asked.
pub fn updates_can_be_checked() {
    CHECKS.store(true, Ordering::Relaxed);
}

/// Is a rewind writing files? The app must not end in the middle of one.
pub fn restoring_files() -> bool {
    crate::checkpoint::restoring()
}

/// Resolves when the web UI asked to look for a new version (`GET /api/update/check?force=1`).
pub async fn update_check_requested() {
    loop {
        CHECK.notified().await;
        // Asked twice, and both have their answer already.
        if CHECK_ASKED.lock().is_ok_and(|asked| !asked.is_empty()) {
            return;
        }
    }
}

/// The version being installed now.
pub fn installing() -> Option<String> {
    app_update()
        .filter(|update| update.phase == UpdatePhase::Installing)
        .map(|update| update.version)
}

/// Tell everyone who asked what was found. Whether anyone had.
pub fn answer_update_check(found: &UpdateCheck) -> bool {
    let asked = CHECK_ASKED
        .lock()
        .map(|mut a| std::mem::take(&mut *a))
        .unwrap_or_default();
    let any = !asked.is_empty();
    for done in asked {
        let _ = done.send(found.clone());
    }
    any
}

/// Resolves when the web UI asked to install the update (`POST /api/app/update`).
pub async fn update_requested() {
    UPDATE_ASKED.notified().await;
}

/// Ask the shell to start or end the system's dictation in the window in front. `false`
/// when no shell is attached or the system did not take it.
pub(crate) async fn request_dictation() -> bool {
    if !shell_attached() {
        return false;
    }
    let (done, taken) = oneshot::channel();
    if let Ok(mut asked) = DICTATION_ASKED.lock() {
        *asked = Some(done);
    }
    DICTATION.notify_one();
    let taken = tokio::time::timeout(Duration::from_secs(3), taken).await;
    matches!(taken, Ok(Ok(true)))
}

/// Resolves when the web UI asked for dictation (`POST /api/app/dictation`): send whether
/// the system took it.
pub async fn dictation_requested() -> oneshot::Sender<bool> {
    loop {
        DICTATION.notified().await;
        if let Some(done) = DICTATION_ASKED.lock().ok().and_then(|mut a| a.take()) {
            return done;
        }
    }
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
    /// When its newest turn started, once that is over and when the record says.
    pub turn_at: Option<DateTime<Utc>>,
    /// The key of its folder in the `sidebarFolders` setting.
    pub folder: String,
    pub updated_at: Option<DateTime<Utc>>,
}

impl SessionBrief {
    /// Its newest turn started after `before` and is over: also when it came and went
    /// between two looks at the board.
    pub fn ended_since(&self, before: Option<DateTime<Utc>>) -> bool {
        matches!(self.state, SessionState::Done | SessionState::Failed)
            && before
                .zip(self.turn_at)
                .is_some_and(|(before, turn)| turn > before)
    }

    /// Archived by its entry in `sessionMeta`, and quiet since: a window takes one at work
    /// again off the archive (`archiveActivity` in the web UI).
    fn archived(&self, meta: &serde_json::Value) -> bool {
        let text = |key: &str| meta.get(key).and_then(serde_json::Value::as_str);
        let state = match self.state {
            SessionState::Needs => Some("needs"),
            SessionState::Running => Some("running"),
            _ => None,
        };
        let woken = text("archiveUpdatedAt")
            .and_then(|at| at.parse::<DateTime<Utc>>().ok())
            .zip(self.updated_at)
            .is_some_and(|(before, at)| {
                let then = text("archiveStatus").filter(|status| !status.is_empty());
                at > before || at == before && state.is_some() && then.is_some() && then != state
            });
        meta["archived"] == true && !woken
    }

    /// `provider:id`, the key the web UI uses in `#/?open=<key>` and in the saved layout.
    pub fn key(&self) -> String {
        format!("{}:{}", self.provider, self.id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardBrief {
    pub generated_at: Option<DateTime<Utc>>,
    pub sessions: Vec<SessionBrief>,
}

impl BoardBrief {
    pub fn count(&self, state: SessionState) -> usize {
        self.sessions.iter().filter(|s| s.state == state).count()
    }

    /// The sessions the work screen lists (`isListed` and `headsOnly` in the web UI): not archived
    /// ones, unless they are at work again, nor those of a hidden or archived folder, nor
    /// the earlier parts of a conversation that was switched to another agent.
    pub(crate) fn listed(
        &self,
        settings: &settings::Settings,
        links: &[crate::conversations::Link],
    ) -> BoardBrief {
        let choice = |name: &str, key: &str| settings.extra.get(name)?.get(key).cloned();
        let hidden = |s: &&SessionBrief| {
            let key = s.key();
            let continued = links.iter().any(|l| {
                !l.pending
                    && !l.branch
                    && l.from.id == s.id
                    && crate::conversations::slug(l.from.provider) == s.provider
            });
            continued
                || choice("sidebarFolders", &s.folder).is_some_and(|mode| mode.is_string())
                || choice("sessionMeta", &key).is_some_and(|meta| s.archived(&meta))
        };
        BoardBrief {
            generated_at: self.generated_at,
            sessions: self
                .sessions
                .iter()
                .filter(|s| !hidden(s))
                .cloned()
                .collect(),
        }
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
    #[serde(default)]
    turn_at: Option<DateTime<Utc>>,
    #[serde(default)]
    updated_at: Option<DateTime<Utc>>,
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
    #[serde(default)]
    generated_at: Option<DateTime<Utc>>,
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

/// `projectKey` of the web UI.
fn folder_key(raw: &RawSession) -> String {
    match raw.cwd.as_deref().filter(|cwd| !cwd.is_empty()) {
        Some(cwd) => format!("project:{cwd}"),
        None => {
            let project = raw.project.as_deref().map(str::trim);
            let name = project.filter(|p| !p.is_empty()).unwrap_or(&raw.provider);
            format!("unknown:{name}")
        }
    }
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
                folder: folder_key(&raw),
                updated_at: raw.updated_at,
                title: raw
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(|t| t.chars().take(120).collect()),
                provider: raw.provider,
                id: raw.id,
                state,
                turn_at: raw.turn_at,
            })
        })
        .collect();
    Some(BoardBrief {
        generated_at: raw.generated_at,
        sessions,
    })
}

static LAST_ASKED: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// A window, a phone or a script used the API.
pub(crate) fn note_api_request() {
    if let Ok(mut at) = LAST_ASKED.lock() {
        *at = Some(Instant::now());
    }
}

/// How long after an API request the board is still kept current. A window on screen asks
/// more often than this; a hidden one only every ten seconds.
const ASKED_LATELY: Duration = Duration::from_secs(5);

/// Whether the watchers need a new board at every look. `busy`: a turn SeeAgents runs, or
/// an approval waiting. `asked`: time since the last API request.
fn board_needed(last: &BoardBrief, busy: bool, asked: Option<Duration>) -> bool {
    busy || asked.is_some_and(|ago| ago < ASKED_LATELY)
        || last
            .sessions
            .iter()
            .any(|s| matches!(s.state, SessionState::Running | SessionState::Needs))
}

/// [`brief_from_board_json`], reading the same body only once.
fn brief_of(body: &axum::body::Bytes) -> Option<BoardBrief> {
    static LAST: std::sync::Mutex<Option<(axum::body::Bytes, BoardBrief)>> =
        std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((read, brief)) = &*last
        && read.as_ptr() == body.as_ptr()
        && read.len() == body.len()
    {
        return Some(brief.clone());
    }
    let brief = brief_from_board_json(body)?;
    *last = Some((body.clone(), brief.clone()));
    Some(brief)
}

/// The current agent board, straight from the server's cache (the same
/// stale-while-revalidate board `GET /api/board` serves). `None` until the first
/// board has been built. Its watchers look every two seconds; while nothing needs the
/// board ([`board_needed`]) they get the last one, up to ten seconds old.
pub async fn board() -> Option<BoardBrief> {
    let body = server::watched_board(|last| {
        let busy = crate::sessions::working_turns() > 0 || !crate::approvals::pending().is_empty();
        let asked = LAST_ASKED.lock().ok().and_then(|at| *at);
        brief_of(last).is_none_or(|brief| board_needed(&brief, busy, asked.map(|at| at.elapsed())))
    })?;
    brief_of(&body)
}

fn conversation_links() -> Vec<crate::conversations::Link> {
    crate::sessions::owned::registry::data_dir()
        .and_then(|dir| crate::conversations::load(&dir).ok())
        .unwrap_or_default()
}

/// What the tray counts: the sessions the work screen lists (see [`BoardBrief::listed`]).
pub fn listed(board: &BoardBrief) -> BoardBrief {
    board.listed(&settings::current(), &conversation_links())
}

/// A phone gets neither the choices nor the links the work screen lists its sessions by:
/// mark the rows of its board that are not listed there. They stay on the board, as a
/// notice may still open them. `scope`: the only sessions it may see, if limited.
pub(crate) fn mark_unlisted(
    board: &mut serde_json::Value,
    scope: Option<&std::collections::HashSet<String>>,
) {
    mark_unlisted_by(board, scope, &settings::current(), conversation_links());
}

fn mark_unlisted_by(
    board: &mut serde_json::Value,
    scope: Option<&std::collections::HashSet<String>>,
    settings: &settings::Settings,
    mut links: Vec<crate::conversations::Link>,
) {
    // An earlier part is all such a phone has when the later one is not shared with it.
    links.retain(|l| {
        let to = format!("{}:{}", crate::conversations::slug(l.to.provider), l.to.id);
        scope.is_none_or(|scope| scope.contains(&to))
    });
    let Some(all) = brief_from_board_json(board.to_string().as_bytes()) else {
        return;
    };
    let listed = all.listed(settings, &links);
    let listed: std::collections::HashSet<_> = listed.sessions.iter().map(|s| s.key()).collect();
    let groups = board["groups"].as_object_mut().into_iter().flatten();
    for row in groups.filter_map(|(_, rows)| rows.as_array_mut()).flatten() {
        let text = |name: &str| row[name].as_str().unwrap_or_default();
        if !listed.contains(&format!("{}:{}", text("provider"), text("id"))) {
            row["unlisted"] = true.into();
        }
    }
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

/// A credential-free summary for the menu bar: the headline limit with the least left among
/// enabled, unique accounts. The headline of an account is its 5-hour limit, or the weekly
/// one when that is used up (nothing runs then) or the plan has no other.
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
            // As `isExhausted` in the web UI: it reads 0%.
            let used_up = week.filter(|w| w.remaining_percent.is_some_and(|left| left < 0.5));
            let w = used_up.or(five).or(week)?;
            Some(TrayQuota {
                provider: a.provider.display_name().to_owned(),
                weekly: used_up.is_some() || five.is_none(),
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
    fn an_update_is_installed_once_at_a_time_and_again_after_a_failure() {
        let mut update = AppUpdate {
            version: "9.9.9".into(),
            phase: UpdatePhase::Ready,
        };
        assert!(update.begin());
        assert!(!update.begin());
        update.phase = UpdatePhase::Failed;
        assert!(update.begin());
        assert_eq!(
            serde_json::to_value(&update).unwrap(),
            serde_json::json!({ "version": "9.9.9", "phase": "installing" })
        );
    }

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
    fn tray_shows_the_weekly_limit_once_it_is_used_up() {
        let now = chrono::Utc::now();
        let reset = now + chrono::Duration::days(2);
        let select = |week: f64| {
            let account: crate::models::AccountRecord = serde_json::from_value(serde_json::json!({
                "id":"test","provider":"claude","source":"manual","label":"Claude","enabled":true,
                "windows":[
                    {"id":"five_hour","label":"Session (5h)","remaining_percent":95,"window_seconds":18000,"resets_at":now+chrono::Duration::hours(2)},
                    {"id":"seven_day","label":"Weekly (7d)","remaining_percent":week,"window_seconds":604800,"resets_at":reset}
                ]
            }))
            .unwrap();
            select_tray_quota(&[account], now, &crate::Settings::default()).unwrap()
        };
        for used_up in [0.0, 0.4] {
            let quota = select(used_up);
            assert_eq!((quota.weekly, quota.remaining), (true, 0));
            assert_eq!(quota.resets_at, Some(reset));
        }
        for left in [0.5, 12.0] {
            let quota = select(left);
            assert_eq!((quota.weekly, quota.remaining), (false, 95));
        }
    }

    /// What the work screen leaves out of its list, by the same settings and links.
    #[test]
    fn the_tray_counts_only_what_the_work_screen_lists() {
        let row = |id: &str, cwd: Option<&str>, at: &str| serde_json::json!({"id": id, "provider": "claude", "cwd": cwd, "project": "p", "updated_at": at});
        let (then, later) = ("2026-12-25T10:00:00Z", "2026-12-25T10:00:01Z");
        let body = serde_json::json!({"groups": {
            "failed": [
                row("plain", Some("/w/app"), then), row("archived", Some("/w/app"), then),
                row("old-archive", Some("/w/app"), then), row("again", Some("/w/app"), later),
                row("hidden", Some("/w/hidden"), then), row("stored", Some("/w/stored"), then),
                row("nowhere", None, then), row("restored", Some("/w/app"), then),
                row("a", Some("/w/app"), then), row("b", Some("/w/app"), then),
                row("waiting", Some("/w/app"), then),
            ],
            "running": [row("woken", Some("/w/app"), then)],
        }});
        let brief = brief_from_board_json(body.to_string().as_bytes()).unwrap();
        let archived = serde_json::json!({"archived": true, "archiveUpdatedAt": then, "archiveStatus": "failed"});
        let settings: crate::Settings = serde_json::from_value(serde_json::json!({
            "sessionMeta": {
                "claude:archived": archived, "claude:again": archived, "claude:woken": archived,
                "claude:old-archive": {"archived": true}, "claude:restored": {"archived": false},
            },
            "sidebarFolders": {"project:/w/hidden": "hidden", "project:/w/stored": "archived",
                "unknown:p": "hidden", "project:/w/app": null},
        }))
        .unwrap();
        let link =
            |from: &str, to: &str, pending: bool, branch: bool| -> crate::conversations::Link {
                serde_json::from_value(serde_json::json!({
                "from": {"provider": "claude", "id": from}, "to": {"provider": "claude", "id": to},
                "source_id": from, "title": "", "marker": to, "started_at": 0,
                "pending": pending, "branch": branch}))
                .unwrap()
            };
        let links = [
            link("a", "b", false, false),
            link("b", "branch", false, true),
            link("waiting", "next", true, false),
        ];
        let listed = brief.listed(&settings, &links);
        let ids: Vec<_> = listed.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["plain", "again", "restored", "b", "waiting", "woken"]);
        assert_eq!(listed.count(SessionState::Failed), 5);

        // A phone has the same list, but keeps the others at hand.
        let on_phone = |scope: Option<&[&str]>| {
            let mut board = body.clone();
            let scope = scope.map(|ids| ids.iter().map(|id| format!("claude:{id}")).collect());
            mark_unlisted_by(&mut board, scope.as_ref(), &settings, links.to_vec());
            let rows =
                ["failed", "running"].map(|g| board["groups"][g].as_array().unwrap().clone());
            assert_eq!(rows.concat().len(), 12);
            let listed = rows.concat().into_iter().filter(|r| r["unlisted"] != true);
            let ids = listed.map(|r| r["id"].as_str().unwrap().to_owned());
            ids.collect::<Vec<_>>()
        };
        assert_eq!(on_phone(None), ids);
        assert!(!on_phone(Some(&["a", "b"])).contains(&"a".to_owned()));
        assert!(on_phone(Some(&["a"])).contains(&"a".to_owned()));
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
    fn a_board_is_needed_while_anything_works_waits_or_asks() {
        let brief = |group: &str| {
            let mut groups = serde_json::json!({});
            groups[group] = serde_json::json!([{ "id": "a", "provider": "claude" }]);
            let body = serde_json::json!({ "groups": groups });
            brief_from_board_json(body.to_string().as_bytes()).unwrap()
        };
        for (group, needed) in [
            ("running", true),
            ("needs", true),
            ("failed", false),
            ("unknown", false),
            ("stopped", false),
            ("done", false),
        ] {
            assert_eq!(board_needed(&brief(group), false, None), needed, "{group}");
        }
        let quiet = brief("done");
        assert!(board_needed(&quiet, true, None), "a turn or an approval");
        let asked = |seconds| Some(Duration::from_secs(seconds));
        assert!(board_needed(&quiet, false, asked(1)));
        // A hidden window still asks every ten seconds or more.
        assert!(!board_needed(&quiet, false, asked(6)));
    }

    #[test]
    fn quit_is_only_forwarded_to_an_attached_shell() {
        // No shell in unit tests: the request is refused and nothing is queued.
        assert!(!shell_attached());
        assert!(!request_quit());
    }
}
