use crate::models::ProviderKind;

pub(crate) mod agy_models;
mod claude_models;
pub(crate) mod owned;
pub(crate) mod perm;
pub(crate) mod workdirs;
use chrono::{DateTime, Utc};
pub(crate) use owned::owns as owns_session;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

#[derive(Debug, Default)]
struct RunTracker {
    unnamed: usize,
    running: HashMap<String, bool>,
    pids: HashMap<String, u32>,
    cancelled: HashMap<String, bool>,
    last_error: HashMap<String, String>,
    error_at: HashMap<String, SystemTime>,
    legacy: HashMap<String, StopSender>,
}

fn run_tracker() -> &'static Mutex<RunTracker> {
    static TRACKER: OnceLock<Mutex<RunTracker>> = OnceLock::new();
    TRACKER.get_or_init(|| Mutex::new(RunTracker::default()))
}

/// Schedules use the same tracker as interactive turns, including legacy resumes.
/// Copy only active keys so we don't hold the tracker while consulting live state.
pub(crate) fn working_turns() -> usize {
    working_in(run_tracker())
}

fn working_in(tracker: &Mutex<RunTracker>) -> usize {
    let tracker = tracker.lock().unwrap_or_else(|e| e.into_inner());
    let unnamed = tracker.unnamed;
    let active: Vec<_> = tracker
        .running
        .iter()
        .filter(|(_, running)| **running)
        .map(|(key, _)| key.clone())
        .collect();
    drop(tracker);
    unnamed
        + active
            .iter()
            .filter(|key| !owned::live::waiting(key))
            .count()
}

/// Count work without a session key until it registers or exits, including cancellation.
pub(crate) struct UnnamedTurn(());

impl UnnamedTurn {
    pub(crate) fn start() -> Self {
        run_tracker()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unnamed += 1;
        Self(())
    }
}

impl Drop for UnnamedTurn {
    fn drop(&mut self) {
        run_tracker()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unnamed -= 1;
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub resume_id: Option<String>,
    pub provider: ProviderKind,
    pub provider_name: String,
    pub title: String,
    pub project: Option<String>,
    pub cwd: Option<String>,
    pub last_user_message: Option<String>,
    pub last_assistant_message: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub status: String, // "active" (<3m) | "recent" (<30m) | "idle"
    pub message_count: usize,
    pub model: Option<String>,
    pub native_app: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionMessage {
    pub role: String, // "user" | "assistant"
    pub text: String,
    pub timestamp: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionDetail {
    pub summary: SessionSummary,
    pub messages: Vec<SessionMessage>,
    pub active_run: bool,
    pub last_run_error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SendSessionPromptReq {
    pub provider: ProviderKind,
    pub session_id: String,
    #[serde(default)]
    pub resume_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    pub prompt: String,
    #[serde(default = "default_true")]
    pub auto_send: bool,
    /// Model for this turn (`--model` / `-m`). None = the session's own. Empty: Claude's
    /// default was chosen.
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning effort for this turn (`--effort` / `model_reasoning_effort`). None and
    /// empty as for `model`.
    #[serde(default)]
    pub effort: Option<String>,
    /// Fast mode: Claude `fast`, Codex a service tier id (`priority`, `ultrafast`).
    /// Empty: standard speed. None = as the session runs.
    #[serde(default)]
    pub fast: Option<String>,
    /// `live`: hand the message to the program that has the session open (Codex
    /// queue, or paste into the Claude window). Default: resume it with the CLI here
    /// (which forks the conversation if something else is writing it).
    #[serde(default)]
    pub route: Option<String>,
    /// Claude: continue as a new branch of the conversation (`--fork-session`); the
    /// original session stays as it was.
    #[serde(default)]
    pub fork: bool,
    /// With `fork`: branch before this point of the conversation (a rewind; Claude
    /// `--resume-session-at`, Codex `lastTurnId`).
    #[serde(default)]
    pub resume_at: Option<String>,
    /// Claude: join the running turn even when it runs with other settings (otherwise
    /// refused as `turn_settings_differ`). How it goes out, not what is sent: a receipt
    /// does not tell the two apart.
    #[serde(default, skip_serializing)]
    pub join: bool,
    /// Claude: send now though the settings need a new process, which ends the background
    /// tasks running in the present one (otherwise refused as `background_tasks_running`).
    /// Like `join`, not part of what is sent.
    #[serde(default, skip_serializing)]
    pub end_tasks: bool,
    /// From a paired phone (set by `remote`): permissions nobody picked for the session
    /// are the asking ones, not what the CLI's own configuration says.
    #[serde(default, skip_serializing)]
    pub from_phone: bool,
}

/// A model or effort name is passed to the CLI as one argument: letters, digits
/// and `.-_:[]@` only, so nothing can turn it into another option or a shell word.
fn clean_choice(raw: Option<&str>) -> Option<String> {
    let v = raw?.trim();
    let ok = !v.is_empty()
        && v.len() <= 80
        && !v.starts_with('-')
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_:[]@".contains(c));
    ok.then(|| v.to_owned())
}

/// `--model X --effort Y` (Claude) or `-m X -c model_reasoning_effort="Y"` (Codex).
pub(crate) fn model_args(
    provider: ProviderKind,
    model: Option<&str>,
    effort: Option<&str>,
    fast: Option<&str>,
) -> Vec<String> {
    let mut out = Vec::new();
    let model = clean_choice(model);
    let effort = clean_choice(effort);
    let fast = clean_choice(fast);
    match provider {
        ProviderKind::Claude => {
            if let Some(m) = model {
                out.extend(["--model".to_owned(), m]);
            }
            if let Some(e) = effort {
                out.extend(["--effort".to_owned(), e]);
            }
            if fast.is_some() {
                out.extend(["--settings".to_owned(), r#"{"fastMode":true}"#.to_owned()]);
            }
        }
        ProviderKind::Codex => {
            if let Some(m) = model {
                out.extend(["-m".to_owned(), m]);
            }
            if let Some(e) = effort {
                out.extend(["-c".to_owned(), format!("model_reasoning_effort=\"{e}\"")]);
            }
            if let Some(tier) = fast {
                out.extend(["-c".to_owned(), format!("service_tier=\"{tier}\"")]);
            }
        }
        // `agy` has no fast mode. A model picked with a level is the listed slug
        // (`gemini-4-neon` + `high` → `gemini-4-neon-high`).
        ProviderKind::Antigravity => {
            let (model, joined) = match model {
                Some(m) => {
                    let (slug, joined) =
                        agy_models::slug(&m, effort.as_deref(), &agy_models::known());
                    (Some(slug), joined)
                }
                None => (None, false),
            };
            if let Some(m) = model {
                out.extend(["--model".to_owned(), m]);
            }
            if let Some(e) = effort.filter(|_| !joined) {
                out.extend(["--effort".to_owned(), e]);
            }
        }
    }
    out
}

/// Model, effort and service tier of a Codex app-server turn, checked like `model_args`,
/// with the session's permission picks (already `perm::clean`).
fn codex_choice(
    model: &Option<String>,
    effort: &Option<String>,
    fast: &Option<String>,
    picks: &perm::Picks,
) -> owned::codex::Choice {
    let policy = perm::codex_policy(picks);
    owned::codex::Choice {
        model: clean_choice(model.as_deref()),
        effort: clean_choice(effort.as_deref()),
        // Empty: standard speed was chosen, which clears the one set before.
        service_tier: match fast.as_deref().map(str::trim) {
            Some("") => Some(String::new()),
            fast => clean_choice(fast),
        },
        approval: policy.approval,
        reviewer: policy.reviewer,
        sandbox: policy.sandbox,
    }
}

/// Model and thinking level of an Antigravity ACP conversation, checked like
/// `model_args`, with the session's permission mode.
fn acp_choice(
    model: &Option<String>,
    effort: &Option<String>,
    picks: &perm::Picks,
) -> owned::acp::Choice {
    let (mode, skip_permissions) = perm::agy_mode(picks);
    let effort = clean_choice(effort.as_deref());
    // A model picked with a level is the listed slug; the level then is not set apart.
    let (model, joined) = match clean_choice(model.as_deref()) {
        Some(m) => {
            let (slug, joined) = agy_models::slug(&m, effort.as_deref(), &agy_models::known());
            (Some(slug), joined)
        }
        None => (None, false),
    };
    owned::acp::Choice {
        model,
        effort: effort.filter(|_| !joined),
        mode,
        skip_permissions,
    }
}

/// Prefer the canonical session policy, falling back to its verified legacy file id.
pub(crate) fn session_picks(provider: ProviderKind, canonical: &str, legacy: &str) -> perm::Picks {
    let p = perm::get(provider, canonical);
    if p.is_empty() && canonical != legacy {
        perm::get(provider, legacy)
    } else {
        p
    }
}

/// A session's permission picks (`GET`/`POST /api/sessions/{provider}/{id}/permission-mode`).
#[derive(Debug, Serialize)]
pub struct PermissionState {
    pub picks: perm::Picks,
    /// After a change: `now` (the running process switched) or `next_turn` (the next
    /// message runs with it, restarting the process when the mode needs that).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applies: Option<&'static str>,
}

#[derive(Debug, Deserialize)]
pub struct SetPermissionReq {
    pub picks: perm::Picks,
}

pub fn permission_state(provider: ProviderKind, id: &str) -> Result<PermissionState, String> {
    if !is_session_id(id) {
        return Err("Invalid session id".into());
    }
    // This synchronous API also runs on the server's multithreaded runtime.
    // Let Tokio replace the worker during a Codex transcript lookup.
    let lookup = || recorded_session_id(provider, id);
    let recorded = if provider == ProviderKind::Codex
        && tokio::runtime::Handle::try_current()
            .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(lookup)
    } else {
        lookup()
    }?;
    Ok(PermissionState {
        picks: session_picks(provider, &recorded, id),
        applies: None,
    })
}

/// Pick permission modes for a session, switching its running process at once when
/// the CLI can (Claude `set_permission_mode`, Antigravity ACP `mode`). Codex takes
/// them with its next turn.
pub async fn set_permission_mode(
    provider: ProviderKind,
    id: &str,
    req: SetPermissionReq,
) -> Result<PermissionState, String> {
    if !is_session_id(id) {
        return Err("Invalid session id".into());
    }
    let new = perm::clean(provider, &req.picks)?;
    if new.is_empty() {
        return Err("No permission mode given".into());
    }
    let session_id = id.to_owned();
    let (all, recorded) = tokio::task::spawn_blocking(move || {
        let recorded = recorded_session_id(provider, &session_id)?;
        let all = perm::set_with_legacy(provider, &recorded, &session_id, new)?;
        Ok::<_, String>((all, recorded))
    })
    .await
    .map_err(|e| e.to_string())??;
    let now = match provider {
        ProviderKind::Claude => match perm::claude_mode(&all) {
            Some(m) => owned::stream::set_claude_mode(&recorded, m).await,
            None => false,
        },
        ProviderKind::Antigravity => {
            let (mode, skip) = perm::agy_mode(&all);
            owned::acp::set_permission(&recorded, mode, skip).await
        }
        ProviderKind::Codex => false,
    };
    Ok(PermissionState {
        picks: all,
        applies: Some(if now { "now" } else { "next_turn" }),
    })
}

#[derive(Debug, Serialize)]
pub struct SendSessionPromptResp {
    pub ok: bool,
    pub mode: String, // "native_cli" | "native_app" | "owned" | ...
    pub target: String,
    pub auto_sent: bool,
    pub hint: Option<String>,
    /// The session the message went to when it differs from the one asked for
    /// (a fork): the pane switches to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct StopSessionRunReq {
    pub provider: ProviderKind,
    pub session_id: String,
}

#[derive(Debug, Serialize)]
pub struct StopSessionRunResp {
    pub ok: bool,
    pub stopped: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StartNewSessionReq {
    pub provider: ProviderKind,
    #[serde(default)]
    pub cwd: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub fast: Option<String>,
    /// Start in a new git worktree on this new branch (next to the repository).
    #[serde(default)]
    pub worktree: Option<String>,
    /// The branch, tag or commit the new worktree starts from (default `HEAD`).
    #[serde(default)]
    pub worktree_base: Option<String>,
    /// Permission modes to start with (`perm`); none: as the CLI runs without one.
    #[serde(default)]
    pub permission: Option<perm::Picks>,
    /// Run on this account's profile (`profiles`); none: the CLI's default login.
    #[serde(default)]
    pub account: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StartNewSessionResp {
    pub ok: bool,
    pub provider: ProviderKind,
    pub cwd: String,
    pub hint: Option<String>,
    /// The new session's id when it is known at once (Claude): the UI opens it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct OpenNativeAppReq {
    pub provider: ProviderKind,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub app_override: Option<String>,
    #[serde(default)]
    pub resume_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default = "default_true")]
    pub auto_paste: bool,
    #[serde(default = "default_true")]
    pub auto_send: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct OpenNativeAppResp {
    pub ok: bool,
    pub app_opened: String,
    pub deep_linked: bool,
    pub copied_prompt: bool,
    pub auto_pasted: bool,
    pub auto_sent: bool,
    pub paste_hint: Option<String>,
}

/// Fast streaming line visitor:
/// - In `full_scan` mode (or files <= head + tail), streams every line with a 256KB BufReader
///   and runs a cheap pre-filter before any JSON parsing (handles 80MB files in ~15ms).
/// - In summary mode on huge files (> 4MB), reads head + tail windows to stay ultra-fast.
fn visit_matching_lines<F, P>(
    path: &Path,
    full_scan: bool,
    head_bytes: usize,
    tail_bytes: usize,
    mut predicate: P,
    mut on_line: F,
) where
    P: FnMut(&str) -> bool,
    F: FnMut(&str),
{
    let Ok(mut f) = File::open(path) else {
        return;
    };
    let Ok(meta) = f.metadata() else {
        return;
    };
    let len = meta.len() as usize;
    if len == 0 {
        return;
    }

    if full_scan || len <= head_bytes + tail_bytes {
        let mut reader = BufReader::with_capacity(256 * 1024, f);
        let mut buf = Vec::with_capacity(8192);
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf);
                    if predicate(&line) {
                        on_line(&line);
                    }
                }
                Err(_) => break,
            }
        }
        return;
    }

    // Large file summary mode: scan head window + tail window
    let mut head_buf = vec![0u8; head_bytes];
    let head_n = f.read(&mut head_buf).unwrap_or(0);
    head_buf.truncate(head_n);
    let head_str = String::from_utf8_lossy(&head_buf);
    let mut head_lines: Vec<&str> = head_str.lines().collect();
    if !head_lines.is_empty() {
        head_lines.pop(); // drop potentially partial trailing line
    }
    for line in head_lines {
        if predicate(line) {
            on_line(line);
        }
    }

    let tail_start = (len - tail_bytes) as u64;
    if f.seek(SeekFrom::Start(tail_start)).is_ok() {
        let mut tail_buf = Vec::with_capacity(tail_bytes);
        if f.read_to_end(&mut tail_buf).is_ok() {
            let tail_str = String::from_utf8_lossy(&tail_buf);
            for line in tail_str.lines().skip(1) {
                if predicate(line) {
                    on_line(line);
                }
            }
        }
    }
}

fn system_time_to_utc(t: SystemTime) -> DateTime<Utc> {
    DateTime::<Utc>::from(t)
}

fn last_message_timestamp(messages: &[SessionMessage], fallback: SystemTime) -> DateTime<Utc> {
    for msg in messages.iter().rev() {
        if let Some(ts) = msg.timestamp.as_deref()
            && let Ok(dt) = DateTime::parse_from_rfc3339(ts)
        {
            return dt.with_timezone(&Utc);
        }
    }
    system_time_to_utc(fallback)
}

fn read_tail_lines(path: &Path, tail_bytes: usize) -> Vec<String> {
    let Ok(mut f) = File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = f.metadata() else {
        return Vec::new();
    };
    let len = meta.len() as usize;
    if len == 0 {
        return Vec::new();
    }
    let start = len.saturating_sub(tail_bytes) as u64;
    if f.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::with_capacity(len.min(tail_bytes));
    if f.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let raw = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = raw.lines().map(str::to_owned).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0); // drop potentially split first line
    }
    lines
}

/// Accurate Live detection: checks the actual JSONL turn lifecycle tail (not blind file mtime!)
/// so metadata writes (`relocated`, `cost-state`, `thread_settings_applied`) or completed turns
/// (`end_turn`, `stop_hook_summary`, `task_complete`, `ERROR_MESSAGE`) are NEVER falsely marked Live.
fn detect_is_live(
    provider: ProviderKind,
    path: &Path,
    mtime: SystemTime,
    last_msg_at: DateTime<Utc>,
    active_run: bool,
) -> bool {
    if active_run {
        return true;
    }
    let now = Utc::now();
    let mtime_age_secs = (now - system_time_to_utc(mtime)).num_seconds();
    let msg_age_secs = (now - last_msg_at).num_seconds();

    // Fast path: if the file hasn't been touched in >2m, it's not live.
    if mtime_age_secs > 120 {
        return false;
    }
    // The turn entry deciding liveness must be from the last 5m. Use its own timestamp:
    // a turn that only runs tools adds no chat message, so `last_msg_at` alone goes stale.
    let recent = |obj: &Value| {
        let entry_age = obj
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| (now - t.with_timezone(&Utc)).num_seconds());
        entry_age.map_or(msg_age_secs, |a| a.min(msg_age_secs)) <= 300
    };

    let tail = read_tail_lines(path, 16 * 1024);
    match provider {
        ProviderKind::Claude => {
            // Walk backwards skipping housekeeping metadata entries
            for line in tail.iter().rev() {
                let Ok(obj) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let kind = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if matches!(
                    kind,
                    "" | "relocated"
                        | "cost-state"
                        | "last-prompt"
                        | "atis-latch"
                        | "tools-used"
                        | "data-flow-records"
                        | "file-history-snapshot"
                        | "attachment"
                        | "api-request-blob"
                ) {
                    continue;
                }
                if kind == "system" {
                    let sub = obj.get("subtype").and_then(|v| v.as_str()).unwrap_or("");
                    if matches!(sub, "stop_hook_summary" | "turn_duration") {
                        return false;
                    }
                    continue;
                }
                if kind == "assistant" {
                    let stop = obj
                        .get("message")
                        .and_then(|m| m.get("stop_reason"))
                        .and_then(|v| v.as_str());
                    if matches!(stop, Some("end_turn" | "stop_sequence" | "max_tokens")) {
                        return false;
                    }
                    // tool_use or streaming (None) -> active if very recent
                    return mtime_age_secs <= 90 && recent(&obj);
                }
                if matches!(kind, "api-request" | "user" | "progress") {
                    return mtime_age_secs <= 90 && recent(&obj);
                }
            }
            false
        }
        ProviderKind::Codex => {
            for line in tail.iter().rev() {
                let Ok(obj) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let kind = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let ptype = obj
                    .get("payload")
                    .and_then(|p| p.get("type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if matches!(kind, "token_usage_record" | "turn_context" | "session_meta")
                    || matches!(
                        ptype,
                        "token_count" | "thread_settings_applied" | "rate_limits"
                    )
                {
                    continue;
                }
                if matches!(ptype, "task_complete" | "turn_aborted") {
                    return false;
                }
                if kind == "response_item"
                    && ptype == "message"
                    && obj
                        .get("payload")
                        .and_then(|p| p.get("phase"))
                        .and_then(|v| v.as_str())
                        == Some("final_answer")
                {
                    return false;
                }
                return mtime_age_secs <= 90 && recent(&obj);
            }
            false
        }
        ProviderKind::Antigravity => {
            for line in tail.iter().rev() {
                let Ok(obj) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let kind = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if kind.is_empty() {
                    continue;
                }
                if kind == "ERROR_MESSAGE" {
                    return false;
                }
                if matches!(kind, "USER_INPUT" | "GENERIC") {
                    return mtime_age_secs <= 60 && recent(&obj);
                }
                if kind == "PLANNER_RESPONSE" {
                    // Only considered live while actively writing (<=15s)
                    return mtime_age_secs <= 15 && recent(&obj);
                }
            }
            false
        }
    }
}

fn compute_status(updated_at: DateTime<Utc>, is_live: bool) -> String {
    if is_live {
        return "active".into();
    }
    let mins = (Utc::now() - updated_at).num_minutes();
    if mins <= 30 {
        "recent".into()
    } else {
        "idle".into()
    }
}

fn clean_snippet(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut s: String = trimmed.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}

/// A `!` shell command attached to a message (Claude Code's own format, also used by
/// the composer): the command, its output and whether it exited non-zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellRun {
    pub command: String,
    pub output: String,
    pub failed: bool,
}

/// Split the `<bash-input>` / `<bash-stdout>` / `<bash-stderr>` / `(exit code N)` blocks
/// out of a user text: the shell runs in order, and the person's own words around them.
pub(crate) fn split_shell_runs(text: &str) -> (Vec<ShellRun>, String) {
    fn take<'a>(s: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
        let open = format!("<{name}>");
        let close = format!("</{name}>");
        let body = s.trim_start().strip_prefix(open.as_str())?;
        let end = body.find(close.as_str())?;
        Some((&body[..end], &body[end + close.len()..]))
    }
    let unescape = |s: &str| {
        s.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&amp;", "&")
    };
    let mut runs = Vec::new();
    let mut words = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<bash-input>") {
        words.push_str(&rest[..start]);
        let Some((command, mut after)) = take(&rest[start..], "bash-input") else {
            words.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let mut output = Vec::new();
        for name in ["bash-stdout", "bash-stderr"] {
            if let Some((body, next)) = take(after, name) {
                if !body.trim().is_empty() {
                    output.push(unescape(body.trim()));
                }
                after = next;
            }
        }
        let mut failed = false;
        let trimmed = after.trim_start();
        if let Some(code) = trimmed.strip_prefix("(exit code ")
            && let Some(end) = code.find(')')
        {
            failed = code[..end].trim() != "0";
            after = &code[end + 1..];
        }
        runs.push(ShellRun {
            command: unescape(command.trim()),
            output: output.join("\n"),
            failed,
        });
        rest = after;
    }
    words.push_str(rest);
    (runs, words.trim().to_owned())
}

/// Claude Code records a stop as user text ("[Request interrupted by user for tool
/// use]"), sometimes followed by the person's next message in the same record. Returns
/// the person's own words after the marker (empty for a bare stop), or `None` when the
/// text is not a stop.
pub(crate) fn after_interruption(text: &str) -> Option<&str> {
    let rest = text
        .trim_start()
        .strip_prefix("[Request interrupted by user")?;
    let end = rest.find(']')?;
    Some(rest[end + 1..].trim())
}

/// What a "user" turn should show in a transcript: the person's own words with injected
/// blocks (system reminders, command wrappers, pasted-content tags) removed, or `None` when
/// the whole turn is machine text the agent injected (task notifications, AGENTS.md, …).
pub(crate) fn visible_user_text(raw: &str) -> Option<String> {
    let cleaned = strip_user_request_tags(after_interruption(raw).unwrap_or(raw));
    if is_boilerplate_user_text(&cleaned) {
        None
    } else {
        Some(cleaned)
    }
}

fn is_boilerplate_user_text(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    t.starts_with("# AGENTS.md instructions")
        || t.starts_with("<environment_context>")
        || t.starts_with("<permissions instructions>")
        || t.starts_with("<INSTRUCTIONS>")
        || t.starts_with("<CONTEXT_SUMMARY>")
        || t.starts_with("<local-command-caveat>")
        || t.starts_with("<local-command-stdout>")
        || t.starts_with("<command-name>")
        || t.starts_with("<command-message>")
        || t.starts_with("<system-reminder>")
        || t.starts_with("<artifact-content-authored-by-others")
        || t.starts_with("This session is being continued from a previous conversation")
        || t.starts_with("<task-notification>")
        || t.starts_with("<send_user_message_question_reply>")
        || t.starts_with("<codex_internal_context")
        || t.starts_with("<external_codex_apps_open_page")
        || t.starts_with("<recommended_plugins")
        || t.starts_with("Base directory for this skill:")
        || t.starts_with("The following is a <SYSTEM_MESSAGE>")
}

fn strip_tag_block(input: &str, open_prefix: &str, close_tag: &str) -> String {
    let mut s = input.to_owned();
    while let Some(start) = s.find(open_prefix) {
        if let Some(rel_end) = s[start..].find(close_tag) {
            let end = start + rel_end + close_tag.len();
            s.replace_range(start..end, " ");
        } else {
            s.truncate(start);
            break;
        }
    }
    s
}

/// What follows the first `close` (nothing when the block never ends).
fn after_block<'a>(text: &'a str, close: &str) -> &'a str {
    text.split_once(close).map_or("", |(_, rest)| rest)
}

/// Claude Code records a slash command as `<command-name>`, `<command-message>` and
/// `<command-args>`, in any order: the command as it was typed, or nothing when it had no
/// arguments (`/clear`). Any other text is returned as it is.
fn typed_command(text: String) -> String {
    let (mut name, mut args) = ("", "");
    let mut rest = text.trim_start();
    let whole = rest;
    while let Some((tag, after)) = rest
        .strip_prefix("<command-")
        .and_then(|r| r.split_once('>'))
        .filter(|(tag, _)| matches!(*tag, "name" | "message" | "args"))
    {
        let close = format!("</command-{tag}>");
        let (body, next) = after.split_once(&close).unwrap_or((after, ""));
        match tag {
            "name" => name = body.trim(),
            "args" => args = body.trim(),
            _ => {}
        }
        rest = next.trim_start();
    }
    if rest.len() == whole.len() {
        return text;
    }
    let command = match (name, args) {
        (_, "") => String::new(),
        ("", args) => args.to_owned(),
        (name, args) => format!("/{} {args}", name.trim_start_matches('/')),
    };
    format!("{command}\n{rest}").trim().to_owned()
}

fn strip_user_request_tags(raw: &str) -> String {
    // `!` shell runs attached to a message are not the person's words.
    let mut s = if raw.contains("<bash-input>") {
        split_shell_runs(raw).1
    } else {
        raw.trim().to_owned()
    };
    if let Some(start) = s.find("<USER_REQUEST>") {
        let after = &s[start + "<USER_REQUEST>".len()..];
        if let Some(end) = after.find("</USER_REQUEST>") {
            s = after[..end].trim().to_owned();
        } else if let Some((asked, _)) = after
            .split_once("<truncated ")
            .filter(|(_, cut)| cut.contains("</ADDITIONAL_METADATA>"))
        {
            // Antigravity cuts the middle out of a long record, the closing tag too: what
            // follows the cut runs on into its own notes.
            s = format!("{} …", asked.trim());
        } else {
            s = after.trim().to_owned();
        }
    }
    if let Some(idx) = s.find("<ADDITIONAL_METADATA>") {
        s = s[..idx].trim().to_owned();
    }
    // Strip Codex / Claude injected XML blocks
    s = strip_tag_block(
        &s,
        "<external_codex_apps_open_page",
        "</external_codex_apps_open_page>",
    );
    s = strip_tag_block(&s, "<recommended_plugins", "</recommended_plugins>");
    s = strip_tag_block(&s, "<system-reminder>", "</system-reminder>");
    // Only in front: further on, the same tags are the person's own words.
    for (open, close) in [
        ("<artifact-view-context", "</artifact-view-context>"),
        ("<side-sessions-event", "</side-sessions-event>"),
        ("<ci-monitor-event", "</ci-monitor-event>"),
        ("<fork-boilerplate", "</fork-boilerplate>"),
    ] {
        if s.trim_start().starts_with(open) {
            s = after_block(&s, close).trim().to_owned();
        }
    }
    s = typed_command(s);
    // A scheduled run: the tag holds what it was asked to do.
    if let Some((_, task)) = s
        .trim_start()
        .strip_prefix("<scheduled-task")
        .and_then(|rest| rest.split_once('>'))
    {
        s = task.replacen("</scheduled-task>", "", 1).trim().to_owned();
    }
    // Unwrap <pasted_content ...>...</pasted_content ...> keeping the real user text inside
    for tag in ["<pasted_content", "</pasted_content"] {
        while let Some(start) = s.find(tag) {
            let Some(gt) = s[start..].find('>') else {
                break;
            };
            s.replace_range(start..start + gt + 1, "");
        }
    }
    s.trim().to_owned()
}

fn project_basename(cwd: Option<&str>) -> Option<String> {
    cwd.and_then(|c| {
        if c.contains("/scratch-workspaces/") {
            return Some("Claude Scratch".to_owned());
        }
        Path::new(c)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
    })
}

fn extract_content_text(val: &Value, is_user: bool) -> Option<String> {
    if let Some(s) = val.as_str() {
        let cleaned = if is_user {
            strip_user_request_tags(s)
        } else {
            s.trim().to_owned()
        };
        if cleaned.is_empty() || (is_user && is_boilerplate_user_text(&cleaned)) {
            return None;
        }
        return Some(cleaned);
    }
    if let Some(arr) = val.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if matches!(item_type, "tool_use" | "tool_result" | "thinking") {
                continue;
            }
            if let Some(txt) = item.get("text").and_then(|v| v.as_str()) {
                let cleaned = if is_user {
                    strip_user_request_tags(txt)
                } else {
                    txt.trim().to_owned()
                };
                if cleaned.is_empty() {
                    continue;
                }
                if is_user && is_boilerplate_user_text(&cleaned) {
                    continue;
                }
                parts.push(cleaned);
            }
        }
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

// ============================================================
// 1. OpenAI Codex (~/.codex/sessions/YYYY/MM/DD/*.jsonl)
// ============================================================

/// Fast 1-line peek to exclude Codex internal subagent worker rollouts (thread_source == "subagent")
fn is_codex_subagent_file(path: &Path) -> bool {
    let Ok(f) = File::open(path) else {
        return false;
    };
    let mut reader = BufReader::new(f);
    let mut first_line = String::new();
    if reader.read_line(&mut first_line).unwrap_or(0) == 0 {
        return false;
    }
    let Ok(obj) = serde_json::from_str::<Value>(&first_line) else {
        return false;
    };
    if obj.get("type").and_then(|v| v.as_str()) != Some("session_meta") {
        return false;
    }
    let Some(payload) = obj.get("payload") else {
        return false;
    };
    if payload.get("thread_source").and_then(|v| v.as_str()) == Some("subagent") {
        return true;
    }
    if payload
        .get("source")
        .and_then(|v| v.as_object())
        .is_some_and(|m| m.contains_key("subagent"))
    {
        return true;
    }
    false
}

fn collect_codex_files(id: Option<&str>) -> impl Iterator<Item = (PathBuf, SystemTime)> {
    let mut files = Vec::new();
    let roots = crate::board::Roots::from_home();
    for root in roots
        .codex_sessions
        .iter()
        .chain(&roots.extra_codex_sessions)
    {
        collect_jsonl_recursive(root, 4, id, &mut files);
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.1));

    files
        .into_iter()
        .filter(|(path, _)| !is_codex_subagent_file(path))
}

fn collect_jsonl_recursive(
    dir: &Path,
    depth: usize,
    id: Option<&str>,
    out: &mut Vec<(PathBuf, SystemTime)>,
) {
    if depth == 0 {
        return;
    }
    // At the leaves (day directories or Claude projects), an exact lookup
    // needs only one stat even if the directory has thousands of transcripts.
    if depth == 1
        && let Some(id) = id
    {
        let path = dir.join(format!("{id}.jsonl"));
        if let Ok(meta) = fs::metadata(&path)
            && meta.is_file()
            && let Ok(mtime) = meta.modified()
        {
            out.push((path, mtime));
        }
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if id.is_some()
            && entry.file_type().is_ok_and(|ty| ty.is_file())
            && path.file_stem().and_then(|s| s.to_str()) != id
        {
            continue;
        }
        if path.is_dir() {
            collect_jsonl_recursive(&path, depth - 1, id, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            && id.is_none_or(|id| path.file_stem().and_then(|s| s.to_str()) == Some(id))
            && let Ok(meta) = entry.metadata()
            && let Ok(mtime) = meta.modified()
        {
            out.push((path, mtime));
        }
    }
}

fn codex_session_id_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_owned()
}

/// Readers share a snapshot, including an empty one, until its TTL expires.
struct DesktopIndex<T>(Mutex<Option<(std::time::Instant, Arc<T>)>>);

impl<T> DesktopIndex<T> {
    const fn new() -> Self {
        Self(Mutex::new(None))
    }

    fn snapshot(&self, ttl: std::time::Duration, load: impl FnOnce() -> T) -> Arc<T> {
        let mut index = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, map)) = index.as_ref()
            && at.elapsed() < ttl
        {
            return Arc::clone(map);
        }
        let map = Arc::new(load());
        *index = Some((std::time::Instant::now(), Arc::clone(&map)));
        map
    }
}

/// The session index is updated independently of the rollout. Prefer its most
/// recent nonempty name for each id; fall back to the read-only SQLite name.
fn read_codex_index_titles(path: &Path) -> HashMap<String, String> {
    let Ok(file) = File::open(path) else {
        return HashMap::new();
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut titles = HashMap::<String, (Option<DateTime<Utc>>, String)>::new();
    use crate::board::transcript::{CappedLine, read_line_capped};
    while let Ok(Some(record)) = read_line_capped(&mut reader, &mut line, 1024 * 1024) {
        match record {
            CappedLine::Complete(_) => {}
            CappedLine::Oversized(_) => continue,
            CappedLine::Partial { .. } => break,
        }
        let Ok(value) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = value
            .get("thread_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
        else {
            continue;
        };
        let updated = value
            .get("updated_at")
            .and_then(Value::as_str)
            .and_then(|stamp| DateTime::parse_from_rfc3339(stamp).ok())
            .map(|stamp| stamp.with_timezone(&Utc));
        if titles
            .get(id)
            .is_none_or(|(previous, _)| updated >= *previous)
        {
            let title = crate::board::format_title(name);
            if !title.is_empty() {
                titles.insert(id.to_owned(), (updated, title));
            }
        }
    }
    titles
        .into_iter()
        .map(|(id, (_, title))| (id, title))
        .collect()
}

type CodexTitleIndex = DesktopIndex<HashMap<String, String>>;
fn codex_title_cache() -> &'static Mutex<HashMap<PathBuf, Arc<CodexTitleIndex>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<CodexTitleIndex>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_codex_desktop_titles(root: &Path) -> Arc<HashMap<String, String>> {
    let cache = codex_title_cache();
    let index = {
        let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= 64 && !map.contains_key(root) {
            map.clear();
        }
        Arc::clone(
            map.entry(root.to_owned())
                .or_insert_with(|| Arc::new(CodexTitleIndex::new())),
        )
    };
    index.snapshot(std::time::Duration::from_secs(15), || {
        let mut titles: HashMap<_, _> = read_codex_thread_titles(&root.join("state_5.sqlite"))
            .into_iter()
            .filter_map(|(id, name)| {
                let clean = crate::board::format_title(&name);
                (!clean.is_empty()).then(|| (id.trim().to_owned(), clean))
            })
            .collect();
        titles.extend(read_codex_index_titles(&root.join("session_index.jsonl")));
        titles
    })
}

/// Read `threads(id, name)` with the bundled SQLite (no `/usr/bin/sqlite3`, works on Windows).
/// `immutable=1` guarantees SQLite never creates `-wal`/`-shm`/journal files next to
/// Codex's database; the trade-off is that titles still sitting in the WAL are not seen yet.
pub(crate) fn read_codex_thread_titles(db: &Path) -> Vec<(String, String)> {
    use rusqlite::{Connection, OpenFlags};
    let Ok(mut uri) = url::Url::from_file_path(db) else {
        return Vec::new();
    };
    uri.set_query(Some("mode=ro&immutable=1"));
    let Ok(conn) = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn
        .prepare("SELECT id, name FROM threads WHERE name IS NOT NULL AND length(trim(name)) > 0")
    else {
        return Vec::new();
    };
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    });
    match rows {
        Ok(rows) => rows.flatten().collect(),
        Err(_) => Vec::new(),
    }
}

/// Resolve titles from the same Codex home that contains the rollout, including
/// CODEX_HOME and additional session roots.
pub(crate) fn codex_title_for_path(path: &Path, session_id: &str) -> Option<String> {
    let root = path
        .ancestors()
        .find(|p| p.file_name().is_some_and(|name| name == "sessions"))
        .and_then(Path::parent)
        .map(Path::to_owned)
        .or_else(|| {
            std::env::var_os("CODEX_HOME")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")))?;
    load_codex_desktop_titles(&root).get(session_id).cloned()
}

/// Official Claude Desktop title for a CLI session id, when the index has one.
pub(crate) fn claude_desktop_title(cli_session_id: &str) -> Option<String> {
    load_claude_desktop_index()
        .get(cli_session_id)
        .and_then(|m| m.title.clone())
}

fn parse_codex_file(path: &Path, mtime: SystemTime, detail_mode: bool) -> Option<SessionDetail> {
    let mut cwd: Option<String> = None;
    let mut resume_id: Option<String> = None;
    let mut originator: Option<String> = None;
    let mut messages: Vec<SessionMessage> = Vec::new();

    visit_matching_lines(
        path,
        detail_mode,
        256 * 1024,
        3 * 1024 * 1024,
        |line| {
            line.contains("\"session_meta\"")
                || (line.contains("\"response_item\"")
                    && (line.contains("\"user\"") || line.contains("\"assistant\"")))
                || line.contains("\"user_message\"")
        },
        |line| {
            let Ok(obj) = serde_json::from_str::<Value>(line) else {
                return;
            };
            let kind = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let ts = obj
                .get("timestamp")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let Some(payload) = obj.get("payload") else {
                return;
            };

            if kind == "session_meta" {
                if cwd.is_none() {
                    cwd = payload
                        .get("cwd")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                }
                if resume_id.is_none() {
                    resume_id = payload
                        .get("id")
                        .or_else(|| payload.get("session_id"))
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                }
                if originator.is_none() {
                    originator = payload
                        .get("originator")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                }
            } else if kind == "response_item"
                && payload.get("type").and_then(|v| v.as_str()) == Some("message")
            {
                let role = payload.get("role").and_then(|v| v.as_str()).unwrap_or("");
                if role != "user" && role != "assistant" {
                    return;
                }
                let is_user = role == "user";
                if let Some(content) = payload
                    .get("content")
                    .and_then(|c| extract_content_text(c, is_user))
                {
                    messages.push(SessionMessage {
                        role: role.to_owned(),
                        text: content,
                        timestamp: ts,
                        model: None,
                    });
                }
            } else if kind == "event_msg"
                && payload.get("type").and_then(|v| v.as_str()) == Some("user_message")
                && let Some(raw) = payload.get("message").and_then(|v| v.as_str())
            {
                let cleaned = strip_user_request_tags(raw);
                if !cleaned.is_empty() && !is_boilerplate_user_text(&cleaned) {
                    // Avoid duplicate if same user message was already emitted as response_item
                    let is_dup = messages
                        .last()
                        .is_some_and(|m| m.role == "user" && m.text == cleaned);
                    if !is_dup {
                        messages.push(SessionMessage {
                            role: "user".into(),
                            text: cleaned,
                            timestamp: ts,
                            model: None,
                        });
                    }
                }
            }
        },
    );

    // Skip sessions with zero real human prompts
    let has_user = messages.iter().any(|m| m.role == "user");
    if messages.is_empty() || !has_user {
        return None;
    }

    let first_user = messages
        .iter()
        .find(|m| m.role == "user")
        .map(|m| m.text.as_str());
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .and_then(|m| crate::library::typed_text(&m.text))
        .map(|text| clean_snippet(&text, 140));
    let last_assistant = messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map(|m| clean_snippet(&m.text, 160));

    let project = project_basename(cwd.as_deref());
    let asked = first_user
        .map(crate::board::plain_request)
        .unwrap_or_default();
    let desktop_title = crate::board::handed_title(&asked).or_else(|| {
        resume_id
            .as_deref()
            .and_then(|rid| codex_title_for_path(path, rid))
    });
    let title = desktop_title
        .or_else(|| Some(crate::board::prompt_title(&asked)).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "Codex Session".into());

    let updated_at = last_message_timestamp(&messages, mtime);
    let native_app = if originator
        .as_deref()
        .is_some_and(|o| o.to_lowercase().contains("desktop"))
    {
        "Codex / ChatGPT".into()
    } else {
        "Codex CLI / Terminal".into()
    };

    let msg_count = messages.len();
    if detail_mode && messages.len() > 80 {
        messages = messages.split_off(messages.len() - 80);
    }

    let file_id = codex_session_id_from_path(path);
    let tracker_key = format!("codex:{}", resume_id.as_deref().unwrap_or(&file_id));
    let (active_run, last_run_error) = run_tracker()
        .lock()
        .map(|g| {
            (
                *g.running.get(&tracker_key).unwrap_or(&false),
                g.last_error.get(&tracker_key).cloned(),
            )
        })
        .unwrap_or((false, None));
    let is_live = detect_is_live(ProviderKind::Codex, path, mtime, updated_at, active_run);

    Some(SessionDetail {
        summary: SessionSummary {
            id: file_id,
            resume_id,
            provider: ProviderKind::Codex,
            provider_name: "OpenAI Codex".into(),
            title,
            project,
            cwd,
            last_user_message: last_user,
            last_assistant_message: last_assistant,
            updated_at,
            status: compute_status(updated_at, is_live),
            message_count: msg_count,
            model: None,
            native_app,
        },
        messages,
        active_run,
        last_run_error,
    })
}

// ============================================================
// 2. Claude Code (~/.claude/projects/<dir>/*.jsonl)
// ============================================================

#[derive(Debug, Clone)]
struct ClaudeDesktopMeta {
    desktop_session_id: String, // e.g. "local_048cfbc8-..."
    title: Option<String>,
    is_archived: bool,
    last_activity_at: i64,
}

/// Fast read-only index of Claude Desktop's `claude-code-sessions/*/*/local_*.json`
/// mapping `cliSessionId` -> (`local_<id>`, official clean title, archive state), cached for 10s.
static CLAUDE_DESKTOP_INDEX: DesktopIndex<HashMap<String, ClaudeDesktopMeta>> = DesktopIndex::new();

pub(crate) fn clear_desktop_title_caches() {
    if let Ok(mut cache) = codex_title_cache().lock() {
        cache.clear();
    }
    if let Ok(mut cache) = CLAUDE_DESKTOP_INDEX.0.lock() {
        *cache = None;
    }
}

fn load_claude_desktop_index() -> Arc<HashMap<String, ClaudeDesktopMeta>> {
    CLAUDE_DESKTOP_INDEX.snapshot(
        std::time::Duration::from_secs(10),
        read_claude_desktop_index,
    )
}

fn read_claude_desktop_index() -> HashMap<String, ClaudeDesktopMeta> {
    let mut map: HashMap<String, ClaudeDesktopMeta> = HashMap::new();
    let orgs: Vec<fs::DirEntry> = crate::platform::claude_desktop_session_roots()
        .iter()
        .filter_map(|root| fs::read_dir(root).ok())
        .flat_map(|entries| entries.flatten())
        .collect();
    for org in orgs {
        let Ok(spaces) = fs::read_dir(org.path()) else {
            continue;
        };
        for space in spaces.flatten() {
            let Ok(entries) = fs::read_dir(space.path()) else {
                continue;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if !fname.starts_with("local_") || !fname.ends_with(".json") {
                    continue;
                }
                let Ok(raw) = fs::read_to_string(&p) else {
                    continue;
                };
                let Ok(obj) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                let Some(cli_id) = obj.get("cliSessionId").and_then(|v| v.as_str()) else {
                    continue;
                };
                let desktop_id = obj
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| fname.trim_end_matches(".json").to_owned());
                let title = obj
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(crate::board::format_title);
                let is_archived = obj
                    .get("isArchived")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let last_activity_at = obj
                    .get("lastActivityAt")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);

                // Prefer non-archived & most recently active desktop entry when multiple exist
                let replace = match map.get(cli_id) {
                    None => true,
                    Some(prev) => {
                        (prev.is_archived && !is_archived)
                            || (prev.is_archived == is_archived
                                && last_activity_at >= prev.last_activity_at)
                    }
                };
                if replace {
                    map.insert(
                        cli_id.to_owned(),
                        ClaudeDesktopMeta {
                            desktop_session_id: desktop_id,
                            title,
                            is_archived,
                            last_activity_at,
                        },
                    );
                }
            }
        }
    }
    map
}

fn collect_claude_files(id: Option<&str>) -> Vec<(PathBuf, SystemTime)> {
    let mut files = Vec::new();
    let roots = crate::board::Roots::from_home();
    for root in roots
        .claude_projects
        .iter()
        .chain(&roots.extra_claude_projects)
    {
        collect_jsonl_recursive(root, 2, id, &mut files);
    }
    for root in crate::profiles::project_roots() {
        collect_jsonl_recursive(&root, 2, id, &mut files);
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.1));
    files
}

fn parse_claude_file(path: &Path, mtime: SystemTime, detail_mode: bool) -> Option<SessionDetail> {
    let mut cwd: Option<String> = None;
    let mut model: Option<String> = None;
    let mut messages: Vec<SessionMessage> = Vec::new();

    visit_matching_lines(
        path,
        detail_mode,
        256 * 1024,
        3 * 1024 * 1024,
        |line| {
            line.contains("\"type\":\"user\"")
                || line.contains("\"type\":\"assistant\"")
                || line.contains("\"type\": \"user\"")
                || line.contains("\"type\": \"assistant\"")
        },
        |line| {
            let Ok(obj) = serde_json::from_str::<Value>(line) else {
                return;
            };
            let kind = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if cwd.is_none() {
                cwd = obj.get("cwd").and_then(|v| v.as_str()).map(str::to_owned);
            }
            if kind != "user" && kind != "assistant" {
                return;
            }
            // Skip synthetic meta/sidechain wrapper entries
            if obj.get("isMeta").and_then(|v| v.as_bool()) == Some(true) {
                return;
            }
            let ts = obj
                .get("timestamp")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let Some(msg) = obj.get("message") else {
                return;
            };
            let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or(kind);
            if let Some(m) = msg.get("model").and_then(|v| v.as_str()) {
                model = Some(m.to_owned());
            }
            let is_user = role == "user";
            if let Some(content) = msg
                .get("content")
                .and_then(|c| extract_content_text(c, is_user))
            {
                // Merge consecutive assistant text chunks emitted within the same turn
                if !is_user
                    && let Some(last) = messages.last_mut()
                    && last.role == "assistant"
                    && last.timestamp == ts
                {
                    last.text.push_str("\n\n");
                    last.text.push_str(&content);
                    return;
                }
                messages.push(SessionMessage {
                    role: role.to_owned(),
                    text: content,
                    timestamp: ts,
                    model: msg.get("model").and_then(|v| v.as_str()).map(str::to_owned),
                });
            }
        },
    );

    // Skip subagent-only brains that have zero real human prompts
    let has_user = messages.iter().any(|m| m.role == "user");
    if messages.is_empty() || !has_user {
        return None;
    }

    let first_user = messages
        .iter()
        .find(|m| m.role == "user")
        .map(|m| m.text.as_str());
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .and_then(|m| crate::library::typed_text(&m.text))
        .map(|text| clean_snippet(&text, 140));
    let last_assistant = messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map(|m| clean_snippet(&m.text, 160));

    let project = project_basename(cwd.as_deref()).or_else(|| {
        path.parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|s| s.trim_start_matches('-').to_owned())
    });
    let updated_at = last_message_timestamp(&messages, mtime);
    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_owned();

    let asked = first_user
        .map(crate::board::plain_request)
        .unwrap_or_default();
    let desktop_title = crate::board::provider_title(
        &crate::board::Roots::from_home(),
        crate::board::tokens::LogKind::Claude,
        path,
        &id,
        crate::board::handed_title(&asked),
    );
    let title = desktop_title
        .or_else(|| Some(crate::board::prompt_title(&asked)).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "Claude Session".into());

    let msg_count = messages.len();
    if detail_mode && messages.len() > 80 {
        messages = messages.split_off(messages.len() - 80);
    }

    let tracker_key = format!("claude:{id}");
    let (active_run, last_run_error) = run_tracker()
        .lock()
        .map(|g| {
            (
                *g.running.get(&tracker_key).unwrap_or(&false),
                g.last_error.get(&tracker_key).cloned(),
            )
        })
        .unwrap_or((false, None));
    let is_live = detect_is_live(ProviderKind::Claude, path, mtime, updated_at, active_run);

    Some(SessionDetail {
        summary: SessionSummary {
            resume_id: Some(id.clone()),
            id,
            provider: ProviderKind::Claude,
            provider_name: "Claude".into(),
            title,
            project,
            cwd,
            last_user_message: last_user,
            last_assistant_message: last_assistant,
            updated_at,
            status: compute_status(updated_at, is_live),
            message_count: msg_count,
            model,
            native_app: "Claude".into(),
        },
        messages,
        active_run,
        last_run_error,
    })
}

// ============================================================
// 3. Antigravity (~/.gemini/antigravity{,-cli}/brain/<id>/.system_generated/logs/transcript.jsonl)
// ============================================================

/// `brain` folders of the Antigravity app and of its CLI `agy` (the conversations
/// SeeAgents runs itself): the same layout, separate data (see `board::Roots`).
fn antigravity_brains() -> Vec<PathBuf> {
    dirs::home_dir()
        .map(|home| {
            ["antigravity", "antigravity-cli"]
                .map(|root| home.join(".gemini").join(root).join("brain"))
                .to_vec()
        })
        .unwrap_or_default()
}

fn antigravity_transcript(brain: &Path, id: &str) -> PathBuf {
    brain
        .join(id)
        .join(".system_generated/logs/transcript.jsonl")
}

fn collect_antigravity_files() -> Vec<(String, PathBuf, SystemTime)> {
    collect_antigravity_files_in(&antigravity_brains())
}

fn collect_antigravity_files_in(brains: &[PathBuf]) -> Vec<(String, PathBuf, SystemTime)> {
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for root in brains {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(id) = dir.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
                continue;
            };
            let transcript = antigravity_transcript(root, &id);
            if let Ok(meta) = fs::metadata(&transcript)
                && let Ok(mtime) = meta.modified()
                && seen.insert(id.clone())
            {
                items.push((id, transcript, mtime));
            }
        }
    }
    items.sort_by_key(|a| std::cmp::Reverse(a.2));
    items
}

/// The transcript of conversation `id` in the first `brain` folder that has it.
fn find_antigravity_file(brains: &[PathBuf], id: &str) -> Option<(PathBuf, SystemTime)> {
    brains.iter().find_map(|brain| {
        let path = antigravity_transcript(brain, id);
        let mtime = fs::metadata(&path).ok()?.modified().ok()?;
        Some((path, mtime))
    })
}

fn parse_antigravity_file(
    id: &str,
    path: &Path,
    mtime: SystemTime,
    detail_mode: bool,
) -> Option<SessionDetail> {
    let mut model: Option<String> = None;
    let mut messages: Vec<SessionMessage> = Vec::new();

    visit_matching_lines(
        path,
        detail_mode,
        256 * 1024,
        2 * 1024 * 1024,
        |line| line.contains("\"USER_INPUT\"") || line.contains("\"PLANNER_RESPONSE\""),
        |line| {
            let Ok(obj) = serde_json::from_str::<Value>(line) else {
                return;
            };
            let kind = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let ts = obj
                .get("created_at")
                .and_then(|v| v.as_str())
                .map(str::to_owned);

            if kind == "USER_INPUT" {
                if let Some(cleaned) = obj
                    .get("content")
                    .and_then(|c| extract_content_text(c, true))
                {
                    messages.push(SessionMessage {
                        role: "user".into(),
                        text: cleaned,
                        timestamp: ts,
                        model: None,
                    });
                }
            } else if kind == "PLANNER_RESPONSE" {
                if let Some(m) = obj.get("model").and_then(|v| v.as_str()) {
                    model = Some(m.to_owned());
                }
                if let Some(raw) = obj
                    .get("content")
                    .and_then(|c| extract_content_text(c, false))
                {
                    messages.push(SessionMessage {
                        role: "assistant".into(),
                        text: raw,
                        timestamp: ts,
                        model: obj.get("model").and_then(|v| v.as_str()).map(str::to_owned),
                    });
                }
            }
        },
    );

    // Skip subagent-only brains that have zero real human prompts
    let has_user = messages.iter().any(|m| m.role == "user");
    if messages.is_empty() || !has_user {
        return None;
    }

    let first_user = messages
        .iter()
        .find(|m| m.role == "user")
        .map(|m| m.text.as_str());
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .and_then(|m| crate::library::typed_text(&m.text))
        .map(|text| clean_snippet(&text, 140));
    let last_assistant = messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map(|m| clean_snippet(&m.text, 160));

    let asked = first_user
        .map(crate::board::plain_request)
        .unwrap_or_default();
    let title = crate::board::handed_title(&asked)
        .or_else(|| crate::board::antigravity::native_title(path, id))
        .or_else(|| Some(crate::board::prompt_title(&asked)).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "Antigravity".into());

    let updated_at = last_message_timestamp(&messages, mtime);
    let tracker_key = format!("antigravity:{id}");
    let (active_run, last_run_error) = run_tracker()
        .lock()
        .map(|g| {
            (
                g.running.get(&tracker_key).copied().unwrap_or(false),
                g.last_error
                    .get(&tracker_key)
                    .map(|s| crate::board::redact::redact(s)),
            )
        })
        .unwrap_or_default();
    let is_live = detect_is_live(
        ProviderKind::Antigravity,
        path,
        mtime,
        updated_at,
        active_run,
    );
    let msg_count = messages.len();
    if detail_mode && messages.len() > 80 {
        messages = messages.split_off(messages.len() - 80);
    }

    Some(SessionDetail {
        summary: SessionSummary {
            id: id.to_owned(),
            resume_id: Some(id.to_owned()),
            provider: ProviderKind::Antigravity,
            provider_name: "Antigravity".into(),
            title,
            project: None,
            cwd: None,
            last_user_message: last_user,
            last_assistant_message: last_assistant,
            updated_at,
            status: compute_status(updated_at, is_live),
            message_count: msg_count,
            model,
            native_app: "Antigravity".into(),
        },
        messages,
        active_run,
        last_run_error,
    })
}

// ============================================================
// Public APIs
// ============================================================

fn apply_user_session_title(summary: &mut SessionSummary, settings: &crate::settings::Settings) {
    let provider = match summary.provider {
        ProviderKind::Claude => "claude",
        ProviderKind::Codex => "codex",
        ProviderKind::Antigravity => "antigravity",
    };
    let id = summary.resume_id.as_deref().unwrap_or(&summary.id);
    if let Some(title) = settings
        .extra
        .get("sessionMeta")
        .and_then(|meta| meta.get(format!("{provider}:{id}")))
        .and_then(|meta| meta.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        summary.title = crate::board::redact::redact(title);
    }
}

pub fn list_unified_sessions(limit: usize) -> Vec<SessionSummary> {
    if limit == 0 {
        return Vec::new();
    }
    let mut all = Vec::new();
    // `providers.*` switches: a provider that is turned off is not scanned at all.
    let settings = crate::settings::current();

    if settings.provider_enabled(ProviderKind::Codex) {
        all.extend(
            collect_codex_files(None)
                .filter_map(|(path, mtime)| {
                    parse_codex_file(&path, mtime, false).map(|d| d.summary)
                })
                .take(limit),
        );
    }
    if settings.provider_enabled(ProviderKind::Claude) {
        all.extend(
            collect_claude_files(None)
                .into_iter()
                .filter_map(|(path, mtime)| {
                    parse_claude_file(&path, mtime, false).map(|d| d.summary)
                })
                .take(limit),
        );
    }
    if settings.provider_enabled(ProviderKind::Antigravity) {
        all.extend(
            collect_antigravity_files()
                .into_iter()
                .filter_map(|(id, path, mtime)| {
                    parse_antigravity_file(&id, &path, mtime, false).map(|d| d.summary)
                })
                .take(limit),
        );
    }

    all.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
    all.truncate(limit);
    for summary in &mut all {
        apply_user_session_title(summary, &settings);
    }
    all
}

pub fn get_session_detail(provider: ProviderKind, id: &str) -> Option<SessionDetail> {
    if Path::new(id).file_name().and_then(|s| s.to_str()) != Some(id)
        || id.contains('\\')
        || id.contains("..")
    {
        return None;
    }
    let mut detail = match provider {
        ProviderKind::Codex => {
            let (path, mtime) = collect_codex_files(Some(id)).next()?;
            parse_codex_file(&path, mtime, true)
        }
        ProviderKind::Claude => {
            let (path, mtime) = collect_claude_files(Some(id)).into_iter().next()?;
            parse_claude_file(&path, mtime, true)
        }
        ProviderKind::Antigravity => {
            let (path, mtime) = find_antigravity_file(&antigravity_brains(), id)?;
            parse_antigravity_file(id, &path, mtime, true)
        }
    }?;
    apply_user_session_title(&mut detail.summary, &crate::settings::current());
    Some(detail)
}

fn resolve_native_app_candidates(
    provider: ProviderKind,
    app_override: Option<&str>,
) -> Vec<String> {
    if let Some(ov) = app_override.map(str::trim).filter(|s| !s.is_empty()) {
        return vec![ov.to_owned()];
    }
    match provider {
        ProviderKind::Antigravity => crate::platform::ANTIGRAVITY_APPS
            .iter()
            .map(|a| (*a).to_owned())
            .collect(),
        ProviderKind::Claude => vec!["Claude".into(), "Terminal".into()],
        ProviderKind::Codex => vec!["Codex".into(), "ChatGPT".into(), "Terminal".into()],
    }
}

pub(crate) fn build_session_deep_link(
    provider: ProviderKind,
    resume_id: Option<&str>,
    cwd: Option<&str>,
) -> Option<(String, String)> {
    let rid = resume_id.map(str::trim).filter(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })?;

    match provider {
        ProviderKind::Codex => Some((format!("codex://threads/{rid}"), "Codex".into())),
        ProviderKind::Claude => {
            // Verified empirically against Claude.app main.log:
            // - Non-archived Claude Desktop session -> `claude://code/continue?session=local_<id>` focuses it directly
            // - Archived or pure CLI session -> `claude://resume?session=<cli_uuid>` imports/unarchives & focuses it directly
            if let Some(meta) = load_claude_desktop_index().get(rid)
                && !meta.is_archived
            {
                return Some((
                    format!("claude://code/continue?session={}", meta.desktop_session_id),
                    "Claude".into(),
                ));
            }
            let mut url = url::Url::parse("claude://resume").ok()?;
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("session", rid);
                if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
                    pairs.append_pair("cwd", dir);
                }
            }
            Some((url.to_string(), "Claude".into()))
        }
        ProviderKind::Antigravity => None,
    }
}

const LOCAL_SESSION_REQUIRED: &str = "Local session mode keeps this chat in SeeAgents. Use a SeeAgents-managed session on this computer.";

pub(crate) fn shared_session_command(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "remote-control"
            | "remote-agent"
            | "remote"
            | "rc"
            | "remote-env"
            | "cloud"
            | "web-setup"
            | "teleport"
            | "desktop"
            | "mobile"
            | "share"
            | "publish"
            | "artifact"
            | "artifacts"
            | "ultraplan"
            | "ultrareview"
            | "design-sync"
            | "feedback"
            | "bug"
    )
}

fn check_local_prompt(prompt: &str) -> Result<(), String> {
    let name = prompt
        .split_whitespace()
        .next()
        .and_then(|word| word.strip_prefix('/'));
    if crate::settings::current().privacy.local_sessions_only
        && name.is_some_and(shared_session_command)
    {
        return Err(LOCAL_SESSION_REQUIRED.into());
    }
    Ok(())
}

pub async fn open_native_app(req: OpenNativeAppReq) -> Result<OpenNativeAppResp, String> {
    if crate::settings::current().privacy.local_sessions_only {
        return Err(LOCAL_SESSION_REQUIRED.into());
    }
    let mut copied_prompt = false;

    if let Some(prompt) = req
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        copied_prompt = crate::platform::copy_to_clipboard(prompt).await;
    }

    // Direct thread deep-link when opening a specific session (codex://threads/<UUID>, claude://code/continue?session=local_..., claude://resume?session=<UUID>)
    let deep_link = if req.app_override.is_none() {
        let (provider, resume_id, cwd) = (req.provider, req.resume_id.clone(), req.cwd.clone());
        tokio::task::spawn_blocking(move || {
            build_session_deep_link(provider, resume_id.as_deref(), cwd.as_deref())
        })
        .await
        .unwrap_or_default()
    } else {
        None
    };
    if let Some((deep_url, app_label)) = deep_link {
        // On macOS the bundle ID (`-b com.openai.codex`) makes sure the `open-url` event reaches
        // the active ChatGPT/Codex app (never a trashed app copy). Elsewhere the OS URL handler is used.
        if crate::platform::open_deep_link(&deep_url, req.provider == ProviderKind::Codex).await {
            return Ok(OpenNativeAppResp {
                ok: true,
                app_opened: app_label,
                deep_linked: true,
                copied_prompt,
                auto_pasted: false,
                auto_sent: false,
                paste_hint: None,
            });
        }
    }

    let candidates = resolve_native_app_candidates(req.provider, req.app_override.as_deref());
    for app in &candidates {
        if crate::platform::open_app(app).await {
            // Opening an application does not identify a conversation or input field.
            let paste_hint = (copied_prompt && (req.auto_paste || req.auto_send))
                .then(|| "Select the conversation and paste the copied prompt.".into());

            return Ok(OpenNativeAppResp {
                ok: true,
                app_opened: app.clone(),
                deep_linked: false,
                copied_prompt,
                auto_pasted: false,
                auto_sent: false,
                paste_hint,
            });
        }
    }

    Err(format!("Could not open any app from {:?}", candidates))
}

/// CLI program of a provider.
fn cli_name(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Codex => "codex",
        ProviderKind::Claude => "claude",
        ProviderKind::Antigravity => "agy",
    }
}

/// `sessions.claudePath` / `sessions.codexPath` when set (and present), else auto-discovery.
pub(crate) fn find_cli_binary(name: &str) -> Option<PathBuf> {
    crate::settings::current().find_cli(name)
}

/// [`find_cli_binary`], or the error the app has words for (`apiError.cliMissing`).
fn need_cli(name: &str) -> Result<PathBuf, String> {
    find_cli_binary(name).ok_or_else(|| format!("cli_missing; cli: {name}"))
}

fn enriched_path() -> String {
    crate::platform::enriched_path()
}

fn is_codex_writer_conflict(stderr: &str) -> bool {
    let lower = stderr.to_lowercase();
    lower.contains("already has an active writer") || lower.contains("thread-store conflict")
}

fn format_cli_error(
    provider: ProviderKind,
    bin_name: &str,
    status: std::process::ExitStatus,
    stderr: &str,
) -> String {
    if provider == ProviderKind::Codex && is_codex_writer_conflict(stderr) {
        return "CODEX_ACTIVE_WRITER: This Codex thread is currently open in Codex Desktop (or another CLI), so direct CLI resume conflicted with the active writer.".into();
    }
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        return format!("{bin_name} exited with status {status}");
    }
    if let Some(err_line) = trimmed
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with("Error:") || l.contains("error:"))
    {
        return err_line.trim().to_owned();
    }
    trimmed.lines().take(3).collect::<Vec<_>>().join(" ")
}

async fn try_codex_queue_fallback(
    bin: &Path,
    cwd: Option<&str>,
    resume_id: &str,
    prompt: &str,
) -> Result<String, String> {
    let mut qcmd = crate::platform::cli_command(bin);
    qcmd.env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(dir) = cwd {
        qcmd.current_dir(dir);
    }
    qcmd.arg("queue")
        .arg(format!("--thread={resume_id}"))
        .arg(format!("--message={prompt}"));
    qcmd.kill_on_drop(true);
    let mut child = qcmd
        .spawn()
        .map_err(|e| format!("codex queue spawn failed: {e}"))?;
    let stdout = child.stdout.take().ok_or("codex queue stdout missing")?;
    let stderr = child.stderr.take().ok_or("codex queue stderr missing")?;
    let (status, (stdout, _), (stderr, _)) = tokio::time::timeout(QUEUE_LIMIT, async {
        tokio::try_join!(
            child.wait(),
            read_capped(stdout, 64 * 1024),
            read_capped(stderr, 64 * 1024)
        )
    })
    .await
    .map_err(|_| QUEUE_TIMED_OUT)?
    .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(String::from_utf8_lossy(&stdout).trim().to_owned())
    } else {
        let err = String::from_utf8_lossy(&stderr).trim().to_owned();
        Err(if err.is_empty() {
            format!("codex queue exited with status {status}")
        } else {
            err.lines().take(2).collect::<Vec<_>>().join(" ")
        })
    }
}

/// Deliver a message to the program that has the session open, so the conversation
/// continues there instead of forking:
/// - Codex: `codex queue --thread <id>`, which the running Codex picks up.
/// - Claude: open the conversation by its deep link and paste + Return into it while
///   Claude stays in front (macOS; the clipboard is restored afterwards).
async fn send_to_live_session(
    req: &SendSessionPromptReq,
    prompt: &str,
) -> Result<SendSessionPromptResp, String> {
    if crate::settings::current().privacy.local_sessions_only {
        return Err(LOCAL_SESSION_REQUIRED.into());
    }
    let id = req
        .resume_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&req.session_id)
        .trim()
        .to_owned();
    match req.provider {
        ProviderKind::Codex => {
            let bin = need_cli("codex")?;
            // The thread is named by id; a folder is only a hint, and never one that is
            // redacted, empty or gone (the queue would fail to start there).
            let cwd = req
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.contains(crate::board::redact::MASK) && Path::new(c).is_dir());
            try_codex_queue_fallback(&bin, cwd, &id, prompt).await?;
            Ok(SendSessionPromptResp {
                ok: true,
                mode: "live_queued".into(),
                target: req.provider.display_name().to_owned(),
                auto_sent: true,
                hint: None,
                session_id: None,
            })
        }
        ProviderKind::Claude => paste_into_session_window(req.provider, &id, prompt).await,
        ProviderKind::Antigravity => Err("Antigravity sessions can't be reached from here".into()),
    }
}

const NATIVE_TIMED_OUT: &str = "native command timed out";
const PASTED_NOT_SENT: &str =
    "Another app came to the front · the message was pasted into Claude but not sent";

#[cfg(target_os = "macos")]
async fn native_output(cmd: &mut tokio::process::Command) -> std::io::Result<std::process::Output> {
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        cmd.kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, NATIVE_TIMED_OUT))?
}

/// The clipboard's text. `None` when it holds no text (an image or files, which
/// `pbpaste` cannot give back): nothing is restored over the message then.
#[cfg(target_os = "macos")]
async fn read_clipboard() -> Option<String> {
    let out = native_output(&mut tokio::process::Command::new("/usr/bin/pbpaste"))
        .await
        .ok()?;
    (out.status.success() && !out.stdout.is_empty())
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Bundle id of the frontmost app (`com.apple.Safari`, `app.seeagents.desktop`, ...).
#[cfg(target_os = "macos")]
async fn frontmost_app_id() -> Option<String> {
    let out = native_output(tokio::process::Command::new("/usr/bin/osascript").args([
        "-e",
        "id of application (path to frontmost application as text)",
    ]))
    .await
    .ok()?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    // A bundle id is letters, digits, dots and dashes; anything else is not used in a script.
    (out.status.success()
        && !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')))
    .then_some(id)
}

/// Paste and Return only while Claude's own app is in front: it is checked when the
/// deep link has brought it forward, again right before ⌘V and again right before
/// Return. Anything else in front (the user clicked elsewhere, the link was slow)
/// stops the send, with the message left on the clipboard.
#[cfg(target_os = "macos")]
const LIVE_PASTE_SCRIPT: &str = r#"on claudeInFront()
  try
    return (id of application (path to frontmost application as text)) starts with "com.anthropic."
  on error
    return false
  end try
end claudeInFront
set ready to false
repeat 40 times
  if my claudeInFront() then
    set ready to true
    exit repeat
  end if
  delay 0.05
end repeat
if not ready then error "claude_not_in_front" number 9001
delay 0.25
if not my claudeInFront() then error "claude_not_in_front" number 9001
tell application "System Events" to key code 9 using command down
delay 0.35
if not my claudeInFront() then error "pasted_not_sent" number 9002
tell application "System Events" to key code 36"#;

#[cfg(target_os = "macos")]
async fn paste_into_session_window(
    provider: ProviderKind,
    id: &str,
    prompt: &str,
) -> Result<SendSessionPromptResp, String> {
    // One live send at a time: two would share the clipboard and the front window.
    static LIVE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _live = LIVE.lock().await;
    let previous = read_clipboard().await;
    if !crate::platform::copy_to_clipboard(prompt).await {
        return Err("Could not use the clipboard".into());
    }
    // The app in front now (SeeAgents, or the browser showing it): brought back after
    // the paste, so sending does not leave the user in the other app's window.
    let front = frontmost_app_id().await;
    let focus = crate::focus::focus_session(provider, id).await;
    // Only the deep link opens this exact conversation; activating an app does not.
    if !focus.ok || focus.method != "deeplink" {
        return Err(
            "Its window wasn't found · the message is copied, paste it there with ⌘V".into(),
        );
    }
    // Claude already in front (a send from the phone, say) passes the front check at
    // once, before the link has switched its window to this conversation: give the
    // switch time first.
    if front
        .as_deref()
        .is_some_and(|f| f.starts_with("com.anthropic."))
    {
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    }
    let out = native_output(
        tokio::process::Command::new("/usr/bin/osascript").args(["-e", LIVE_PASTE_SCRIPT]),
    )
    .await
    .map_err(|e| e.to_string())?;
    if out.status.success()
        && let Some(front) = &front
    {
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        let _ = native_output(tokio::process::Command::new("/usr/bin/osascript").args([
            "-e",
            &format!("tell application id \"{front}\" to activate"),
        ]))
        .await;
    }
    if out.status.success()
        && let Some(text) = previous
    {
        let sent = prompt.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            // Only while the clipboard still holds the message: never over something
            // the user copied in the meantime.
            if read_clipboard().await.as_deref() == Some(sent.as_str()) {
                let _ = crate::platform::copy_to_clipboard(&text).await;
            }
        });
    }
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(live_paste_error(&stderr).into());
    }
    Ok(SendSessionPromptResp {
        ok: true,
        mode: "live_pasted".into(),
        target: provider.display_name().to_owned(),
        auto_sent: true,
        hint: None,
        session_id: None,
    })
}

#[cfg(any(target_os = "macos", test))]
fn live_paste_error(stderr: &str) -> &'static str {
    if stderr.contains("9002") {
        PASTED_NOT_SENT
    } else if stderr.contains("9001") {
        "Claude did not come to the front · the message is copied, paste it there with ⌘V"
    } else if stderr.contains("-1743") || stderr.contains("Not authorized") {
        "Allow SeeAgents to control System Events (Privacy & Security → Automation), then try again · the message is copied"
    } else {
        "Allow SeeAgents in Privacy & Security → Accessibility, then try again · the message is copied"
    }
}

#[cfg(not(target_os = "macos"))]
async fn paste_into_session_window(
    provider: ProviderKind,
    id: &str,
    prompt: &str,
) -> Result<SendSessionPromptResp, String> {
    let copied = crate::platform::copy_to_clipboard(prompt).await;
    let focus = crate::focus::focus_session(provider, id).await;
    Err(match (copied, focus.ok) {
        (false, _) => "Could not copy the message · copy it from here and paste it in the session",
        (true, true) => "Message copied and its window brought forward · paste it there",
        (true, false) => {
            "Message copied, but its window wasn't found · open the session and paste it there"
        }
    }
    .into())
}

async fn resume_directory(
    provider: ProviderKind,
    id: &str,
    supplied: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let supplied = supplied.map(str::trim).filter(|s| !s.is_empty());
    if let Some(raw) = supplied
        && !raw.contains(crate::board::redact::MASK)
        && Path::new(raw).is_dir()
    {
        return Ok(Some(PathBuf::from(raw)));
    }
    if supplied.is_none() && provider == ProviderKind::Codex {
        return Ok(None);
    }
    let id = id.to_owned();
    let recorded = tokio::task::spawn_blocking(move || match provider {
        ProviderKind::Claude => workdirs::transcript_cwd(&id),
        _ => crate::board::session_owner(cli_name_for_board(provider), &id)
            .cwd
            .map(PathBuf::from),
    })
    .await
    .map_err(|e| e.to_string())?;
    resolve_recorded_directory(provider, supplied, recorded)
}

fn resolve_recorded_directory(
    provider: ProviderKind,
    supplied: Option<&str>,
    recorded: Option<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    // Named as the caller knows it: the board can have hidden a part of the recorded one.
    let missing = supplied.map_or_else(
        || {
            let dir = recorded.as_deref().unwrap_or(Path::new(""));
            crate::board::redact::redact(&dir.to_string_lossy())
        },
        str::to_owned,
    );
    if let Some(dir) = recorded {
        // Only the path read from the session itself may be recreated.
        if provider == ProviderKind::Claude && workdirs::is_scratch(&dir) && !dir.exists() {
            fs::create_dir_all(&dir)
                .map_err(|e| format!("Could not restore the recorded scratch directory: {e}"))?;
        }
        if dir.is_dir() {
            return Ok(Some(dir));
        }
    } else if supplied.is_none() {
        return Ok(None);
    }
    Err(format!("folder_missing; folder: {missing}"))
}

fn cli_name_for_board(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Antigravity => "antigravity",
        _ => cli_name(provider),
    }
}

pub(crate) fn prepare_process_tree(cmd: &mut tokio::process::Command) {
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
}

pub(crate) async fn kill_process_tree(pid: u32) {
    let _ =
        tokio::task::spawn_blocking(move || owned::registry::signal(pid, cfg!(unix), "KILL")).await;
}

/// Drain through EOF while retaining at most the prefix that can be returned.
pub(crate) async fn read_capped(
    mut reader: impl tokio::io::AsyncRead + Unpin,
    limit: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    use tokio::io::AsyncReadExt;
    let mut bytes = Vec::new();
    let mut truncated = false;
    let mut chunk = [0; 8192];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            return Ok((bytes, truncated));
        }
        let take = n.min(limit - bytes.len());
        bytes.extend_from_slice(&chunk[..take]);
        truncated |= take < n;
    }
}

async fn finish_pipe(
    mut task: tokio::task::JoinHandle<std::io::Result<(Vec<u8>, bool)>>,
) -> std::io::Result<(Vec<u8>, bool)> {
    match tokio::time::timeout(std::time::Duration::from_secs(2), &mut task).await {
        Ok(result) => result.map_err(std::io::Error::other)?,
        Err(_) => {
            task.abort();
            Ok((Vec::new(), true))
        }
    }
}

fn codex_exec_command(bin: &Path, cwd: Option<&Path>) -> tokio::process::Command {
    let mut cmd = crate::platform::cli_command(bin);
    cmd.env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd
}

fn spawn_legacy(cmd: &mut tokio::process::Command) -> Result<tokio::process::Child, String> {
    cmd.spawn()
        .map_err(|e| format!("Could not start Codex: {e}"))
}

async fn early_result<T>(
    monitor: tokio::task::JoinHandle<Result<T, String>>,
) -> Result<Option<T>, String> {
    match tokio::time::timeout(std::time::Duration::from_millis(900), monitor).await {
        Ok(joined) => joined.map_err(|e| e.to_string())?.map(Some),
        Err(_) => Ok(None), // the monitor retains ownership until the process exits
    }
}

fn codex_delivery(mode: &str) -> SendSessionPromptResp {
    SendSessionPromptResp {
        ok: true,
        mode: mode.into(),
        target: ProviderKind::Codex.display_name().into(),
        auto_sent: true,
        hint: None,
        session_id: None,
    }
}

async fn queue_codex(
    bin: &Path,
    cwd: Option<&Path>,
    id: &str,
    prompt: &str,
) -> Result<SendSessionPromptResp, StartFailed> {
    if crate::settings::current().privacy.local_sessions_only {
        return Err(LOCAL_SESSION_REQUIRED.into());
    }
    check_wanted()?;
    try_codex_queue_fallback(bin, cwd.and_then(Path::to_str), id, prompt)
        .await
        .map_err(|e| StartFailed {
            message: format!(
                "CODEX_ACTIVE_WRITER: The thread is in use and queueing failed ({e})."
            ),
            // It may have queued the message before it hung: not to be sent again by itself.
            uncertain: e == QUEUE_TIMED_OUT,
            stopped: false,
        })?;
    Ok(codex_delivery("native_cli_queued"))
}

/// How long `codex queue` may take.
const QUEUE_LIMIT: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 10 } else { 20 });
const QUEUE_TIMED_OUT: &str = "codex queue timed out";

type StopSender = tokio::sync::mpsc::Sender<tokio::sync::oneshot::Sender<bool>>;

async fn wait_for_legacy(
    child: &mut tokio::process::Child,
    mut stop: tokio::sync::mpsc::Receiver<tokio::sync::oneshot::Sender<bool>>,
) -> std::io::Result<(std::process::ExitStatus, bool)> {
    loop {
        tokio::select! {
            status = child.wait() => return status.map(|s| (s, false)),
            request = stop.recv() => {
                let Some(reply) = request else { return child.wait().await.map(|s| (s, false)) };
                let signaled = if let Some(pid) = child.id() {
                    crate::platform::terminate_pid(pid).await
                } else { false };
                if signaled && let Ok(Ok(status)) = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await {
                    let _ = reply.send(true);
                    return Ok((status, true));
                }
                let _ = reply.send(false);
            }
        }
    }
}

async fn legacy_codex_resume(
    bin: &Path,
    cwd: Option<&Path>,
    id: &str,
    prompt: &str,
    args: Vec<String>,
) -> Result<SendSessionPromptResp, StartFailed> {
    use tokio::io::AsyncWriteExt;
    // Finding out that there is no app-server took a while: the schedule may be gone.
    check_wanted()?;
    let key = format!("codex:{id}");
    let (sender, receiver) = tokio::sync::mpsc::channel(1);
    let mut cmd = codex_exec_command(bin, cwd);
    cmd.args(["exec", "resume", "--skip-git-repo-check"])
        .args(args)
        .args(["--", id, "-"]);
    // Spawn and publish its stop channel under the same lock. A second sender can
    // queue only after the first has a child. No shared PID is signalled.
    let child = {
        let mut g = run_tracker().lock().unwrap_or_else(|e| e.into_inner());
        if g.legacy.contains_key(&key) {
            None
        } else {
            let child = spawn_legacy(&mut cmd)?;
            g.legacy.insert(key.clone(), sender.clone());
            g.running.insert(key.clone(), true);
            g.last_error.remove(&key);
            Some(child)
        }
    };
    let Some(mut child) = child else {
        return queue_codex(bin, cwd, id, prompt).await;
    };
    let (bin, cwd, id, prompt) = (
        bin.to_owned(),
        cwd.map(Path::to_owned),
        id.to_owned(),
        prompt.to_owned(),
    );
    let stderr = child.stderr.take().expect("piped stderr");
    let wanted = WANTED.try_with(Wanted::clone).ok();
    let monitor = tokio::spawn(async move {
        let output = tokio::spawn(read_capped(stderr, 64 * 1024));
        let mut stdin = child.stdin.take().expect("piped stdin");
        let (status, written) = tokio::join!(wait_for_legacy(&mut child, receiver), async {
            let result = stdin.write_all(prompt.as_bytes()).await;
            drop(stdin);
            result
        });
        let output = finish_pipe(output).await;
        let result = async {
            let (status, stopped) = status.map_err(|e| e.to_string())?;
            let bytes = output.map_err(|e| e.to_string())?.0;
            let stderr = String::from_utf8_lossy(&bytes);
            if status.success() && !stopped {
                written.map_err(|e| e.to_string())?;
            }
            if status.success() || stopped {
                return Ok(codex_delivery("native_cli"));
            }
            if is_codex_writer_conflict(&stderr) {
                // A schedule may have been deleted since.
                let queue = queue_codex(&bin, cwd.as_deref(), &id, &prompt);
                return match wanted {
                    Some(wanted) => WANTED.scope(wanted, queue).await,
                    None => queue.await,
                }
                .map_err(String::from);
            }
            Err(format_cli_error(
                ProviderKind::Codex,
                "codex",
                status,
                &stderr,
            ))
        }
        .await;
        let mut g = run_tracker().lock().unwrap_or_else(|e| e.into_inner());
        if g.legacy
            .get(&key)
            .is_some_and(|current| sender.same_channel(current))
        {
            g.legacy.remove(&key);
            g.running.insert(key.clone(), false);
            if let Err(e) = &result {
                g.last_error.insert(key, e.clone());
            }
        }
        result
    });
    Ok(early_result(monitor)
        .await?
        .unwrap_or_else(|| codex_delivery("native_cli")))
}

/// Start a session with `codex exec`. Its id, when Codex names it at once.
async fn legacy_codex_start(
    bin: &Path,
    dir: &Path,
    prompt: &str,
    args: Vec<String>,
    picks: perm::Picks,
) -> Result<Option<String>, StartFailed> {
    // As in `legacy_codex_resume`.
    check_wanted()?;
    let mut cmd = codex_exec_command(bin, Some(dir));
    cmd.stdout(std::process::Stdio::piped())
        .args(["exec", "--json", "--skip-git-repo-check"])
        .args(args)
        .args(perm::cli_args(ProviderKind::Codex, &picks))
        .args(["--", "-"]);
    let monitor = tokio::spawn(monitor_new_codex(
        spawn_legacy(&mut cmd)?,
        prompt.to_owned(),
        dir.to_owned(),
        picks,
    ));
    Ok(early_result(monitor).await?.flatten())
}

/// A legacy `codex exec` names the thread in its JSON output. Record the
/// picks as soon as that id arrives, not after the process finishes its turn.
async fn remember_new_codex(
    stdout: impl tokio::io::AsyncRead + Unpin,
    picks: perm::Picks,
) -> Option<String> {
    let mut stdout = tokio::io::BufReader::new(stdout);
    let mut frame = Vec::new();
    let mut id = None;
    while let Ok(n) = owned::read_frame(&mut stdout, &mut frame).await {
        if n == 0 {
            break;
        }
        if let Ok(event) = serde_json::from_slice::<Value>(&frame)
            && event["type"] == "thread.started"
            && let Some(thread) = event["thread_id"].as_str().filter(|id| is_session_id(id))
        {
            perm::remember(ProviderKind::Codex, thread, picks).await;
            id = Some(thread.to_owned());
            break;
        }
        frame.clear();
    }
    // Keep draining even if a frame was too large; don't block the child on stdout.
    let _ = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await;
    id
}

/// The thread it named, also when it failed after that: the session exists then and shows
/// what went wrong, so the start is not reported as one to try again.
async fn monitor_new_codex(
    mut child: tokio::process::Child,
    prompt: String,
    dir: PathBuf,
    picks: perm::Picks,
) -> Result<Option<String>, String> {
    let turn = UnnamedTurn::start();
    let stderr = child.stderr.take().expect("piped stderr");
    let stdout = child.stdout.take().expect("piped stdout");
    let errors = tokio::spawn(read_capped(stderr, 64 * 1024));
    let mut events = tokio::spawn(remember_new_codex(stdout, picks));
    use tokio::io::AsyncWriteExt;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let (status, written) = tokio::join!(child.wait(), async move {
        stdin.write_all(prompt.as_bytes()).await
    });
    drop(turn);
    let status = status.and_then(|s| {
        if s.success() {
            written.map(|_| s)
        } else {
            Ok(s)
        }
    });
    let (errors, id) = tokio::join!(finish_pipe(errors), async {
        match tokio::time::timeout(std::time::Duration::from_secs(2), &mut events).await {
            Ok(result) => result.ok().flatten(),
            Err(_) => {
                events.abort();
                None
            }
        }
    });
    let error = match status {
        Ok(s) if s.success() => return Ok(id),
        Ok(s) => format_cli_error(
            ProviderKind::Codex,
            "codex",
            s,
            &String::from_utf8_lossy(&errors.map_err(|e| e.to_string())?.0),
        ),
        Err(e) => e.to_string(),
    };
    let key = id.as_ref().map(|id| format!("codex:{id}"));
    if let Some(key) = &key
        && let Ok(mut g) = run_tracker().lock()
    {
        g.last_error.insert(key.clone(), error.clone());
    }
    crate::notices::record(
        crate::notices::Kind::Failed,
        key,
        dir.file_name().map(|s| s.to_string_lossy().into_owned()),
        &error,
    );
    id.map(Some).ok_or(error)
}

/// The legacy session list exposes a rollout filename while Codex resumes the
/// thread named in its metadata. A board/owned session already uses its thread id.
pub(crate) fn recorded_session_id(provider: ProviderKind, id: &str) -> Result<String, String> {
    if provider == ProviderKind::Codex
        && let Some((path, _)) = collect_codex_files(Some(id)).next()
    {
        return rollout_resume_id(&path, id);
    }
    Ok(id.to_owned())
}

fn rollout_resume_id(path: &Path, id: &str) -> Result<String, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|e| e.to_string())?;
        if !line.contains("session_meta") {
            continue;
        }
        if let Ok(record) = serde_json::from_str::<Value>(&line)
            && record["type"] == "session_meta"
        {
            let payload = &record["payload"];
            if let Some(thread) = payload
                .get("id")
                .or_else(|| payload.get("session_id"))
                .and_then(Value::as_str)
            {
                return is_session_id(thread)
                    .then(|| thread.to_owned())
                    .ok_or_else(|| "Invalid session id".into());
            }
        }
    }
    Ok(id.to_owned())
}

fn verified_resume(recorded: String, requested: Option<&str>) -> Result<String, String> {
    if let Some(requested) = requested.map(str::trim).filter(|r| !r.is_empty()) {
        if !is_session_id(requested) {
            return Err("Invalid session id".into());
        }
        if requested != recorded {
            return Err("Resume id does not match the session".into());
        }
    }
    Ok(recorded)
}

/// Start only the chosen provider executable, with its recorded session and permissions.
pub async fn native_terminal(provider: ProviderKind, id: &str) -> Result<Value, String> {
    if crate::settings::current().privacy.local_sessions_only {
        return Err(LOCAL_SESSION_REQUIRED.into());
    }
    if !is_session_id(id) {
        return Err("Invalid session id".into());
    }
    let name = cli_name_for_board(provider);
    let alias = id.to_owned();
    let recorded = tokio::task::spawn_blocking(move || recorded_session_id(provider, &alias))
        .await
        .map_err(|e| e.to_string())??;
    let lock = crate::checkpoint::session_lock(provider, &recorded);
    let _guard = lock.lock().await;
    crate::conversations::check_writer(provider, &recorded, Some(id))?;
    let term = crate::terminal::native_id(name, &recorded);
    let cwd = crate::remote::board_cwd(name, id)
        .await
        .and_then(|p| crate::terminal::checked_dir(&p))
        .ok_or("Session folder is unavailable")?;
    let _login = if provider == ProviderKind::Codex {
        Some(crate::gpt_accounts::NATIVE_LAUNCH.lock().await)
    } else {
        None
    };
    // Claude and Antigravity: the execution login chosen in Account limits, as the
    // session's managed process runs on it (`owned::stream`, `owned::acp`).
    let _selected = crate::provider_login::reading(provider).await;
    if !crate::terminal::native_open(name, &recorded) {
        let legacy = id.to_owned();
        let id = recorded;
        let options = if provider == ProviderKind::Codex {
            Some(crate::gpt_accounts::native_options().await?)
        } else {
            let mut login = tokio::process::Command::new("seeagents-login-env");
            crate::provider_login::configure(&mut login, provider).await?;
            Some(login)
        };
        let program = tokio::task::spawn_blocking({
            let id = id.clone();
            move || {
                if !owned::owns(provider, &id) {
                    let owner = crate::board::session_owner(name, &id);
                    if owner.pid.is_some() || owner.desktop_hosted {
                        return Err(
                            "This session is open in another window. Run the command there."
                                .to_owned(),
                        );
                    }
                }
                let bin = need_cli(cli_name(provider))?;
                let native = crate::platform::cli_command(&bin);
                let native = native.as_std();
                let mut cmd = portable_pty::CommandBuilder::new(native.get_program());
                cmd.args(native.get_args());
                if let Some(options) = &options {
                    cmd.args(options.as_std().get_args());
                }
                for (k, v) in native
                    .get_envs()
                    .chain(options.iter().flat_map(|c| c.as_std().get_envs()))
                {
                    if let Some(v) = v {
                        cmd.env(k, v);
                    } else {
                        cmd.env_remove(k);
                    }
                }
                crate::terminal::terminal_env(&mut cmd);
                // As a message from chat would run (`send_verified`).
                let picks = session_picks(provider, &id, &legacy);
                match provider {
                    ProviderKind::Codex => {
                        cmd.arg("resume");
                        cmd.args(perm::codex_args(&picks, true));
                        cmd.arg(&id);
                    }
                    ProviderKind::Claude => {
                        if let Some((key, dir)) = crate::profiles::launch_env(provider, Some(&id))?
                        {
                            for k in [
                                "ANTHROPIC_API_KEY",
                                "ANTHROPIC_AUTH_TOKEN",
                                "ANTHROPIC_BASE_URL",
                                "ANTHROPIC_CUSTOM_HEADERS",
                                "CLAUDE_CODE_USE_BEDROCK",
                                "CLAUDE_CODE_USE_VERTEX",
                                "CLAUDE_CODE_USE_FOUNDRY",
                            ] {
                                cmd.env_remove(k);
                            }
                            cmd.env(key, dir);
                        }
                        cmd.env_remove("CLAUDECODE");
                        cmd.args(perm::cli_args(provider, &picks));
                        cmd.args(["--resume", &id]);
                    }
                    ProviderKind::Antigravity => {
                        cmd.args(perm::cli_args(provider, &picks));
                        cmd.arg(format!("--conversation={id}"));
                    }
                }
                Ok(cmd)
            }
        })
        .await
        .map_err(|e| e.to_string())??;
        owned::release_for_cli(provider, &id).await?;
        let mut program = program;
        program.cwd(&cwd);
        let (at, key) = (cwd.clone(), term.clone());
        tokio::task::spawn_blocking(move || crate::terminal::open_native(&key, &at, program))
            .await
            .map_err(|e| e.to_string())??;
    }
    Ok(serde_json::json!({ "ticket": crate::terminal::issue(term.clone(), cwd), "term": term }))
}

/// A goal is an app-server operation. It must never fall through to an ordinary prompt.
pub async fn codex_goal(id: &str, command: GoalCommand) -> Result<Value, String> {
    if !is_session_id(id) {
        return Err("Invalid session id".into());
    }
    command.validate()?;
    let alias = id.to_owned();
    let recorded =
        tokio::task::spawn_blocking(move || recorded_session_id(ProviderKind::Codex, &alias))
            .await
            .map_err(|e| e.to_string())??;
    let lock = crate::checkpoint::session_lock(ProviderKind::Codex, &recorded);
    let _held = lock.lock().await;
    if !matches!(command, GoalCommand::Get) {
        crate::conversations::check_writer(ProviderKind::Codex, &recorded, Some(id))?;
    }
    if !matches!(command, GoalCommand::Get) && crate::terminal::native_open("codex", &recorded) {
        return Err("End this session's native CLI before changing its goal in chat".into());
    }
    let bin = need_cli("codex")?;
    let cwd = resume_directory(ProviderKind::Codex, id, None).await?;
    owned::codex::goal(&bin, &recorded, cwd.as_deref(), &command).await
}

type Wanted = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

tokio::task_local! {
    /// Set by [`while_wanted`] for a schedule: whether the prompt being sent in this task still
    /// should be.
    static WANTED: Wanted;
}

/// Run `send`, which asks `wanted` once it has its turn, right before anything goes out.
pub(crate) async fn while_wanted<T>(
    wanted: impl Fn() -> bool + Send + Sync + 'static,
    send: impl Future<Output = T>,
) -> T {
    WANTED.scope(std::sync::Arc::new(wanted), send).await
}

pub(crate) fn check_wanted() -> Result<(), StartFailed> {
    if WANTED.try_with(|wanted| wanted()).unwrap_or(true) {
        Ok(())
    } else {
        Err("Taken back before the message was sent".into())
    }
}

/// Send a follow-up prompt into the exact session. Claude, Antigravity and Codex go to
/// the process SeeAgents holds for them (`owned`); a Codex thread another program is
/// writing (Codex Desktop) gets it through `codex queue`. Without an app-server Codex
/// uses `codex exec resume`; without the CLI it falls back to native GUI app
/// activation + safe copy. A failure tells a message that may have been taken from one
/// that was not.
pub(crate) async fn try_send_prompt(
    mut req: SendSessionPromptReq,
) -> Result<SendSessionPromptResp, StartFailed> {
    if !is_session_id(&req.session_id) {
        return Err("Invalid session id".into());
    }
    let (provider, id) = (req.provider, req.session_id.clone());
    let recorded = tokio::task::spawn_blocking(move || recorded_session_id(provider, &id))
        .await
        .map_err(|e| e.to_string())??;
    let recorded = verified_resume(recorded, req.resume_id.as_deref())?;
    let lock = crate::checkpoint::session_lock(req.provider, &recorded);
    req.resume_id = Some(recorded.clone());
    let _held = lock.lock().await;
    let legacy = std::mem::replace(&mut req.session_id, recorded);
    send_verified(req, Some(&legacy)).await
}

pub(crate) async fn send_prompt_with_checkpoint(
    req: SendSessionPromptReq,
) -> Result<SendSessionPromptResp, String> {
    // Rewind already holds the checkpoint lock and supplies its canonical id.
    send_verified(req, None).await.map_err(String::from)
}

async fn send_verified(
    req: SendSessionPromptReq,
    legacy: Option<&str>,
) -> Result<SendSessionPromptResp, StartFailed> {
    check_local_prompt(&req.prompt)?;
    crate::conversations::check_writer(req.provider, &req.session_id, legacy)?;
    if crate::terminal::native_open(cli_name_for_board(req.provider), &req.session_id) {
        return Err(
            "The provider CLI is open for this session. End the CLI to send from chat.".into(),
        );
    }
    let checkpoint = crate::checkpoint::before_send(&req).await;
    let (provider, session) = (req.provider, req.session_id.clone());
    let mut picks = session_picks(provider, &session, legacy.unwrap_or(&session));
    if req.from_phone {
        picks = perm::phone_picks(provider, &picks);
        // Written down, as a queued message reads them again when its turn comes. A
        // branch gets its own, the session it leaves is not changed.
        if !req.fork {
            perm::initialize(provider, &session, &picks).await?;
        }
    }
    let resp = send_prompt_inner(req, picks).await;
    crate::checkpoint::after_send(checkpoint, provider, &session, &resp).await;
    if let Ok(resp) = &resp
        && let Some(branch) = &resp.session_id
        && let Some(dir) = owned::registry::data_dir()
    {
        let of = crate::conversations::Segment {
            provider,
            id: session,
        };
        if let Err(e) = crate::conversations::branched(&dir, &of, legacy, branch) {
            tracing::warn!(error = %e, "a branch is shown without the earlier part");
        }
    }
    resp
}

async fn send_prompt_inner(
    req: SendSessionPromptReq,
    picks: perm::Picks,
) -> Result<SendSessionPromptResp, StartFailed> {
    let _login = crate::provider_login::reading(req.provider).await;
    check_wanted()?;
    let prompt = req.prompt.trim().to_owned();
    if prompt.is_empty() {
        return Err("Prompt is empty".into());
    }
    // Ids become CLI arguments: never anything an option parser could take as a flag.
    if !is_session_id(&req.session_id)
        || req
            .resume_id
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty() && !is_session_id(r.trim()))
        || req.resume_at.as_deref().is_some_and(|r| !is_session_id(r))
    {
        return Err("Invalid session id".into());
    }
    if (req.resume_at.is_some() && !req.fork)
        || (req.fork && req.provider == ProviderKind::Antigravity)
    {
        return Err("conversation_unsupported".into());
    }
    if !req.auto_send {
        return Err("Automatic submission is disabled for this request.".into());
    }
    if req.route.as_deref() == Some("live")
        && crate::provider_login::selection(req.provider)?.is_none()
        && !req.fork
        && !(req.provider == ProviderKind::Codex && crate::gpt_accounts::customized()?)
    {
        return send_to_live_session(&req, &prompt)
            .await
            .map_err(|message| StartFailed {
                // The other program may have it, or has it in its input already.
                uncertain: message == QUEUE_TIMED_OUT
                    || message == PASTED_NOT_SENT
                    || message == NATIVE_TIMED_OUT,
                stopped: false,
                message,
            });
    }

    let resume_id = req
        .resume_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&req.session_id);
    if let Some(bin) = find_cli_binary(cli_name(req.provider)) {
        let cwd = resume_directory(req.provider, resume_id, req.cwd.as_deref()).await?;
        let cwd = cwd.as_deref();
        // Antigravity: an `agy acp` SeeAgents holds (see `owned::acp`), unless a
        // stream-json process already holds the conversation or ACP cannot be used.
        if req.provider == ProviderKind::Antigravity
            && !owned::stream::holds(req.provider, resume_id).await
        {
            match owned::acp::send(
                &bin,
                cwd,
                resume_id,
                &prompt,
                &acp_choice(&req.model, &req.effort, &picks),
            )
            .await
            {
                Ok(()) => {
                    return Ok(SendSessionPromptResp {
                        ok: true,
                        mode: "owned".into(),
                        target: req.provider.display_name().to_owned(),
                        auto_sent: true,
                        hint: None,
                        session_id: None,
                    });
                }
                Err(e) if owned::acp::unavailable(&e) => {
                    tracing::warn!(error = %e, "agy acp unavailable; using stream-json");
                }
                Err(e) => return Err(e.into()),
            }
        }
        // Claude (and Antigravity without ACP): SeeAgents keeps the session running
        // itself (see `owned`).
        if let Some(cli) = owned::stream::Cli::of(req.provider) {
            let fast = (req.provider == ProviderKind::Claude)
                .then_some(req.fast.as_deref())
                .flatten();
            let mut args = model_args(
                req.provider,
                req.model.as_deref(),
                req.effort.as_deref(),
                fast,
            );
            let named = [&req.model, &req.effort, &req.fast].map(Option::is_some);
            owned::stream::keep_choice(cli, resume_id, &mut args, named).await;
            args.extend(perm::cli_args(req.provider, &picks));
            // The projects a scratch-workspace session really worked in, connected
            // again so the resumed or forked session does not ask for them.
            let mut extra: Vec<PathBuf> = Vec::new();
            if req.provider == ProviderKind::Claude {
                let id = resume_id.to_owned();
                let at = cwd.map(Path::to_path_buf);
                extra = tokio::task::spawn_blocking(move || {
                    workdirs::claude_extra_dirs(&id, at.as_deref())
                })
                .await
                .unwrap_or_default();
                for dir in &extra {
                    args.push(format!(
                        "--add-dir={}",
                        workdirs::without_verbatim_prefix(dir.clone()).display()
                    ));
                }
            }
            if let Some(at) = req.resume_at.as_deref().filter(|_| req.fork) {
                args.push(format!("--resume-session-at={at}"));
            }
            if req.provider == ProviderKind::Claude
                && !req.fork
                && !req.join
                && !owned::stream::fits_turn(resume_id, &args).await
            {
                return Err(owned::stream::TURN_SETTINGS.into());
            }
            let how = owned::stream::How {
                fork: req.fork,
                join: req.join,
                end_tasks: req.end_tasks,
            };
            let sent = owned::stream::send(cli, &bin, cwd, resume_id, &prompt, args, how).await?;
            let forked = sent.session_id != resume_id;
            if forked {
                perm::remember(req.provider, &sent.session_id, picks.clone()).await;
            }
            // A fork's log may hold no folder (only what follows a summary): keep them.
            workdirs::remember(&sent.session_id, &extra);
            return Ok(SendSessionPromptResp {
                ok: true,
                mode: "owned".into(),
                target: req.provider.display_name().to_owned(),
                auto_sent: true,
                hint: None,
                session_id: forked.then_some(sent.session_id),
            });
        }
        // Codex: the shared app-server SeeAgents holds. A thread another program is
        // writing (Codex Desktop) gets the message through `codex queue` instead.
        if req.provider == ProviderKind::Codex {
            let choice = codex_choice(&req.model, &req.effort, &req.fast, &picks);
            let sent = match req.resume_at.as_deref().filter(|_| req.fork) {
                Some(at) => {
                    owned::codex::send_fork_at(&bin, cwd, resume_id, at, &prompt, &choice).await
                }
                None => owned::codex::send(&bin, cwd, resume_id, &prompt, &choice, req.fork).await,
            };
            match sent {
                Ok(thread) if req.fork && thread == resume_id => {
                    return Err("Codex did not return a new thread for the fork".into());
                }
                Ok(thread) => {
                    if thread != resume_id {
                        perm::remember(req.provider, &thread, picks.clone()).await;
                    }
                    return Ok(SendSessionPromptResp {
                        ok: true,
                        mode: "owned".into(),
                        target: req.provider.display_name().to_owned(),
                        auto_sent: true,
                        hint: None,
                        session_id: (thread != resume_id).then_some(thread),
                    });
                }
                Err(e)
                    if is_codex_writer_conflict(&e.message)
                        && !req.fork
                        && !crate::gpt_accounts::customized()? =>
                {
                    return queue_codex(&bin, cwd, resume_id, &prompt).await;
                }
                // No app-server (an older Codex): `codex exec resume` below.
                Err(e) if owned::codex::unavailable(&e.message) && req.fork => {
                    return Err("This Codex version cannot fork the thread.".into());
                }
                Err(e)
                    if owned::codex::unavailable(&e.message)
                        && !crate::gpt_accounts::customized()? => {}
                Err(e) => return Err(e),
            }
        }
        let mut args = model_args(
            req.provider,
            req.model.as_deref(),
            req.effort.as_deref(),
            req.fast.as_deref(),
        );
        args.extend(perm::codex_args(&picks, true));
        return legacy_codex_resume(&bin, cwd, resume_id, &prompt, args).await;
    }
    // An account chosen for it, or a fork, needs the CLI. And nobody is there to paste a
    // scheduled message: that must not take over the clipboard.
    if crate::provider_login::selection(req.provider)?.is_some()
        || (req.provider == ProviderKind::Codex && crate::gpt_accounts::customized()?)
        || req.fork
        || WANTED.try_with(|_| ()).is_ok()
    {
        return Err(format!("cli_missing; cli: {}", cli_name(req.provider)).into());
    }
    // Fallback when the CLI is missing (Antigravity without `agy`): copy to clipboard & focus app ONLY.
    // Never auto-paste or press Enter into an unverified conversation window (prevents context pollution).
    let resp = open_native_app(OpenNativeAppReq {
        provider: req.provider,
        prompt: Some(prompt),
        app_override: None,
        resume_id: req.resume_id,
        cwd: req.cwd,
        auto_paste: false,
        auto_send: false,
    })
    .await?;

    Ok(SendSessionPromptResp {
        ok: resp.ok,
        mode: "native_app".into(),
        target: resp.app_opened,
        auto_sent: false,
        hint: Some(if resp.copied_prompt {
            format!(
                "Copied to the clipboard. Select the matching conversation in {}, then paste it.",
                req.provider.display_name()
            )
        } else {
            "The message could not be copied. Copy it from here and paste it in the app.".into()
        }),
        session_id: None,
    })
}

pub async fn stop_session_run(mut req: StopSessionRunReq) -> StopSessionRunResp {
    // A Codex log may be listed by its file name; its messages went to the thread it records.
    let (provider, id) = (req.provider, req.session_id.clone());
    if let Ok(Ok(recorded)) =
        tokio::task::spawn_blocking(move || recorded_session_id(provider, &id)).await
    {
        req.session_id = recorded;
    }
    let prov_key = match req.provider {
        ProviderKind::Codex => "codex",
        ProviderKind::Claude => "claude",
        ProviderKind::Antigravity => "antigravity",
    };
    match owned::stop(req.provider, &req.session_id).await {
        owned::StopResult::Stopped => {
            return StopSessionRunResp {
                ok: true,
                stopped: true,
            };
        }
        owned::StopResult::Failed => {
            return StopSessionRunResp {
                ok: false,
                stopped: false,
            };
        }
        owned::StopResult::NotOwned => {}
    }
    let tracker_key = format!("{prov_key}:{}", req.session_id);
    // Only a legacy process has this channel. A rejected owned interrupt must
    // leave its running flag and error intact.
    let stop = run_tracker()
        .lock()
        .ok()
        .and_then(|g| g.legacy.get(&tracker_key).cloned());
    let stopped = if let Some(stop) = stop {
        let (reply, result) = tokio::sync::oneshot::channel();
        stop.send(reply).await.is_ok() && result.await.unwrap_or(false)
    } else {
        false
    };
    StopSessionRunResp { ok: true, stopped }
}

/// Expand `~` and `~/…` while preserving missing paths.
pub fn expand_dir(raw: &str) -> String {
    let s = raw.trim();
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    if s == "~" {
        return home.display().to_string();
    }
    match s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        Some(rest) => home.join(rest).display().to_string(),
        None => s.to_owned(),
    }
}

fn session_directory(raw: Option<&str>) -> Result<PathBuf, String> {
    // No folder given (absent or blank) means home; a named folder must exist.
    let dir = match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => PathBuf::from(expand_dir(s)),
        None => dirs::home_dir().ok_or("Home directory unavailable")?,
    };
    if !dir.is_dir() {
        return Err(
            "The selected working directory no longer exists or is not a directory.".into(),
        );
    }
    Ok(dir)
}

pub async fn start_new_session(req: StartNewSessionReq) -> Result<StartNewSessionResp, String> {
    try_start_session(req).await.map_err(String::from)
}

/// [`start_new_session`], telling a prompt that may have been taken from one that was not.
pub(crate) async fn try_start_session(
    req: StartNewSessionReq,
) -> Result<StartNewSessionResp, StartFailed> {
    check_local_prompt(&req.prompt)?;
    let prompt = req.prompt.trim().to_owned();
    if prompt.is_empty() {
        return Err("Prompt is empty".into());
    }
    if let Some(p) = &req.permission {
        perm::clean(req.provider, p)?;
    }
    // Like a handoff: no new session for an agent turned off in Settings.
    handoff_target_enabled(&crate::settings::current(), req.provider)
        .map_err(|_| format!("{} is turned off in Settings", req.provider.display_name()))?;
    if req.account.as_deref().is_some_and(|a| !a.is_empty())
        && !crate::profiles::supported(req.provider)
    {
        return Err("This agent cannot start on another account yet".into());
    }

    if req.provider == ProviderKind::Codex {
        GoalCommand::for_new_session(&prompt)?;
    }
    let mut dir = session_directory(req.cwd.as_deref())?;
    let bin = need_cli(cli_name(req.provider))?;

    let worktree = req
        .worktree
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    if let Some(name) = worktree {
        let top = crate::worktree::create(&dir, name, req.worktree_base.as_deref()).await?;
        (dir, _) = crate::worktree::start_folder(&dir, &top).await;
    }
    let created = worktree.map(|_| dir.clone());
    start_session_in(req, &bin, dir, &prompt).await.map_err(|mut e| {
        if let Some(path) = created {
            e.message = format!("{}. Worktree created at {}. Retry using that directory and omit the new branch name.", e.message, path.display());
        }
        e
    })
}

/// A provider switched off in settings (`providers.*`) is never started for a handoff.
fn handoff_target_enabled(
    settings: &crate::settings::Settings,
    provider: ProviderKind,
) -> Result<(), String> {
    if settings.provider_enabled(provider) {
        Ok(())
    } else {
        Err(format!(
            "{} is turned off in Settings; turn it on to hand off to it",
            provider.display_name()
        ))
    }
}

/// A start that failed. `uncertain`: no answer said whether the provider took the
/// first prompt (it may still run); otherwise the prompt was certainly not taken.
#[derive(Debug, Clone)]
pub(crate) struct StartFailed {
    pub message: String,
    pub uncertain: bool,
    /// The user stopped the session before the prompt went out: not to be tried again.
    pub stopped: bool,
}

impl From<String> for StartFailed {
    fn from(message: String) -> Self {
        Self {
            message,
            uncertain: false,
            stopped: false,
        }
    }
}

impl From<&str> for StartFailed {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<StartFailed> for String {
    fn from(e: StartFailed) -> String {
        e.message
    }
}

/// Handoffs require a named, managed destination before its first turn. The
/// legacy CLI fallbacks can start work without returning any usable session id.
pub(crate) async fn start_handoff(
    provider: ProviderKind,
    cwd: &Path,
    prompt: &str,
    bind: impl FnOnce(&str) -> Result<(), String> + Send,
) -> Result<String, StartFailed> {
    handoff_target_enabled(&crate::settings::current(), provider)?;
    let _login = crate::provider_login::reading(provider).await;
    let bin = need_cli(cli_name(provider))?;
    let picks = perm::Picks::new();
    let checkpoint =
        crate::checkpoint::begin((provider != ProviderKind::Codex).then_some(cwd), prompt).await;
    let id = match provider {
        ProviderKind::Codex => {
            let choice = codex_choice(&None, &None, &None, &picks);
            owned::codex::start_bound(&bin, cwd, prompt, &choice, &picks, bind).await?
        }
        ProviderKind::Antigravity => {
            let choice = acp_choice(&None, &None, &picks);
            owned::acp::start_bound(&bin, cwd, prompt, &choice, &picks, bind).await?
        }
        ProviderKind::Claude => {
            let id = uuid::Uuid::new_v4().to_string();
            bind(&id)?;
            owned::stream::start_claude(&bin, cwd, &id, prompt, Vec::new(), &picks).await?;
            id
        }
    };
    checkpoint.finish(provider, &id).await;
    Ok(id)
}

async fn start_session_in(
    req: StartNewSessionReq,
    bin: &Path,
    dir: PathBuf,
    prompt: &str,
) -> Result<StartNewSessionResp, StartFailed> {
    let _login = crate::provider_login::reading(req.provider).await;
    let dir_str = dir.display().to_string();
    let provider = req.provider;
    let picks = req.permission.clone().unwrap_or_default();
    let account = req.account.clone().filter(|a| !a.is_empty());
    if let Some(requested) = account.as_deref()
        && crate::provider_login::selection(provider)?.is_some_and(|selected| selected != requested)
    {
        return Err("Choose this session’s account in Account limits first".into());
    }
    let checkpoint = crate::checkpoint::begin(
        (provider != ProviderKind::Codex).then_some(dir.as_path()),
        prompt,
    )
    .await;
    check_wanted()?;
    // A session SeeAgents holds (see `owned`), started before answering so a failure
    // reaches the user and the new id lets the page open it at once. The one-shot
    // CLI run below only when that way is not available at all.
    let new_id: Option<String> = match provider {
        ProviderKind::Codex => {
            let choice = codex_choice(&req.model, &req.effort, &req.fast, &picks);
            match owned::codex::start(bin, &dir, prompt, &choice, &picks).await {
                Ok(id) => Some(id),
                Err(e)
                    if owned::codex::unavailable(&e.message)
                        && !crate::gpt_accounts::customized()?
                        && GoalCommand::for_new_session(prompt)?.is_none() =>
                {
                    None
                }
                Err(e) => return Err(e),
            }
        }
        ProviderKind::Antigravity => {
            let choice = acp_choice(&req.model, &req.effort, &picks);
            match owned::acp::start(bin, &dir, prompt, &choice, &picks).await {
                Ok(id) => Some(id),
                Err(e) if owned::acp::unavailable(&e) => {
                    tracing::warn!(error = %e, "agy acp unavailable; using stream-json");
                    let args =
                        model_args(provider, req.model.as_deref(), req.effort.as_deref(), None);
                    owned::stream::start(owned::stream::Cli::Agy, bin, &dir, prompt, args, picks)
                        .await?;
                    // Named by agy once it answers: the board shows it then.
                    return Ok(StartNewSessionResp {
                        ok: true,
                        provider,
                        cwd: dir_str,
                        hint: None,
                        session_id: None,
                    });
                }
                Err(e) => return Err(e.into()),
            }
        }
        ProviderKind::Claude => {
            let id = uuid::Uuid::new_v4().to_string();
            // The profile goes with the id, so the launch (and every resume) uses it.
            if let Some(account) = &account {
                crate::profiles::bind(provider, &id, account)?;
            }
            let args = model_args(
                provider,
                req.model.as_deref(),
                req.effort.as_deref(),
                req.fast.as_deref(),
            );
            if let Err(e) = owned::stream::start_claude(bin, &dir, &id, prompt, args, &picks).await
            {
                crate::profiles::unbind(provider, &id);
                return Err(e.into());
            }
            Some(id)
        }
    };
    if let Some(id) = &new_id {
        checkpoint.finish(provider, id).await;
    }
    if new_id.is_some() {
        return Ok(StartNewSessionResp {
            ok: true,
            provider,
            cwd: dir_str,
            hint: None,
            session_id: new_id,
        });
    }

    let args = model_args(
        provider,
        req.model.as_deref(),
        req.effort.as_deref(),
        req.fast.as_deref(),
    );
    let new_id = legacy_codex_start(bin, &dir, prompt, args, picks).await?;
    Ok(StartNewSessionResp {
        ok: true,
        provider,
        cwd: dir_str,
        hint: None,
        session_id: new_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_awake_counts_work_but_skips_idle_and_waiting_sessions() {
        use owned::live::{self, Ev};
        let tracker = Mutex::new(RunTracker::default());
        let id = "keep-awake-waiting";
        let claude = ProviderKind::Claude;
        tracker.lock().unwrap().running = HashMap::from([
            (owned::key(claude, id), true),
            ("codex:idle".into(), false),
            ("antigravity:tool".into(), true),
        ]);
        assert_eq!(working_in(&tracker), 2);
        live::apply(claude, id, Ev::RequiresAction);
        assert_eq!(working_in(&tracker), 1);
        tracker.lock().unwrap().running.remove("antigravity:tool");
        assert_eq!(working_in(&tracker), 0);
        tracker.lock().unwrap().unnamed = 1;
        assert_eq!(working_in(&tracker), 1);
        live::ended(claude, id);
    }

    #[tokio::test]
    async fn a_prompt_taken_back_while_it_waited_is_not_sent() {
        assert!(check_wanted().is_ok());
        assert!(
            while_wanted(|| true, async { check_wanted() })
                .await
                .is_ok()
        );
        assert!(
            while_wanted(|| false, async { check_wanted() })
                .await
                .is_err()
        );
    }

    /// A stand-in for `codex` that notes each `queue` in `sent` and then runs `then`.
    #[cfg(unix)]
    fn fake_codex(then: &str) -> (PathBuf, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("seeagents-queue-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let (bin, sent) = (dir.join("codex"), dir.join("sent"));
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = queue ]; then echo \"$3\" >> '{}'; {then}; exit; fi\n\
             cat >>'{}'; echo 'thread is already has an active writer' >&2; exit 1\n",
            sent.display(),
            dir.join("exec").display()
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        (dir, bin, sent)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_message_codex_may_have_queued_before_it_hung_is_not_sent_again() {
        let _slot = owned::test_gate::slot().await;
        let (dir, bin, sent) = fake_codex("sleep 30");
        let Err(hung) = queue_codex(&bin, Some(&dir), "t", "hi").await else {
            panic!("it never answered");
        };
        assert!(hung.uncertain && !hung.stopped, "{}", hung.message);
        assert_eq!(fs::read_to_string(&sent).unwrap(), "--message=hi\n");
        fs::remove_dir_all(dir).unwrap();
        // Refused outright: a schedule may try it again.
        let (dir, bin, _) = fake_codex("echo no >&2; exit 1");
        let refused = queue_codex(&bin, Some(&dir), "t", "hi").await;
        assert!(refused.is_err_and(|e| !e.uncertain));
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_schedule_deleted_before_the_fallback_is_not_queued() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let _slot = owned::test_gate::slot().await;
        let (dir, bin, sent) = fake_codex("exit 0");
        let queue = queue_codex(&bin, Some(&dir), "t", "hi");
        assert!(while_wanted(|| false, queue).await.is_err());
        // Nor given to `codex exec`, where there is no app-server.
        let resume = legacy_codex_resume(&bin, Some(&dir), "t", "hi", Vec::new());
        assert!(while_wanted(|| false, resume).await.is_err());
        let start = legacy_codex_start(&bin, &dir, "hi", Vec::new(), Default::default());
        assert!(while_wanted(|| false, start).await.is_err());
        assert!(!dir.join("exec").exists());
        // Also when Codex says only after a moment that another program has the thread.
        static ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        static WANTS: AtomicBool = AtomicBool::new(true);
        for wants in [false, true] {
            WANTS.store(wants, Ordering::SeqCst);
            ASKED.store(0, Ordering::SeqCst);
            let id = uuid::Uuid::new_v4().to_string();
            let resume = legacy_codex_resume(&bin, Some(&dir), &id, "hi", Vec::new());
            let _ = while_wanted(
                // Still there when `codex exec` starts.
                || ASKED.fetch_add(1, Ordering::SeqCst) == 0 || WANTS.load(Ordering::SeqCst),
                resume,
            )
            .await;
            let key = format!("codex:{id}");
            for _ in 0..200 {
                if !run_tracker().lock().unwrap().legacy.contains_key(&key) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            assert_eq!(sent.exists(), wants);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_legacy_codex_that_fails_after_naming_its_thread_is_not_started_again() {
        let id = uuid::Uuid::new_v4().to_string();
        let run = async |script: String| {
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.args(["-c", &script])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            let child = spawn_legacy(&mut cmd).unwrap();
            monitor_new_codex(child, "hi".into(), "/tmp/x".into(), Default::default()).await
        };
        let named = serde_json::json!({"type": "thread.started", "thread_id": id});
        let failed = run(format!(
            "cat >/dev/null; echo '{named}'; echo no >&2; exit 1"
        ))
        .await;
        assert_eq!(failed.unwrap().as_deref(), Some(id.as_str()));
        let key = format!("codex:{id}");
        assert!(run_tracker().lock().unwrap().last_error.contains_key(&key));
        assert!(run("cat >/dev/null; exit 1".into()).await.is_err());
    }

    #[tokio::test]
    async fn legacy_codex_remembers_initial_picks_as_soon_as_thread_is_named() {
        use tokio::io::AsyncWriteExt;
        let id = uuid::Uuid::new_v4().to_string();
        let picks: perm::Picks = [
            ("approval".into(), "untrusted".into()),
            ("sandbox".into(), "read-only".into()),
        ]
        .into();
        let (reader, mut writer) = tokio::io::duplex(4096);
        let task = tokio::spawn(remember_new_codex(reader, picks.clone()));
        writer
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({"type":"thread.started","thread_id":id})
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while perm::get(ProviderKind::Codex, &id) != picks {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // The CLI is still running; the selection is already visible.
        assert!(!task.is_finished());
        drop(writer);
        assert_eq!(task.await.unwrap(), Some(id));
    }

    #[test]
    fn reads_codex_titles_with_bundled_sqlite_without_creating_side_files() {
        let dir = std::env::temp_dir().join(format!("seeagents-sqlite-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let db = dir.join("state 5.sqlite");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE threads (id TEXT PRIMARY KEY, name TEXT);
                 INSERT INTO threads VALUES ('t1', '합성 스레드 제목'), ('t2', '   '), ('t3', NULL), ('t4', 'Second');",
            )
            .unwrap();
        }
        let mut titles = read_codex_thread_titles(&db);
        titles.sort();
        assert_eq!(
            titles,
            vec![
                ("t1".to_owned(), "합성 스레드 제목".to_owned()),
                ("t4".to_owned(), "Second".to_owned())
            ]
        );
        // Read-only + immutable: nothing may appear next to the database.
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names.len(), 1, "unexpected side files: {names:?}");
        assert!(read_codex_thread_titles(&dir.join("missing.sqlite")).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_session_index_names_are_preferred_and_scoped_to_the_rollout_root() {
        let dir =
            std::env::temp_dir().join(format!("seeagents-codex-index-{}", uuid::Uuid::new_v4()));
        let rollout = dir.join("sessions/2026/12/04/rollout.jsonl");
        fs::create_dir_all(rollout.parent().unwrap()).unwrap();
        let db = dir.join("state_5.sqlite");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch("CREATE TABLE threads (id TEXT PRIMARY KEY, name TEXT); INSERT INTO threads VALUES ('thread','SQLite name'), ('other','SQLite fallback');").unwrap();
        }
        fs::write(dir.join("session_index.jsonl"), concat!(
            "{\"id\":\"thread\",\"thread_name\":\"Latest name\",\"updated_at\":\"2026-12-04T04:00:00Z\"}\n",
            "{\"id\":\"thread\",\"thread_name\":\"Old name\",\"updated_at\":\"2026-12-03T04:00:00Z\"}\n",
            "{\"id\":\"thread\",\"thread_name\":\"  \",\"updated_at\":\"2026-12-05T04:00:00Z\"}\n",
            "malformed line\n",
            "{\"id\":\"index-only\",\"thread_name\":\"Index only\",\"updated_at\":\"2026-12-04T04:00:00Z\"}\n",
            "{\"id\":\"thread\",\"thread_name\":\"unfinished\""
        )).unwrap();
        assert_eq!(
            codex_title_for_path(&rollout, "thread").as_deref(),
            Some("Latest name")
        );
        assert_eq!(
            codex_title_for_path(&rollout, "other").as_deref(),
            Some("SQLite fallback")
        );
        assert_eq!(
            codex_title_for_path(&rollout, "index-only").as_deref(),
            Some("Index only")
        );
        assert_eq!(codex_title_for_path(&rollout, "missing"), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn detects_codex_active_writer_conflict() {
        let sample = "2026-11-28T07:00:57.765673Z ERROR codex_core::session::session: failed to initialize thread persistence: thread-store conflict: thread 019fcc07-ad86-7b30-bed8-2012d9471d60 already has an active writer\nError: thread/resume: thread/resume failed: thread 019fcc07-ad86-7b30-bed8-2012d9471d60 already has an active writer (code -32600)";
        assert!(is_codex_writer_conflict(sample));
        assert!(!is_codex_writer_conflict("Error: network timeout"));
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
    /// Efforts this model accepts (empty = the provider's list).
    pub efforts: Vec<String>,
    /// Faster service tiers (empty = the provider's list).
    pub fast: Vec<FastTier>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FastTier {
    pub id: String,
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderModels {
    pub models: Vec<ModelChoice>,
    pub efforts: Vec<String>,
    /// Fast tiers when a model lists none of its own.
    pub fast: Vec<FastTier>,
    /// What the CLI uses when nothing is chosen.
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelsResp {
    pub claude: ProviderModels,
    pub codex: ProviderModels,
    /// From `agy models` (`agy_models`): a model's levels are its efforts.
    pub antigravity: ProviderModels,
}

/// The models, efforts and speeds Claude is offered with: aliases for its latest models.
/// The defaults are not filled in.
pub(crate) fn claude_models() -> ProviderModels {
    ProviderModels {
        models: [
            ("fable", "Fable"),
            ("opus", "Opus"),
            ("sonnet", "Sonnet"),
            ("haiku", "Haiku"),
        ]
        .into_iter()
        .map(|(id, label)| ModelChoice {
            id: id.to_owned(),
            label: label.to_owned(),
            efforts: Vec::new(),
            fast: Vec::new(),
        })
        .collect(),
        efforts: ["low", "medium", "high", "xhigh", "max"]
            .map(str::to_owned)
            .to_vec(),
        fast: vec![FastTier {
            id: "fast".into(),
            name: "Fast".into(),
            description: "Faster output, uses more of the plan".into(),
        }],
        default_model: None,
        default_effort: None,
    }
}

/// [`claude_models`] with the versions Claude Code names, and the ones it has besides.
/// Blocking.
pub(crate) fn offered_claude_models() -> ProviderModels {
    let bin = find_cli_binary(cli_name(ProviderKind::Claude));
    let named = claude_models::known(bin.as_deref());
    let mut offered = claude_models();
    if !named.models.is_empty() {
        offered.models = named.models;
    }
    offered.default_model = named.default;
    offered
}

/// The folder an agent keeps its configuration in.
fn config_dir(variable: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(fallback)))
}

/// `GET /api/models`: what the model and effort pickers offer. Codex lists what its own
/// model cache says.
pub fn available_models() -> ModelsResp {
    let claude_settings: Option<Value> = config_dir("CLAUDE_CONFIG_DIR", ".claude")
        .and_then(|p| fs::read(p.join("settings.json")).ok())
        .and_then(|b| serde_json::from_slice(&b).ok());
    let claude_value = |key: &str| {
        claude_settings
            .as_ref()?
            .get(key)?
            .as_str()
            .map(str::to_owned)
    };
    // Both ask a program, so side by side.
    let agy = find_cli_binary(cli_name(ProviderKind::Antigravity));
    let (offered, antigravity) = std::thread::scope(|s| {
        let offered = s.spawn(offered_claude_models);
        let agy = agy_models::provider_models(agy.as_deref());
        (offered.join().unwrap_or_else(|_| claude_models()), agy)
    });
    let claude = ProviderModels {
        default_model: std::env::var("ANTHROPIC_MODEL")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| claude_value("model"))
            .or_else(|| offered.default_model.clone()),
        default_effort: claude_value("effortLevel"),
        ..offered
    };

    let codex_dir = config_dir("CODEX_HOME", ".codex");
    let mut codex_models = Vec::new();
    // The level a model runs with when none is chosen.
    let mut codex_levels = HashMap::new();
    if let Some(cache) = codex_dir
        .as_ref()
        .and_then(|h| fs::read(h.join("models_cache.json")).ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        && let Some(list) = cache.get("models").and_then(Value::as_array)
    {
        for m in list {
            if m.get("visibility").and_then(Value::as_str) == Some("hide") {
                continue;
            }
            let Some(id) = m.get("slug").and_then(Value::as_str) else {
                continue;
            };
            let label = m.get("display_name").and_then(Value::as_str).unwrap_or(id);
            let efforts = m
                .get("supported_reasoning_levels")
                .and_then(Value::as_array)
                .map(|levels| {
                    levels
                        .iter()
                        .filter_map(|l| l.get("effort").and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let fast = m
                .get("service_tiers")
                .and_then(Value::as_array)
                .map(|tiers| {
                    tiers
                        .iter()
                        .filter_map(|t| {
                            Some(FastTier {
                                id: t.get("id")?.as_str()?.to_owned(),
                                name: t
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Fast")
                                    .to_owned(),
                                description: t
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let Some(level) = m.get("default_reasoning_level").and_then(Value::as_str) {
                codex_levels.insert(id.to_owned(), level.to_owned());
            }
            codex_models.push(ModelChoice {
                id: id.to_owned(),
                label: label.to_owned(),
                efforts,
                fast,
            });
        }
    }
    let config = codex_dir
        .and_then(|p| fs::read_to_string(p.join("config.toml")).ok())
        .and_then(|s| toml::from_str::<toml::Table>(&s).ok());
    let toml_value = |key: &str| {
        let cfg = config.as_ref()?;
        let profile = cfg
            .get("profile")
            .and_then(|v| v.as_str())
            .and_then(|name| cfg.get("profiles")?.get(name));
        profile
            .and_then(|p| p.get(key))
            .or_else(|| cfg.get(key))?
            .as_str()
            .map(str::to_owned)
    };
    // Without one in its configuration, Codex runs the first model it lists.
    let codex_model =
        toml_value("model").or_else(|| codex_models.first().map(|m: &ModelChoice| m.id.clone()));
    let codex = ProviderModels {
        models: codex_models,
        efforts: ["low", "medium", "high", "xhigh"]
            .map(str::to_owned)
            .to_vec(),
        fast: Vec::new(),
        default_effort: toml_value("model_reasoning_effort")
            .or_else(|| codex_levels.remove(codex_model.as_ref()?)),
        default_model: codex_model,
    };
    ModelsResp {
        claude,
        codex,
        antigravity,
    }
}

#[cfg(test)]
mod model_arg_tests {
    use super::*;

    #[test]
    fn antigravity_gets_the_listed_slug() {
        // Nothing listed yet in tests: a model and level join into the slug.
        assert_eq!(
            model_args(
                ProviderKind::Antigravity,
                Some("gemini-4-neon"),
                Some("high"),
                None
            ),
            ["--model", "gemini-4-neon-high"]
        );
        assert_eq!(
            model_args(
                ProviderKind::Antigravity,
                Some("gemini-4-neon-low"),
                None,
                None
            ),
            ["--model", "gemini-4-neon-low"]
        );
        let c = acp_choice(
            &Some("gemini-4-neon".into()),
            &Some("xhigh".into()),
            &perm::Picks::new(),
        );
        assert_eq!(c.model.as_deref(), Some("gemini-4-neon-xhigh"));
        assert_eq!(c.effort, None);
    }

    #[test]
    fn model_effort_and_fast_become_safe_cli_args() {
        assert_eq!(
            model_args(ProviderKind::Claude, Some("opus"), Some("high"), None),
            ["--model", "opus", "--effort", "high"]
        );
        assert_eq!(
            model_args(
                ProviderKind::Codex,
                Some("gpt-6.2-sol"),
                Some("xhigh"),
                Some("priority")
            ),
            [
                "-m",
                "gpt-6.2-sol",
                "-c",
                "model_reasoning_effort=\"xhigh\"",
                "-c",
                "service_tier=\"priority\""
            ]
        );
        assert_eq!(
            model_args(ProviderKind::Claude, None, None, Some("fast")),
            ["--settings", r#"{"fastMode":true}"#]
        );
        assert!(
            model_args(
                ProviderKind::Claude,
                Some("--dangerous"),
                Some("a b"),
                Some("x y")
            )
            .is_empty()
        );
        assert!(model_args(ProviderKind::Codex, None, Some(""), None).is_empty());
        assert_eq!(
            model_args(
                ProviderKind::Claude,
                Some("claude-opus-5-5[1m]"),
                None,
                None
            ),
            ["--model", "claude-opus-5-5[1m]"]
        );
    }
}

#[derive(Debug, Deserialize)]
pub struct ShellReq {
    pub cwd: Option<String>,
    pub command: String,
}

#[derive(Debug, Serialize)]
pub struct ShellResp {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// Output was longer than the cap and was cut.
    pub truncated: bool,
    pub timed_out: bool,
    pub cwd: String,
}

const SHELL_OUTPUT_CAP: usize = 30_000;
const SHELL_TIMEOUT_SECS: u64 = 120;

/// `cut`: reading stopped at the cap, maybe inside a character.
fn cap_output(mut bytes: &[u8], cut: bool) -> (String, bool) {
    // That half character must not make Windows read all of it in the console code page.
    if cfg!(windows)
        && cut
        && let Err(e) = std::str::from_utf8(bytes)
        && e.error_len().is_none()
    {
        bytes = &bytes[..e.valid_up_to()];
    }
    let text = crate::worktree_setup::decode(bytes);
    if text.len() <= SHELL_OUTPUT_CAP {
        return (text, cut);
    }
    let mut end = SHELL_OUTPUT_CAP;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

static SHELLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Commands run with `!` that have not ended.
pub fn shells_running() -> usize {
    SHELLS.load(std::sync::atomic::Ordering::Relaxed)
}

struct ShellRunning;

impl ShellRunning {
    fn begin() -> Self {
        SHELLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self
    }
}

impl Drop for ShellRunning {
    fn drop(&mut self) {
        SHELLS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// `POST /api/sessions/shell`: the composer's `!command` mode. Runs one command in
/// the session's folder with the user's login shell (like typing it in a terminal
/// there), waits at most 2 minutes and returns capped output.
pub async fn run_shell(req: ShellReq) -> Result<ShellResp, String> {
    let command = req.command.trim().to_owned();
    if command.is_empty() {
        return Err("The command is empty".into());
    }
    // Unlike starting a session, a missing folder is an error here: running the
    // command somewhere else (the home folder) would be a surprise.
    let cwd = match req.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let p = match raw.strip_prefix("~/") {
                Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
                None => PathBuf::from(raw),
            };
            if !p.is_dir() {
                return Err(format!("Not a folder: {raw}"));
            }
            p
        }
        None => session_directory(None)?,
    };
    #[cfg(windows)]
    let mut cmd = crate::worktree_setup::shell(&command);
    #[cfg(not(windows))]
    let mut cmd = {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| Path::new(s).is_file())
            .unwrap_or_else(|| "/bin/sh".to_owned());
        let mut c = tokio::process::Command::new(shell);
        c.args(["-lc", &command]);
        c
    };
    crate::platform::Hidden::hidden(&mut cmd)
        .current_dir(&cwd)
        .env("PATH", enriched_path())
        .envs(crate::platform::agy_no_update())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    prepare_process_tree(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start the shell: {e}"))?;
    let _running = ShellRunning::begin();
    let pid = child.id().ok_or("Shell process unavailable")?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let waited = tokio::time::timeout(std::time::Duration::from_secs(SHELL_TIMEOUT_SECS), async {
        let (stdout, stderr) = tokio::try_join!(
            read_capped(stdout, SHELL_OUTPUT_CAP),
            read_capped(stderr, SHELL_OUTPUT_CAP),
        )?;
        // Reaped only after the pipes closed: while a background child still holds
        // them the leader's pid stays ours, so a timeout kills the right tree.
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((stdout, stderr, status))
    })
    .await;
    let cwd_text = cwd.display().to_string();
    match waited {
        Err(_) => {
            kill_process_tree(pid).await;
            let _ = child.kill().await;
            Ok(ShellResp {
                exit_code: None,
                stdout: String::new(),
                stderr: format!("Stopped after {SHELL_TIMEOUT_SECS}s."),
                truncated: false,
                timed_out: true,
                cwd: cwd_text,
            })
        }
        Ok(Err(e)) => Err(e.to_string()),
        Ok(Ok(((out, out_extra), (err, err_extra), status))) => {
            let (stdout, cut_out) = cap_output(&out, out_extra);
            let (stderr, cut_err) = cap_output(&err, err_extra);
            Ok(ShellResp {
                exit_code: status.code(),
                stdout,
                stderr,
                truncated: cut_out || cut_err,
                timed_out: false,
                cwd: cwd_text,
            })
        }
    }
}

#[cfg(test)]
mod shell_tests {
    use super::*;

    #[test]
    fn output_cut_inside_a_character_stays_readable() {
        let text = "가".repeat(SHELL_OUTPUT_CAP);
        let (out, cut) = cap_output(&text.as_bytes()[..SHELL_OUTPUT_CAP - 1], true);
        assert!(cut && out.starts_with("가가"));
        assert!(out.trim_end_matches('\u{fffd}').chars().all(|c| c == '가'));
        assert_eq!(cap_output("가".as_bytes(), false), ("가".into(), false));
        assert!(cap_output(text.as_bytes(), false).1);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn quotes_reach_cmd_as_typed() {
        let ran = run_shell(ShellReq {
            cwd: Some(std::env::temp_dir().display().to_string()),
            command: r#"echo "a b""#.into(),
        });
        assert_eq!(ran.await.unwrap().stdout.trim(), r#""a b""#);
    }

    #[tokio::test]
    async fn runs_in_the_folder_and_reports_the_exit_code() {
        let dir = std::env::temp_dir();
        let ok = run_shell(ShellReq {
            cwd: Some(dir.display().to_string()),
            // `cmd /C` on Windows separates commands with `&`.
            command: if cfg!(windows) {
                "echo hi& exit 3"
            } else {
                "echo hi; exit 3"
            }
            .into(),
        })
        .await
        .unwrap();
        assert_eq!(ok.stdout.trim(), "hi");
        assert_eq!(ok.exit_code, Some(3));
        assert!(
            run_shell(ShellReq {
                cwd: None,
                command: "  ".into()
            })
            .await
            .is_err()
        );
        assert!(
            run_shell(ShellReq {
                cwd: Some("/definitely/not/here".into()),
                command: "true".into()
            })
            .await
            .is_err()
        );
    }
}

mod commands;
pub use commands::GoalCommand;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SlashCommand {
    /// What is typed after `/` (or inserted into the prompt).
    pub name: String,
    pub description: String,
    /// `app` = handled by SeeAgents (model, effort, new, stop); `command` / `skill` =
    /// sent to the agent as text; `prompt` = Codex custom prompt.
    pub kind: &'static str,
    /// `user`, `project`, `session` or `app`.
    pub scope: &'static str,
    /// Text put in the composer when picked (for `app` items: empty).
    pub insert: String,
}

/// `description:` (or `name:`) from a Markdown file's front matter, else its first text line.
fn front_matter(text: &str) -> (Option<String>, String) {
    let mut name = None;
    let mut desc = String::new();
    let mut lines = text.lines().peekable();
    if text.starts_with("---") {
        lines.next();
        while let Some(line) = lines.next() {
            if line.trim() == "---" {
                break;
            }
            if let Some(v) = line.strip_prefix("name:") {
                name = Some(v.trim().trim_matches('"').to_owned());
            } else if let Some(v) = line.strip_prefix("description:") {
                desc = crate::library::yaml_block(v, &mut lines)
                    .unwrap_or_else(|| v.trim().trim_matches('"').to_owned());
            }
        }
    }
    if desc.is_empty() {
        desc = lines
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .unwrap_or("")
            .to_owned();
    }
    let desc: String = desc.chars().take(160).collect();
    (name, desc)
}

/// `<dir>/**/*.md` as slash commands; sub-folders become `a:b` names.
fn command_files(
    dir: &Path,
    scope: &'static str,
    kind: &'static str,
    prefix: &str,
    out: &mut Vec<SlashCommand>,
) {
    fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && depth < 3 {
                walk(&p, depth + 1, found);
            } else if p.extension().and_then(|e| e.to_str()) == Some("md") {
                found.push(p);
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, 0, &mut found);
    for path in found {
        let Ok(rel) = path.strip_prefix(dir) else {
            continue;
        };
        let name = rel
            .with_extension("")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(":");
        let text = fs::read_to_string(&path).unwrap_or_default();
        let (_, description) = front_matter(&text);
        let name = format!("{prefix}{name}");
        out.push(SlashCommand {
            insert: format!("/{name} "),
            name,
            description,
            kind,
            scope,
        });
    }
}

/// Antigravity workflows: `<dir>/*.md`, run as `/<file name>`.
fn workflow_files(dir: &Path, scope: &'static str, out: &mut Vec<SlashCommand>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let text = fs::read_to_string(&path).unwrap_or_default();
        let (_, description) = front_matter(&text);
        out.push(SlashCommand {
            insert: format!("/{name} "),
            name: name.to_owned(),
            description,
            kind: "command",
            scope,
        });
    }
}

/// `<dir>/<skill>/SKILL.md` as skills.
fn skill_dirs(dir: &Path, scope: &'static str, invoke: char, out: &mut Vec<SlashCommand>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.path().join("SKILL.md");
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let (name, description) = front_matter(&text);
        let name = name.unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned());
        out.push(SlashCommand {
            insert: format!("{invoke}{name} "),
            name,
            description,
            kind: "skill",
            scope,
        });
    }
}

/// `GET /api/commands?provider=&cwd=`: what `/` offers in the composer for this agent:
/// the app's own actions, then the user's and the project's commands and skills.
pub fn slash_commands(provider: ProviderKind, cwd: Option<&str>) -> Vec<SlashCommand> {
    let app = |name: &str, description: &str| SlashCommand {
        name: name.to_owned(),
        description: description.to_owned(),
        kind: "app",
        scope: "app",
        insert: String::new(),
    };
    let mut out = vec![
        app("model", "Change the model for the next messages"),
        app(
            "effort",
            "Change the reasoning effort for the next messages",
        ),
        app("new", "Start a new session in this folder"),
        app("stop", "Stop the run started from here"),
    ];
    for (name, description) in [
        ("pwd", "Show the session folder"),
        ("rename", "Rename this session in SeeAgents"),
        ("diff", "Review workspace changes"),
        ("context", "Show the context window usage"),
        ("recap", "Summarize the loaded transcript"),
        ("handoff", "Continue in another provider in the same pane"),
    ] {
        out.push(app(name, description));
    }
    if provider != ProviderKind::Antigravity {
        out.push(app(
            "fork",
            "Send the next message as a new branch of this conversation",
        ));
    }
    out.push(app("review", "Open the workspace changes"));
    out.push(app("terminal", "Open the session terminal"));
    if provider == ProviderKind::Codex {
        out.push(app("goal", "View or update the thread goal"));
    }
    if provider != ProviderKind::Antigravity {
        out.push(app("compact", "Compact this conversation"));
    }
    let home = dirs::home_dir().unwrap_or_default();
    let project = cwd.map(PathBuf::from).filter(|p| p.is_dir());
    let mut found = Vec::new();
    match provider {
        ProviderKind::Claude => {
            if let Some(p) = &project {
                command_files(
                    &p.join(".claude/commands"),
                    "project",
                    "command",
                    "",
                    &mut found,
                );
                skill_dirs(&p.join(".claude/skills"), "project", '/', &mut found);
            }
            command_files(
                &home.join(".claude/commands"),
                "user",
                "command",
                "",
                &mut found,
            );
            skill_dirs(&home.join(".claude/skills"), "user", '/', &mut found);
        }
        ProviderKind::Codex => {
            command_files(
                &home.join(".codex/prompts"),
                "user",
                "prompt",
                "prompts:",
                &mut found,
            );
            if let Some(p) = &project {
                skill_dirs(&p.join(".codex/skills"), "project", '$', &mut found);
            }
            skill_dirs(&home.join(".codex/skills"), "user", '$', &mut found);
        }
        ProviderKind::Antigravity => {
            // Where `agy` looks (its bundled customization guide): skills and
            // workflows in the workspace's `.agents` folder (or `.agent`, `_agents`,
            // `_agent`), then the user's `~/.gemini/config`. Both run as `/name`.
            if let Some(p) = &project {
                for folder in [".agents", ".agent", "_agents", "_agent"] {
                    skill_dirs(&p.join(folder).join("skills"), "project", '/', &mut found);
                    workflow_files(&p.join(folder).join("workflows"), "project", &mut found);
                }
            }
            let config = home.join(".gemini/config");
            skill_dirs(&config.join("skills"), "user", '/', &mut found);
            if let Ok(plugins) = fs::read_dir(config.join("plugins")) {
                let mut plugins: Vec<PathBuf> = plugins.flatten().map(|e| e.path()).collect();
                plugins.sort();
                for plugin in plugins {
                    skill_dirs(&plugin.join("skills"), "user", '/', &mut found);
                }
            }
            workflow_files(&config.join("global_workflows"), "user", &mut found);
            workflow_files(&config.join("workflows"), "user", &mut found);
        }
    }
    // A project item hides a user item of the same name, as in the CLIs.
    let mut seen = std::collections::HashSet::new();
    found.retain(|c| seen.insert(c.name.clone()));
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.truncate(300);
    out.extend(found);
    out.extend(commands::interactive(provider));
    out
}

#[cfg(test)]
mod slash_tests {
    use super::*;

    #[test]
    fn shared_workspace_commands_are_available_for_every_provider() {
        for provider in [
            ProviderKind::Claude,
            ProviderKind::Codex,
            ProviderKind::Antigravity,
        ] {
            let list = slash_commands(provider, None);
            for name in ["pwd", "rename", "diff", "context", "recap", "handoff"] {
                assert!(
                    list.iter()
                        .any(|command| command.name == name && command.kind == "app")
                );
            }
        }
    }

    #[test]
    fn lists_project_commands_and_skills_with_descriptions() {
        let dir = std::env::temp_dir().join(format!("seeagents-slash-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(dir.join(".claude/commands/git")).unwrap();
        fs::write(
            dir.join(".claude/commands/git/ship.md"),
            "---\ndescription: Commit and push\n---\nDo it",
        )
        .unwrap();
        fs::create_dir_all(dir.join(".claude/skills/review")).unwrap();
        fs::write(
            dir.join(".claude/skills/review/SKILL.md"),
            "---\nname: review\ndescription: Review the diff\n---\n",
        )
        .unwrap();
        let list = slash_commands(ProviderKind::Claude, Some(dir.to_str().unwrap()));
        let ship = list
            .iter()
            .find(|c| c.name == "git:ship")
            .expect("namespaced command");
        assert_eq!(
            (ship.description.as_str(), ship.insert.as_str()),
            ("Commit and push", "/git:ship ")
        );
        let review = list
            .iter()
            .find(|c| c.name == "review" && c.scope == "project")
            .expect("project skill");
        assert_eq!((review.kind, review.scope), ("skill", "project"));
        assert_eq!(list[0].kind, "app");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_description_written_as_a_yaml_block_is_read() {
        let text =
            "---\ndescription: >-\n  Review the diff\n  and say why\nname: review\n---\nBody\n";
        let read = (Some("review".into()), "Review the diff and say why".into());
        assert_eq!(front_matter(text), read);
        // Nothing in the block: the first line of the text, as without a description.
        let text = "---\ndescription: |\n---\nBody\n";
        assert_eq!(front_matter(text), (None, "Body".into()));
    }

    #[test]
    fn antigravity_lists_workspace_skills_and_workflows() {
        let dir = std::env::temp_dir().join(format!("seeagents-slash-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(dir.join(".agents/skills/deploy")).unwrap();
        fs::write(
            dir.join(".agents/skills/deploy/SKILL.md"),
            "---\nname: deploy\ndescription: Ship it\n---\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("_agent/workflows")).unwrap();
        fs::write(
            dir.join("_agent/workflows/release.md"),
            "# Release\nCut a release",
        )
        .unwrap();
        // Claude's folders are not Antigravity's.
        fs::create_dir_all(dir.join(".claude/skills/other")).unwrap();
        fs::write(
            dir.join(".claude/skills/other/SKILL.md"),
            "---\nname: other\n---\n",
        )
        .unwrap();
        let list = slash_commands(ProviderKind::Antigravity, Some(dir.to_str().unwrap()));
        let deploy = list.iter().find(|c| c.name == "deploy").expect("skill");
        assert_eq!(
            (deploy.kind, deploy.scope, deploy.insert.as_str()),
            ("skill", "project", "/deploy ")
        );
        let release = list.iter().find(|c| c.name == "release").expect("workflow");
        assert_eq!(
            (release.description.as_str(), release.insert.as_str()),
            ("Cut a release", "/release ")
        );
        assert!(list.iter().all(|c| c.name != "other"));
        assert!(list.iter().all(|c| c.name != "fork" || c.kind == "native"));
        fs::remove_dir_all(&dir).ok();
    }
}

/// A session id as Claude Code and Codex write them: letters, digits, `-`, `_`, not
/// starting with `-` (so it can never read as a command-line option).
pub fn is_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod session_id_tests {
    use super::*;

    #[test]
    fn live_paste_stops_are_told_apart() {
        let not_front = "execution error: claude_not_in_front (9001)";
        let not_sent = "execution error: pasted_not_sent (9002)";
        assert!(live_paste_error(not_front).contains("copied"));
        assert!(live_paste_error(not_sent).contains("not sent"));
        assert!(live_paste_error("-1743").contains("Automation"));
    }

    #[test]
    fn a_long_tool_only_turn_stays_live_but_an_old_one_does_not() {
        let path =
            std::env::temp_dir().join(format!("seeagents-live-{}.jsonl", uuid::Uuid::new_v4()));
        let ago = |mins: i64| (Utc::now() - chrono::Duration::minutes(mins)).to_rfc3339();
        let tool_use = |ts: String| {
            serde_json::json!({ "type": "assistant", "timestamp": ts,
                "message": { "stop_reason": "tool_use", "content": [{ "type": "tool_use" }] } })
            .to_string()
        };
        // The last chat text is 10 minutes old; only tool calls followed.
        let last_msg_at = Utc::now() - chrono::Duration::minutes(10);
        std::fs::write(&path, tool_use(ago(0))).unwrap();
        let now = SystemTime::now();
        let live =
            |path: &Path| detect_is_live(ProviderKind::Claude, path, now, last_msg_at, false);
        assert!(live(&path));
        // A fresh write after a stale turn (metadata) is not a live turn.
        std::fs::write(&path, tool_use(ago(10))).unwrap();
        assert!(!live(&path));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn blank_or_missing_folders_never_fall_back_to_home() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(session_directory(None).unwrap(), home);
        assert_eq!(session_directory(Some("  ")).unwrap(), home);
        let gone = std::env::temp_dir().join(format!("seeagents-gone-{}", uuid::Uuid::new_v4()));
        assert!(session_directory(gone.to_str()).is_err());
        // A recorded folder that is gone is an error, not "no folder".
        // It names the folder, as the pane shows it when it was sent along.
        assert_eq!(
            resolve_recorded_directory(ProviderKind::Codex, Some("/x"), Some(gone.clone())),
            Err("folder_missing; folder: /x".into())
        );
        assert_eq!(
            resolve_recorded_directory(ProviderKind::Codex, Some("/x"), None),
            Err("folder_missing; folder: /x".into())
        );
        assert_eq!(
            resolve_recorded_directory(ProviderKind::Claude, None, Some(gone.clone())),
            Err(format!("folder_missing; folder: {}", gone.display()))
        );
        assert_eq!(
            resolve_recorded_directory(ProviderKind::Codex, None, None).unwrap(),
            None
        );
    }

    #[test]
    fn ids_cannot_be_options() {
        assert!(is_session_id("6b4efa94-3e00-4cc3-b36a-b8adcef41c4d"));
        for bad in ["", "--version", "-x", "a b", "a/b", "x;rm", "--settings={}"] {
            assert!(!is_session_id(bad), "{bad}");
        }
    }

    #[test]
    fn old_rollout_is_found_by_filename_and_only_resumes_its_recorded_thread() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old-rollout.jsonl");
        fs::write(
            &path,
            r#"{"type":"session_meta","payload":{"id":"thread-a"}}"#,
        )
        .unwrap();
        for i in 0..81 {
            fs::write(dir.join(format!("recent-{i}.jsonl")), "").unwrap();
        }
        let mut files = Vec::new();
        collect_jsonl_recursive(&dir, 4, Some("old-rollout"), &mut files);
        assert_eq!(files.len(), 1);
        let id = rollout_resume_id(&files[0].0, "old-rollout").unwrap();
        assert!(verified_resume(id.clone(), Some("thread-b")).is_err());
        assert_eq!(verified_resume(id.clone(), None).unwrap(), "thread-a");
        assert_eq!(verified_resume(id, Some("thread-a")).unwrap(), "thread-a");
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn antigravity_fork_is_refused_before_routing() {
        for route in ["live", "owned"] {
            let req = serde_json::from_value(serde_json::json!({"provider":"antigravity",
                "session_id":"a", "prompt":"hi", "fork":true, "route":route}))
            .unwrap();
            assert_eq!(
                send_prompt_inner(req, perm::Picks::new())
                    .await
                    .unwrap_err()
                    .message,
                "conversation_unsupported"
            );
        }
    }

    #[tokio::test]
    async fn send_refuses_option_like_ids() {
        let req = SendSessionPromptReq {
            provider: ProviderKind::Claude,
            session_id: "abc".into(),
            resume_id: Some("--dangerously-skip-permissions".into()),
            cwd: None,
            prompt: "hi".into(),
            auto_send: true,
            model: None,
            effort: None,
            fast: None,
            route: None,
            fork: false,
            resume_at: None,
            join: false,
            end_tasks: false,
            from_phone: false,
        };
        assert_eq!(
            try_send_prompt(req).await.unwrap_err().message,
            "Invalid session id"
        );
    }
}

#[cfg(test)]
mod antigravity_listing_tests {
    use super::*;

    #[test]
    fn app_and_cli_conversations_are_both_listed() {
        let base =
            std::env::temp_dir().join(format!("seeagents-agy-brains-{}", uuid::Uuid::new_v4()));
        let (app, cli) = (base.join("app/brain"), base.join("cli/brain"));
        for (brain, id) in [(&app, "app-conv"), (&cli, "cli-conv")] {
            let path = antigravity_transcript(brain, id);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "{}\n").unwrap();
        }
        let brains = [app.clone(), cli.clone()];
        let mut ids: Vec<String> = collect_antigravity_files_in(&brains)
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        ids.sort();
        assert_eq!(ids, ["app-conv", "cli-conv"]);
        assert_eq!(
            find_antigravity_file(&brains, "cli-conv").map(|(p, _)| p),
            Some(antigravity_transcript(&cli, "cli-conv"))
        );
        assert!(find_antigravity_file(&brains, "missing").is_none());
        fs::remove_dir_all(base).unwrap();
    }
}

#[cfg(test)]
mod handoff_target_tests {
    use super::*;

    #[test]
    fn a_disabled_provider_is_refused_as_handoff_target() {
        let mut settings = crate::settings::Settings::default();
        for provider in [
            ProviderKind::Claude,
            ProviderKind::Codex,
            ProviderKind::Antigravity,
        ] {
            assert!(handoff_target_enabled(&settings, provider).is_ok());
        }
        settings.providers.codex = false;
        let err = handoff_target_enabled(&settings, ProviderKind::Codex).unwrap_err();
        assert!(err.contains("turned off"), "{err}");
        assert!(handoff_target_enabled(&settings, ProviderKind::Claude).is_ok());
    }
}
