use crate::models::ProviderKind;

pub(crate) mod owned;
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
    sync::{Mutex, OnceLock},
    time::SystemTime,
};
#[cfg(target_os = "macos")]
use tokio::process::Command;

#[derive(Debug, Default)]
struct RunTracker {
    running: HashMap<String, bool>,
    pids: HashMap<String, u32>,
    cancelled: HashMap<String, bool>,
    last_error: HashMap<String, String>,
}

fn run_tracker() -> &'static Mutex<RunTracker> {
    static TRACKER: OnceLock<Mutex<RunTracker>> = OnceLock::new();
    TRACKER.get_or_init(|| Mutex::new(RunTracker::default()))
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

#[derive(Debug, Deserialize)]
pub struct SendSessionPromptReq {
    pub provider: ProviderKind,
    pub session_id: String,
    #[serde(default)]
    pub resume_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    pub prompt: String,
    #[allow(dead_code)]
    #[serde(default = "default_true")]
    pub auto_send: bool,
    /// Model for this turn (`--model` / `-m`). None = the session's own.
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning effort for this turn (`--effort` / `model_reasoning_effort`).
    #[serde(default)]
    pub effort: Option<String>,
    /// Fast mode: Claude `fast`, Codex a service tier id (`priority`, `ultrafast`).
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
}

/// A model or effort name is passed to the CLI as one argument: letters, digits
/// and `.-_:[]` only, so nothing can turn it into another option or a shell word.
fn clean_choice(raw: Option<&str>) -> Option<String> {
    let v = raw?.trim();
    let ok = !v.is_empty()
        && v.len() <= 80
        && !v.starts_with('-')
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_:[]".contains(c));
    ok.then(|| v.to_owned())
}

/// `--model X --effort Y` (Claude) or `-m X -c model_reasoning_effort="Y"` (Codex).
fn model_args(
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
        // `agy` has no fast mode.
        ProviderKind::Antigravity => {
            if let Some(m) = model {
                out.extend(["--model".to_owned(), m]);
            }
            if let Some(e) = effort {
                out.extend(["--effort".to_owned(), e]);
            }
        }
    }
    out
}

/// Model, effort and service tier of a Codex app-server turn, checked like `model_args`.
fn codex_choice(
    model: &Option<String>,
    effort: &Option<String>,
    fast: &Option<String>,
) -> owned::codex::Choice {
    owned::codex::Choice {
        model: clean_choice(model.as_deref()),
        effort: clean_choice(effort.as_deref()),
        service_tier: clean_choice(fast.as_deref()),
    }
}

/// Model and thinking level of an Antigravity ACP conversation, checked like `model_args`.
fn acp_choice(model: &Option<String>, effort: &Option<String>) -> owned::acp::Choice {
    owned::acp::Choice {
        model: clean_choice(model.as_deref()),
        effort: clean_choice(effort.as_deref()),
    }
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

#[derive(Debug, Deserialize)]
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

    // Fast path: if the file hasn't been touched in >2m, or last real chat message was >5m ago, it's not live.
    if mtime_age_secs > 120 || msg_age_secs > 300 {
        return false;
    }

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
                    return mtime_age_secs <= 90;
                }
                if matches!(kind, "api-request" | "user" | "progress") {
                    return mtime_age_secs <= 90;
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
                return mtime_age_secs <= 90;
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
                    return mtime_age_secs <= 60;
                }
                if kind == "PLANNER_RESPONSE" {
                    // Only considered live while actively writing (<=15s)
                    return mtime_age_secs <= 15;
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

/// What a "user" turn should show in a transcript: the person's own words with injected
/// blocks (system reminders, command wrappers, pasted-content tags) removed, or `None` when
/// the whole turn is machine text the agent injected (task notifications, AGENTS.md, …).
pub(crate) fn visible_user_text(raw: &str) -> Option<String> {
    let cleaned = strip_user_request_tags(raw);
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

fn strip_user_request_tags(raw: &str) -> String {
    let mut s = raw.trim().to_owned();
    if let Some(start) = s.find("<USER_REQUEST>") {
        let after = &s[start + "<USER_REQUEST>".len()..];
        if let Some(end) = after.find("</USER_REQUEST>") {
            s = after[..end].trim().to_owned();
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
    s = strip_tag_block(&s, "<command-message>", "</command-message>");
    s = strip_tag_block(&s, "<command-name>", "</command-name>");
    // Unwrap <pasted_content ...>...</pasted_content> keeping the real user text inside
    while let Some(start) = s.find("<pasted_content") {
        if let Some(gt) = s[start..].find('>') {
            s.replace_range(start..start + gt + 1, "");
        } else {
            break;
        }
    }
    s = s.replace("</pasted_content>", "");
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

fn collect_codex_files(limit: usize) -> Vec<(PathBuf, SystemTime)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let root = home.join(".codex/sessions");
    let mut files = Vec::new();
    collect_jsonl_recursive(&root, 4, &mut files);
    files.sort_by_key(|a| std::cmp::Reverse(a.1));

    let mut user_threads = Vec::new();
    for (path, mtime) in files {
        if is_codex_subagent_file(&path) {
            continue;
        }
        user_threads.push((path, mtime));
        if user_threads.len() >= limit {
            break;
        }
    }
    user_threads
}

fn collect_jsonl_recursive(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, SystemTime)>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_jsonl_recursive(&path, depth - 1, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl")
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

/// Fast read-only index of Codex Desktop's official thread titles (`threads.name`) from `~/.codex/state_5.sqlite`
/// (cached for 15s so `/api/sessions` never spawns `sqlite3` repeatedly in a loop).
fn load_codex_desktop_titles() -> HashMap<String, String> {
    static CACHE: OnceLock<Mutex<(std::time::Instant, HashMap<String, String>)>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| {
        Mutex::new((
            std::time::Instant::now() - std::time::Duration::from_secs(60),
            HashMap::new(),
        ))
    });
    if let Ok(g) = lock.lock()
        && g.0.elapsed() < std::time::Duration::from_secs(15)
        && !g.1.is_empty()
    {
        return g.1.clone();
    }

    let mut map = HashMap::new();
    let Some(home) = dirs::home_dir() else {
        return map;
    };
    let db = home.join(".codex/state_5.sqlite");
    if !db.is_file() {
        return map;
    }
    for (id, name) in read_codex_thread_titles(&db) {
        let clean = clean_snippet(&name, 72);
        if !clean.is_empty() {
            map.insert(id.trim().to_owned(), clean);
        }
    }
    if let Ok(mut g) = lock.lock() {
        *g = (std::time::Instant::now(), map.clone());
    }
    map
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

/// Official Codex Desktop thread title for a session id, when the index has one.
pub(crate) fn codex_desktop_title(session_id: &str) -> Option<String> {
    load_codex_desktop_titles().get(session_id).cloned()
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
        .map(|m| clean_snippet(&m.text, 140));
    let last_assistant = messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map(|m| clean_snippet(&m.text, 160));

    let project = project_basename(cwd.as_deref());
    let desktop_title = resume_id
        .as_deref()
        .and_then(|rid| load_codex_desktop_titles().get(rid).cloned());
    let title = desktop_title
        .or_else(|| first_user.map(|s| clean_snippet(s, 72)))
        .or_else(|| project.clone())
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
    let tracker_key = format!("codex:{file_id}");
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
fn load_claude_desktop_index() -> HashMap<String, ClaudeDesktopMeta> {
    static CACHE: OnceLock<Mutex<(std::time::Instant, HashMap<String, ClaudeDesktopMeta>)>> =
        OnceLock::new();
    let lock = CACHE.get_or_init(|| {
        Mutex::new((
            std::time::Instant::now() - std::time::Duration::from_secs(60),
            HashMap::new(),
        ))
    });
    if let Ok(g) = lock.lock()
        && g.0.elapsed() < std::time::Duration::from_secs(10)
        && !g.1.is_empty()
    {
        return g.1.clone();
    }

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
                    .map(|s| clean_snippet(s, 72));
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
    if let Ok(mut g) = lock.lock() {
        *g = (std::time::Instant::now(), map.clone());
    }
    map
}

fn collect_claude_files(limit: usize) -> Vec<(PathBuf, SystemTime)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let root = home.join(".claude/projects");
    let mut files = Vec::new();
    collect_jsonl_recursive(&root, 2, &mut files);
    files.sort_by_key(|a| std::cmp::Reverse(a.1));
    files.truncate(limit);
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
        .map(|m| clean_snippet(&m.text, 140));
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

    let desktop_title = load_claude_desktop_index()
        .get(&id)
        .and_then(|m| m.title.clone());
    let title = desktop_title
        .or_else(|| first_user.map(|s| clean_snippet(s, 72)))
        .or_else(|| project.clone())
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
// 3. Antigravity (~/.gemini/antigravity/brain/<id>/.system_generated/logs/transcript.jsonl)
// ============================================================

fn collect_antigravity_files(limit: usize) -> Vec<(String, PathBuf, SystemTime)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let root = home.join(".gemini/antigravity/brain");
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(id) = dir.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        let transcript = dir.join(".system_generated/logs/transcript.jsonl");
        if let Ok(meta) = fs::metadata(&transcript)
            && let Ok(mtime) = meta.modified()
        {
            items.push((id, transcript, mtime));
        }
    }
    items.sort_by_key(|a| std::cmp::Reverse(a.2));
    items.truncate(limit);
    items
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
        .map(|m| clean_snippet(&m.text, 140));
    let last_assistant = messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map(|m| clean_snippet(&m.text, 160));

    let title = first_user
        .map(|s| clean_snippet(s, 72))
        .unwrap_or_else(|| format!("Antigravity {}", &id[..id.len().min(8)]));

    let updated_at = last_message_timestamp(&messages, mtime);
    let is_live = detect_is_live(ProviderKind::Antigravity, path, mtime, updated_at, false);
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
        active_run: false,
        last_run_error: None,
    })
}

// ============================================================
// Public APIs
// ============================================================

pub fn list_unified_sessions(limit: usize) -> Vec<SessionSummary> {
    let per_provider = (limit / 2).max(12);
    let mut all = Vec::new();
    // `providers.*` switches: a provider that is turned off is not scanned at all.
    let settings = crate::settings::current();

    if settings.provider_enabled(ProviderKind::Codex) {
        for (path, mtime) in collect_codex_files(per_provider) {
            if let Some(detail) = parse_codex_file(&path, mtime, false) {
                all.push(detail.summary);
            }
        }
    }
    if settings.provider_enabled(ProviderKind::Claude) {
        for (path, mtime) in collect_claude_files(per_provider) {
            if let Some(detail) = parse_claude_file(&path, mtime, false) {
                all.push(detail.summary);
            }
        }
    }
    if settings.provider_enabled(ProviderKind::Antigravity) {
        for (id, path, mtime) in collect_antigravity_files(per_provider) {
            if let Some(detail) = parse_antigravity_file(&id, &path, mtime, false) {
                all.push(detail.summary);
            }
        }
    }

    all.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
    all.truncate(limit);
    all
}

pub fn get_session_detail(provider: ProviderKind, id: &str) -> Option<SessionDetail> {
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        return None;
    }
    match provider {
        ProviderKind::Codex => {
            for (path, mtime) in collect_codex_files(80) {
                if codex_session_id_from_path(&path) == id {
                    return parse_codex_file(&path, mtime, true);
                }
            }
            None
        }
        ProviderKind::Claude => {
            for (path, mtime) in collect_claude_files(80) {
                if path.file_stem().and_then(|s| s.to_str()) == Some(id) {
                    return parse_claude_file(&path, mtime, true);
                }
            }
            None
        }
        ProviderKind::Antigravity => {
            let home = dirs::home_dir()?;
            let path = home
                .join(".gemini/antigravity/brain")
                .join(id)
                .join(".system_generated/logs/transcript.jsonl");
            let mtime = fs::metadata(&path).ok()?.modified().ok()?;
            parse_antigravity_file(id, &path, mtime, true)
        }
    }
}

fn resolve_native_app_candidates(
    provider: ProviderKind,
    app_override: Option<&str>,
) -> Vec<String> {
    if let Some(ov) = app_override.map(str::trim).filter(|s| !s.is_empty()) {
        return vec![ov.to_owned()];
    }
    match provider {
        ProviderKind::Antigravity => vec!["Antigravity".into()],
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

pub async fn open_native_app(req: OpenNativeAppReq) -> Result<OpenNativeAppResp, String> {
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
    if req.app_override.is_none()
        && let Some((deep_url, app_label)) =
            build_session_deep_link(req.provider, req.resume_id.as_deref(), req.cwd.as_deref())
    {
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
            let mut auto_pasted = false;
            let mut auto_sent = false;
            let mut paste_hint = None;

            // Safety guard: NEVER blindly auto-paste/send into Antigravity because Antigravity Desktop
            // has no external conversation deep-link — pasting blindly would pollute whichever other chat is focused!
            if copied_prompt && req.auto_paste && req.provider != ProviderKind::Antigravity {
                match auto_paste_into_app(app, req.auto_send).await {
                    Ok(()) => {
                        auto_pasted = true;
                        auto_sent = req.auto_send;
                    }
                    Err(hint) => paste_hint = Some(hint),
                }
            }

            return Ok(OpenNativeAppResp {
                ok: true,
                app_opened: app.clone(),
                deep_linked: false,
                copied_prompt,
                auto_pasted,
                auto_sent,
                paste_hint,
            });
        }
    }

    Err(format!("Could not open any app from {:?}", candidates))
}

/// Paste the clipboard into `app` (and optionally press Return) via System Events.
/// macOS only; other platforms get a "paste manually" hint instead of synthetic keystrokes.
#[cfg(target_os = "macos")]
async fn auto_paste_into_app(app: &str, auto_send: bool) -> Result<(), String> {
    let escaped_app = app.replace('\\', "\\\\").replace('"', "\\\"");
    // Physical key code 9 = V, key code 36 = Return (works across Korean/Japanese/English IMEs)
    let send_part = if auto_send {
        "\n  delay 0.22\n  key code 36"
    } else {
        ""
    };
    let script = format!(
        concat!(
            "tell application \"{}\" to activate\n",
            "delay 0.55\n",
            "tell application \"System Events\"\n",
            "  key code 9 using command down{}\n",
            "end tell"
        ),
        escaped_app, send_part
    );
    match Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .output()
        .await
    {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            if stderr.contains("-1743") || stderr.contains("Not authorized to send Apple events") {
                Err("Automation permission required (System Settings → Privacy & Security → Automation → allow seeagents → System Events), or press ⌘V now.".into())
            } else if stderr.contains("not allowed")
                || stderr.contains("1002")
                || stderr.contains("assistive")
            {
                Err("Accessibility permission required for auto-paste. Open Setup → Accessibility to enable seeagents, or press ⌘V now.".into())
            } else {
                Err("Prompt copied — press ⌘V to paste.".into())
            }
        }
        Err(_) => Err("Prompt copied — press ⌘V to paste.".into()),
    }
}

#[cfg(not(target_os = "macos"))]
async fn auto_paste_into_app(_app: &str, _auto_send: bool) -> Result<(), String> {
    Err("Prompt copied — press Ctrl+V to paste (auto-paste is macOS only).".into())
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
fn find_cli_binary(name: &str) -> Option<PathBuf> {
    crate::settings::current()
        .cli_override(name)
        .or_else(|| crate::platform::find_cli_binary(name))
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
    path_env: &str,
    cwd: Option<&str>,
    resume_id: &str,
    prompt: &str,
) -> Result<String, String> {
    let mut qcmd = crate::platform::cli_command(bin);
    qcmd.env("PATH", path_env)
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(dir) = cwd.filter(|c| Path::new(c).is_dir()) {
        qcmd.current_dir(dir);
    }
    qcmd.arg("queue")
        .arg(format!("--thread={resume_id}"))
        .arg(format!("--message={prompt}"));
    let out = qcmd
        .output()
        .await
        .map_err(|e| format!("codex queue spawn failed: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if err.is_empty() {
            format!("codex queue exited with status {}", out.status)
        } else {
            err.lines().take(2).collect::<Vec<_>>().join(" ")
        })
    }
}

/// Deliver a message to the program that has the session open, so the conversation
/// continues there instead of forking:
/// - Codex: `codex queue --thread <id>`, which the running Codex picks up.
/// - Claude: bring its window to the front and paste + Return into it (macOS; the
///   clipboard is restored afterwards). Only when that exact window was found.
async fn send_to_live_session(
    req: &SendSessionPromptReq,
    prompt: &str,
) -> Result<SendSessionPromptResp, String> {
    let id = req
        .resume_id
        .as_deref()
        .unwrap_or(&req.session_id)
        .trim()
        .to_owned();
    match req.provider {
        ProviderKind::Codex => {
            let bin = find_cli_binary("codex").ok_or("codex is not installed")?;
            try_codex_queue_fallback(&bin, &enriched_path(), req.cwd.as_deref(), &id, prompt)
                .await?;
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

#[cfg(target_os = "macos")]
async fn read_clipboard() -> Option<String> {
    let out = Command::new("/usr/bin/pbpaste").output().await.ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Bundle id of the frontmost app (`com.apple.Safari`, `app.seeagents.desktop`, ...).
#[cfg(target_os = "macos")]
async fn frontmost_app_id() -> Option<String> {
    let out = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "id of application (path to frontmost application as text)",
        ])
        .output()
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

#[cfg(target_os = "macos")]
async fn paste_into_session_window(
    provider: ProviderKind,
    id: &str,
    prompt: &str,
) -> Result<SendSessionPromptResp, String> {
    let previous = read_clipboard().await;
    if !crate::platform::copy_to_clipboard(prompt).await {
        return Err("Could not use the clipboard".into());
    }
    // The app in front now (SeeAgents, or the browser showing it): brought back after
    // the paste, so sending does not leave the user in the other app's window.
    let front = frontmost_app_id().await;
    let focus = crate::focus::focus_session(provider, id).await;
    // Only paste into the session's own window, never into whatever app came forward.
    if !focus.ok || !matches!(focus.method, "window" | "deeplink") {
        return Err(
            "Its window wasn't found · the message is copied, paste it there with ⌘V".into(),
        );
    }
    // Paste as soon as the session's app is in front (polled every 50 ms, at most
    // 2 s) plus a short beat for it to show the session, then Return once the paste
    // has landed. Fixed waits made every send take about 2 s.
    let wait_front = match &front {
        Some(front) => format!(
            "repeat 40 times\n  if (id of application (path to frontmost application as text)) is not \"{front}\" then exit repeat\n  delay 0.05\nend repeat\n"
        ),
        None => "delay 0.4\n".to_owned(),
    };
    let script = format!(
        "{wait_front}delay 0.25\ntell application \"System Events\"\n  key code 9 using command down\n  delay 0.35\n  key code 36\nend tell"
    );
    let script = script.as_str();
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", script])
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success()
        && let Some(front) = front
    {
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        let _ = Command::new("/usr/bin/osascript")
            .args([
                "-e",
                &format!("tell application id \"{front}\" to activate"),
            ])
            .output()
            .await;
    }
    if let Some(text) = previous {
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            let _ = crate::platform::copy_to_clipboard(&text).await;
        });
    }
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(
            if stderr.contains("-1743") || stderr.contains("Not authorized") {
                "Allow SeeAgents to control System Events (Privacy & Security → Automation), then try again · the message is copied".into()
            } else {
                "Allow SeeAgents in Privacy & Security → Accessibility, then try again · the message is copied".into()
            },
        );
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

#[cfg(not(target_os = "macos"))]
async fn paste_into_session_window(
    provider: ProviderKind,
    id: &str,
    prompt: &str,
) -> Result<SendSessionPromptResp, String> {
    let _ = crate::platform::copy_to_clipboard(prompt).await;
    let _ = crate::focus::focus_session(provider, id).await;
    Err("Message copied and its window brought forward · paste it there".into())
}

/// Send a follow-up prompt into the exact session. Claude, Antigravity and Codex go to
/// the process SeeAgents holds for them (`owned`); a Codex thread another program is
/// writing (Codex Desktop) gets it through `codex queue`. Without an app-server Codex
/// uses `codex exec resume`; without the CLI it falls back to native GUI app
/// activation + safe copy.
pub async fn send_prompt_to_session(
    req: SendSessionPromptReq,
) -> Result<SendSessionPromptResp, String> {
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
    {
        return Err("Invalid session id".into());
    }
    if req.route.as_deref() == Some("live") && !req.fork {
        return send_to_live_session(&req, &prompt).await;
    }

    let prov_key = match req.provider {
        ProviderKind::Codex => "codex",
        ProviderKind::Claude => "claude",
        ProviderKind::Antigravity => "antigravity",
    };

    {
        let bin_name = cli_name(req.provider);
        // An Antigravity conversation is resumed by its own id.
        let resume_id = req
            .resume_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                (req.provider == ProviderKind::Antigravity).then_some(req.session_id.as_str())
            });
        // Antigravity: an `agy acp` SeeAgents holds (see `owned::acp`), unless a
        // stream-json process already holds the conversation or ACP cannot be used.
        if req.provider == ProviderKind::Antigravity
            && let (Some(bin), Some(resume_id)) = (find_cli_binary(bin_name), resume_id)
            && !owned::stream::holds(req.provider, resume_id).await
        {
            let cwd = req.cwd.as_deref().map(Path::new).filter(|c| c.is_dir());
            match owned::acp::send(
                &bin,
                cwd,
                resume_id,
                &prompt,
                &acp_choice(&req.model, &req.effort),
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
                Err(e) => return Err(e),
            }
        }
        // Claude (and Antigravity without ACP): SeeAgents keeps the session running
        // itself (see `owned`).
        if let Some(cli) = owned::stream::Cli::of(req.provider)
            && let (Some(bin), Some(resume_id)) = (find_cli_binary(bin_name), resume_id)
        {
            // The page may only have a masked path (temp folders are redacted on the
            // board): then the transcript says where the session lives. Never `/`.
            let from_log = if req.provider == ProviderKind::Claude
                && !req.cwd.as_deref().is_some_and(|c| Path::new(c).is_dir())
            {
                let id = resume_id.to_owned();
                tokio::task::spawn_blocking(move || workdirs::transcript_cwd(&id))
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            let recorded = from_log
                .as_deref()
                .or_else(|| req.cwd.as_deref().map(Path::new));
            // A Claude app scratch workspace may be gone by now; the session can
            // only be resumed from its own folder, so bring the empty folder back.
            if let Some(dir) = recorded.filter(|d| {
                workdirs::is_scratch(d)
                    && !d.exists()
                    && !d.to_string_lossy().contains("[REDACTED]")
            }) {
                let _ = std::fs::create_dir_all(dir);
            }
            let cwd = recorded.filter(|c| c.is_dir());
            let fast = (req.provider == ProviderKind::Claude)
                .then_some(req.fast.as_deref())
                .flatten();
            let mut args = model_args(
                req.provider,
                req.model.as_deref(),
                req.effort.as_deref(),
                fast,
            );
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
                    args.push(format!("--add-dir={}", dir.display()));
                }
            }
            let sent =
                owned::stream::send(cli, &bin, cwd, resume_id, &prompt, args, req.fork).await?;
            let forked = sent.session_id != resume_id;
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
        if req.provider == ProviderKind::Codex
            && let (Some(bin), Some(resume_id)) = (find_cli_binary(bin_name), resume_id)
        {
            let cwd = req.cwd.as_deref().map(Path::new).filter(|c| c.is_dir());
            match owned::codex::send(
                &bin,
                cwd,
                resume_id,
                &prompt,
                &codex_choice(&req.model, &req.effort, &req.fast),
                req.fork,
            )
            .await
            {
                Ok(thread) => {
                    return Ok(SendSessionPromptResp {
                        ok: true,
                        mode: "owned".into(),
                        target: req.provider.display_name().to_owned(),
                        auto_sent: true,
                        hint: None,
                        session_id: (thread != resume_id).then_some(thread),
                    });
                }
                Err(e) if is_codex_writer_conflict(&e) && !req.fork => {
                    let tracker_key = format!("codex:{}", req.session_id);
                    let dir = cwd.map(|c| c.display().to_string());
                    return match try_codex_queue_fallback(
                        &bin,
                        &enriched_path(),
                        dir.as_deref(),
                        resume_id,
                        &prompt,
                    )
                    .await
                    {
                        Ok(_) => {
                            if let Ok(mut g) = run_tracker().lock() {
                                g.last_error.remove(&tracker_key);
                            }
                            Ok(SendSessionPromptResp {
                                ok: true,
                                mode: "native_cli_queued".into(),
                                target: req.provider.display_name().to_owned(),
                                auto_sent: true,
                                hint: Some(
                                    "Thread is currently open in Codex Desktop — queued your prompt directly into that live thread."
                                        .into(),
                                ),
                                session_id: None,
                            })
                        }
                        Err(qerr) => {
                            let msg = format!(
                                "CODEX_ACTIVE_WRITER: This Codex thread is currently open in Codex Desktop (queue fallback failed: {qerr})."
                            );
                            if let Ok(mut g) = run_tracker().lock() {
                                g.last_error.insert(tracker_key, msg.clone());
                            }
                            Err(msg)
                        }
                    };
                }
                // No app-server (an older Codex): `codex exec resume` below.
                Err(e) if owned::codex::unavailable(&e) => {}
                Err(e) => return Err(e),
            }
        }
        if let (Some(bin), Some(resume_id)) = (find_cli_binary(bin_name), resume_id) {
            let tracker_key = format!("{prov_key}:{}", req.session_id);
            let resume_owned = resume_id.to_owned();
            let cwd = req.cwd.clone().filter(|c| Path::new(c).is_dir());
            let provider = req.provider;
            let path_env = enriched_path();

            // If seeagents itself already has a live Codex run on this thread, queue directly instead of conflicting.
            let already_running = run_tracker()
                .lock()
                .map(|g| *g.running.get(&tracker_key).unwrap_or(&false))
                .unwrap_or(false);
            if provider == ProviderKind::Codex && already_running {
                match try_codex_queue_fallback(
                    &bin,
                    &path_env,
                    cwd.as_deref(),
                    &resume_owned,
                    &prompt,
                )
                .await
                {
                    Ok(_) => {
                        if let Ok(mut g) = run_tracker().lock() {
                            g.last_error.remove(&tracker_key);
                        }
                        return Ok(SendSessionPromptResp {
                            ok: true,
                            mode: "native_cli_queued".into(),
                            target: req.provider.display_name().to_owned(),
                            auto_sent: true,
                            hint: Some(
                                "Thread already has an active run — queued your prompt directly into this Codex thread."
                                    .into(),
                            ),
                            session_id: None,
                        });
                    }
                    Err(qerr) => {
                        let msg = format!(
                            "CODEX_ACTIVE_WRITER: This Codex thread already has an active run and queueing failed ({qerr})."
                        );
                        if let Ok(mut g) = run_tracker().lock() {
                            g.last_error.insert(tracker_key, msg.clone());
                        }
                        return Err(msg);
                    }
                }
            }

            if let Ok(mut g) = run_tracker().lock() {
                g.running.insert(tracker_key.clone(), true);
                g.cancelled.remove(&tracker_key);
                g.last_error.remove(&tracker_key);
            }

            let mut cmd = crate::platform::cli_command(&bin);
            cmd.env("PATH", &path_env)
                .env("LANG", "en_US.UTF-8")
                .env("LC_ALL", "en_US.UTF-8")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped());
            if let Some(dir) = cwd.as_deref() {
                cmd.current_dir(dir);
            }
            match provider {
                ProviderKind::Codex => {
                    cmd.args(["exec", "resume", "--skip-git-repo-check"]);
                    cmd.args(model_args(
                        provider,
                        req.model.as_deref(),
                        req.effort.as_deref(),
                        req.fast.as_deref(),
                    ));
                    // `--`: the id and the prompt are data, even if they start with `-`.
                    cmd.args(["--", &resume_owned, &prompt]);
                }
                ProviderKind::Claude => {
                    cmd.arg(format!("--resume={resume_owned}"));
                    if req.fork {
                        cmd.arg("--fork-session");
                    }
                    cmd.args(model_args(
                        provider,
                        req.model.as_deref(),
                        req.effort.as_deref(),
                        req.fast.as_deref(),
                    ));
                    cmd.args(["-p", "--", &prompt]);
                }
                ProviderKind::Antigravity => {
                    cmd.args(["--output-format", "json", "--conversation"]);
                    cmd.arg(&resume_owned);
                    cmd.args(model_args(
                        provider,
                        req.model.as_deref(),
                        req.effort.as_deref(),
                        None,
                    ));
                    cmd.arg(agy_print_arg(&prompt));
                }
            }

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    let msg = format!("spawn failed: {e}");
                    if let Ok(mut g) = run_tracker().lock() {
                        g.running.insert(tracker_key.clone(), false);
                        g.pids.remove(&tracker_key);
                        g.last_error.insert(tracker_key, msg.clone());
                    }
                    return Err(msg);
                }
            };

            if let Some(pid) = child.id()
                && let Ok(mut g) = run_tracker().lock()
            {
                g.pids.insert(tracker_key.clone(), pid);
            }

            // Continuously drain stderr (bounded to 64 KB) so long runs never block on pipe buffer.
            let stderr_handle = child.stderr.take().map(|mut s| {
                tokio::spawn(async move {
                    use tokio::io::AsyncReadExt;
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        match s.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if buf.len() < 64 * 1024 {
                                    let take = n.min(64 * 1024 - buf.len());
                                    buf.extend_from_slice(&chunk[..take]);
                                }
                            }
                        }
                    }
                    String::from_utf8_lossy(&buf).trim().to_owned()
                })
            });

            // Fast early check (900ms): catches immediate Codex active-writer lock conflicts synchronously
            // so we can seamlessly route via `codex queue` and return an accurate toast without a red error.
            let early =
                tokio::time::timeout(std::time::Duration::from_millis(900), child.wait()).await;

            match early {
                Ok(wait_res) => {
                    let err_txt = match stderr_handle {
                        Some(h) => h.await.unwrap_or_default(),
                        None => String::new(),
                    };
                    let was_cancelled = if let Ok(mut g) = run_tracker().lock() {
                        g.running.insert(tracker_key.clone(), false);
                        g.pids.remove(&tracker_key);
                        g.cancelled.remove(&tracker_key).unwrap_or(false)
                    } else {
                        false
                    };
                    if was_cancelled {
                        if let Ok(mut g) = run_tracker().lock() {
                            g.last_error.remove(&tracker_key);
                        }
                        return Ok(SendSessionPromptResp {
                            ok: true,
                            mode: "native_cli".into(),
                            target: req.provider.display_name().to_owned(),
                            auto_sent: true,
                            hint: None,
                            session_id: None,
                        });
                    }
                    match wait_res {
                        Ok(status) if status.success() => {
                            if let Ok(mut g) = run_tracker().lock() {
                                g.last_error.remove(&tracker_key);
                            }
                            return Ok(SendSessionPromptResp {
                                ok: true,
                                mode: "native_cli".into(),
                                target: req.provider.display_name().to_owned(),
                                auto_sent: true,
                                hint: None,
                                session_id: None,
                            });
                        }
                        Ok(status) => {
                            if provider == ProviderKind::Codex && is_codex_writer_conflict(&err_txt)
                            {
                                match try_codex_queue_fallback(
                                    &bin,
                                    &path_env,
                                    cwd.as_deref(),
                                    &resume_owned,
                                    &prompt,
                                )
                                .await
                                {
                                    Ok(_) => {
                                        if let Ok(mut g) = run_tracker().lock() {
                                            g.last_error.remove(&tracker_key);
                                        }
                                        return Ok(SendSessionPromptResp {
                                            ok: true,
                                            mode: "native_cli_queued".into(),
                                            target: req.provider.display_name().to_owned(),
                                            auto_sent: true,
                                            hint: Some(
                                                "Thread is currently open in Codex Desktop — queued your prompt directly into that live thread."
                                                    .into(),
                                            ),
                                            session_id: None,
                                        });
                                    }
                                    Err(qerr) => {
                                        let msg = format!(
                                            "CODEX_ACTIVE_WRITER: This Codex thread is currently open in Codex Desktop (queue fallback failed: {qerr})."
                                        );
                                        if let Ok(mut g) = run_tracker().lock() {
                                            g.last_error.insert(tracker_key, msg.clone());
                                        }
                                        return Err(msg);
                                    }
                                }
                            }
                            let msg = format_cli_error(provider, bin_name, status, &err_txt);
                            if let Ok(mut g) = run_tracker().lock() {
                                g.last_error.insert(tracker_key, msg.clone());
                            }
                            return Err(msg);
                        }
                        Err(e) => {
                            let msg = format!("wait failed: {e}");
                            if let Ok(mut g) = run_tracker().lock() {
                                g.last_error.insert(tracker_key, msg.clone());
                            }
                            return Err(msg);
                        }
                    }
                }
                Err(_elapsed) => {
                    // Process is actively running — monitor completion in the background.
                    tokio::spawn(async move {
                        let res = child.wait().await;
                        let err_txt = match stderr_handle {
                            Some(h) => h.await.unwrap_or_default(),
                            None => String::new(),
                        };
                        let was_cancelled = if let Ok(mut g) = run_tracker().lock() {
                            g.running.insert(tracker_key.clone(), false);
                            g.pids.remove(&tracker_key);
                            g.cancelled.remove(&tracker_key).unwrap_or(false)
                        } else {
                            false
                        };
                        if was_cancelled {
                            if let Ok(mut g) = run_tracker().lock() {
                                g.last_error.remove(&tracker_key);
                            }
                            return;
                        }
                        match res {
                            Ok(status) if status.success() => {
                                if let Ok(mut g) = run_tracker().lock() {
                                    g.last_error.remove(&tracker_key);
                                }
                            }
                            Ok(status) => {
                                if provider == ProviderKind::Codex
                                    && is_codex_writer_conflict(&err_txt)
                                    && try_codex_queue_fallback(
                                        &bin,
                                        &path_env,
                                        cwd.as_deref(),
                                        &resume_owned,
                                        &prompt,
                                    )
                                    .await
                                    .is_ok()
                                {
                                    if let Ok(mut g) = run_tracker().lock() {
                                        g.last_error.remove(&tracker_key);
                                    }
                                    return;
                                }
                                let msg = format_cli_error(provider, bin_name, status, &err_txt);
                                if let Ok(mut g) = run_tracker().lock() {
                                    g.last_error.insert(tracker_key, msg);
                                }
                            }
                            Err(e) => {
                                if let Ok(mut g) = run_tracker().lock() {
                                    g.last_error
                                        .insert(tracker_key, format!("wait failed: {e}"));
                                }
                            }
                        }
                    });

                    return Ok(SendSessionPromptResp {
                        ok: true,
                        mode: "native_cli".into(),
                        target: req.provider.display_name().to_owned(),
                        auto_sent: true,
                        hint: None,
                        session_id: None,
                    });
                }
            }
        }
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
        hint: Some(
            "Copied safely to clipboard — select the matching conversation in Antigravity, then press ⌘V."
                .into(),
        ),
        session_id: None,
    })
}

pub async fn stop_session_run(req: StopSessionRunReq) -> StopSessionRunResp {
    let prov_key = match req.provider {
        ProviderKind::Codex => "codex",
        ProviderKind::Claude => "claude",
        ProviderKind::Antigravity => "antigravity",
    };
    if owned::stop(req.provider, &req.session_id).await {
        return StopSessionRunResp {
            ok: true,
            stopped: true,
        };
    }
    let tracker_key = format!("{prov_key}:{}", req.session_id);
    let pid = if let Ok(mut g) = run_tracker().lock() {
        g.cancelled.insert(tracker_key.clone(), true);
        g.running.insert(tracker_key.clone(), false);
        g.last_error.remove(&tracker_key);
        g.pids.remove(&tracker_key)
    } else {
        None
    };

    if let Some(p) = pid {
        let _ = crate::platform::terminate_pid(p).await;
        return StopSessionRunResp {
            ok: true,
            stopped: true,
        };
    }

    StopSessionRunResp {
        ok: true,
        stopped: false,
    }
}

/// `~` and `~/…` expanded; unlike `expand_user_dir`, a missing folder stays as typed.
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

fn expand_user_dir(raw: Option<&str>) -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return home;
    };
    if s == "~" {
        return home;
    }
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        let p = home.join(rest);
        if p.is_dir() {
            return p;
        }
    }
    let p = PathBuf::from(s);
    if p.is_dir() { p } else { home }
}

pub async fn start_new_session(req: StartNewSessionReq) -> Result<StartNewSessionResp, String> {
    let prompt = req.prompt.trim().to_owned();
    if prompt.is_empty() {
        return Err("Prompt is empty".into());
    }

    let bin_name = cli_name(req.provider);
    let bin = find_cli_binary(bin_name)
        .ok_or_else(|| format!("'{bin_name}' CLI binary not found on this machine"))?;

    let mut dir = expand_user_dir(req.cwd.as_deref());
    if let Some(name) = req
        .worktree
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        dir = crate::worktree::create(&dir, name).await?;
    }
    let dir_str = dir.display().to_string();
    let provider = req.provider;
    let path_env = enriched_path();
    // A session SeeAgents holds (see `owned`), started before answering so a failure
    // reaches the user and the new id lets the page open it at once. The one-shot
    // CLI run below only when that way is not available at all.
    let new_id: Option<String> = match provider {
        ProviderKind::Codex => {
            let choice = codex_choice(&req.model, &req.effort, &req.fast);
            match owned::codex::start(&bin, &dir, &prompt, &choice).await {
                Ok(id) => Some(id),
                Err(e) if owned::codex::unavailable(&e) => None,
                Err(e) => return Err(e),
            }
        }
        ProviderKind::Antigravity => {
            match owned::acp::start(&bin, &dir, &prompt, &acp_choice(&req.model, &req.effort)).await
            {
                Ok(id) => Some(id),
                Err(e) if owned::acp::unavailable(&e) => {
                    tracing::warn!(error = %e, "agy acp unavailable; using stream-json");
                    let args =
                        model_args(provider, req.model.as_deref(), req.effort.as_deref(), None);
                    owned::stream::start(owned::stream::Cli::Agy, &bin, &dir, &prompt, args)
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
                Err(e) => return Err(e),
            }
        }
        ProviderKind::Claude => {
            let id = uuid::Uuid::new_v4().to_string();
            let args = model_args(
                provider,
                req.model.as_deref(),
                req.effort.as_deref(),
                req.fast.as_deref(),
            );
            owned::stream::start_claude(&bin, &dir, &id, &prompt, args).await?;
            Some(id)
        }
    };
    if new_id.is_some() {
        return Ok(StartNewSessionResp {
            ok: true,
            provider,
            cwd: dir_str,
            hint: None,
            session_id: new_id,
        });
    }

    tokio::spawn(async move {
        let mut cmd = crate::platform::cli_command(&bin);
        cmd.env("PATH", &path_env)
            .env("LANG", "en_US.UTF-8")
            .env("LC_ALL", "en_US.UTF-8")
            .current_dir(&dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());

        match provider {
            ProviderKind::Codex => {
                cmd.args(["exec", "--skip-git-repo-check"]);
                cmd.args(model_args(
                    req.provider,
                    req.model.as_deref(),
                    req.effort.as_deref(),
                    req.fast.as_deref(),
                ));
                cmd.args(["--", &prompt]);
            }
            ProviderKind::Claude => {
                cmd.args(model_args(
                    req.provider,
                    req.model.as_deref(),
                    req.effort.as_deref(),
                    req.fast.as_deref(),
                ));
                cmd.args(["-p", "--", &prompt]);
            }
            // The conversation appears on the board through Antigravity's own records.
            ProviderKind::Antigravity => {
                cmd.args(["--output-format", "json"]);
                cmd.args(model_args(
                    req.provider,
                    req.model.as_deref(),
                    req.effort.as_deref(),
                    None,
                ));
                cmd.arg(agy_print_arg(&prompt));
            }
        }

        if let Ok(mut child) = cmd.spawn() {
            let _ = child.wait().await;
        }
    });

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
}

/// `GET /api/models`: what the model and effort pickers offer. Claude takes
/// aliases for its latest models; Codex lists what its own model cache says.
pub fn available_models() -> ModelsResp {
    let claude_efforts: Vec<String> = ["low", "medium", "high", "xhigh", "max"]
        .map(str::to_owned)
        .to_vec();
    let claude = ProviderModels {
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
        efforts: claude_efforts,
        fast: vec![FastTier {
            id: "fast".into(),
            name: "Fast".into(),
            description: "Faster output, uses more of the plan".into(),
        }],
        default_model: None,
        default_effort: None,
    };

    let home = dirs::home_dir();
    let mut codex_models = Vec::new();
    if let Some(cache) = home
        .as_ref()
        .and_then(|h| fs::read(h.join(".codex/models_cache.json")).ok())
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
            codex_models.push(ModelChoice {
                id: id.to_owned(),
                label: label.to_owned(),
                efforts,
                fast,
            });
        }
    }
    let config = home
        .as_ref()
        .and_then(|h| fs::read_to_string(h.join(".codex/config.toml")).ok())
        .unwrap_or_default();
    let toml_value = |key: &str| {
        config.lines().find_map(|line| {
            let (k, v) = line.split_once('=')?;
            (k.trim() == key).then(|| v.trim().trim_matches('"').to_owned())
        })
    };
    let codex = ProviderModels {
        models: codex_models,
        efforts: ["low", "medium", "high", "xhigh"]
            .map(str::to_owned)
            .to_vec(),
        fast: Vec::new(),
        default_model: toml_value("model"),
        default_effort: toml_value("model_reasoning_effort"),
    };
    ModelsResp { claude, codex }
}

#[cfg(test)]
mod model_arg_tests {
    use super::*;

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

fn cap_output(bytes: &[u8]) -> (String, bool) {
    let text = String::from_utf8_lossy(bytes);
    if text.len() <= SHELL_OUTPUT_CAP {
        return (text.into_owned(), false);
    }
    let mut end = SHELL_OUTPUT_CAP;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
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
        None => expand_user_dir(None),
    };
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/C", &command]);
        c
    };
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
    cmd.current_dir(&cwd)
        .env("PATH", enriched_path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Could not start the shell: {e}"))?;
    let waited = tokio::time::timeout(
        std::time::Duration::from_secs(SHELL_TIMEOUT_SECS),
        child.wait_with_output(),
    )
    .await;
    let cwd_text = cwd.display().to_string();
    match waited {
        Err(_) => Ok(ShellResp {
            exit_code: None,
            stdout: String::new(),
            stderr: format!("Stopped after {SHELL_TIMEOUT_SECS}s."),
            truncated: false,
            timed_out: true,
            cwd: cwd_text,
        }),
        Ok(Err(e)) => Err(e.to_string()),
        Ok(Ok(out)) => {
            let (stdout, cut_out) = cap_output(&out.stdout);
            let (stderr, cut_err) = cap_output(&out.stderr);
            Ok(ShellResp {
                exit_code: out.status.code(),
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

    #[tokio::test]
    async fn runs_in_the_folder_and_reports_the_exit_code() {
        let dir = std::env::temp_dir();
        let ok = run_shell(ShellReq {
            cwd: Some(dir.display().to_string()),
            command: "echo hi; exit 3".into(),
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

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SlashCommand {
    /// What is typed after `/` (or inserted into the prompt).
    pub name: String,
    pub description: String,
    /// `app` = handled by SeeAgents (model, effort, new, stop); `command` / `skill` =
    /// sent to the agent as text; `prompt` = Codex custom prompt.
    pub kind: &'static str,
    /// `user`, `project` or `app`.
    pub scope: &'static str,
    /// Text put in the composer when picked (for `app` items: empty).
    pub insert: String,
}

/// `description:` (or `name:`) from a Markdown file's front matter, else its first text line.
fn front_matter(text: &str) -> (Option<String>, String) {
    let mut name = None;
    let mut desc = String::new();
    let mut lines = text.lines();
    if text.starts_with("---") {
        lines.next();
        for line in lines.by_ref() {
            if line.trim() == "---" {
                break;
            }
            if let Some(v) = line.strip_prefix("name:") {
                name = Some(v.trim().trim_matches('"').to_owned());
            } else if let Some(v) = line.strip_prefix("description:") {
                desc = v.trim().trim_matches('"').to_owned();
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
    if matches!(provider, ProviderKind::Claude) {
        out.push(app(
            "fork",
            "Send the next message as a new branch of this conversation",
        ));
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
        ProviderKind::Antigravity => {}
    }
    // A project item hides a user item of the same name, as in the CLIs.
    let mut seen = std::collections::HashSet::new();
    found.retain(|c| seen.insert(c.name.clone()));
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.truncate(300);
    out.extend(found);
    out
}

#[cfg(test)]
mod slash_tests {
    use super::*;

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
        let review = list.iter().find(|c| c.name == "review").expect("skill");
        assert_eq!((review.kind, review.scope), ("skill", "project"));
        assert_eq!(list[0].kind, "app");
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
    fn ids_cannot_be_options() {
        assert!(is_session_id("6b4efa94-3e00-4cc3-b36a-b8adcef41c4d"));
        for bad in ["", "--version", "-x", "a b", "a/b", "x;rm", "--settings={}"] {
            assert!(!is_session_id(bad), "{bad}");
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
        };
        assert_eq!(
            send_prompt_to_session(req).await.unwrap_err(),
            "Invalid session id"
        );
    }
}

/// `agy`'s `-p` / `--print` takes the prompt as its value (`agy -p --output-format json`
/// would run "--output-format" as the prompt). Attached with `=`, the prompt is one
/// argument and never read as a flag, whatever it starts with.
pub(crate) fn agy_print_arg(prompt: &str) -> String {
    format!("--print={prompt}")
}
