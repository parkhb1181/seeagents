//! Scheduled sessions ("예약됨"): start a new Claude Code / Codex / Antigravity session with a saved
//! prompt once, every day, on chosen weekdays, or every few hours.
//!
//! Stored in `<data dir>/schedules.json` (0600). A ticker checks every 30 seconds; a
//! schedule missed while the computer slept runs once when it wakes, never repeatedly.
//! Loopback only: none of these routes is on the phone allow-list.

use crate::models::ProviderKind;
use crate::sessions::{StartFailed, owned::codex};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local, NaiveTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const FILE: &str = "schedules.json";
const MAX_SCHEDULES: usize = 50;
const MAX_PROMPT: usize = 20_000;
const LIMIT_CONTINUE: &str = "Continue where you left off before the usage limit stopped you.";
/// `last_error` of a limit continuation that is not sent: the session was continued on
/// another account.
const ALREADY_CONTINUED: &str = "already_continued";
pub const TICK: std::time::Duration = std::time::Duration::from_secs(30);
/// A one-time schedule whose automatic run failed tries again this much later…
const ONCE_RETRY_MINUTES: i64 = 10;
/// …up to this many runs in all (a "continue when the limit resets" must not be lost
/// to one busy moment, nor retried forever).
const ONCE_MAX_RUNS: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum When {
    /// One time, at this moment.
    Once { at: DateTime<Utc> },
    /// Every day at `time` (local `HH:MM`).
    Daily { time: String },
    /// On these weekdays (0 = Monday … 6 = Sunday) at `time` (local `HH:MM`).
    Weekly { days: Vec<u8>, time: String },
    /// Every `hours` hours, counted from the last run (or from creation).
    Interval { hours: u32 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    pub name: String,
    pub provider: ProviderKind,
    pub cwd: String,
    pub prompt: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Speed tier, as in `SendSessionPromptReq`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<String>,
    pub when: When,
    pub enabled: bool,
    /// Continue this session instead of starting a new one (e.g. when a limit resets).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<Resume>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub last_run: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub runs: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claimed_at: Option<DateTime<Utc>>,
    /// Advance recurring schedules past a failed occurrence without counting a run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    failed_attempts: u32,
}

/// An existing session a schedule continues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resume {
    pub session_id: String,
}

/// A schedule as the UI sees it: with its next run.
#[derive(Debug, Clone, Serialize)]
pub struct ScheduleView {
    #[serde(flatten)]
    pub schedule: Schedule,
    pub next_run: Option<DateTime<Utc>>,
}

/// Fields a person sets (create and update).
#[derive(Debug, Clone, Deserialize)]
pub struct ScheduleInput {
    pub name: String,
    pub provider: ProviderKind,
    pub cwd: String,
    pub prompt: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub fast: Option<String>,
    pub when: When,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub resume: Option<Resume>,
}

/// Whether this is what the limit banner schedules: the continuation of a stopped session.
fn limit_kind(prompt: &str, resume: Option<&Resume>, when: &When) -> bool {
    resume.is_some() && matches!(when, When::Once { .. }) && prompt.trim() == LIMIT_CONTINUE
}

impl Schedule {
    fn continues_limit(&self) -> bool {
        limit_kind(&self.prompt, self.resume.as_ref(), &self.when)
    }

    /// The model, effort and speed a message to `session` runs with. What a limit
    /// continuation does not set itself is as chosen for the session by now.
    fn choice_now(&self, session: &str) -> [Option<String>; 3] {
        let own = [&self.model, &self.effort, &self.fast].map(Option::clone);
        if !self.continues_limit() {
            return own;
        }
        let settings = crate::settings::current();
        let key = crate::sessions::owned::key(self.provider, session);
        let chosen = settings.extra.get("sessionMeta").and_then(|m| m.get(&key));
        let [model, effort, fast] = own;
        [("model", model), ("effort", effort), ("fast", fast)]
            .map(|(name, own)| own.or_else(|| Some(chosen?.get(name)?.as_str()?.to_owned())))
    }
}

impl ScheduleInput {
    fn continues_limit(&self) -> bool {
        limit_kind(&self.prompt, self.resume.as_ref(), &self.when)
    }

    /// The model, effort and speed as stored. In a limit continuation an empty one was
    /// chosen for the session (the default); elsewhere it says nothing.
    fn choice(&self) -> [Option<String>; 3] {
        let limit = self.continues_limit();
        [&self.model, &self.effort, &self.fast]
            .map(|v| v.clone().filter(|v| limit || !v.trim().is_empty()))
    }
}

fn yes() -> bool {
    true
}

fn parse_time(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()
}

/// Whether the timing is well formed.
fn when_ok(when: &When) -> Result<(), String> {
    match when {
        When::Once { .. } => Ok(()),
        When::Daily { time } => parse_time(time).map(|_| ()).ok_or("bad_time".into()),
        When::Weekly { days, time } => {
            if days.is_empty() || days.iter().any(|d| *d > 6) {
                return Err("bad_days".into());
            }
            parse_time(time).map(|_| ()).ok_or("bad_time".into())
        }
        When::Interval { hours } => {
            if (1..=168).contains(hours) {
                Ok(())
            } else {
                Err("bad_interval".into())
            }
        }
    }
}

/// The first local `time` on an allowed weekday strictly after `after`.
fn next_at_time<Tz: TimeZone>(
    tz: &Tz,
    after: DateTime<Utc>,
    time: NaiveTime,
    days: Option<&[u8]>,
) -> Option<DateTime<Utc>> {
    let local = after.with_timezone(tz);
    // A weekly occurrence can fall in a DST gap, leaving the next one two weeks away.
    for offset in 0..=14 {
        let date = local
            .date_naive()
            .checked_add_signed(ChronoDuration::days(offset))?;
        if let Some(days) = days
            && !days.contains(&(date.weekday().num_days_from_monday() as u8))
        {
            continue;
        }
        let Some(candidate) = tz.from_local_datetime(&date.and_time(time)).earliest() else {
            continue; // a time skipped by a DST change
        };
        let candidate = candidate.with_timezone(&Utc);
        if candidate > after {
            return Some(candidate);
        }
    }
    None
}

/// When `s` runs next, counted from its last run (or creation); `None` when it never
/// will (a one-time schedule that already ran).
fn next_run_in<Tz: TimeZone>(tz: &Tz, s: &Schedule) -> Option<DateTime<Utc>> {
    let from = s.failed_at.or(s.last_run).unwrap_or(s.created_at);
    match &s.when {
        When::Once { at } => s.last_run.is_none().then_some(*at),
        When::Daily { time } => next_at_time(tz, from, parse_time(time)?, None),
        When::Weekly { days, time } => next_at_time(tz, from, parse_time(time)?, Some(days)),
        When::Interval { hours } => {
            from.checked_add_signed(ChronoDuration::hours(i64::from(*hours)))
        }
    }
}

pub fn next_run(s: &Schedule) -> Option<DateTime<Utc>> {
    next_run_in(&Local, s)
}

struct Store {
    file: PathBuf,
    list: Mutex<Vec<Schedule>>,
    load_error: Option<String>,
    /// The file was damaged and nothing in it could be read: said until a schedule is
    /// saved again.
    damaged: Mutex<Option<String>>,
    /// Only some of the saved ones could be read: said for as long as this runs.
    lost: Option<String>,
    /// Why due schedules cannot start (a full disk, say), while that lasts.
    stuck: Mutex<Option<String>>,
}

impl Store {
    fn load(data_dir: &Path) -> Store {
        let file = data_dir.join(FILE);
        let (mut damaged, mut lost) = (None, None);
        let (list, load_error) = match Self::read(&file) {
            Ok((mut list, unread)) => {
                *(if list.is_empty() {
                    &mut damaged
                } else {
                    &mut lost
                }) = unread;
                // The agent may have started just before the crash. Never replay
                // an unacknowledged launch automatically.
                let mut recovered = false;
                for s in &mut list {
                    if let Some(at) = s.claimed_at.take() {
                        s.last_error = Some("Scheduled run did not start or its start could not be confirmed. Check the session before retrying.".into());
                        s.failed_at = Some(at);
                        if matches!(s.when, When::Once { .. }) {
                            s.enabled = false;
                        }
                        recovered = true;
                    }
                }
                if recovered && let Err(error) = persist(&file, &list) {
                    tracing::error!(%error, "could not persist interrupted schedules");
                }
                (list, None)
            }
            Err(error) => {
                tracing::error!(%error, "cannot safely load schedules; writes are disabled");
                (Vec::new(), Some(error.to_string()))
            }
        };
        Store {
            file,
            list: Mutex::new(list),
            load_error,
            damaged: Mutex::new(damaged),
            lost,
            stuck: Mutex::default(),
        }
    }

    /// The saved schedules, and what to tell the user when not all could be made out.
    fn read(file: &Path) -> std::io::Result<(Vec<Schedule>, Option<String>)> {
        let Some(raw) = crate::store::read_optional(file)? else {
            return Ok(Default::default());
        };
        let runs = |s: &Schedule| when_ok(&s.when).is_ok();
        if let Ok(list) = serde_json::from_slice::<Vec<Schedule>>(&raw)
            && list.iter().all(runs)
        {
            return Ok((list, None));
        }
        crate::store::back_up_corrupt(file, &raw)?;
        let rows = serde_json::from_slice::<Vec<serde_json::Value>>(&raw);
        let total = rows.as_ref().map_or(1, Vec::len);
        let list: Vec<Schedule> = rows
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| serde_json::from_value(row).ok())
            .filter(runs)
            .collect();
        if list.len() < total {
            tracing::warn!(lost = total - list.len(), "unreadable schedules skipped");
        }
        let unread = (list.len() < total).then(|| {
            let which = match (list.len(), total - list.len()) {
                (0, _) => String::new(),
                (_, 1) => " One schedule could not be read and will not run.".into(),
                (_, n) => format!(" {n} schedules could not be read and will not run."),
            };
            format!("{FILE} was damaged.{which} A copy was kept beside it as {FILE}.corrupt-*.")
        });
        Ok((list, unread))
    }
}

fn store() -> &'static OnceLock<Store> {
    static S: OnceLock<Store> = OnceLock::new();
    &S
}

#[cfg(test)]
thread_local! {
    /// A test's own store, so tests never share the process-wide one.
    static TEST_STORE: std::cell::Cell<Option<&'static Store>> = const { std::cell::Cell::new(None) };
}

fn current() -> Option<&'static Store> {
    #[cfg(test)]
    if let Some(s) = TEST_STORE.with(std::cell::Cell::get) {
        return Some(s);
    }
    store().get()
}

/// Load `<data_dir>/schedules.json` (once per process).
pub fn init(data_dir: &Path) {
    store().get_or_init(|| Store::load(data_dir));
}

fn persist(file: &Path, list: &[Schedule]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    // Owner-only, atomic, never through a pre-existing temp file or symlink.
    crate::store::write_private(file, text.as_bytes()).map_err(|e| e.to_string())
}

fn with<T>(f: impl FnOnce(&mut Vec<Schedule>) -> Result<T, String>) -> Result<T, String> {
    let s = current().ok_or("not_ready")?;
    let mut list = s.list.lock().map_err(|_| "poisoned")?;
    if let Some(error) = &s.load_error {
        return Err(error.clone());
    }
    let mut staged = list.clone();
    let out = f(&mut staged)?;
    if *list != staged {
        persist(&s.file, &staged)?;
        *list = staged;
        for slot in [&s.damaged, &s.stuck] {
            if let Ok(mut slot) = slot.lock() {
                *slot = None;
            }
        }
    }
    Ok(out)
}

fn view(s: &Schedule) -> ScheduleView {
    ScheduleView {
        next_run: if s.enabled && s.claimed_at.is_none() {
            next_run(s)
        } else {
            None
        },
        schedule: s.clone(),
    }
}

/// Why the saved schedules could not be read: an empty `list` then means nothing.
pub fn load_error() -> Option<String> {
    let s = current()?;
    s.load_error
        .clone()
        .or_else(|| s.damaged.lock().ok()?.clone())
}

/// Some of the saved schedules could not be read, or due ones cannot start.
pub fn lost() -> Option<String> {
    let s = current()?;
    let stuck = s.stuck.lock().ok().and_then(|stuck| stuck.clone());
    stuck.or_else(|| s.lost.clone())
}

/// Remember whether a due schedule could be marked as started; without that it never is.
fn note_claim<T>(claimed: &Result<T, String>) {
    let stuck = match claimed {
        Ok(_) => None,
        // Another start, edit or deletion came first.
        Err(e) if ["not_found", "not_due", "already_starting"].contains(&e.as_str()) => return,
        Err(e) => {
            tracing::error!(error = %e, "a due schedule could not be started");
            Some(format!(
                "Due schedules cannot start, saving them failed: {e}"
            ))
        }
    };
    if let Some(mut slot) = current().and_then(|s| s.stuck.lock().ok()) {
        *slot = stuck;
    }
}

pub fn list() -> Vec<ScheduleView> {
    current()
        .and_then(|s| s.list.lock().ok().map(|l| l.iter().map(view).collect()))
        .unwrap_or_default()
}

fn validate(input: &ScheduleInput) -> Result<(), String> {
    // Every agent can be scheduled: Antigravity starts and continues through `agy acp`
    // like a message sent from the app (`sessions::start_new_session` / `try_send_prompt`).
    let prompt = input.prompt.trim();
    if prompt.is_empty() || prompt.chars().count() > MAX_PROMPT {
        return Err("bad_prompt".into());
    }
    if input.name.trim().is_empty() || input.name.chars().count() > 120 {
        return Err("bad_name".into());
    }
    if let Some(r) = &input.resume
        && !crate::sessions::is_session_id(&r.session_id)
    {
        return Err("bad_session".into());
    }
    let cwd = input.cwd.trim();
    if cwd.is_empty() || !Path::new(&crate::sessions::expand_dir(cwd)).is_dir() {
        return Err("bad_folder".into());
    }
    when_ok(&input.when)
}

/// The folder as stored: absolute, so a later start of the server elsewhere means the same.
fn folder(cwd: &str) -> String {
    let dir = crate::sessions::expand_dir(cwd.trim());
    std::path::absolute(&dir).map_or(dir, |p| p.display().to_string())
}

pub fn create(input: ScheduleInput) -> Result<ScheduleView, String> {
    validate(&input)?;
    let [model, effort, fast] = input.choice();
    with(|list| {
        require_future(&input.when)?;
        // The limit banner can be open in several windows. Return the pending
        // continuation rather than enqueueing the same session twice.
        if input.enabled
            && input.continues_limit()
            && let Some(existing) = list.iter().find(|s| {
                s.enabled
                    && s.provider == input.provider
                    && s.resume == input.resume
                    && s.continues_limit()
                    && next_run(s).is_some()
            })
        {
            return Ok(view(existing));
        }
        if list.len() >= MAX_SCHEDULES {
            return Err("too_many".into());
        }
        let s = Schedule {
            id: uuid::Uuid::new_v4().to_string(),
            name: input.name.trim().to_owned(),
            provider: input.provider,
            cwd: folder(&input.cwd),
            prompt: input.prompt.trim().to_owned(),
            model,
            effort,
            fast,
            when: input.when,
            enabled: input.enabled,
            resume: input.resume,
            created_at: Utc::now(),
            last_run: None,
            last_error: None,
            runs: 0,
            claimed_at: None,
            failed_at: None,
            failed_attempts: 0,
        };
        list.push(s.clone());
        Ok(view(&s))
    })
}

pub fn update(id: &str, input: ScheduleInput) -> Result<ScheduleView, String> {
    validate(&input)?;
    with(|list| {
        let s = list.iter_mut().find(|s| s.id == id).ok_or("not_found")?;
        let timing_changed = s.when != input.when;
        s.name = input.name.trim().to_owned();
        s.provider = input.provider;
        // A session goes on where it is: its running agent would not notice another folder.
        if input.resume.is_none() || s.resume != input.resume {
            s.cwd = folder(&input.cwd);
        }
        s.prompt = input.prompt.trim().to_owned();
        [s.model, s.effort, s.fast] = input.choice();
        s.when = input.when;
        s.resume = input.resume;
        // What waits is the old message: a due one starts again with the changes.
        let waits = s.claimed_at.take().is_some();
        apply_enabled(s, input.enabled, timing_changed)?;
        // Last: a change that is refused leaves the message where it is.
        if waits && !take_back(id) {
            return Err("already_starting".into());
        }
        Ok(view(s))
    })
}

fn require_future(when: &When) -> Result<(), String> {
    if matches!(when, When::Once { at } if *at <= Utc::now()) {
        return Err("past_time".into());
    }
    Ok(())
}

fn apply_enabled(s: &mut Schedule, enabled: bool, timing_changed: bool) -> Result<(), String> {
    if s.claimed_at.is_some() {
        return Err("already_starting".into());
    }
    if timing_changed || (enabled && !s.enabled) {
        // Turning it back on does not catch up on runs missed while it was off.
        require_future(&s.when)?;
        s.created_at = Utc::now();
        s.last_run = None;
        s.failed_at = None;
        s.failed_attempts = 0;
        s.last_error = None;
        if matches!(s.when, When::Once { .. }) {
            s.runs = 0;
        }
    }
    s.enabled = enabled;
    Ok(())
}

/// Turned off, a message that still waits behind a running turn is not sent.
pub fn set_enabled(id: &str, enabled: bool) -> Result<ScheduleView, String> {
    with(|list| {
        let s = list.iter_mut().find(|s| s.id == id).ok_or("not_found")?;
        if !enabled && s.claimed_at.is_some() && take_back(id) {
            s.claimed_at = None;
        }
        apply_enabled(s, enabled, false)?;
        Ok(view(s))
    })
}

/// A message behind a running turn, and what ends the wait for it.
struct Behind {
    ticket: codex::Ticket,
    taken: std::sync::Arc<tokio::sync::Notify>,
}

type Waiting = std::collections::BTreeMap<String, Behind>;

/// Starts whose message waits behind a running turn, by schedule.
static WAITING: std::sync::Mutex<Waiting> = std::sync::Mutex::new(Waiting::new());

fn waiting() -> std::sync::MutexGuard<'static, Waiting> {
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Wait for the end of a start that is behind a running turn, or until its message is
/// taken back (`take_back`).
fn follow(s: Schedule, automatic: bool, later: codex::Later) {
    let taken = std::sync::Arc::new(tokio::sync::Notify::new());
    let behind = Behind {
        ticket: later.1.clone(),
        taken: taken.clone(),
    };
    waiting().insert(s.id.clone(), behind);
    tokio::spawn(async move {
        let result = tokio::select! {
            result = codex::outcome(later) => result,
            // Changes nothing, unless the change it was taken back for was not saved.
            () = taken.notified() => Err(StartFailed {
                message: "Taken back before the message was sent.".into(),
                uncertain: false,
                stopped: true,
            }),
        };
        {
            let mut waiting = waiting();
            // The schedule may have started again since.
            if waiting
                .get(&s.id)
                .is_some_and(|b| std::sync::Arc::ptr_eq(&b.taken, &taken))
            {
                waiting.remove(&s.id);
            }
        }
        if let Err(error) = record_start(s, automatic, result).await {
            tracing::error!(%error, "could not record scheduled start");
        }
    });
}

/// Take the message of `id` out of the queue it waits in. `false`: none waits, or it is
/// already on its way.
fn take_back(id: &str) -> bool {
    let mut waiting = waiting();
    if !waiting.get(id).is_some_and(|b| b.ticket.take_back()) {
        return false;
    }
    if let Some(behind) = waiting.remove(id) {
        behind.taken.notify_one();
    }
    true
}

/// Also takes back a message of it that still waits behind a running turn.
pub fn delete(id: &str) -> Result<(), String> {
    delete_saved(id)?;
    take_back(id);
    Ok(())
}

fn delete_saved(id: &str) -> Result<(), String> {
    with(|list| {
        let before = list.len();
        list.retain(|s| s.id != id);
        if list.len() == before {
            Err("not_found".into())
        } else {
            Ok(())
        }
    })
}

/// `Err`: the limit banner may not schedule this session any more, as its work went on in
/// another one.
pub async fn check_continued(input: &ScheduleInput) -> Result<(), String> {
    match &input.resume {
        Some(r)
            if input.continues_limit()
                && crate::handoff::continued(input.provider, &r.session_id).await =>
        {
            Err(ALREADY_CONTINUED.into())
        }
        _ => Ok(()),
    }
}

/// `check_continued` for the saved schedule `id`, before it is switched on.
pub async fn check_continued_saved(id: &str) -> Result<(), String> {
    let saved = with(|list| Ok(list.iter().find(|s| s.id == id).cloned()))?;
    match saved.as_ref().and_then(|s| Some((s, s.resume.as_ref()?))) {
        Some((s, r))
            if s.continues_limit()
                && crate::handoff::continued(s.provider, &r.session_id).await =>
        {
            Err(ALREADY_CONTINUED.into())
        }
        _ => Ok(()),
    }
}

/// The work of `session` goes on in another one: what the limit banner scheduled for it
/// stays in the list, off, and says why.
pub(crate) fn withdraw_limit(provider: ProviderKind, session: &str) -> Result<(), String> {
    with(|list| {
        for s in list.iter_mut().filter(|s| {
            (s.enabled || s.claimed_at.is_some())
                && s.provider == provider
                && s.continues_limit()
                && s.resume.as_ref().is_some_and(|r| r.session_id == session)
        }) {
            // One that starts right now asks `still_wanted` before anything goes out.
            s.enabled = false;
            s.last_error = Some(ALREADY_CONTINUED.into());
            s.failed_at = Some(Utc::now());
        }
        Ok(())
    })
}

/// Whether the message of a started schedule should still go out.
fn still_wanted(id: &str) -> bool {
    with(|list| {
        Ok(list
            .iter()
            .any(|s| s.id == id && s.last_error.as_deref() != Some(ALREADY_CONTINUED)))
    })
    .unwrap_or(true)
}

/// Persist the reservation before launching, without recording a successful start.
fn claim(id: &str, now: DateTime<Utc>, only_if_due: bool) -> Result<Schedule, String> {
    with(|list| {
        let s = list.iter_mut().find(|s| s.id == id).ok_or("not_found")?;
        if s.claimed_at.is_some() {
            return Err("already_starting".into());
        }
        if only_if_due && !is_due(s, now) {
            return Err("not_due".into());
        }
        s.claimed_at = Some(now);
        // Run by hand after all: withdrawn again only by another continuation.
        s.last_error.take_if(|e| e == ALREADY_CONTINUED);
        Ok(s.clone())
    })
}

fn finish_start(
    claim: &Schedule,
    automatic: bool,
    result: Result<(), StartFailed>,
    now: DateTime<Utc>,
) -> Result<(), String> {
    with(|list| {
        let Some(s) = list.iter_mut().find(|s| s.id == claim.id) else {
            return Ok(());
        };
        if s.claimed_at.is_none() || s.claimed_at != claim.claimed_at {
            return Ok(());
        }
        s.claimed_at = None;
        let once = matches!(s.when, When::Once { .. });
        if let Err(error) = result {
            // The agent may already be working on it: never start it a second time.
            let uncertain = error.uncertain;
            // Withdrawn while it was starting (`withdraw_limit`): that is why.
            let withdrawn = !uncertain && s.last_error.as_deref() == Some(ALREADY_CONTINUED);
            let mut message: String = if withdrawn {
                ALREADY_CONTINUED.into()
            } else {
                error.message.chars().take(300).collect()
            };
            if uncertain {
                message.push_str(
                    " The prompt may have been received. Check the session before retrying.",
                );
            }
            s.last_error = Some(message);
            s.failed_at = Some(now);
            if once {
                s.failed_attempts = s.failed_attempts.saturating_add(1);
                if automatic
                    && !uncertain
                    && !withdrawn
                    && !error.stopped
                    && s.failed_attempts < ONCE_MAX_RUNS
                {
                    s.when = When::Once {
                        at: now + ChronoDuration::minutes(ONCE_RETRY_MINUTES),
                    };
                } else {
                    s.enabled = false;
                }
            }
        } else {
            s.last_run = Some(now);
            s.runs = s.runs.saturating_add(1);
            s.last_error = None;
            s.failed_at = None;
            s.failed_attempts = 0;
            if once {
                s.enabled = false;
            }
        }
        Ok(())
    })
}

/// Start a claimed schedule. `automatic`: started by the ticker, so a failed
/// one-time run is retried.
async fn start(s: Schedule, automatic: bool, keep: &Keep) -> Result<(), String> {
    // Made after the work went on elsewhere, or not withdrawn then (a full disk, say).
    if let Some(r) = s.resume.as_ref().filter(|_| s.continues_limit())
        && automatic
        && crate::handoff::continued(s.provider, &r.session_id).await
    {
        let refused = StartFailed {
            message: ALREADY_CONTINUED.into(),
            uncertain: false,
            stopped: true,
        };
        return record_start(s, automatic, Err(refused)).await;
    }
    // Deleted while it waits for its session (another message, a sign-in), or its work
    // went on elsewhere: not sent then.
    let id = s.id.clone();
    let wanted = move || still_wanted(&id);
    match crate::sessions::while_wanted(wanted, launch(&s, keep)).await {
        // Behind a turn that may run for long: it counts as starting until then.
        Ok(Some(later)) => {
            let id = s.id.clone();
            follow(s, automatic, later);
            // Deleted while it was being handed over.
            if with(|list| Ok(!list.iter().any(|s| s.id == id))).unwrap_or(false) {
                take_back(&id);
            }
            Ok(())
        }
        Ok(None) => record_start(s, automatic, Ok(())).await,
        Err(error) => record_start(s, automatic, Err(error)).await,
    }
}

async fn record_start(
    s: Schedule,
    automatic: bool,
    result: Result<(), StartFailed>,
) -> Result<(), String> {
    if let Err(error) = &result {
        tracing::warn!(schedule = %s.id, error = %error.message, "scheduled start failed");
    } else {
        tracing::info!(schedule = %s.id, "scheduled start confirmed");
    }
    let now = Utc::now();
    let record = move || finish_start(&s, automatic, result.clone(), now);
    let first = tokio::task::spawn_blocking({
        let record = record.clone();
        move || record()
    })
    .await
    .map_err(|e| e.to_string())?;
    if first.is_err() {
        // Until its outcome is saved (a full disk, say) the schedule counts as starting
        // and cannot run or be edited: keep trying to save it.
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(TICK).await;
                let record = record.clone();
                if !matches!(tokio::task::spawn_blocking(record).await, Ok(Err(_))) {
                    break;
                }
            }
        });
    }
    first
}

/// Saves a settings patch: the model, effort and speed a session was started with, as if they had
/// been chosen in its composer, so that its next turns run with them too.
pub type Keep = std::sync::Arc<dyn Fn(serde_json::Value) + Send + Sync>;

/// Send the prompt. `Some`: what became of it is not known yet (`codex::outcome`).
pub(crate) async fn launch(s: &Schedule, keep: &Keep) -> Result<Option<codex::Later>, StartFailed> {
    if !crate::settings::current().provider_enabled(s.provider) {
        return Err(format!("{} is turned off in Settings", s.provider.display_name()).into());
    }
    if let Some(r) = &s.resume {
        let [model, effort, fast] = s.choice_now(&r.session_id);
        let req = crate::sessions::SendSessionPromptReq {
            provider: s.provider,
            session_id: r.session_id.clone(),
            resume_id: Some(r.session_id.clone()),
            cwd: Some(s.cwd.clone()),
            prompt: s.prompt.clone(),
            auto_send: true,
            model,
            effort,
            fast,
            route: None,
            fork: false,
            resume_at: None,
            // No queue holds a schedule's message until the turn ends.
            join: true,
            end_tasks: false,
            from_phone: false,
        };
        let (sent, later) = codex::tracked(crate::sessions::try_send_prompt(req)).await?;
        if !sent.auto_sent {
            return Err("Scheduled prompt was not sent".into());
        }
        return Ok(later);
    }
    let req = crate::sessions::StartNewSessionReq {
        provider: s.provider,
        cwd: Some(s.cwd.clone()),
        prompt: s.prompt.clone(),
        model: s.model.clone(),
        effort: s.effort.clone(),
        fast: s.fast.clone(),
        worktree: None,
        worktree_base: None,
        permission: None,
        account: None,
    };
    let (started, later) = codex::tracked(crate::sessions::try_start_session(req)).await?;
    if let Some(id) = started.session_id {
        keep_choice(keep, s.provider, &id, [&s.model, &s.effort, &s.fast]);
    }
    Ok(later)
}

/// Save the model, effort and speed a new session was started with, if any was chosen.
pub(crate) fn keep_choice(
    keep: &Keep,
    provider: ProviderKind,
    session: &str,
    choice: [&Option<String>; 3],
) {
    let chosen: serde_json::Map<_, _> = ["model", "effort", "fast"]
        .into_iter()
        .zip(choice)
        .filter_map(|(name, value)| Some((name.to_owned(), value.clone()?.into())))
        .collect();
    if !chosen.is_empty() {
        let session = crate::sessions::owned::key(provider, session);
        keep(serde_json::json!({ "sessionMeta": { session: chosen } }));
    }
}

/// Start `id` now, whatever its timing.
pub async fn run_now(id: &str, keep: &Keep) -> Result<ScheduleView, String> {
    let id = id.to_owned();
    let s = tokio::task::spawn_blocking(move || claim(&id, Utc::now(), false))
        .await
        .map_err(|e| e.to_string())??;
    start(s.clone(), false, keep).await?;
    Ok(tokio::task::spawn_blocking(list)
        .await
        .unwrap_or_default()
        .into_iter()
        .find(|v| v.schedule.id == s.id)
        .unwrap_or_else(|| view(&s)))
}

fn is_due(s: &Schedule, now: DateTime<Utc>) -> bool {
    s.enabled && s.claimed_at.is_none() && next_run(s).is_some_and(|n| n <= now)
}

/// Ids due at `now`.
fn due(list: &[Schedule], now: DateTime<Utc>) -> Vec<String> {
    list.iter()
        .filter(|s| is_due(s, now))
        .map(|s| s.id.clone())
        .collect()
}

/// Start every due schedule (called by the ticker).
pub async fn tick(keep: &Keep) {
    let now = Utc::now();
    let ids = tokio::task::spawn_blocking(move || {
        store()
            .get()
            .and_then(|s| s.list.lock().ok().map(|l| due(&l, now)))
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    use futures_util::{StreamExt, stream};
    // Claim immediately before each launch, with a bounded number of independent
    // starts. A slow agent startup no longer holds every other due schedule up.
    stream::iter(ids)
        .for_each_concurrent(4, |id| async move {
            let claimed = tokio::task::spawn_blocking(move || claim(&id, Utc::now(), true)).await;
            if let Ok(claimed) = &claimed {
                note_claim(claimed);
            }
            if let Ok(Ok(s)) = claimed
                && let Err(error) = start(s, true, keep).await
            {
                tracing::error!(%error, "could not record scheduled start");
            }
        })
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    #[tokio::test]
    async fn a_deleted_schedule_takes_back_its_waiting_message() {
        let now = Utc::now();
        let mut s = sched(When::Once { at: now }, now);
        s.id = "taken-back".into();
        let (mut told, later) = codex::teller();
        follow(s, true, later);
        tokio::task::yield_now().await;
        assert!(!told.is_closed());
        assert!(take_back("taken-back"));
        tokio::time::timeout(std::time::Duration::from_secs(5), told.closed())
            .await
            .expect("nobody waits for the message any more");
    }

    #[tokio::test]
    async fn a_waiting_schedule_can_be_turned_off_or_changed() {
        let dir = std::env::temp_dir().join(format!("seeagents-sched-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        let input = |prompt: &str| ScheduleInput {
            name: "Waits".into(),
            provider: ProviderKind::Claude,
            cwd: dir.display().to_string(),
            prompt: prompt.into(),
            model: None,
            effort: None,
            fast: None,
            when: When::Daily {
                time: "09:00".into(),
            },
            enabled: true,
            resume: None,
        };
        let id = create(input("old")).unwrap().schedule.id;
        let wait = || {
            let (told, later) = codex::teller();
            follow(claim(&id, Utc::now(), false).unwrap(), true, later);
            told
        };
        let saved = || list().remove(0).schedule;

        let told = wait();
        // Refused: the message stays where it is.
        assert_eq!(update(&id, input("")).unwrap_err(), "bad_prompt");
        assert_eq!(set_enabled(&id, true).unwrap_err(), "already_starting");
        assert!(!told.is_closed());
        assert!(!set_enabled(&id, false).unwrap().schedule.enabled);
        assert!(told.is_closed() && saved().claimed_at.is_none());

        set_enabled(&id, true).unwrap();
        let told = wait();
        let changed = update(&id, input("new")).unwrap().schedule;
        assert!(told.is_closed() && changed.enabled);
        assert_eq!((changed.prompt.as_str(), changed.claimed_at), ("new", None));

        // The end of the wait before does not touch the one that followed it.
        let told = wait();
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert!(!told.is_closed() && waiting().contains_key(&id));
        // On its way already: said so, and nothing changes.
        let told = Some(told);
        assert!(codex::goes(&told));
        assert_eq!(set_enabled(&id, false).unwrap_err(), "already_starting");
        assert_eq!(update(&id, input("late")).unwrap_err(), "already_starting");
        assert!(saved().enabled && saved().prompt == "new" && saved().claimed_at.is_some());
        TEST_STORE.with(|c| c.set(None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn sched(when: When, created: DateTime<Utc>) -> Schedule {
        Schedule {
            id: "s".into(),
            name: "n".into(),
            provider: ProviderKind::Claude,
            cwd: "/tmp".into(),
            prompt: "p".into(),
            model: None,
            effort: None,
            fast: None,
            when,
            enabled: true,
            resume: None,
            created_at: created,
            last_run: None,
            last_error: None,
            runs: 0,
            claimed_at: None,
            failed_at: None,
            failed_attempts: 0,
        }
    }

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn next_runs_follow_local_time() {
        let seoul = FixedOffset::east_opt(9 * 3600).unwrap();
        // Created Monday 2026-11-30 10:00 in Seoul (01:00 UTC).
        let created = utc("2026-11-30T01:00:00Z");
        let daily = sched(
            When::Daily {
                time: "09:00".into(),
            },
            created,
        );
        assert_eq!(
            next_run_in(&seoul, &daily),
            Some(utc("2026-12-01T00:00:00Z")),
            "tomorrow 09:00 KST"
        );
        let later_today = sched(
            When::Daily {
                time: "18:30".into(),
            },
            created,
        );
        assert_eq!(
            next_run_in(&seoul, &later_today),
            Some(utc("2026-11-30T09:30:00Z"))
        );
        // Weekly on Wednesday (2) and Friday (4).
        let weekly = sched(
            When::Weekly {
                days: vec![2, 4],
                time: "08:00".into(),
            },
            created,
        );
        assert_eq!(
            next_run_in(&seoul, &weekly),
            Some(utc("2026-12-01T23:00:00Z")),
            "Wed 08:00 KST"
        );
        let interval = sched(When::Interval { hours: 6 }, created);
        assert_eq!(
            next_run_in(&seoul, &interval),
            Some(utc("2026-11-30T07:00:00Z"))
        );
        let mut once = sched(
            When::Once {
                at: utc("2026-12-24T00:00:00Z"),
            },
            created,
        );
        assert_eq!(
            next_run_in(&seoul, &once),
            Some(utc("2026-12-24T00:00:00Z"))
        );
        once.last_run = Some(utc("2026-12-24T00:00:10Z"));
        assert_eq!(
            next_run_in(&seoul, &once),
            None,
            "a one-time schedule runs once"
        );
    }

    #[test]
    fn a_missed_run_fires_once_not_repeatedly() {
        let created = utc("2026-11-01T00:00:00Z");
        let mut s = sched(When::Interval { hours: 1 }, created);
        let now = utc("2026-11-03T00:00:00Z"); // two days asleep
        assert_eq!(due(std::slice::from_ref(&s), now), vec!["s".to_string()]);
        s.last_run = Some(now);
        assert!(due(std::slice::from_ref(&s), now).is_empty());
        s.enabled = false;
        assert!(due(std::slice::from_ref(&s), now + ChronoDuration::hours(5)).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn weekly_schedule_skips_one_spring_dst_gap() {
        const TEST: &str = "schedules::tests::weekly_schedule_skips_one_spring_dst_gap";
        // chrono::Local uses process-wide time-zone state. Isolate this test's zone.
        if std::env::var("SEEAGENTS_TEST_NY_TZ").as_deref() != Ok("1") {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST])
                .env("TZ", "America/New_York")
                .env("SEEAGENTS_TEST_NY_TZ", "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let s = sched(
            When::Weekly {
                days: vec![6],
                time: "02:30".into(),
            },
            utc("2026-03-01T07:30:00Z"),
        );
        assert_eq!(next_run(&s), Some(utc("2026-03-15T06:30:00Z")));
    }

    #[test]
    fn due_claim_rechecks_state_and_commits_only_after_persisting() {
        let dir = std::env::temp_dir().join(format!("seeagents-claim-{}", uuid::Uuid::new_v4()));
        let now = Utc::now() + ChronoDuration::hours(1);
        let s = sched(When::Once { at: now }, now);
        persist(&dir.join(FILE), std::slice::from_ref(&s)).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        set_enabled("s", false).unwrap();
        assert!(claim("s", now, true).is_err());
        set_enabled("s", true).unwrap();
        with(|l| {
            l[0].when = When::Once {
                at: now + ChronoDuration::days(1),
            };
            Ok(())
        })
        .unwrap();
        assert!(claim("s", now, true).is_err());
        let later = now + ChronoDuration::days(1);
        // Force an atomic rename failure without depending on Unix permission bits.
        std::fs::remove_file(dir.join(FILE)).unwrap();
        std::fs::create_dir(dir.join(FILE)).unwrap();
        assert!(claim("s", later, true).is_err());
        assert_eq!(list()[0].schedule.runs, 0);
        std::fs::remove_dir(dir.join(FILE)).unwrap();
        assert_eq!(claim("s", later, false).unwrap().runs, 0);
        assert!(claim("s", later, true).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn interrupted_claim_survives_restart_without_replay() {
        let dir = std::env::temp_dir().join(format!("seeagents-crash-{}", uuid::Uuid::new_v4()));
        let now = Utc::now();
        persist(&dir.join(FILE), &[sched(When::Once { at: now }, now)]).unwrap();
        let restart = || TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        restart();
        let pending = claim("s", now, true).unwrap();
        assert!(pending.enabled);
        assert!(claim("s", now, false).is_err());
        for _ in 0..2 {
            restart();
            let s = &list()[0].schedule;
            assert!(s.claimed_at.is_none() && !s.enabled);
            assert_eq!((s.last_run, s.runs), (None, 0));
            assert!(s.last_error.as_deref().unwrap().contains("did not start"));
            assert!(claim("s", now, true).is_err());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unreadable_schedules_are_reported_not_shown_as_none() {
        let dir = std::env::temp_dir().join(format!("seeagents-bad-{}", uuid::Uuid::new_v4()));
        // A folder in its place cannot be read.
        std::fs::create_dir_all(dir.join(FILE)).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        assert!(list().is_empty());
        assert!(load_error().is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_schedule_file_is_reported_until_one_is_saved_again() {
        let dir = std::env::temp_dir().join(format!("seeagents-cut-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), br#"[{"id":"s","name"#).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        assert!(load_error().unwrap().contains("damaged"));
        with(|list| {
            list.push(sched(When::Once { at: Utc::now() }, Utc::now()));
            Ok(())
        })
        .unwrap();
        assert_eq!(load_error(), None);
        assert_eq!(list().len(), 1);
        let copies = std::fs::read_dir(&dir).unwrap().flatten();
        let copies = copies.filter(|f| f.file_name().to_string_lossy().contains("corrupt"));
        assert_eq!(copies.count(), 1);

        // Only one of two: the other still runs, and the lost one is not kept quiet.
        let good = serde_json::to_string(&list()[0].schedule).unwrap();
        std::fs::write(dir.join(FILE), format!(r#"[{good},{{"id":"s"}}]"#)).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        assert_eq!((load_error(), list().len()), (None, 1));
        assert!(lost().unwrap().contains("One schedule"));
        note_claim(&Err::<(), _>("not_due".into()));
        assert!(lost().unwrap().contains("One schedule"));
        note_claim(&Err::<(), _>("disk full".into()));
        assert!(lost().unwrap().contains("disk full"));
        note_claim(&Ok(()));
        assert!(lost().unwrap().contains("One schedule"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_run_the_agent_may_have_taken_is_not_repeated() {
        let dir = std::env::temp_dir().join(format!("seeagents-unsure-{}", uuid::Uuid::new_v4()));
        let now = Utc::now();
        persist(&dir.join(FILE), &[sched(When::Once { at: now }, now)]).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        let run = claim("s", now, true).unwrap();
        let lost = StartFailed {
            message: "codex app-server exited.".into(),
            uncertain: true,
            stopped: false,
        };
        finish_start(&run, true, Err(lost), now).unwrap();
        let s = &list()[0].schedule;
        assert!(!s.enabled);
        assert!(
            s.last_error
                .as_deref()
                .unwrap()
                .contains("may have been received")
        );
        assert!(claim("s", now + ChronoDuration::hours(1), true).is_err());
        assert!(Path::new(&folder("some/folder")).is_absolute());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn once_reenable_and_reschedule_require_future_and_reset_cycle() {
        let dir = std::env::temp_dir().join(format!("seeagents-cycle-{}", uuid::Uuid::new_v4()));
        let now = Utc::now();
        let at = now + ChronoDuration::hours(2);
        persist(&dir.join(FILE), &[sched(When::Once { at }, now)]).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        let early = claim("s", now, false).unwrap();
        finish_start(&early, false, Ok(()), now).unwrap();
        let fresh = set_enabled("s", true).unwrap();
        assert_eq!(fresh.next_run, Some(at));
        assert_eq!((fresh.schedule.last_run, fresh.schedule.runs), (None, 0));
        assert!(claim("s", now, true).is_err());
        let run = claim("s", at, true).unwrap();
        finish_start(&run, true, Ok(()), at).unwrap();
        assert!(claim("s", at, true).is_err());
        assert_eq!(list()[0].schedule.runs, 1);
        assert!(!list()[0].schedule.enabled);
        let input = |at| ScheduleInput {
            name: "new".into(),
            provider: ProviderKind::Claude,
            cwd: dir.display().to_string(),
            prompt: "p".into(),
            model: None,
            effort: None,
            fast: None,
            when: When::Once { at },
            enabled: true,
            resume: None,
        };
        let past = now - ChronoDuration::hours(1);
        assert_eq!(create(input(past)).unwrap_err(), "past_time");
        assert_eq!(update("s", input(past)).unwrap_err(), "past_time");
        with(|list| {
            list[0].when = When::Once { at: past };
            list[0].failed_attempts = ONCE_MAX_RUNS;
            Ok(())
        })
        .unwrap();
        assert_eq!(set_enabled("s", true).unwrap_err(), "past_time");
        assert!(!list()[0].schedule.enabled);
        let edited = update("s", input(at)).unwrap();
        assert_eq!(edited.next_run, Some(at));
        assert_eq!(edited.schedule.failed_attempts, 0);
        assert_eq!(edited.schedule.runs, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_one_time_run_is_retried_a_few_times() {
        let dir = std::env::temp_dir().join(format!("seeagents-retry-{}", uuid::Uuid::new_v4()));
        let mut now = Utc::now() + ChronoDuration::hours(1);
        persist(&dir.join(FILE), &[sched(When::Once { at: now }, now)]).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        for _ in 0..ONCE_MAX_RUNS {
            let s = claim("s", now, true).unwrap();
            finish_start(&s, true, Err("busy".into()), now).unwrap();
            now += ChronoDuration::minutes(ONCE_RETRY_MINUTES);
        }
        let s = &list()[0];
        assert_eq!(s.schedule.failed_attempts, ONCE_MAX_RUNS);
        assert_eq!((s.schedule.last_run, s.schedule.runs), (None, 0));
        assert!(!s.schedule.enabled, "gives up after the last try");
        assert_eq!(s.schedule.last_error.as_deref(), Some("busy"));
        // A manual "run now" that fails is not retried behind the user's back.
        set_enabled("s", true).unwrap();
        let manual = claim("s", now, false).unwrap();
        assert_eq!(manual.failed_attempts, 0);
        finish_start(&manual, false, Err("busy".into()), now).unwrap();
        assert!(list()[0].next_run.is_none());
        TEST_STORE.with(|c| c.set(None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn malformed_schedule_keeps_other_entries_and_the_original_bytes() {
        let dir = std::env::temp_dir().join(format!("seeagents-recover-{}", uuid::Uuid::new_v4()));
        let valid = sched(When::Interval { hours: 1 }, Utc::now());
        let raw = serde_json::to_vec(&serde_json::json!([{"invalid": true}, valid])).unwrap();
        crate::store::write_private(&dir.join(FILE), &raw).unwrap();
        let data = Store::load(&dir);
        assert_eq!(data.list.into_inner().unwrap(), [valid]);
        let backup = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .find(|e| e.file_name() != FILE)
            .unwrap();
        assert_eq!(std::fs::read(backup.path()).unwrap(), raw);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn timings_are_checked() {
        assert!(
            when_ok(&When::Daily {
                time: "25:00".into()
            })
            .is_err()
        );
        assert!(
            when_ok(&When::Weekly {
                days: vec![],
                time: "09:00".into()
            })
            .is_err()
        );
        assert!(
            when_ok(&When::Weekly {
                days: vec![7],
                time: "09:00".into()
            })
            .is_err()
        );
        assert!(when_ok(&When::Interval { hours: 0 }).is_err());
        assert!(when_ok(&When::Interval { hours: 200 }).is_err());
        assert!(
            when_ok(&When::Daily {
                time: "07:05".into()
            })
            .is_ok()
        );
    }

    #[test]
    fn duplicate_limit_continuation_returns_the_existing_schedule() {
        let dir = std::env::temp_dir().join(format!("seeagents-sched-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        let input = ScheduleInput {
            name: "Resume".into(),
            provider: ProviderKind::Claude,
            cwd: dir.display().to_string(),
            prompt: LIMIT_CONTINUE.into(),
            model: None,
            effort: None,
            fast: None,
            when: When::Once {
                at: Utc::now() + chrono::Duration::hours(1),
            },
            enabled: true,
            resume: Some(Resume {
                session_id: uuid::Uuid::new_v4().to_string(),
            }),
        };
        let first = create(input.clone()).unwrap();
        let second = create(ScheduleInput {
            when: When::Once {
                at: Utc::now() + chrono::Duration::hours(2),
            },
            ..input
        })
        .unwrap();
        assert_eq!(first.schedule.id, second.schedule.id);
        assert_eq!(first.next_run, second.next_run);
        assert_eq!(list().len(), 1);
        TEST_STORE.with(|c| c.set(None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_session_continued_elsewhere_withdraws_only_its_limit_continuation() {
        let dir = std::env::temp_dir().join(format!("seeagents-sched-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        let session = uuid::Uuid::new_v4().to_string();
        let at = Utc::now() + ChronoDuration::hours(1);
        let add = |prompt: &str, session: &str| {
            let input = ScheduleInput {
                name: "Resume".into(),
                provider: ProviderKind::Claude,
                cwd: dir.display().to_string(),
                prompt: prompt.into(),
                model: Some("opus".into()),
                // The default was chosen for the session.
                effort: Some(String::new()),
                fast: Some("fast".into()),
                when: When::Once { at },
                enabled: true,
                resume: Some(Resume {
                    session_id: session.into(),
                }),
            };
            create(input).unwrap().schedule
        };
        let mine = add(LIMIT_CONTINUE, &session);
        let written = add("Check the build", &session);
        let other = add(LIMIT_CONTINUE, &uuid::Uuid::new_v4().to_string());
        let choice = |s: &Schedule| [&s.model, &s.effort, &s.fast].map(|v| v.clone());
        assert_eq!(
            choice(&mine),
            ["opus", "", "fast"].map(|v| Some(v.to_owned()))
        );
        assert_eq!(written.effort, None, "says nothing elsewhere, as before");
        let get = |s: &Schedule| {
            let mut all = list().into_iter().map(|v| v.schedule);
            all.find(|x| x.id == s.id).unwrap()
        };

        withdraw_limit(ProviderKind::Claude, &session).unwrap();
        assert!(!get(&mine).enabled);
        assert_eq!(get(&mine).last_error.as_deref(), Some(ALREADY_CONTINUED));
        assert_eq!((get(&written), get(&other)), (written, other));
        assert!(claim(&mine.id, at, true).is_err());

        // The user can still run it, unless the work goes on elsewhere right then.
        let run = claim(&mine.id, at, false).unwrap();
        assert!(still_wanted(&mine.id));
        withdraw_limit(ProviderKind::Claude, &session).unwrap();
        assert!(!still_wanted(&mine.id));
        finish_start(&run, true, Err("Taken back".into()), at).unwrap();
        let end = get(&mine);
        assert_eq!(end.last_error.as_deref(), Some(ALREADY_CONTINUED));
        assert!(!end.enabled && end.claimed_at.is_none(), "not tried again");
        TEST_STORE.with(|c| c.set(None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn create_edit_and_persist() {
        let dir = std::env::temp_dir().join(format!("seeagents-sched-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        TEST_STORE.with(|c| c.set(Some(Box::leak(Box::new(Store::load(&dir))))));
        let input = |name: &str, when: When| ScheduleInput {
            name: name.into(),
            provider: ProviderKind::Claude,
            cwd: dir.display().to_string(),
            prompt: "Summarize yesterday's commits".into(),
            model: None,
            effort: None,
            fast: None,
            when,
            enabled: true,
            resume: None,
        };
        assert_eq!(
            create(ScheduleInput {
                prompt: " ".into(),
                ..input("x", When::Interval { hours: 2 })
            })
            .unwrap_err(),
            "bad_prompt"
        );
        assert_eq!(
            create(ScheduleInput {
                cwd: "/no/such/folder".into(),
                ..input("x", When::Interval { hours: 2 })
            })
            .unwrap_err(),
            "bad_folder"
        );
        let v = create(input(
            "morning",
            When::Daily {
                time: "09:00".into(),
            },
        ))
        .unwrap();
        assert!(v.next_run.is_some());
        let id = v.schedule.id.clone();
        let off = set_enabled(&id, false).unwrap();
        assert!(off.next_run.is_none());
        update(
            &id,
            input(
                "evening",
                When::Daily {
                    time: "21:00".into(),
                },
            ),
        )
        .unwrap();
        let saved: Vec<Schedule> =
            serde_json::from_str(&std::fs::read_to_string(dir.join(FILE)).unwrap()).unwrap();
        let mine = saved.iter().find(|s| s.id == id).unwrap();
        assert_eq!(mine.name, "evening");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let interval = When::Interval { hours: 2 };
        update(&id, input("interval", interval.clone())).unwrap();
        set_enabled(&id, false).unwrap();
        with(|list| {
            let s = list.iter_mut().find(|s| s.id == id).unwrap();
            s.last_run = Some(Utc::now() - chrono::Duration::hours(6));
            Ok(())
        })
        .unwrap();
        let before = Utc::now();
        let next = update(&id, input("interval", interval))
            .unwrap()
            .next_run
            .unwrap();
        assert!(next >= before + chrono::Duration::hours(2));
        delete(&id).unwrap();
        assert!(list().iter().all(|v| v.schedule.id != id));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn every_agent_can_be_scheduled_and_continued() {
        let dir = std::env::temp_dir();
        for provider in [
            ProviderKind::Claude,
            ProviderKind::Codex,
            ProviderKind::Antigravity,
        ] {
            let mut input = ScheduleInput {
                name: "n".into(),
                provider,
                cwd: dir.display().to_string(),
                prompt: "Continue".into(),
                model: None,
                effort: None,
                fast: None,
                when: When::Interval { hours: 2 },
                enabled: true,
                resume: Some(Resume {
                    session_id: "0ce8a27c-0ba9-4a46-925a-5b5971b52097".into(),
                }),
            };
            assert_eq!(validate(&input), Ok(()), "{provider:?} continuation");
            input.resume = None;
            assert_eq!(validate(&input), Ok(()), "{provider:?} new session");
        }
    }
}
