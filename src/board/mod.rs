//! Agent board: running Claude Code / Codex sessions grouped by status, with
//! subagents and de-duplicated token estimates.
//!
//! The logic is a Rust port of the author's agent-board (Python/Textual) data
//! layer; the UI, iTerm/AppleScript and tmux parts were intentionally dropped.
//! Everything here is strictly read-only over `~/.claude` and `~/.codex`, and
//! every string that leaves this module is redacted first.

// Part of the ported logic (plain-log rules, card helpers) is exercised by tests but not
// wired to a route yet; the redesigned UI decides what it needs in the next milestone.
#![allow(dead_code)]

pub mod antigravity;
pub(crate) mod export;
pub mod history;
pub mod limits;
pub mod plan;
pub mod process;
pub mod redact;
pub mod status;
pub mod subagents;
mod titles;
pub mod tokens;
pub mod tool_summary;
pub mod transcript;

use process::{ProcessSnapshot, SessionProbe, attribute_writers};
use redact::{redact, summary};
use serde::Serialize;
use serde_json::Value;
use status::{
    EXPIRE_SECONDS, NeedsSource, Probe, Reported, STALE_SECONDS, Status, TailState, Writer,
    actively_running, classify, needs_input,
};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, OnceLock},
    time::SystemTime,
};
use subagents::{SubagentSummary, iso, parse_timestamp, seconds_between};
use tokens::{ClaudeUsage, LogKind, TokenUsage, scan_file_cached};
use transcript::{
    ChatEvent, EVENT_LIMIT, EventLine, feed, json_events, read_last_events, text_content,
};

/// Time thresholds of the board. Defaults match the `sessions.*` setting defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    /// `sessions.staleMinutes`: quiet for longer with no owning process = stopped.
    pub stale_seconds: f64,
    /// Maximum inactivity for an ordinary recent session.
    pub expire_seconds: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            stale_seconds: STALE_SECONDS,
            expire_seconds: EXPIRE_SECONDS,
        }
    }
}

/// Where to look for transcripts, and how to judge their age. Tests point this at
/// synthetic folders.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    /// `~/.claude/projects` (`None` = Claude is turned off or there is no home directory)
    pub claude_projects: Option<PathBuf>,
    /// `~/.codex/sessions`
    pub codex_sessions: Option<PathBuf>,
    /// `~/.gemini/antigravity` (summaries database + `brain/<id>/` transcripts)
    /// The Antigravity app (`~/.gemini/antigravity`) and its CLI `agy`
    /// (`~/.gemini/antigravity-cli`): the same layout, separate data.
    pub antigravity: Vec<PathBuf>,
    /// Look up official titles in the Claude/Codex desktop indexes.
    pub desktop_titles: bool,
    /// Explicit names from SeeAgents settings, keyed by provider:id.
    pub renamed_titles: HashMap<String, String>,
    /// More folders laid out like `~/.claude/projects` (`sessions.extraClaudeRoots`).
    pub extra_claude_projects: Vec<PathBuf>,
    /// More folders laid out like `~/.codex/sessions` (`sessions.extraCodexRoots`).
    pub extra_codex_sessions: Vec<PathBuf>,
    pub thresholds: Thresholds,
    /// Sessions open in a pane, pinned, archived or recently restored
    /// (`provider:id`): bypass age cutoffs so they can be read and continued.
    pub keep: HashSet<String>,
}

/// A configured extra root may be the data folder itself or its parent
/// (`D:\work\.claude` as well as `D:\work\.claude\projects`).
fn resolve_extra_root(raw: &str, child: &str) -> PathBuf {
    let path = crate::settings::expand_home(raw);
    let nested = path.join(child);
    if nested.is_dir() { nested } else { path }
}

fn unique_dirs<'a>(main: Option<&'a Path>, extra: &'a [PathBuf]) -> Vec<&'a Path> {
    let mut seen = HashSet::new();
    main.into_iter()
        .chain(extra.iter().map(PathBuf::as_path))
        .filter(|dir| seen.insert(process::normalize_path(&dir.to_string_lossy())))
        .collect()
}

/// `dir`, unless it is `main` written another way: its sessions would be listed twice.
fn unless_same(dir: Option<PathBuf>, main: Option<&Path>) -> Vec<PathBuf> {
    let name = |p: &Path| {
        let real = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        process::normalize_path(&real.to_string_lossy())
    };
    dir.into_iter()
        .filter(|d| main.is_none_or(|m| name(d) != name(m)))
        .collect()
}

impl Roots {
    pub fn from_home() -> Self {
        let home = dirs::home_dir();
        let default_claude = home.as_ref().map(|h| h.join(".claude/projects"));
        let configured_claude = std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let claude_projects = configured_claude
            .as_ref()
            .map(|h| h.join("projects"))
            .or_else(|| default_claude.clone());
        let default_codex = home.as_ref().map(|h| h.join(".codex/sessions"));
        let codex_sessions = std::env::var_os("CODEX_HOME")
            .filter(|p| !p.is_empty())
            .map(|p| PathBuf::from(p).join("sessions"))
            .or_else(|| default_codex.clone());
        Self {
            extra_claude_projects: unless_same(default_claude, claude_projects.as_deref()),
            extra_codex_sessions: unless_same(default_codex, codex_sessions.as_deref()),
            claude_projects,
            codex_sessions,
            antigravity: home
                .as_ref()
                .map(|h| {
                    let g = h.join(".gemini");
                    vec![g.join("antigravity"), g.join("antigravity-cli")]
                })
                .unwrap_or_default(),
            desktop_titles: true,
            ..Self::default()
        }
    }

    /// Roots and thresholds from the user's settings: provider switches, extra
    /// folders and the stale-session threshold.
    pub fn from_settings(settings: &crate::settings::Settings) -> Self {
        let mut roots = Self::from_home();
        let sessions = &settings.sessions;
        if settings.providers.claude {
            roots.extra_claude_projects.extend(
                sessions
                    .extra_claude_roots
                    .iter()
                    .map(|raw| resolve_extra_root(raw, "projects"))
                    .chain(crate::profiles::project_roots()),
            );
        } else {
            roots.claude_projects = None;
            roots.extra_claude_projects.clear();
        }
        if settings.providers.codex {
            roots.extra_codex_sessions.extend(
                sessions
                    .extra_codex_roots
                    .iter()
                    .map(|raw| resolve_extra_root(raw, "sessions")),
            );
        } else {
            roots.extra_codex_sessions.clear();
            roots.codex_sessions = None;
        }
        if !settings.providers.antigravity {
            roots.antigravity.clear();
        }
        roots.renamed_titles = settings
            .extra
            .get("sessionMeta")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(key, meta)| {
                let title = str_field(meta, "title").trim();
                (!title.is_empty()).then(|| (key.clone(), redact(title)))
            })
            .collect();
        roots.keep = settings
            .layout
            .panes
            .iter()
            .map(|p| format!("{}:{}", p.provider, p.id))
            .collect();
        roots.keep_session_meta(settings, chrono::Utc::now());
        roots.thresholds = Thresholds {
            stale_seconds: f64::from(sessions.stale_minutes) * 60.0,
            ..Thresholds::default()
        };
        roots
    }

    fn keep_session_meta(
        &mut self,
        settings: &crate::settings::Settings,
        now: chrono::DateTime<chrono::Utc>,
    ) {
        // Archive is a presentation choice in sessionMeta, not deletion of a
        // transcript. Keep those sessions discoverable beyond both age limits,
        // along with explicit pins and recently restored sessions.
        if let Some(meta) = settings.extra.get("sessionMeta").and_then(Value::as_object) {
            let grace = chrono::Duration::days(i64::from(status::RECENT_SESSION_DAYS));
            self.keep.extend(meta.iter().filter_map(|(key, value)| {
                let archived = value.get("archived").and_then(Value::as_bool) == Some(true);
                let pinned = value.get("pinned").and_then(Value::as_bool) == Some(true);
                let restored = value
                    .get("archiveRestoredAt")
                    .and_then(Value::as_str)
                    .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                    .is_some_and(|time| {
                        let age = now.signed_duration_since(time);
                        age >= chrono::Duration::zero() && age <= grace
                    });
                (archived || pinned || restored).then(|| key.clone())
            }));
        }
    }

    fn kept(&self, kind: LogKind, id: &str) -> bool {
        let provider = match kind {
            LogKind::Codex => "codex",
            LogKind::Claude => "claude",
        };
        !self.keep.is_empty() && self.keep.contains(&format!("{provider}:{id}"))
    }

    fn claude_dirs(&self) -> Vec<&Path> {
        unique_dirs(self.claude_projects.as_deref(), &self.extra_claude_projects)
    }

    fn codex_dirs(&self) -> Vec<&Path> {
        unique_dirs(self.codex_sessions.as_deref(), &self.extra_codex_sessions)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct StatusCounts {
    pub running: usize,
    pub needs: usize,
    pub failed: usize,
    pub unknown: usize,
    pub stopped: usize,
    pub done: usize,
}

impl StatusCounts {
    fn add(&mut self, status: Status) {
        match status {
            Status::Running => self.running += 1,
            Status::Needs => self.needs += 1,
            Status::Failed => self.failed += 1,
            Status::Unknown => self.unknown += 1,
            Status::Stopped => self.stopped += 1,
            Status::Done => self.done += 1,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BoardSession {
    pub id: String,
    /// "claude" | "codex" | "antigravity"
    pub provider: &'static str,
    pub title: String,
    pub project: Option<String>,
    pub cwd: Option<String>,
    /// The local working directory for in-process callers. Never serialized.
    #[serde(skip)]
    pub(crate) actual_cwd: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub status: Status,
    /// Main agent before aggregating active children.
    pub root_status: Status,
    /// Strict running-agent counter, independent of the board's recency grace period.
    pub actively_running: bool,
    /// Result of writer detection for this session.
    pub writer: Writer,
    /// On a managed session, only an independently identified second writer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub writer_app: Option<&'static str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub queue_unavailable: bool,
    /// Status Claude Code reports about itself in `~/.claude/sessions/<pid>.json` (unverified pass-through).
    pub reported_status: Option<String>,
    /// Present when `status` is `needs`: what the session is waiting for and how we know.
    pub needs: Option<NeedsInfo>,
    /// One redacted line describing the last event.
    pub doing: String,
    /// Working and the call in flight looks something up (magnifier in the UI).
    pub researching: bool,
    /// Newest card lines (commands, results, edits, messages), redacted.
    pub events: Vec<EventLine>,
    pub started_at: Option<String>,
    pub updated_at: String,
    /// When the newest turn started, once its answer or error is recorded: tells a turn
    /// that began and ended between two boards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_at: Option<chrono::DateTime<chrono::Utc>>,
    pub age_seconds: u64,
    pub elapsed_seconds: u64,
    pub tool_calls: usize,
    /// Session estimate INCLUDING its subagents, de-duplicated by (message.id, requestId).
    pub tokens: TokenUsage,
    /// Estimate for the main transcript alone.
    pub own_tokens: TokenUsage,
    /// How full the context window is now (latest request), when the log says.
    pub context: Option<tokens::ContextUse>,
    pub subagents: Vec<SubagentSummary>,
    pub subagent_counts: StatusCounts,
    /// True for a Codex subagent rollout whose parent session is not on the board.
    pub orphan_subagent: bool,
    /// The rollout was started by Codex exec, including manually invoked scripts.
    pub non_interactive: bool,
    /// SeeAgents runs this session itself: messages go straight in, never through
    /// another app's window.
    pub managed: bool,
    /// The session stopped on a usage limit (`reset_at`: RFC 3339 when known).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<LimitInfo>,
    /// Addresses of the pull requests this session opened, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LimitInfo {
    pub reset_at: Option<String>,
}

/// Why a session is in the `needs` group. Codes only; the UI words it.
#[derive(Debug, Clone, Serialize)]
pub struct NeedsInfo {
    /// Source of the outstanding approval or question.
    pub source: NeedsSource,
    /// `permission` | `question` | `unknown`
    pub kind: &'static str,
    /// Tool waiting for the answer (`Bash`, `Edit`, `exec_command`, ...), when known.
    pub tool: Option<String>,
    /// Its command line or file path, redacted (at most 200 chars), when known.
    pub command: Option<String>,
}

fn needs_info(source: NeedsSource, tail: &TailState) -> NeedsInfo {
    NeedsInfo {
        source,
        kind: if tail.pending_question {
            "question"
        } else if tail.pending_gated || tail.approval_requested {
            "permission"
        } else {
            "unknown"
        },
        tool: Some(tail.pending_tool.clone()).filter(|t| !t.is_empty()),
        command: Some(tail.pending_hint.clone()).filter(|c| !c.is_empty()),
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct BoardGroups {
    pub running: Vec<BoardSession>,
    pub needs: Vec<BoardSession>,
    pub failed: Vec<BoardSession>,
    pub unknown: Vec<BoardSession>,
    pub stopped: Vec<BoardSession>,
    pub done: Vec<BoardSession>,
}

impl BoardGroups {
    fn push(&mut self, session: BoardSession) {
        match session.status {
            Status::Running => self.running.push(session),
            Status::Needs => self.needs.push(session),
            Status::Failed => self.failed.push(session),
            Status::Unknown => self.unknown.push(session),
            Status::Stopped => self.stopped.push(session),
            Status::Done => self.done.push(session),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WriterDetection {
    pub claude_reliable: bool,
    pub codex_reliable: bool,
    pub claude_pid_registry: bool,
    /// Plain-language caveat for the UI.
    pub note: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct BoardSnapshot {
    pub generated_at: String,
    pub counts: StatusCounts,
    pub total_sessions: usize,
    pub total_subagents: usize,
    /// Compatibility field. Completed sessions remain visible throughout the recent window.
    pub hidden_done: usize,
    pub tokens_are_estimates: bool,
    pub writer_detection: WriterDetection,
    pub groups: BoardGroups,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubagentDetail {
    pub provider: &'static str,
    pub session_id: String,
    pub agent_id: String,
    pub summary: Option<SubagentSummary>,
    /// Newest events (at most 400), redacted.
    pub events: Vec<ChatEvent>,
    pub has_older: bool,
}

// ------------------------------------------------------------
// Titles
// ------------------------------------------------------------

/// Card title: first sentence only. A period must be followed by whitespace or
/// the end, so names like AGENTS.md are not cut.
pub fn first_sentence(line: &str) -> String {
    let mut chars = line.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if matches!(ch, '.' | '!' | '?' | '。' | '！' | '？')
            && chars.peek().is_none_or(|(_, next)| next.is_whitespace())
        {
            return line[..i + ch.len_utf8()].to_owned();
        }
    }
    line.to_owned()
}

/// Strip injected XML-style blocks in linear time. Unclosed wrappers are
/// discarded rather than leaking their body or triggering regex backtracking.
/// USER_REQUEST and pasted_content are wrappers around the actual user text.
fn strip_tag_blocks(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    let mut hidden: Option<&str> = None;
    let mut depth = 0usize;
    while let Some(start) = rest.find('<') {
        if hidden.is_none() {
            out.push_str(&rest[..start]);
        }
        rest = &rest[start + 1..];
        let Some(end) = rest.find(['<', '>']) else {
            // No complete tag; keep ordinary literal text outside a block.
            if hidden.is_none() && !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
                out.push('<');
                out.push_str(rest);
            }
            return out;
        };
        if rest.as_bytes()[end] != b'>' {
            if hidden.is_none() {
                out.push('<');
            }
            continue;
        }
        let raw = &rest[..end];
        let closing = raw.starts_with('/');
        let raw_name = raw.trim_start_matches('/');
        let name_end = raw_name
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(raw_name.len());
        let name = &raw_name[..name_end];
        if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
            if hidden.is_none() {
                out.push('<');
                out.push_str(raw);
                out.push('>');
            }
        } else if let Some(block) = hidden {
            if name == block {
                if closing {
                    depth -= 1;
                    if depth == 0 {
                        hidden = None;
                    }
                } else if !raw.ends_with('/') {
                    depth += 1;
                }
            }
        } else if !closing
            && !raw.ends_with('/')
            && !matches!(name, "USER_REQUEST" | "pasted_content")
        {
            hidden = Some(name);
            depth = 1;
        }
        rest = &rest[end + 1..];
    }
    if hidden.is_none() {
        out.push_str(rest);
    }
    out
}

/// First line a human actually typed, skipping injected instruction wrappers. Of the
/// summary a switched conversation starts with: its marker, then the oldest request in it
/// (`prompt_title` makes a title of the two).
pub fn plain_request(text: &str) -> String {
    let text = text.trim_start();
    let text = if text.starts_with("# AGENTS.md instructions") {
        // A wrapper sometimes shares a record with the actual user request.
        match text.split_once("</INSTRUCTIONS>") {
            Some((_, after)) => after,
            None => return String::new(),
        }
    } else {
        text
    };
    if text.starts_with("Base directory for this skill:")
        || text.starts_with("The following is a <SYSTEM_MESSAGE>")
    {
        return String::new();
    }
    if let Some((marker, brief)) = crate::conversations::handed_over(text) {
        let asked = brief.split_once("\nUser: ").map(|(_, asked)| asked);
        let asked = asked.map(plain_request).unwrap_or_default();
        return format!("{} {asked}", crate::conversations::marker_line(marker));
    }
    let stripped = strip_tag_blocks(text);
    stripped
        .lines()
        .map(|line| line.trim().trim_start_matches('#').trim())
        .find(|line| {
            !line.is_empty()
                && !line.starts_with('<')
                && crate::sessions::after_interruption(line) != Some("")
        })
        .map(first_sentence)
        .unwrap_or_default()
}

// ------------------------------------------------------------
// Session parsing
// ------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct Parsed {
    id: String,
    cwd: String,
    model: String,
    effort: String,
    request: String,
    /// `request_title` of `request`, set by `parse_session`.
    title: String,
    /// The first prompt's lines (redacted, trimmed, capped), to tell apart sessions
    /// whose prompts start with the same line.
    request_lines: Vec<String>,
    assistant: String,
    timestamp: String,
    /// Codex: this rollout belongs to a subagent thread.
    codex_subagent: bool,
    non_interactive: bool,
    codex_parent: String,
    codex_agent_label: String,
    lines: Vec<EventLine>,
    tail: TailState,
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn set_if_present(slot: &mut String, value: &str) {
    if !value.is_empty() {
        *slot = value.to_owned();
    }
}

/// The first record can be far larger than the head window (Codex embeds its
/// base instructions in `session_meta`), so read that one line on its own.
fn read_first_record(path: &Path, cap: u64) -> Option<Value> {
    read_first_record_with_len(path, cap).map(|(value, _)| value)
}

fn read_first_record_with_len(path: &Path, cap: u64) -> Option<(Value, u64)> {
    use std::io::Read;
    let file = File::open(path).ok()?;
    let mut line = Vec::new();
    BufReader::new(file.take(cap))
        .read_until(b'\n', &mut line)
        .ok()?;
    if line.last() != Some(&b'\n') {
        return None;
    }
    serde_json::from_slice::<Value>(&line)
        .ok()
        .filter(Value::is_object)
        .map(|value| (value, line.len() as u64))
}

type CodexIdCache = HashMap<PathBuf, (u64, Option<SystemTime>, Option<(u64, u64)>, String)>;

pub(crate) fn codex_filename_id(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if stem.starts_with("rollout-")
        && let Some((prefix, id)) = stem
            .len()
            .checked_sub(36)
            .and_then(|at| stem.split_at_checked(at))
        && prefix.ends_with('-')
        && uuid::Uuid::parse_str(id).is_ok()
    {
        return id.to_owned();
    }
    stem.to_owned()
}

/// Files each cache of the board holds at most: every session of a very large history. The
/// board drops the entries of files it no longer lists, so this bounds only the extreme.
const MAX_CACHED_FILES: usize = 20_000;

// Keep the same subset across oversized scans. Reclaim slots from the scan's
// own path set instead of statting every cached file on each miss.
fn retain_scanned<T>(cache: &Mutex<HashMap<PathBuf, T>>, seen: &HashSet<PathBuf>) {
    if let Ok(mut entries) = cache.lock() {
        entries.retain(|path, _| seen.contains(path));
    }
}

static CODEX_IDS: LazyLock<Mutex<CodexIdCache>> = LazyLock::new(Default::default);

fn codex_file_id(path: &Path) -> String {
    let cache = &CODEX_IDS;
    let signature = std::fs::metadata(path)
        .ok()
        .map(|m| (m.len(), m.modified().ok(), tokens::file_identity(&m)));
    if let Some((len, modified, identity, id)) =
        cache.lock().ok().and_then(|g| g.get(path).cloned())
        && signature == Some((len, modified, identity))
    {
        return id;
    }
    let id = read_first_record(path, 8 * 1024 * 1024)
        .filter(|v| v["type"] == "session_meta")
        .and_then(|v| {
            v.pointer("/payload/id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| codex_filename_id(path));
    if let Some((len, modified, identity)) = signature
        && let Ok(mut guard) = cache.lock()
    {
        if guard.len() >= MAX_CACHED_FILES && !guard.contains_key(path) {
            return id;
        }
        guard.insert(path.to_path_buf(), (len, modified, identity, id.clone()));
    }
    id
}

fn apply_record(parsed: &mut Parsed, kind: LogKind, record: &Value) {
    let record_type = str_field(record, "type");
    let mut request = String::new();
    match kind {
        LogKind::Codex => {
            let Some(payload) = record.get("payload").filter(|p| p.is_object()) else {
                return;
            };
            match record_type {
                "session_meta" => {
                    // Forked rollouts can embed their parent's session_meta after their
                    // own header. That inherited record describes a different thread.
                    let id = str_field(payload, "id");
                    if !parsed.id.is_empty() && !id.is_empty() && parsed.id != id {
                        return;
                    }
                    set_if_present(&mut parsed.id, id);
                    set_if_present(&mut parsed.cwd, str_field(payload, "cwd"));
                    set_if_present(&mut parsed.model, str_field(payload, "model"));
                    set_if_present(&mut parsed.timestamp, str_field(payload, "timestamp"));
                    let source = payload.get("source");
                    parsed.non_interactive |= source.and_then(Value::as_str) == Some("exec");
                    let from_source = source.and_then(|s| s.get("subagent"));
                    if str_field(payload, "thread_source") == "subagent" || from_source.is_some() {
                        parsed.codex_subagent = true;
                    }
                    // Parent link observed in real rollouts: `parent_thread_id`.
                    set_if_present(
                        &mut parsed.codex_parent,
                        str_field(payload, "parent_thread_id"),
                    );
                    if let Some(sub) = from_source {
                        let label = match sub {
                            Value::String(s) => s.clone(),
                            Value::Object(map) => map.keys().next().cloned().unwrap_or_default(),
                            _ => String::new(),
                        };
                        set_if_present(&mut parsed.codex_agent_label, &label);
                        for node in std::iter::once(sub)
                            .chain(sub.as_object().into_iter().flat_map(|m| m.values()))
                        {
                            if parsed.codex_parent.is_empty() {
                                set_if_present(
                                    &mut parsed.codex_parent,
                                    str_field(node, "parent_thread_id"),
                                );
                            }
                        }
                    }
                }
                "turn_context" => {
                    set_if_present(&mut parsed.model, str_field(payload, "model"));
                    let effort = match str_field(payload, "effort") {
                        "" => str_field(payload, "reasoning_effort"),
                        value => value,
                    };
                    set_if_present(&mut parsed.effort, effort);
                    set_if_present(&mut parsed.cwd, str_field(payload, "cwd"));
                }
                "response_item" if str_field(payload, "role") == "user" => {
                    request = payload.get("content").map(text_content).unwrap_or_default();
                }
                "event_msg" if str_field(payload, "type") == "user_message" => {
                    request = str_field(payload, "message").to_owned();
                }
                _ => {}
            }
        }
        LogKind::Claude => {
            set_if_present(&mut parsed.cwd, str_field(record, "cwd"));
            if parsed.timestamp.is_empty() {
                set_if_present(&mut parsed.timestamp, str_field(record, "timestamp"));
            }
            let Some(message) = record.get("message").filter(|m| m.is_object()) else {
                return;
            };
            let model = str_field(message, "model");
            if !model.starts_with('<') {
                set_if_present(&mut parsed.model, model);
            }
            let is_meta = record
                .get("isMeta")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if record_type == "user" && !is_meta {
                request = message.get("content").map(text_content).unwrap_or_default();
            }
        }
    }
    if parsed.assistant.is_empty()
        && let Some(event) = json_events(&[(0, record.clone())])
            .iter()
            .find(|e| e.kind == "assistant")
    {
        parsed.assistant = redact(&plain_request(&event.text));
    }
    if parsed.request.is_empty() && !request.is_empty() {
        let visible = redact(&request);
        let line = plain_request(&visible);
        if !line.is_empty() {
            parsed.request = summary(&line, 160);
            parsed.request_lines = request_lines(&visible);
        }
    }
}

/// Lines of a prompt worth showing: tag blocks and markup removed, at most 60 lines
/// of at most 160 characters. None of the summary a switched conversation starts with:
/// it shares its title with the part before it, not with other prompts.
fn request_lines(text: &str) -> Vec<String> {
    if crate::conversations::handed_over(text).is_some() {
        return Vec::new();
    }
    let stripped = strip_tag_blocks(text);
    stripped
        .lines()
        .map(|l| l.trim().trim_start_matches(['#', '-', '*', '>']).trim())
        .filter(|l| !l.is_empty() && !l.starts_with('<'))
        .take(60)
        .map(|l| summary(l, 160))
        .collect()
}

/// Sessions in one folder whose titles are the same (a script started several with
/// one prompt header) get the first line of their own prompt that the others lack.
fn disambiguate_titles(sessions: &mut [&mut BoardSession], lines: &HashMap<String, Vec<String>>) {
    let mut same: HashMap<(Option<String>, String), Vec<usize>> = HashMap::new();
    for (i, s) in sessions.iter().enumerate() {
        if !s.title.is_empty() && lines.contains_key(&format!("{}:{}", s.provider, s.id)) {
            same.entry((s.cwd.clone(), s.title.clone()))
                .or_default()
                .push(i);
        }
    }
    for members in same.values().filter(|m| m.len() > 1) {
        // Count a line once per session, even when its prompt repeats a header.
        let prompts: Vec<_> = members
            .iter()
            .map(|&i| &lines[&format!("{}:{}", sessions[i].provider, sessions[i].id)])
            .collect();
        let mut counts = HashMap::new();
        for prompt in &prompts {
            let unique: HashSet<&str> = prompt.iter().map(String::as_str).collect();
            for line in unique {
                *counts.entry(line).or_insert(0usize) += 1;
            }
        }
        let hints = prompts.iter().map(|prompt| {
            prompt
                .iter()
                .skip(1)
                .find(|line| counts.get(line.as_str()) == Some(&1))
                .cloned()
        });
        for (&i, hint) in members.iter().zip(hints) {
            if let Some(hint) = hint {
                let prefix = summary(&sessions[i].title, 32);
                let title = format!("{prefix} · {hint}");
                sessions[i].title = summary(&title, 60);
            }
        }
    }
}

/// First request per file: its title line and its prompt lines (both redacted).
type FirstRequest = (String, Vec<String>);

type TitleCache = HashMap<PathBuf, (u64, Option<SystemTime>, Option<(u64, u64)>, FirstRequest)>;

fn title_cache() -> &'static Mutex<TitleCache> {
    static CACHE: OnceLock<Mutex<TitleCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The first prompt may sit between the head and tail windows. Scan forward for
/// it with a 16 MiB budget, skipping oversized records. Only the redacted first
/// request line is cached, never conversation content.
fn first_request(path: &Path, kind: LogKind) -> FirstRequest {
    let signature = std::fs::metadata(path)
        .ok()
        .map(|m| (m.len(), m.modified().ok(), tokens::file_identity(&m)));
    if let Some((len, modified, identity, hit)) =
        title_cache().lock().ok().and_then(|g| g.get(path).cloned())
        && signature.is_some_and(|(size, stamp, id)| {
            id == identity
                && ((size, stamp) == (len, modified)
                    || (size > len && (!hit.0.is_empty() || len >= 16 * 1024 * 1024)))
        })
    {
        return hit;
    }
    let mut found: FirstRequest = (String::new(), Vec::new());
    if let Ok(file) = File::open(path) {
        // Bounded in bytes read too: a giant line stops at the budget, not its end.
        let mut reader =
            BufReader::with_capacity(256 * 1024, std::io::Read::take(file, 16 * 1024 * 1024));
        let mut consumed: u64 = 0;
        let mut line = Vec::new();
        while consumed < 16 * 1024 * 1024 {
            // Records over 1 MiB are stepped over without being buffered.
            let read = match transcript::read_line_capped(&mut reader, &mut line, 1024 * 1024) {
                Ok(Some(transcript::CappedLine::Complete(read))) => read,
                Ok(Some(transcript::CappedLine::Oversized(read))) => {
                    consumed += read as u64;
                    continue;
                }
                _ => break,
            };
            consumed += read as u64;
            let Ok(record) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            let mut scratch = Parsed::default();
            apply_record(&mut scratch, kind, &record);
            if !scratch.request.is_empty() {
                found = (scratch.request, scratch.request_lines);
                break;
            }
        }
    }
    if let Some((len, modified, identity)) = signature
        && let Ok(mut guard) = title_cache().lock()
    {
        if guard.len() >= MAX_CACHED_FILES && !guard.contains_key(path) {
            return found;
        }
        guard.insert(path.to_path_buf(), (len, modified, identity, found.clone()));
    }
    found
}

/// What a file was, and whether secrets were masked, when it was parsed.
type ParseKey = (u64, Option<SystemTime>, Option<(u64, u64)>, bool);
type ParseCache = HashMap<PathBuf, (ParseKey, Option<Arc<Parsed>>)>;

fn parse_cache() -> &'static Mutex<ParseCache> {
    static CACHE: OnceLock<Mutex<ParseCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `parse_session_uncached`, memoized on the file and the redaction setting (a build that
/// runs while it changes must not leave old text behind). Only already-redacted values
/// are held (events are masked when they are created), never the messages themselves.
fn parse_session(kind: LogKind, path: &Path) -> Option<Arc<Parsed>> {
    let meta = std::fs::metadata(path).ok()?;
    let signature = (
        meta.len(),
        meta.modified().ok(),
        tokens::file_identity(&meta),
        redact::is_enabled(),
    );
    if let Some((parsed_as, cached)) = parse_cache().lock().ok().and_then(|g| g.get(path).cloned())
        && parsed_as == signature
    {
        return cached;
    }
    let parsed = parse_session_uncached(kind, path).map(Arc::new);
    if let Ok(mut guard) = parse_cache().lock() {
        if guard.len() >= MAX_CACHED_FILES && !guard.contains_key(path) {
            return parsed;
        }
        guard.insert(path.to_path_buf(), (signature, parsed.clone()));
    }
    parsed
}

fn parse_session_uncached(kind: LogKind, path: &Path) -> Option<Parsed> {
    let (items, gap) = File::open(path)
        .and_then(|mut file| {
            let size = file.metadata()?.len();
            transcript::bounded_records_with_gap(&mut file, size)
        })
        .ok()?;
    let mut parsed = Parsed::default();
    if kind == LogKind::Codex
        && items
            .first()
            .is_none_or(|(_, r)| str_field(r, "type") != "session_meta")
        && let Some(first) = read_first_record(path, 8 * 1024 * 1024)
    {
        apply_record(&mut parsed, kind, &first);
    }
    if items.is_empty() && parsed.id.is_empty() {
        return None;
    }
    let mut head_has_request = !parsed.request.is_empty();
    for (offset, record) in &items {
        apply_record(&mut parsed, kind, record);
        if *offset < transcript::HEAD_BYTES && !parsed.request.is_empty() {
            head_has_request = true;
        }
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned();
    match kind {
        // The file name is what `claude --resume` takes.
        LogKind::Claude => parsed.id = stem,
        LogKind::Codex if parsed.id.is_empty() => parsed.id = codex_filename_id(path),
        LogKind::Codex => {}
    }
    parsed.lines = feed(&json_events(&items), 6);
    parsed.tail = status::tail_state_after_gap(&items, gap);
    if parsed.id.is_empty() && parsed.lines.is_empty() {
        return None;
    }
    // The tail may contain a later prompt, not the title's first prompt.
    if !head_has_request {
        let first = first_request(path, kind);
        (parsed.request, parsed.request_lines) = first;
    }
    parsed.title = request_title(&parsed.request);
    Some(parsed)
}

fn folder_name(cwd: &str) -> Option<String> {
    cwd.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

// ------------------------------------------------------------
// Discovery
// ------------------------------------------------------------

fn jsonl_files(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, SystemTime)>) {
    jsonl_files_until(dir, depth, out, &|| false);
}

fn jsonl_files_until(
    dir: &Path,
    depth: usize,
    out: &mut Vec<(PathBuf, SystemTime)>,
    stop: &dyn Fn() -> bool,
) {
    if depth == 0 || stop() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().take_while(|_| !stop()).collect();
    if stop() {
        return;
    }
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if stop() {
            return;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            jsonl_files_until(&path, depth - 1, out, stop);
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            && let Ok(modified) = entry.metadata().and_then(|m| m.modified())
        {
            out.push((path, modified));
        }
    }
}

// Newest copy wins. Stable sorting retains root and path order on ties.
fn codex_files(roots: &Roots) -> Vec<(PathBuf, SystemTime)> {
    let mut files = Vec::new();
    for root in roots.codex_dirs() {
        jsonl_files(root, 5, &mut files);
    }
    files.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));
    files
}

struct Candidate {
    children: Vec<(String, PathBuf, SystemTime)>,
    kind: LogKind,
    path: PathBuf,
    /// Last write to the session itself or any of its subagents.
    activity: SystemTime,
    parsed: Arc<Parsed>,
}

fn discover(roots: &Roots, now: SystemTime) -> Vec<Candidate> {
    let mut found = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut ids = HashSet::new();
    let fresh = |t: SystemTime| seconds_between(now, t) <= roots.thresholds.expire_seconds;

    // `<projects>/<proj>/<sessionId>.jsonl` only; subagent files live deeper.
    // The first root holding an id wins, and its newest copy there; a copy that is
    // not shown leaves the id to the next.
    let mut files = Vec::new();
    for root in roots.claude_dirs() {
        let mut in_root = Vec::new();
        jsonl_files(root, 2, &mut in_root);
        in_root.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));
        files.extend(in_root);
    }
    // Titles and ids are kept for older files too, until the file is gone.
    retain_scanned(
        titles::cache(),
        &files.iter().map(|f| f.0.clone()).collect(),
    );
    for (path, modified) in files {
        let id = path.file_stem().unwrap_or_default().to_os_string();
        if ids.contains(&id) {
            continue;
        }
        let mut children = subagents::subagent_files(&path);
        let activity = children
            .iter()
            .map(|child| child.2)
            .fold(modified, SystemTime::max);
        if !(fresh(activity) || roots.kept(LogKind::Claude, &id.to_string_lossy()))
            || !seen.insert(path.clone())
        {
            continue;
        }
        if let Some(parsed) = parse_session(LogKind::Claude, &path) {
            ids.insert(id);
            seen.extend(children.iter().map(|child| child.1.clone()));
            children.sort_by_key(|child| child.2);
            found.push(Candidate {
                kind: LogKind::Claude,
                children,
                path,
                activity,
                parsed,
            });
        }
    }
    let mut ids = HashSet::new();
    let mut kept: HashSet<_> = roots
        .keep
        .iter()
        .filter_map(|key| key.strip_prefix("codex:"))
        .collect();
    let files = codex_files(roots);
    retain_scanned(&CODEX_IDS, &files.iter().map(|f| f.0.clone()).collect());
    for (path, modified) in files {
        if !fresh(modified) && kept.is_empty() {
            break;
        }
        let id = codex_file_id(&path);
        let in_pane = kept.contains(id.as_str());
        if !(fresh(modified) || in_pane) || ids.contains(id.as_str()) {
            continue;
        }
        seen.insert(path.clone());
        if let Some(parsed) = parse_session(LogKind::Codex, &path) {
            kept.remove(id.as_str());
            ids.insert(id);
            found.push(Candidate {
                kind: LogKind::Codex,
                children: Vec::new(),
                path,
                activity: modified,
                parsed,
            });
        }
    }
    retain_scanned(parse_cache(), &seen);
    retain_scanned(title_cache(), &seen);
    retain_scanned(subagents::tail_cache(), &seen);
    retain_scanned(tokens::cache(), &seen);
    found
}

fn doing_line(events: &[EventLine]) -> String {
    events.last().map(|l| l.text.clone()).unwrap_or_default()
}

fn desktop_title(roots: &Roots, kind: LogKind, path: &Path, id: &str) -> Option<String> {
    if !roots.desktop_titles {
        return None;
    }
    let title = match kind {
        LogKind::Claude => crate::sessions::claude_desktop_title(id),
        LogKind::Codex => crate::sessions::codex_title_for_path(path, id),
    }?;
    (!title.trim().is_empty()).then_some(title)
}

/// Empty for one a CLI made of the marker line of a switched conversation.
pub(crate) fn format_title(title: &str) -> String {
    if title.trim_start().starts_with(crate::conversations::MARKER) {
        return String::new();
    }
    // Redact before shortening; collapse all whitespace to a single line.
    let safe = redact(title);
    summary(&safe.split_whitespace().collect::<Vec<_>>().join(" "), 120)
}

/// A provider title wins over the first prompt, and a CLI rename wins over
/// generated metadata. Only the prompt-derived fallback is disambiguated.
/// `kept`: the title of a switched conversation (`handed_title`). Only the user's own
/// rename comes before it; the names Codex and the desktop apps store do not say whose
/// they are.
pub(crate) fn provider_title(
    roots: &Roots,
    kind: LogKind,
    path: &Path,
    id: &str,
    kept: Option<String>,
) -> Option<String> {
    let claude = if kind == LogKind::Claude {
        titles::claude_titles(path)
    } else {
        titles::ClaudeTitles::default()
    };
    if !claude.custom.is_empty() {
        return Some(claude.custom);
    }
    kept.or_else(|| desktop_title(roots, kind, path, id))
        .or_else(|| (!claude.ai.is_empty()).then_some(claude.ai))
        .or_else(|| (!claude.summary.is_empty()).then_some(claude.summary))
}

/// The title kept with the link of the switched conversation that starts with `request`.
pub(crate) fn handed_title(mut request: &str) -> Option<String> {
    while let Some((marker, asked)) = crate::conversations::handed_over(request) {
        if let Some(title) = crate::conversations::kept_title(marker) {
            return Some(title);
        }
        request = asked;
    }
    None
}

/// Prompt-only cleanup: drop short leading [tags], but never the redaction
/// marker, and preserve a prompt consisting solely of a tag. A switched conversation
/// goes by the title kept with its link.
pub(crate) fn prompt_title(request: &str) -> String {
    handed_title(request).unwrap_or_else(|| request_title(request))
}

/// The part of `prompt_title` that depends on the request alone.
fn request_title(mut request: &str) -> String {
    while let Some((_, asked)) = crate::conversations::handed_over(request) {
        request = asked;
    }
    let safe = redact(request);
    let original = safe.trim_start().trim_start_matches('#').trim_start();
    let mut title = original;
    while let Some(close) = match title.chars().next() {
        Some('[') => Some(']'),
        Some('［') => Some('］'),
        Some('【') => Some('】'),
        _ => None,
    } {
        let Some(end) = title.find(close) else { break };
        if title[..end].chars().count() > 41 || title.starts_with(redact::MASK) {
            break;
        }
        title = title[end + close.len_utf8()..].trim_start();
    }
    title = title
        .trim_start_matches([':', '：', '·', '-', '–', '—'])
        .trim_start();
    if title.is_empty() {
        title = original;
    }
    summary(&title.split_whitespace().collect::<Vec<_>>().join(" "), 60)
}

fn transcript_title(parsed: &Parsed) -> String {
    prompt_title(&parsed.request)
}

fn renamed_title(roots: &Roots, provider: &str, id: &str) -> Option<String> {
    roots
        .renamed_titles
        .get(&format!("{provider}:{id}"))
        .cloned()
}

fn codex_subagent_summary(
    candidate: &Candidate,
    probe: &Probe,
    now: SystemTime,
) -> SubagentSummary {
    let status = classify(probe);
    let stats = scan_file_cached(LogKind::Codex, &candidate.path);
    let parsed = &candidate.parsed;
    let started = parse_timestamp(&parsed.timestamp)
        .or_else(|| stats.first_timestamp.as_deref().and_then(parse_timestamp));
    let end = if status.is_live() {
        now
    } else {
        candidate.activity
    };
    SubagentSummary {
        agent_id: parsed.id.clone(),
        agent_type: if parsed.codex_agent_label.is_empty() {
            "subagent".to_owned()
        } else {
            summary(&parsed.codex_agent_label, 40)
        },
        description: summary(
            if parsed.request.is_empty() {
                &parsed.assistant
            } else {
                &parsed.request
            },
            160,
        ),
        status,
        actively_running: actively_running(status, probe),
        finished: status == Status::Done,
        depth: 1,
        parent_agent_id: None,
        model: Some(parsed.model.clone()).filter(|m| !m.is_empty()),
        started_at: started.map(iso),
        updated_at: iso(candidate.activity),
        elapsed_seconds: seconds_between(end, started.unwrap_or(candidate.activity)) as u64,
        tool_calls: stats.tool_calls,
        tokens: stats.usage(LogKind::Codex),
        now_doing: doing_line(&parsed.lines),
        researching: status == Status::Running && parsed.tail.researching,
    }
}

fn candidate_writers(candidates: &[Candidate], snapshot: &ProcessSnapshot) -> Vec<Writer> {
    let probes: Vec<SessionProbe> = candidates
        .iter()
        .map(|c| SessionProbe {
            kind: c.kind,
            session_id: &c.parsed.id,
            cwd: &c.parsed.cwd,
        })
        .collect();
    let mut writers = attribute_writers(&probes, snapshot);
    // The process snapshot leaves out our own app-server; a session SeeAgents runs
    // is still served by it.
    for (writer, c) in writers.iter_mut().zip(candidates) {
        let provider = match c.kind {
            LogKind::Claude => crate::models::ProviderKind::Claude,
            LogKind::Codex => crate::models::ProviderKind::Codex,
        };
        if *writer == Writer::Absent && crate::sessions::owns_session(provider, &c.parsed.id) {
            *writer = Writer::Unknown;
        }
    }
    writers
}

/// The title of a session nothing else is known of yet.
pub(crate) fn agent_name(provider: &str) -> &'static str {
    match provider {
        "codex" => "Codex",
        "claude" => "Claude Code",
        _ => "Antigravity",
    }
}

/// A live session can be registered before its transcript is written.
#[allow(clippy::too_many_arguments)]
fn registered_card(
    roots: &Roots,
    provider: &'static str,
    id: &str,
    cwd: Option<String>,
    status: Status,
    started: Option<SystemTime>,
    updated: SystemTime,
    now: SystemTime,
    reported_status: Option<String>,
    managed: bool,
) -> BoardSession {
    BoardSession {
        id: id.to_owned(),
        provider,
        title: renamed_title(roots, provider, id)
            .or_else(|| crate::conversations::title_of(provider, id))
            .unwrap_or_else(|| agent_name(provider).into()),
        project: cwd.as_deref().and_then(folder_name).map(|f| redact(&f)),
        cwd: cwd.as_deref().map(redact),
        actual_cwd: cwd,
        model: None,
        effort: None,
        status,
        root_status: status,
        actively_running: status == Status::Running,
        writer: Writer::Alive,
        writer_app: None,
        queue_unavailable: false,
        reported_status,
        needs: (status == Status::Needs)
            .then(|| needs_info(NeedsSource::Registry, &TailState::default())),
        doing: String::new(),
        researching: false,
        events: Vec::new(),
        started_at: started.map(iso),
        updated_at: iso(updated),
        turn_at: None,
        age_seconds: seconds_between(now, updated) as u64,
        elapsed_seconds: started.map_or(0, |at| seconds_between(now, at) as u64),
        tool_calls: 0,
        tokens: Default::default(),
        own_tokens: Default::default(),
        context: None,
        subagents: Vec::new(),
        subagent_counts: Default::default(),
        orphan_subagent: false,
        non_interactive: false,
        managed,
        limit: None,
        prs: Vec::new(),
    }
}

/// Build the board from explicit roots, clock and process snapshot (pure enough to test).
pub fn build_board_from(
    roots: &Roots,
    now: SystemTime,
    snapshot: &ProcessSnapshot,
    include_old_done: bool,
) -> BoardSnapshot {
    build_board_recording(roots, now, snapshot, include_old_done, &[], |_, _| {})
}

fn build_board_recording(
    roots: &Roots,
    now: SystemTime,
    snapshot: &ProcessSnapshot,
    _include_old_done: bool,
    owned_sessions: &[crate::sessions::owned::registry::Record],
    mut record_codex: impl FnMut(&str, &Path),
) -> BoardSnapshot {
    // A live, identified session remains discoverable during long silent tools.
    let mut observed_roots = roots.clone();
    for entry in snapshot
        .claude_sessions
        .values()
        .filter(|entry| entry.alive)
    {
        observed_roots
            .keep
            .insert(format!("claude:{}", entry.session_id));
    }
    for session in owned_sessions {
        if session.state.live() && session.role != crate::sessions::owned::registry::Role::Server {
            observed_roots.keep.insert(crate::sessions::owned::key(
                session.provider,
                &session.session_id,
            ));
        }
    }
    let candidates = discover(&observed_roots, now);
    let writers = candidate_writers(&candidates, snapshot);

    // Codex subagent rollouts hang off their parent thread when it is on the board.
    let codex_ids: HashMap<&str, usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.kind == LogKind::Codex)
        .map(|(i, c)| (c.parsed.id.as_str(), i))
        .collect();
    let mut codex_children: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    let mut is_child = vec![false; candidates.len()];
    for (i, candidate) in candidates.iter().enumerate() {
        if candidate.kind != LogKind::Codex || !candidate.parsed.codex_subagent {
            continue;
        }
        let mut ancestor = i;
        let mut visited = HashSet::from([i]);
        let mut depth = 0;
        while let Some(&parent) = codex_ids.get(candidates[ancestor].parsed.codex_parent.as_str()) {
            if !visited.insert(parent) {
                ancestor = i;
                break;
            }
            ancestor = parent;
            depth += 1;
        }
        if ancestor != i {
            codex_children
                .entry(candidates[ancestor].parsed.id.clone())
                .or_default()
                .push((i, depth));
            is_child[i] = true;
        }
    }

    let mut groups = BoardGroups::default();
    let mut counts = StatusCounts::default();
    let mut prompt_lines: HashMap<String, Vec<String>> = HashMap::new();
    let mut total_subagents = 0;
    let kept_titles = HashMap::from(
        [(LogKind::Claude, "claude"), (LogKind::Codex, "codex")]
            .map(|(kind, provider)| (kind, crate::conversations::kept_titles(provider))),
    );

    for (i, candidate) in candidates.iter().enumerate() {
        if is_child[i] {
            continue;
        }
        let parsed = &candidate.parsed;
        let writer = writers[i];
        let stale_seconds = roots.thresholds.stale_seconds;
        let reported_status = (candidate.kind == LogKind::Claude)
            .then(|| snapshot.claude_sessions.get(&parsed.id))
            .flatten()
            .filter(|entry| entry.alive)
            .and_then(|entry| entry.status.clone());
        let reported = reported_status.as_deref().map(Reported::parse);
        let stats = scan_file_cached(candidate.kind, &candidate.path);
        let own_tokens = stats.usage(candidate.kind);
        let context = stats.context;
        let mut tokens = own_tokens;
        let mut tool_calls = stats.tool_calls;

        let mut children: Vec<SubagentSummary> = Vec::new();
        match candidate.kind {
            LogKind::Claude => {
                // Merge usage maps so a response present in two files counts once.
                let mut merged: Option<ClaudeUsage> = None;
                let parent = subagents::ParentCtx {
                    writer,
                    reported,
                    stale_seconds,
                };
                for (_, path, _) in &candidate.children {
                    let Some((child, usage)) =
                        subagents::summarize_claude_subagent(path, now, parent)
                    else {
                        continue;
                    };
                    merged
                        .get_or_insert_with(|| (*stats.claude_usage).clone())
                        .merge(&usage);
                    tool_calls += child.tool_calls;
                    children.push(child);
                }
                if let Some(merged) = merged {
                    tokens = merged.total();
                }
            }
            LogKind::Codex => {
                for (index, depth) in codex_children.get(&parsed.id).into_iter().flatten() {
                    let child = &candidates[*index];
                    let age = seconds_between(now, child.activity);
                    let child_probe = Probe {
                        stale_seconds,
                        ..Probe::new(age, writers[*index], &child.parsed.tail)
                    };
                    let mut row = codex_subagent_summary(child, &child_probe, now);
                    row.depth = (*depth).try_into().unwrap_or(u32::MAX);
                    if *depth > 1 {
                        row.parent_agent_id = Some(child.parsed.codex_parent.clone());
                    }
                    tokens = tokens.plus(row.tokens);
                    tool_calls += row.tool_calls;
                    children.push(row);
                }
            }
        }

        let age = seconds_between(now, candidate.activity);
        let probe = Probe {
            age_seconds: age,
            writer,
            tail: &parsed.tail,
            reported,
            stale_seconds,
        };
        let provider_kind = match candidate.kind {
            LogKind::Claude => crate::models::ProviderKind::Claude,
            LogKind::Codex => crate::models::ProviderKind::Codex,
        };
        let owned = owned_sessions.iter().find(|s| {
            s.provider == provider_kind
                && s.session_id == parsed.id
                && s.state.live()
                && s.role != crate::sessions::owned::registry::Role::Server
        });
        let managed = owned.is_some();
        let root_status = if let Some(session) = owned {
            if session.state != crate::sessions::owned::registry::State::Idle {
                Status::Running
            } else {
                status::managed_end(
                    session.last_error.is_some(),
                    crate::sessions::owned::live::end_reason(provider_kind, &parsed.id),
                )
                .unwrap_or(if parsed.tail.ended_with_error {
                    Status::Failed
                } else if parsed.tail.final_response {
                    Status::Done
                } else {
                    Status::Stopped
                })
            }
        } else {
            classify(&probe)
        };
        let status =
            if !root_status.is_live() && children.iter().any(|c| c.status == Status::Running) {
                Status::Running
            } else {
                root_status
            };
        let needs = (status == Status::Needs)
            .then(|| needs_input(&probe))
            .flatten()
            .map(|source| needs_info(source, &parsed.tail));
        let mut subagent_counts = StatusCounts::default();
        for child in &children {
            subagent_counts.add(child.status);
        }
        total_subagents += children.len();

        let started = parse_timestamp(&parsed.timestamp)
            .or_else(|| stats.first_timestamp.as_deref().and_then(parse_timestamp));
        let end = if status.is_live() {
            now
        } else {
            candidate.activity
        };
        let lines = parsed.lines.clone();
        let provider = match candidate.kind {
            LogKind::Claude => "claude",
            LogKind::Codex => "codex",
        };
        let named = renamed_title(roots, provider, &parsed.id).or_else(|| {
            let kept = handed_title(&parsed.request)
                .or_else(|| kept_titles[&candidate.kind].get(&parsed.id).cloned());
            provider_title(roots, candidate.kind, &candidate.path, &parsed.id, kept)
        });
        if named.is_none() && !parsed.request_lines.is_empty() {
            prompt_lines.insert(
                format!("{provider}:{}", parsed.id),
                parsed.request_lines.clone(),
            );
        }

        if candidate.kind == LogKind::Codex {
            record_codex(&parsed.id, &candidate.path);
        }

        let session = BoardSession {
            id: parsed.id.clone(),
            provider: match candidate.kind {
                LogKind::Claude => "claude",
                LogKind::Codex => "codex",
            },
            // `named` already holds the title kept for a switched conversation.
            title: named.unwrap_or_else(|| parsed.title.clone()),
            project: folder_name(&parsed.cwd).map(|f| redact(&f)),
            cwd: Some(redact(&parsed.cwd)).filter(|c| !c.is_empty()),
            actual_cwd: Some(parsed.cwd.clone()).filter(|c| !c.is_empty()),
            model: Some(parsed.model.clone()).filter(|m| !m.is_empty()),
            effort: Some(parsed.effort.clone()).filter(|e| !e.is_empty()),
            status,
            actively_running: root_status == Status::Running,
            root_status,
            writer,
            writer_app: None,
            queue_unavailable: false,
            reported_status,
            needs,
            doing: doing_line(&lines),
            researching: status == Status::Running && parsed.tail.researching,
            events: lines,
            started_at: started.map(iso),
            updated_at: iso(candidate.activity),
            turn_at: (parsed.tail.final_response || parsed.tail.ended_with_error)
                .then_some(parsed.tail.turn_at)
                .flatten(),
            age_seconds: age as u64,
            elapsed_seconds: seconds_between(end, started.unwrap_or(candidate.activity)) as u64,
            tool_calls,
            tokens,
            own_tokens,
            context,
            subagents: children,
            subagent_counts,
            orphan_subagent: candidate.parsed.codex_subagent,
            non_interactive: parsed.non_interactive,
            managed,
            limit: (status == Status::Failed)
                .then(|| {
                    parsed.tail.limit.map(|r| LimitInfo {
                        reset_at: r.map(|t| t.to_rfc3339()),
                    })
                })
                .flatten(),
            prs: stats.prs.clone(),
        };
        counts.add(status);
        groups.push(session);
    }

    let (agy, agy_children) = antigravity::board_sessions(&observed_roots, now);
    total_subagents += agy_children;
    let mut identified: HashSet<_> = candidates
        .iter()
        .map(|c| {
            let provider = match c.kind {
                LogKind::Claude => "claude",
                LogKind::Codex => "codex",
            };
            format!("{provider}:{}", c.parsed.id)
        })
        .collect();

    for (session, lines) in agy {
        identified.insert(format!("antigravity:{}", session.id));
        if !lines.is_empty() {
            prompt_lines.insert(format!("{}:{}", session.provider, session.id), lines);
        }
        counts.add(session.status);
        groups.push(session);
    }

    use crate::models::ProviderKind;
    use crate::sessions::owned::registry::{Role, State};
    for record in owned_sessions {
        let provider = match record.provider {
            ProviderKind::Codex if !roots.codex_dirs().is_empty() => "codex",
            ProviderKind::Claude if !roots.claude_dirs().is_empty() => "claude",
            ProviderKind::Antigravity if !roots.antigravity.is_empty() => "antigravity",
            _ => continue,
        };
        let id = &record.session_id;
        if !record.state.live()
            || record.role == Role::Server
            || !crate::sessions::is_session_id(id)
            || record.key != format!("{provider}:{id}")
            || !identified.insert(record.key.clone())
        {
            continue;
        }
        let status = if record.state != State::Idle {
            Status::Running
        } else if record.last_error.is_some() {
            Status::Failed
        } else if crate::sessions::owned::live::end_reason(record.provider, id) == Some("completed")
        {
            Status::Done
        } else {
            Status::Stopped
        };
        let updated = SystemTime::UNIX_EPOCH
            + std::time::Duration::from_millis(record.last_used.max(0) as u64);
        let started = record
            .process_started_at
            .and_then(|t| SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(t)));
        counts.add(status);
        groups.push(registered_card(
            roots,
            provider,
            id,
            record.cwd.clone(),
            status,
            started,
            updated,
            now,
            None,
            true,
        ));
    }

    // A registered Claude terminal can be waiting at its first prompt before
    // Claude creates a transcript. Show it under its real session ID.
    if !roots.claude_dirs().is_empty() {
        for entry in snapshot.claude_sessions.values().filter(|e| {
            e.alive
                && !identified.contains(&format!("claude:{}", e.session_id))
                && crate::sessions::is_session_id(&e.session_id)
        }) {
            let process = snapshot.processes.iter().find(|p| p.pid == entry.pid);
            let cwd = process
                .filter(|p| !p.multi_session_host)
                .and_then(|p| p.cwd.as_ref())
                .and_then(|p| p.to_str())
                .map(str::to_owned);
            let status = match entry.status.as_deref().map(Reported::parse) {
                Some(Reported::Busy) => Status::Running,
                Some(Reported::Waiting) => Status::Needs,
                Some(Reported::Idle) => Status::Done,
                _ => Status::Unknown,
            };
            let started = process.and_then(|p| {
                SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(p.start_time))
            });
            counts.add(status);
            groups.push(registered_card(
                roots,
                "claude",
                &entry.session_id,
                cwd,
                status,
                started,
                started.unwrap_or(now),
                now,
                entry.status.clone(),
                false,
            ));
        }
    }

    {
        let mut all: Vec<&mut BoardSession> = groups
            .running
            .iter_mut()
            .chain(groups.needs.iter_mut())
            .chain(groups.failed.iter_mut())
            .chain(groups.unknown.iter_mut())
            .chain(groups.stopped.iter_mut())
            .chain(groups.done.iter_mut())
            .collect();
        let owned_pid = |pid| {
            owned_sessions
                .iter()
                .any(|s| s.state.live() && s.pid == Some(pid))
        };
        let queue_blocked = std::cell::LazyCell::new(|| {
            crate::settings::current().privacy.local_sessions_only
                || crate::gpt_accounts::customized().unwrap_or(true)
        });
        for session in all
            .iter_mut()
            .filter(|s| s.managed || s.writer == Writer::Alive)
        {
            let kind = match session.provider {
                "claude" => LogKind::Claude,
                "codex" => LogKind::Codex,
                _ => continue,
            };
            session.writer_app = if session.managed {
                snapshot
                    .foreign_writer(kind, &session.id)
                    .filter(|(pid, _)| !owned_pid(*pid))
                    .map(|(_, app)| app)
            } else {
                session.queue_unavailable = kind == LogKind::Codex
                    && (*queue_blocked
                        || crate::terminal::native_open(session.provider, &session.id));
                // Only single-session CLIs can be attributed by directory.
                Some(
                    snapshot
                        .identified_writer(kind, &session.id)
                        .map_or("terminal", |(_, app)| app),
                )
            };
        }
        disambiguate_titles(&mut all, &prompt_lines);
    }

    for group in [
        &mut groups.running,
        &mut groups.needs,
        &mut groups.failed,
        &mut groups.unknown,
        &mut groups.stopped,
        &mut groups.done,
    ] {
        group.sort_by(|a, b| {
            a.age_seconds
                .cmp(&b.age_seconds)
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    BoardSnapshot {
        generated_at: iso(now),
        counts,
        total_sessions: counts.running
            + counts.needs
            + counts.failed
            + counts.unknown
            + counts.stopped
            + counts.done,
        total_subagents,
        hidden_done: 0,
        tokens_are_estimates: true,
        writer_detection: WriterDetection {
            claude_reliable: snapshot.reliable_claude,
            codex_reliable: snapshot.reliable_codex,
            claude_pid_registry: snapshot.claude_registry_present,
            note: "Writer detection checks whether the owning agent process is alive (pid registry / resume ID / working directory), not which file it has open. An ambiguous process match is unknown. Input waits require a waiting report, approval request or question.",
        },
        groups,
    }
}

/// Process snapshot honouring `sessions.processProbe`. With the probe off nothing is
/// known about writers, so no session is ever reported as stopped or needing input.
fn live_snapshot(settings: &crate::settings::Settings) -> ProcessSnapshot {
    if settings.sessions.process_probe {
        process::snapshot()
    } else {
        ProcessSnapshot::unreliable()
    }
}

/// The live board over the real `~/.claude` and `~/.codex` logs (read-only), using the
/// current settings (provider switches, extra roots, thresholds, process probe).
pub fn build_board(include_old_done: bool) -> BoardSnapshot {
    let settings = crate::settings::current();
    let asks = pending_owned_asks();
    let mut roots = Roots::from_settings(&settings);
    retain_owned_asks(&mut roots, &asks);
    let mut selected = HashMap::new();
    let mut board = build_board_recording(
        &roots,
        SystemTime::now(),
        &live_snapshot(&settings),
        include_old_done,
        &crate::sessions::owned::registry::list(),
        |id, path| {
            selected.insert(id.to_owned(), path.to_owned());
        },
    );
    *BOARD_CODEX_PATHS.lock().unwrap_or_else(|e| e.into_inner()) = BoardCodexPaths {
        dirs: roots.codex_dirs().into_iter().map(Path::to_owned).collect(),
        selected,
    };
    apply_owned_asks(&mut board, &asks);
    board
}

#[derive(Default)]
struct BoardCodexPaths {
    dirs: Vec<PathBuf>,
    selected: HashMap<String, PathBuf>,
}

static BOARD_CODEX_PATHS: LazyLock<Mutex<BoardCodexPaths>> =
    LazyLock::new(|| Mutex::new(BoardCodexPaths::default()));

fn pending_owned_asks() -> Vec<crate::approvals::Approval> {
    crate::approvals::pending()
        .into_iter()
        .filter(|a| a.source == crate::approvals::OWNED)
        .collect()
}

fn retain_owned_asks(roots: &mut Roots, asks: &[crate::approvals::Approval]) {
    roots.keep.extend(
        asks.iter()
            .map(|a| format!("{}:{}", a.provider, a.session_id)),
    );
}

/// Sessions SeeAgents runs that wait on an approval or question listed in SeeAgents
/// are "needs", whatever their transcript says (it shows a call in flight).
fn apply_owned_asks(board: &mut BoardSnapshot, asks: &[crate::approvals::Approval]) {
    if asks.is_empty() {
        return;
    }
    let groups = &mut board.groups;
    let mut moved = Vec::new();
    for group in [
        &mut groups.running,
        &mut groups.failed,
        &mut groups.unknown,
        &mut groups.stopped,
        &mut groups.done,
        &mut groups.needs,
    ] {
        let mut i = 0;
        while i < group.len() {
            let s = &group[i];
            let Some(ask) = asks
                .iter()
                .filter(|a| a.provider == s.provider && a.session_id == s.id)
                .filter(|a| {
                    s.root_status != Status::Running || a.tool != "request_user_input_async"
                })
                .min_by_key(|a| a.tool == "request_user_input_async")
            else {
                i += 1;
                continue;
            };
            let mut s = group.remove(i);
            match s.status {
                Status::Running => board.counts.running -= 1,
                Status::Needs => board.counts.needs -= 1,
                Status::Failed => board.counts.failed -= 1,
                Status::Unknown => board.counts.unknown -= 1,
                Status::Stopped => board.counts.stopped -= 1,
                Status::Done => board.counts.done -= 1,
            }
            s.status = Status::Needs;
            s.root_status = Status::Needs;
            s.actively_running = false;
            s.needs = Some(NeedsInfo {
                source: NeedsSource::Owned,
                kind: if ask.questions.is_some() {
                    "question"
                } else {
                    "permission"
                },
                tool: Some(ask.tool.clone()),
                command: Some(ask.detail.chars().take(200).collect()),
            });
            moved.push(s);
        }
    }
    board.counts.needs += moved.len();
    groups.needs.extend(moved);
    groups.needs.sort_by(|a, b| {
        a.age_seconds
            .cmp(&b.age_seconds)
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Drop every cached, already-redacted parse result. Called when a setting that
/// changes what the cached text looks like (`privacy.redactSecrets`) is switched.
pub fn clear_caches() {
    if let Ok(mut guard) = parse_cache().lock() {
        guard.clear();
    }
    if let Ok(mut guard) = title_cache().lock() {
        guard.clear();
    }
    if let Ok(mut guard) = event_pages().lock() {
        guard.clear();
    }
    if let Ok(mut guard) = path_cache().lock() {
        guard.clear();
    }
    subagents::clear_cache();
    history::clear_cache();
    titles::clear_cache();
    crate::sessions::clear_desktop_title_caches();
    antigravity::clear_cache();
}

/// Who owns a session right now, for `POST /api/sessions/focus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionOwner {
    /// The session exists in the local logs.
    pub found: bool,
    /// Process that owns the session, when one could be attributed.
    pub pid: Option<u32>,
    /// Working directory recorded in the transcript. Stays on this machine: it is only
    /// used to pick the right window and to build the local deep link.
    pub cwd: Option<String>,
    /// The session runs inside the desktop app (Claude Desktop), not a terminal.
    pub desktop_hosted: bool,
}

/// Find the process that owns `id` by session ID, then by a unique directory match.
pub fn session_owner_from(
    roots: &Roots,
    provider: &str,
    id: &str,
    now: SystemTime,
    snapshot: &ProcessSnapshot,
) -> SessionOwner {
    let kind = match provider {
        "claude" => LogKind::Claude,
        "codex" => LogKind::Codex,
        // No process attribution for Antigravity: the app hosts every conversation.
        antigravity::PROVIDER => {
            let cwd = antigravity::conversation_cwd(roots, id);
            return SessionOwner {
                found: cwd.is_some(),
                cwd: cwd.filter(|c| !c.is_empty()),
                ..SessionOwner::default()
            };
        }
        _ => return SessionOwner::default(),
    };
    let candidates = discover(roots, now);
    let target = candidates
        .iter()
        .find(|c| c.kind == kind && c.parsed.id == id);
    let mut owner = SessionOwner {
        found: target.is_some(),
        cwd: target
            .map(|c| c.parsed.cwd.clone())
            .filter(|cwd| !cwd.is_empty()),
        ..SessionOwner::default()
    };
    if let Some((pid, app)) = snapshot.identified_writer(kind, id) {
        owner.found = true;
        owner.pid = Some(pid);
        owner.desktop_hosted = app == "desktop";
        return owner;
    }
    let (Some(_), Some(cwd)) = (target, owner.cwd.as_deref()) else {
        return owner;
    };
    let cwd = process::normalize_path(cwd);
    let registered = snapshot.identified_pids();
    // Sessions of this kind in this directory that the registry does not explain, newest first.
    let peers: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| {
            c.kind == kind
                && process::normalize_path(&c.parsed.cwd) == cwd
                && snapshot.identified_writer(kind, &c.parsed.id).is_none()
        })
        .collect();
    let owners: Vec<&process::AgentProcess> = snapshot
        .processes
        .iter()
        .filter(|p| {
            p.kind == kind
                && !p.multi_session_host
                && !registered.contains(&p.pid)
                && p.cwd
                    .as_deref()
                    .and_then(Path::to_str)
                    .is_some_and(|dir| process::normalize_path(dir) == cwd)
        })
        .collect();
    // A recent mtime is not a process identity; either CLI can write last.
    if peers.len() == 1
        && owners.len() == 1
        && snapshot.reliable(kind)
        && !snapshot
            .processes
            .iter()
            .any(|p| p.kind == kind && p.multi_session_host)
    {
        owner.pid = Some(owners[0].pid);
    }
    owner
}

/// [`session_owner_from`] over the real logs and the live process table.
pub fn session_owner(provider: &str, id: &str) -> SessionOwner {
    let settings = crate::settings::current();
    session_owner_from(
        &Roots::from_settings(&settings),
        provider,
        id,
        SystemTime::now(),
        &live_snapshot(&settings),
    )
}

/// `seeagents board [--all]`: print counts only (no titles, prompts or transcript text).
pub fn print_counts(include_old_done: bool) {
    let started = std::time::Instant::now();
    let board = build_board(include_old_done);
    let first_ms = started.elapsed().as_millis();
    let again = std::time::Instant::now();
    let _ = build_board(include_old_done);
    let g = &board.groups;
    let sessions: Vec<&BoardSession> = g
        .running
        .iter()
        .chain(&g.needs)
        .chain(&g.failed)
        .chain(&g.unknown)
        .chain(&g.stopped)
        .chain(&g.done)
        .collect();
    let by = |provider: &str| sessions.iter().filter(|s| s.provider == provider).count();
    let mut sub = StatusCounts::default();
    for s in &sessions {
        for child in &s.subagents {
            sub.add(child.status);
        }
    }
    let writers = |w: Writer| sessions.iter().filter(|s| s.writer == w).count();
    println!(
        "sessions: {} (claude {}, codex {}, antigravity {})",
        board.total_sessions,
        by("claude"),
        by("codex"),
        by(antigravity::PROVIDER)
    );
    println!(
        "status: running {} / needs {} / failed {} / stopped {} / unknown {} / done {} (hidden done {})",
        board.counts.running,
        board.counts.needs,
        board.counts.failed,
        board.counts.stopped,
        board.counts.unknown,
        board.counts.done,
        board.hidden_done
    );
    println!(
        "subagents: {} (running {} / needs {} / failed {} / stopped {} / done {})",
        board.total_subagents, sub.running, sub.needs, sub.failed, sub.stopped, sub.done
    );
    println!(
        "writers: alive {} / absent {} / unknown {} | reliable: claude {} codex {} | claude pid registry {}",
        writers(Writer::Alive),
        writers(Writer::Absent),
        writers(Writer::Unknown),
        board.writer_detection.claude_reliable,
        board.writer_detection.codex_reliable,
        board.writer_detection.claude_pid_registry
    );
    println!(
        "token estimate (deduped, incl. subagents): {} over {} responses; titled sessions {}; with tool calls {}",
        sessions.iter().map(|s| s.tokens.total).sum::<u64>(),
        sessions.iter().map(|s| s.tokens.requests).sum::<usize>(),
        sessions.iter().filter(|s| !s.title.is_empty()).count(),
        sessions.iter().filter(|s| s.tool_calls > 0).count()
    );
    println!(
        "build time: first {first_ms} ms, cached {} ms",
        again.elapsed().as_millis()
    );
    for name in ["claude", "codex", "agy"] {
        let found = crate::sessions::find_cli_binary(name);
        let kind = found
            .as_deref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .unwrap_or("no extension");
        println!(
            "cli {name}: {}",
            if found.is_some() {
                format!("found ({kind})")
            } else {
                "not found".into()
            }
        );
    }
    println!(
        "claude desktop session index roots: {}",
        crate::platform::claude_desktop_session_roots().len()
    );
}

fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// One page of a session's own transcript (`GET /api/sessions/{provider}/{id}/events`).
#[derive(Debug, Clone, Serialize)]
pub struct SessionEvents {
    pub provider: &'static str,
    pub session_id: String,
    /// Oldest first, redacted. At most `limit` (400) events, plus the rest of a record
    /// that would otherwise be split.
    pub events: Vec<ChatEvent>,
    pub has_older: bool,
    /// Pass as `?before=` to load the page above this one (`null` when there is none).
    pub next_before: Option<u64>,
    /// Step-list changes and prompts (without their text) above this page: a list begun
    /// there is still the one the agent works through.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plan_marks: Vec<ChatEvent>,
}

/// Transcript file of a main session, from explicit roots.
fn session_file(roots: &Roots, provider: &str, session_id: &str) -> Option<(LogKind, PathBuf)> {
    // The id becomes a path component: allow nothing that could leave the root.
    if !is_safe_id(session_id) {
        return None;
    }
    match provider {
        // The first root's newest copy, as on the board.
        "claude" => roots.claude_dirs().into_iter().find_map(|root| {
            let mut files = Vec::new();
            jsonl_files(root, 2, &mut files);
            files
                .into_iter()
                .filter(|(path, _)| path.file_stem().and_then(|s| s.to_str()) == Some(session_id))
                .min_by_key(|(_, modified)| std::cmp::Reverse(*modified))
                .map(|(path, _)| (LogKind::Claude, path))
        }),
        "codex" => codex_files(roots).into_iter().find_map(|(path, _)| {
            (codex_file_id(&path) == session_id).then_some((LogKind::Codex, path))
        }),
        _ => None,
    }
}

/// Local desktop lookup independent of board visibility.
#[cfg(not(test))]
pub(crate) fn recorded_cwd(provider: &str, id: &str) -> Option<String> {
    let roots = Roots::from_settings(&crate::settings::current());
    if provider == antigravity::PROVIDER {
        return antigravity::conversation_cwd(&roots, id).filter(|s| !s.is_empty());
    }
    let (kind, file) = session_file(&roots, provider, id)?;
    parse_session(kind, &file)
        .map(|p| p.cwd.clone())
        .filter(|s| !s.is_empty())
}

/// Move a session's transcript (and its subagent folder, for Claude) to the OS
/// Trash, where it can still be restored. Nothing is deleted outright.
pub fn trash_session_from(
    roots: &Roots,
    provider: &str,
    session_id: &str,
    trash: &Path,
) -> Result<Vec<PathBuf>, String> {
    trash_selected(roots, provider, session_id, trash, None)
}

/// The transcript and, for Claude, its subagent folder.
fn trash_targets(
    roots: &Roots,
    provider: &str,
    session_id: &str,
    expected: Option<&Path>,
) -> Result<Vec<PathBuf>, String> {
    if provider == antigravity::PROVIDER {
        return antigravity::trash_transcripts(roots, session_id);
    }
    let (_, path) = session_file(roots, provider, session_id).ok_or("session not found")?;
    if expected.is_some_and(|previous| previous != path) {
        return Err("session transcript changed; refresh the board".into());
    }
    let mut targets = vec![path.clone()];
    // Claude keeps subagent transcripts in `<project>/<sessionId>/`.
    let sibling = path.with_extension("");
    if provider == "claude" && sibling.is_dir() {
        targets.push(sibling);
    }
    Ok(targets)
}

fn trash_selected(
    roots: &Roots,
    provider: &str,
    session_id: &str,
    trash: &Path,
    expected: Option<&Path>,
) -> Result<Vec<PathBuf>, String> {
    trash_to_directory(trash_targets(roots, provider, session_id, expected)?, trash)
}

fn trash_to_directory(targets: Vec<PathBuf>, trash: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(trash).map_err(|e| e.to_string())?;
    let info_dir = if cfg!(target_os = "linux") && trash.file_name().is_some_and(|n| n == "files") {
        trash.parent().map(|p| p.join("info"))
    } else {
        None
    };
    if let Some(dir) = &info_dir {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    move_trash_targets(targets, |src| {
        let name = src
            .file_name()
            .ok_or(std::io::ErrorKind::InvalidInput)?
            .to_string_lossy();
        let mut n = 0;
        loop {
            let name = if n == 0 {
                name.to_string()
            } else {
                format!("{name}.{n}")
            };
            let dest = trash.join(&name);
            let info = info_dir
                .as_ref()
                .map(|dir| dir.join(format!("{name}.trashinfo")));
            n += 1;
            if dest.exists() {
                continue;
            }
            if let Some(info) = &info {
                let encoded = trash_info(src)?;
                use std::io::Write;
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(info)
                {
                    Ok(mut file) => {
                        if let Err(error) = file.write_all(encoded.as_bytes()) {
                            let _ = std::fs::remove_file(info);
                            return Err(error);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
            if let Err(error) = trash_rename(src, &dest) {
                if let Some(info) = &info {
                    let _ = std::fs::remove_file(info);
                }
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    continue;
                }
                return Err(error);
            }
            return Ok((dest, info));
        }
    })
}

fn move_trash_targets(
    targets: Vec<PathBuf>,
    mut move_one: impl FnMut(&Path) -> std::io::Result<(PathBuf, Option<PathBuf>)>,
) -> Result<Vec<PathBuf>, String> {
    let mut moved: Vec<(PathBuf, PathBuf, Option<PathBuf>)> = Vec::new();
    for src in targets {
        match move_one(&src) {
            Ok((dest, info)) => moved.push((src, dest, info)),
            Err(e) => {
                let mut error = format!("could not move to Trash: {e}");
                for (original, trashed, info) in moved.iter().rev() {
                    if let Err(rollback) = trash_rename(trashed, original) {
                        error.push_str(&format!("; rollback failed: {rollback}"));
                    } else if let Some(info) = info {
                        let _ = std::fs::remove_file(info);
                    }
                }
                clear_caches();
                return Err(error);
            }
        }
    }
    clear_caches();
    Ok(moved.into_iter().map(|(_, dest, _)| dest).collect())
}

#[cfg(target_os = "macos")]
fn trash_rename(src: &Path, dest: &Path) -> std::io::Result<()> {
    use std::{
        ffi::{CString, c_char, c_int, c_uint},
        os::unix::ffi::OsStrExt,
    };
    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
    }
    const RENAME_EXCL: c_uint = 0x4;
    let src = CString::new(src.as_os_str().as_bytes())?;
    let dest = CString::new(dest.as_os_str().as_bytes())?;
    // SAFETY: both C strings remain valid until renamex_np returns.
    if unsafe { renamex_np(src.as_ptr(), dest.as_ptr(), RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "macos"))]
use std::fs::rename as trash_rename;

// Freedesktop Trash metadata uses an absolute, URL-encoded original path.
fn trash_info(path: &Path) -> std::io::Result<String> {
    let absolute = std::path::absolute(path)?;
    let uri = url::Url::from_file_path(absolute).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    Ok(format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        uri.path(),
        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S")
    ))
}

pub(crate) fn trash_dir() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    if cfg!(target_os = "macos") {
        Some(home.join(".Trash"))
    } else if cfg!(target_os = "linux") {
        Some(dirs::data_dir()?.join("Trash/files"))
    } else {
        None
    }
}

pub(crate) struct SessionTrash {
    roots: Roots,
    provider: String,
    id: String,
    targets: Vec<PathBuf>,
}

/// Resolve the target before the server closes any owned process.
pub(crate) fn prepare_session_trash(
    provider: &str,
    session_id: &str,
) -> Result<SessionTrash, String> {
    let settings = crate::settings::current();
    let expected = (provider == "codex")
        .then(|| {
            BOARD_CODEX_PATHS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .selected
                .get(session_id)
                .cloned()
        })
        .flatten();
    let roots = Roots::from_settings(&settings);
    let targets = trash_targets(&roots, provider, session_id, expected.as_deref())?;
    Ok(SessionTrash {
        roots,
        provider: provider.to_owned(),
        id: session_id.to_owned(),
        targets,
    })
}

impl SessionTrash {
    pub(crate) fn apply(self) -> Result<Vec<PathBuf>, String> {
        if trash_targets(&self.roots, &self.provider, &self.id, None)? != self.targets {
            return Err("session transcript changed; refresh the board".into());
        }
        #[cfg(windows)]
        {
            let result = recycle(&self.targets);
            clear_caches();
            result.map_err(|e| format!("could not move to Trash: {e}"))?;
            Ok(self.targets)
        }
        #[cfg(not(windows))]
        {
            #[cfg(target_os = "macos")]
            if self.provider == antigravity::PROVIDER {
                // All exports are named transcript.jsonl. Let Finder record their
                // original locations so Put Back can restore the right session.
                use objc2_foundation::{NSFileManager, NSURL};
                return move_trash_targets(self.targets, |src| {
                    let url = NSURL::from_file_path(src).ok_or(std::io::ErrorKind::InvalidInput)?;
                    let mut dest = None;
                    NSFileManager::defaultManager()
                        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut dest))
                        .map_err(|e| std::io::Error::other(e.to_string()))?;
                    let path = dest.and_then(|url| url.to_file_path()).ok_or_else(|| {
                        std::io::Error::other("system Trash returned no destination")
                    })?;
                    Ok((path, None))
                });
            }
            let trash = trash_dir().ok_or("no Trash folder on this system")?;
            trash_to_directory(self.targets, &trash)
        }
    }
}

/// Move the local session transcript to the system Trash.
pub fn trash_session(provider: &str, session_id: &str) -> Result<Vec<PathBuf>, String> {
    prepare_session_trash(provider, session_id)?.apply()
}

/// Send files and folders to the Recycle Bin in one shell operation, never deleting
/// outright: an item that cannot be recycled makes the shell ask first.
#[cfg(windows)]
fn recycle(paths: &[PathBuf]) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NO_UI, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    let from = recycle_list(paths)?;
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        fFlags: (FOF_ALLOWUNDO | FOF_NO_UI | FOF_WANTNUKEWARNING) as u16,
        ..Default::default()
    };
    // SAFETY: `from` is a double-NUL-terminated list that outlives the call.
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 {
        Err(format!("shell error {code:#x}"))
    } else if op.fAnyOperationsAborted != 0 {
        Err("cancelled".into())
    } else {
        Ok(())
    }
}

/// Absolute paths, each NUL-terminated, then one more NUL (the shell's list format,
/// which does not accept `\\?\` paths).
#[cfg(windows)]
fn recycle_list(paths: &[PathBuf]) -> Result<Vec<u16>, String> {
    use std::os::windows::ffi::OsStrExt;
    let mut list = Vec::new();
    for path in paths {
        let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
        let text = absolute.to_string_lossy();
        let text = text
            .strip_prefix(r"\\?\")
            .filter(|t| !t.starts_with("UNC\\"))
            .unwrap_or(&text);
        list.extend(std::ffi::OsStr::new(text).encode_wide());
        list.push(0);
    }
    list.push(0);
    Ok(list)
}

/// A page of redacted events of one session, from explicit roots. `before` is the
/// `next_before` of the page below (`None` = the newest page).
pub fn session_events_from(
    roots: &Roots,
    provider: &str,
    session_id: &str,
    before: Option<u64>,
    limit: usize,
) -> Option<SessionEvents> {
    let name = match provider {
        antigravity::PROVIDER => antigravity::PROVIDER,
        "claude" => "claude",
        "codex" => "codex",
        _ => return None,
    };
    if !is_safe_id(session_id) {
        return None;
    }
    let (provider, path) = (name, cached_session_path(roots, name, session_id)?);
    events_at(provider, session_id, &path, before, limit)
}

fn events_at(
    provider: &'static str,
    session_id: &str,
    path: &Path,
    before: Option<u64>,
    limit: usize,
) -> Option<SessionEvents> {
    let limit = limit.clamp(1, EVENT_LIMIT);
    // The cursor comes from the same read as the events (a file that grows or
    // goes away meanwhile cannot move it).
    let ((events, has_older, next_before), plan_marks) =
        transcript::read_events_page_marked(path, true, limit, before).ok()?;
    Some(SessionEvents {
        provider,
        session_id: session_id.to_owned(),
        next_before,
        events,
        has_older,
        plan_marks,
    })
}

/// Where a session's transcript is (validated on every use: a moved file is looked
/// up again). Finding it means walking every project folder (Claude) or the whole
/// rollout tree (Codex), which is too slow to repeat on every poll.
type PathKey = (String, String, Vec<PathBuf>);
fn path_cache() -> &'static Mutex<HashMap<PathKey, PathBuf>> {
    static PATHS: OnceLock<Mutex<HashMap<PathKey, PathBuf>>> = OnceLock::new();
    PATHS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_session_path(roots: &Roots, provider: &str, session_id: &str) -> Option<PathBuf> {
    if !is_safe_id(session_id) {
        return None;
    }
    let paths = path_cache();
    let dirs: Vec<PathBuf> = match provider {
        "claude" => roots
            .claude_dirs()
            .into_iter()
            .map(Path::to_path_buf)
            .collect(),
        "codex" => roots
            .codex_dirs()
            .into_iter()
            .map(Path::to_path_buf)
            .collect(),
        antigravity::PROVIDER => roots.antigravity.clone(),
        _ => return None,
    };
    let allowed = |p: &Path| {
        p.canonicalize().ok().is_some_and(|p| {
            dirs.iter()
                .any(|root| root.canonicalize().ok().is_some_and(|r| p.starts_with(r)))
        })
    };
    let key = (provider.to_owned(), session_id.to_owned(), dirs.clone());
    let cached = if provider == "codex" {
        let board = BOARD_CODEX_PATHS.lock().ok()?;
        (board.dirs == dirs)
            .then(|| board.selected.get(session_id).cloned())
            .flatten()
    } else {
        paths.lock().ok().and_then(|m| m.get(&key).cloned())
    };
    if let Some(p) = cached
        && p.is_file()
        && allowed(&p)
        && (provider != "codex" || codex_file_id(&p) == session_id)
    {
        return Some(p);
    }
    let path = if provider == antigravity::PROVIDER {
        antigravity::transcript_of(roots, session_id)?
    } else {
        session_file(roots, provider, session_id)?.1
    };
    if !allowed(&path) {
        return None;
    }
    if provider != "codex"
        && let Ok(mut m) = paths.lock()
    {
        if m.len() >= 512 && !m.contains_key(&key) {
            m.extract_if(|_, _| true).next();
        }
        m.insert(key, path.clone());
    }
    Some(path)
}

/// A main session's transcript file (`claude` / `codex` / `antigravity`).
pub fn transcript_path(provider: &str, session_id: &str) -> Option<PathBuf> {
    let settings = crate::settings::current();
    cached_session_path(&Roots::from_settings(&settings), provider, session_id)
}

/// Whether a session without a readable transcript certainly has none any more, rather
/// than one that cannot be reached now: every session folder could be read to the end and
/// holds no file of it, and neither does Codex's own archive.
pub fn session_gone(provider: &str, session_id: &str) -> bool {
    if !is_safe_id(session_id) {
        return true;
    }
    let roots = Roots::from_settings(&crate::settings::current());
    let home = dirs::home_dir();
    // Folders that need not exist: a profile's is made by its first session, and the
    // usual one may never have been used when an environment variable names another.
    let (dirs, depth, usual, main, mut unused) = match provider {
        "claude" => {
            let Ok(homes) = crate::profiles::known_homes() else {
                return false;
            };
            let unused: Vec<_> = homes.iter().map(|h| h.join("projects")).collect();
            let main = roots.claude_projects.as_deref();
            (roots.claude_dirs(), 2, ".claude/projects", main, unused)
        }
        "codex" => {
            let main = roots.codex_sessions.as_deref();
            (roots.codex_dirs(), 5, ".codex/sessions", main, Vec::new())
        }
        // What is read of an Antigravity conversation is only an export of it.
        antigravity::PROVIDER => return false,
        _ => return true,
    };
    let profiles = unused.len();
    unused.extend(home.map(|h| h.join(usual)));
    let absent = |dir: &Path| {
        std::fs::symlink_metadata(dir).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    };
    let readable = |dir: Option<&Path>| dir.is_some_and(|d| std::fs::read_dir(d).is_ok());
    let without = |dir: &Path| {
        if let Some(at) = unused.iter().position(|d| d == dir)
            && main != Some(dir)
            && absent(dir)
        {
            let parent = dir.parent();
            return readable(parent)
                || at >= profiles
                    && parent.is_some_and(absent)
                    && readable(parent.and_then(Path::parent));
        }
        // An empty folder may be where a drive is mounted.
        let empty = std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none());
        if empty && !unused[..profiles].iter().any(|d| d == dir) {
            return false;
        }
        if !holds_no_file_of(dir, depth, session_id, false) {
            return false;
        }
        let archive = dir.with_file_name("archived_sessions");
        provider != "codex" || absent(&archive) || holds_no_file_of(&archive, 5, session_id, true)
    };
    !dirs.is_empty() && dirs.into_iter().all(without)
}

/// Whether all of `dir` could be read, as deep as sessions are looked for, and no file
/// there is one of the session. `inside`: also by the id a Codex log gives itself.
fn holds_no_file_of(dir: &Path, depth: usize, session_id: &str, inside: bool) -> bool {
    if depth == 0 {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.into_iter().all(|entry| {
        let Ok((path, kind)) = entry.and_then(|e| Ok((e.path(), e.file_type()?))) else {
            return false;
        };
        if kind.is_dir() {
            return holds_no_file_of(&path, depth - 1, session_id, inside);
        }
        // Links to folders are not followed, so what is in them is not known.
        if kind.is_symlink() && !path.is_file() {
            return false;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let log = path.extension().is_some_and(|e| e == "jsonl");
        !name.contains(session_id) && !(inside && log && codex_file_id(&path) == session_id)
    })
}

type EventPageKey = (
    String,
    String,
    PathBuf,
    Option<(u64, u64)>,
    Option<u64>,
    usize,
    bool,
);
type EventPage = (u64, Option<SystemTime>, String, std::sync::Arc<Vec<u8>>);

fn event_pages() -> &'static Mutex<HashMap<EventPageKey, EventPage>> {
    static PAGES: OnceLock<Mutex<HashMap<EventPageKey, EventPage>>> = OnceLock::new();
    PAGES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A page of events as JSON, and its ETag. Cached on the transcript's size and
/// modification time: an unchanged file is answered without reading it again.
pub fn session_events_json(
    provider: &str,
    session_id: &str,
    before: Option<u64>,
    limit: usize,
    verify: bool,
) -> Option<(String, std::sync::Arc<Vec<u8>>)> {
    let pages = event_pages();
    let settings = crate::settings::current();
    let roots = Roots::from_settings(&settings);
    let path = cached_session_path(&roots, provider, session_id)?;
    let meta = std::fs::metadata(&path).ok()?;
    let (len, modified) = (meta.len(), meta.modified().ok());
    // The body is redacted text: a page built with redaction off must never be
    // served (or confirmed by a 304) once it is on, even if the log is unchanged.
    let redacted = redact::is_enabled();
    let key = (
        provider.to_owned(),
        session_id.to_owned(),
        path.clone(),
        tokens::file_identity(&meta),
        before,
        limit,
        redacted,
    );
    if !verify
        && let Some((l, m, etag, body)) = pages.lock().ok().and_then(|p| p.get(&key).cloned())
        && l == len
        && m == modified
    {
        return Some((etag, body));
    }
    let provider = match provider {
        "codex" => "codex",
        "claude" => "claude",
        antigravity::PROVIDER => antigravity::PROVIDER,
        _ => return None,
    };
    let page = events_at(provider, session_id, &path, before, limit)?;
    let body = std::sync::Arc::new(serde_json::to_vec(&page).ok()?);
    use sha2::{Digest, Sha256};
    let etag = format!(
        "\"{:x}-{}\"",
        Sha256::digest(body.as_slice()),
        if redacted { "r" } else { "p" }
    );
    if let Ok(mut p) = pages.lock() {
        if p.len() >= 64 && !p.contains_key(&key) {
            p.extract_if(|_, _| true).next();
        }
        p.insert(key, (len, modified, etag.clone(), body.clone()));
    }
    Some((etag, body))
}

/// `GET /api/sessions/{provider}/{id}/events`
pub fn session_events(
    provider: &str,
    session_id: &str,
    before: Option<u64>,
    limit: usize,
) -> Option<SessionEvents> {
    let settings = crate::settings::current();
    session_events_from(
        &Roots::from_settings(&settings),
        provider,
        session_id,
        before,
        limit,
    )
}

/// Redacted events of one subagent, from explicit roots.
pub fn subagent_events_from(
    roots: &Roots,
    provider: &str,
    session_id: &str,
    agent_id: &str,
    now: SystemTime,
    snapshot: &ProcessSnapshot,
) -> Option<SubagentDetail> {
    // Ids become path components: allow nothing that could leave the session folder.
    if !is_safe_id(session_id) || !is_safe_id(agent_id) {
        return None;
    }
    match provider {
        "claude" => {
            let filename = format!("agent-{agent_id}.jsonl");
            let transcript = if let Some((_, parent)) = session_file(roots, "claude", session_id) {
                let path = subagents::subagents_dir(&parent).join(&filename);
                path.is_file().then_some(path)
            } else {
                // The parent transcript can already be gone while its children remain.
                roots.claude_dirs().into_iter().find_map(|root| {
                    let mut projects: Vec<_> = std::fs::read_dir(root).ok()?.flatten().collect();
                    projects.sort_by_key(|entry| entry.file_name());
                    projects.into_iter().find_map(|project| {
                        let path = project
                            .path()
                            .join(session_id)
                            .join("subagents")
                            .join(&filename);
                        path.is_file().then_some(path)
                    })
                })
            }?;
            let probe = [SessionProbe {
                kind: LogKind::Claude,
                session_id,
                cwd: "",
            }];
            let writer = attribute_writers(&probe, snapshot)[0];
            let (events, has_older) = read_last_events(&transcript, true, EVENT_LIMIT).ok()?;
            Some(SubagentDetail {
                provider: "claude",
                session_id: session_id.to_owned(),
                agent_id: agent_id.to_owned(),
                summary: subagents::summarize_claude_subagent(
                    &transcript,
                    now,
                    subagents::ParentCtx {
                        writer,
                        reported: snapshot
                            .claude_sessions
                            .get(session_id)
                            .filter(|entry| entry.alive)
                            .and_then(|entry| entry.status.as_deref())
                            .map(Reported::parse),
                        stale_seconds: roots.thresholds.stale_seconds,
                    },
                )
                .map(|(s, _)| s),
                events,
                has_older,
            })
        }
        "codex" => {
            let (_, path) = session_file(roots, "codex", agent_id)?;
            let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
            let parsed = parse_session(LogKind::Codex, &path)?;
            if !parsed.codex_subagent {
                return None;
            }
            let mut parent = parsed.codex_parent.clone();
            let mut depth = 1u32;
            let mut seen = HashSet::from([agent_id.to_owned()]);
            while !parent.is_empty() && parent != session_id && seen.insert(parent.clone()) {
                let (_, p) = session_file(roots, "codex", &parent)?;
                let meta = parse_session(LogKind::Codex, &p)?;
                parent = meta.codex_parent.clone();
                depth = depth.saturating_add(1);
            }
            if parent != session_id && !parsed.codex_parent.is_empty() {
                return None;
            }
            let (events, has_older) = read_last_events(&path, true, EVENT_LIMIT).ok()?;
            let mut candidates = discover(roots, now);
            let index = candidates
                .iter()
                .position(|c| c.kind == LogKind::Codex && c.path == path)
                .unwrap_or_else(|| {
                    candidates.push(Candidate {
                        kind: LogKind::Codex,
                        children: Vec::new(),
                        activity: modified,
                        path,
                        parsed,
                    });
                    candidates.len() - 1
                });
            let candidate = &candidates[index];
            let probe = Probe {
                stale_seconds: roots.thresholds.stale_seconds,
                ..Probe::new(
                    seconds_between(now, candidate.activity),
                    candidate_writers(&candidates, snapshot)[index],
                    &candidate.parsed.tail,
                )
            };
            let mut summary = codex_subagent_summary(candidate, &probe, now);
            summary.depth = depth;
            if depth > 1 {
                summary.parent_agent_id = Some(candidate.parsed.codex_parent.clone());
            }
            Some(SubagentDetail {
                provider: "codex",
                session_id: session_id.to_owned(),
                agent_id: agent_id.to_owned(),
                summary: Some(summary),
                events,
                has_older,
            })
        }
        antigravity::PROVIDER => antigravity::subagent_detail(roots, session_id, agent_id, now),
        _ => None,
    }
}

/// `GET /api/sessions/{provider}/{id}/subagents/{agent_id}`
pub fn subagent_events(provider: &str, session_id: &str, agent_id: &str) -> Option<SubagentDetail> {
    let settings = crate::settings::current();
    let mut roots = Roots::from_settings(&settings);
    if provider == "codex" {
        retain_owned_asks(&mut roots, &pending_owned_asks());
    }
    subagent_events_from(
        &roots,
        provider,
        session_id,
        agent_id,
        SystemTime::now(),
        &live_snapshot(&settings),
    )
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_prompt_too_long_for_the_tag_regex_does_not_panic() {
        // An unclosed tag followed by a very long body makes the backtracking engine give
        // up; the board must keep building (it used to panic in `replace_all`).
        let text = format!("<a>{}</b>{}", "x <a> ".repeat(200_000), "tail");
        let _ = plain_request(&text);
        let _ = request_lines(&text);
        assert_eq!(strip_tag_blocks("keep <t>gone</t> this"), "keep  this");
    }
    use super::transcript::tests::{claude_rows, codex_rows};
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn write(path: &Path, rows: &[Value], age_seconds: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let data: String = rows.iter().map(|r| format!("{r}\n")).collect();
        std::fs::write(path, data).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(age_seconds))
            .unwrap();
    }

    fn temp_roots(tag: &str) -> (PathBuf, Roots) {
        let base =
            std::env::temp_dir().join(format!("seeagents-board-{tag}-{}", uuid::Uuid::new_v4()));
        let roots = Roots {
            claude_projects: Some(base.join("claude")),
            codex_sessions: Some(base.join("codex")),
            desktop_titles: false,
            ..Roots::default()
        };
        (base, roots)
    }

    fn all(board: &BoardSnapshot) -> Vec<&BoardSession> {
        let g = &board.groups;
        g.running
            .iter()
            .chain(&g.needs)
            .chain(&g.failed)
            .chain(&g.unknown)
            .chain(&g.stopped)
            .chain(&g.done)
            .collect()
    }

    #[test]
    fn a_session_says_when_its_newest_turn_started() {
        let (base, roots) = temp_roots("turn");
        let at = |second: u32| format!("2026-12-01T10:00:{second:02}.250Z");
        let user = |second, content: Value| {
            json!({"type":"user","sessionId":"c","cwd":"/w","timestamp":at(second),
                "message":{"role":"user","content":content}})
        };
        let claude = [
            user(1, json!("first")),
            json!({"type":"assistant","timestamp":at(2),"message":{"content":[
                {"type":"tool_use","id":"t","name":"Bash","input":{"command":"ls"}}]}}),
            user(
                3,
                json!([{"type":"tool_result","tool_use_id":"t","content":"ok"}]),
            ),
            json!({"type":"assistant","timestamp":at(4),"message":{"stop_reason":"end_turn",
                "content":[{"type":"text","text":"done"}]}}),
            // A local command starts no turn.
            user(5, json!("<command-name>/model</command-name>")),
        ];
        // Just sent: the turn is not over, whatever the process says about itself.
        let mut sent = claude.to_vec();
        sent.push(user(9, json!("next")));
        write(&base.join("claude/-w/sent.jsonl"), &sent, 600);
        write(&base.join("claude/-w/c.jsonl"), &claude, 600);
        let event = |second, payload: Value| json!({"type":"event_msg","timestamp":at(second),"payload":payload});
        let codex = [
            json!({"type":"session_meta","payload":{"id":"x","cwd":"/w"}}),
            event(1, json!({"type":"task_started","turn_id":"1"})),
            event(2, json!({"type":"task_complete","turn_id":"1"})),
            event(6, json!({"type":"task_started","turn_id":"2"})),
            event(7, json!({"type":"user_message","message":"again"})),
            event(8, json!({"type":"task_complete","turn_id":"2"})),
        ];
        write(&base.join("codex/2026/12/01/rollout-x.jsonl"), &codex, 600);
        let board = build_board_from(
            &roots,
            SystemTime::now(),
            &ProcessSnapshot::unreliable(),
            false,
        );
        let body = serde_json::to_vec(&board).unwrap();
        let brief = crate::desktop::brief_from_board_json(&body).unwrap();
        assert!(brief.generated_at.is_some());
        let sent = brief.sessions.iter().find(|s| s.id == "sent").unwrap();
        assert_eq!(sent.turn_at, None);
        for (id, second) in [("c", 1), ("x", 7)] {
            let session = brief.sessions.iter().find(|s| s.id == id).unwrap();
            assert_eq!(session.state, crate::desktop::SessionState::Done);
            assert_eq!(session.turn_at, at(second).parse().ok(), "{id}");
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn scan_releases_missing_and_expired_cache_entries_but_keeps_pins() {
        if crate::keep_awake::run_isolated() {
            return;
        }
        let (base, mut roots) = temp_roots("cache-prune");
        let dir = roots.codex_sessions.clone().unwrap();
        let file = |id: &str| dir.join(format!("{id}.jsonl"));
        for id in ["gone", "expired", "pinned"] {
            write(&file(id), &codex_rows(id), 1);
        }
        let now = SystemTime::now();
        // Start at capacity. Uncached files must still appear without displacing a hit.
        let pinned = file("pinned");
        parse_session(LogKind::Codex, &pinned).unwrap();
        parse_cache().lock().unwrap().extend(
            (1..MAX_CACHED_FILES)
                .map(|i| (base.join(i.to_string()), ((0, None, None, true), None))),
        );
        for id in ["gone", "expired"] {
            parse_session(LogKind::Codex, &file(id)).unwrap();
        }
        assert_eq!(parse_cache().lock().unwrap().len(), MAX_CACHED_FILES);
        assert!(parse_cache().lock().unwrap().contains_key(&pinned));
        assert_eq!(discover(&roots, now).len(), 3);
        assert_eq!(parse_cache().lock().unwrap().len(), 1);
        assert_eq!(discover(&roots, now).len(), 3);
        assert_eq!(parse_cache().lock().unwrap().len(), 3);
        std::fs::remove_file(file("gone")).unwrap();
        roots.keep.insert("codex:pinned".into());
        let later = now + Duration::from_secs_f64(roots.thresholds.expire_seconds + 10.);
        assert_eq!(discover(&roots, later).len(), 1);
        assert_eq!(parse_cache().lock().unwrap().len(), 1);
        assert!(parse_cache().lock().unwrap().contains_key(&pinned));
        // The id of a file is kept past its age, but not past the file.
        let ids = || CODEX_IDS.lock().unwrap().contains_key(&file("gone"));
        CODEX_IDS
            .lock()
            .unwrap()
            .insert(file("gone"), (0, None, None, "gone".into()));
        assert!(ids());
        discover(&roots, now);
        assert!(!ids());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_changed_redaction_setting_shows_at_once_in_a_cached_title() {
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        let (base, roots) = temp_roots("title-redaction");
        let path = roots.claude_projects.clone().unwrap().join("-w/s.jsonl");
        write(
            &path,
            &[
                json!({"type":"user","cwd":"/w","message":{"content":"[TASK] use password=hunter2 now"}}),
            ],
            0,
        );
        let title = || {
            let quiet = ProcessSnapshot::unreliable();
            all(&build_board_from(&roots, SystemTime::now(), &quiet, false))[0]
                .title
                .clone()
        };
        for _ in 0..2 {
            // No `clear_caches`: a build that was running while it was called.
            redact::set_enabled(true);
            assert_eq!(title(), "use password=[REDACTED] now");
            redact::set_enabled(false);
            assert_eq!(title(), "use password=hunter2 now");
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    /// Finding a title reads the whole file, so a board scan, which skips files
    /// past its age window, must not throw their titles away.
    #[cfg(unix)]
    #[test]
    fn a_board_scan_keeps_the_titles_of_old_files_until_they_are_gone() {
        if crate::keep_awake::run_isolated() {
            return;
        }
        let (base, roots) = temp_roots("old-titles");
        let old = roots
            .claude_projects
            .clone()
            .unwrap()
            .join("-w/old-title.jsonl");
        write(
            &old,
            &[
                json!({"type":"user","cwd":"/w","message":{"content":"hello"}}),
                json!({"type":"ai-title","aiTitle":"Old work"}),
            ],
            90 * 86400,
        );
        let cached = || titles::cache().lock().unwrap().contains_key(&old);
        let listed = || history::history_from(&roots, "", None, 10).total;
        assert_eq!(listed(), 1);
        assert!(cached());
        assert!(discover(&roots, SystemTime::now()).is_empty());
        assert!(cached(), "the next search reads the file from its start");
        std::fs::remove_file(&old).unwrap();
        assert_eq!(listed(), 0);
        assert!(!cached(), "a file that is gone leaves nothing behind");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn managed_sessions_show_before_the_first_record_and_merge_by_provider_and_id() {
        use crate::models::ProviderKind::{Antigravity, Claude, Codex};
        use crate::sessions::owned::registry::{Record, Role, State};
        let (base, mut roots) = temp_roots("early-owned");
        roots.antigravity.push(base.join("agy"));
        let id = uuid::Uuid::new_v4().to_string();
        let mut records: Vec<_> = [Claude, Codex, Antigravity]
            .into_iter()
            .map(|provider| {
                let role = if provider == Codex {
                    Role::Thread
                } else {
                    Role::Session
                };
                let mut record = Record::new(provider, &id, role);
                record.state = State::Running;
                record
            })
            .collect();
        let mut pending = Record::new(Antigravity, "pending", Role::Session);
        pending.key = "antigravity:pending-temporary".into();
        records.push(pending);
        records.push(Record::new(Codex, "app-server", Role::Server));
        let quiet = ProcessSnapshot::reliable_empty();
        let board = |roots: &Roots| {
            build_board_recording(roots, SystemTime::now(), &quiet, false, &records, |_, _| {})
        };
        let initial = board(&roots);
        assert_eq!(initial.counts.running, 3);
        assert!(all(&initial).iter().all(|s| s.id == id && s.managed));
        let path = roots
            .codex_sessions
            .as_ref()
            .unwrap()
            .join(format!("rollout-2026-12-07T13-00-00-{id}.jsonl"));
        write(
            &path,
            &[json!({"type":"event_msg","payload":{"type":"task_started","id":"event-id"}})],
            0,
        );
        assert_eq!(codex_file_id(&path), id);
        let partial = board(&roots);
        assert_eq!(partial.total_sessions, 3);
        write(&path, &codex_rows(&id), 0);
        let full = board(&roots);
        assert_eq!(full.total_sessions, 3);
        assert!(all(&full).iter().all(|s| s.id == id && s.managed));
        roots.codex_sessions = None;
        assert_eq!(board(&roots).total_sessions, 2);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn managed_writer_app_requires_a_foreign_process_with_the_same_id() {
        use crate::models::ProviderKind::{Claude, Codex};
        use crate::sessions::owned::registry::{Record, Role};
        let (base, roots) = temp_roots("other-writer");
        let id = "019fcc07-ad86-7b30-bed8-2012d9471d60";
        let mut claude = Record::new(Claude, id, Role::Session);
        claude.pid = Some(10);
        let records = [claude, Record::new(Codex, id, Role::Thread)];
        let now = SystemTime::now();
        let apps = |snapshot: &ProcessSnapshot, owned: &[Record]| {
            let board = build_board_recording(&roots, now, snapshot, false, owned, |_, _| {});
            let sessions = all(&board);
            ["claude", "codex"].map(|provider| {
                sessions
                    .iter()
                    .find(|s| s.provider == provider)
                    .unwrap()
                    .writer_app
            })
        };
        assert_eq!(apps(&ProcessSnapshot::unreliable(), &records), [None, None]);
        let mut snapshot = ProcessSnapshot::reliable_empty();
        for (pid, alive, entrypoint, expected) in [
            (10, true, "cli", None),
            (11, false, "cli", None),
            (11, true, "cli", Some("terminal")),
            (12, true, "claude-desktop", Some("desktop")),
        ] {
            let entry = process::ClaudeSessionPid {
                pid,
                session_id: id.into(),
                status: None,
                alive,
                entrypoint: Some(entrypoint.into()),
            };
            snapshot.claude_sessions.insert(id.into(), entry);
            assert_eq!(apps(&snapshot, &records), [expected, None]);
        }
        let claude = roots.claude_projects.as_ref().unwrap();
        let codex = roots.codex_sessions.as_ref().unwrap();
        write(
            &claude.join(format!("p/{id}.jsonl")),
            &claude_rows(id, ""),
            1,
        );
        write(&codex.join("rollout.jsonl"), &codex_rows(id), 1);
        snapshot.processes.push(process::AgentProcess {
            pid: 22,
            kind: LogKind::Codex,
            cwd: Some("/synthetic/project".into()),
            start_time: 100,
            multi_session_host: false,
        });
        // A unique cwd suffices for the ordinary external route, never for a second writer.
        let both = [Some("desktop"), Some("terminal")];
        assert_eq!(apps(&snapshot, &[]), both);
        assert_eq!(apps(&snapshot, &records), [Some("desktop"), None]);
        snapshot.codex_resumes.insert(id.into(), vec![22]);
        assert_eq!(apps(&snapshot, &records), both);
        snapshot.codex_resumes.clear();
        snapshot.interactive_resumes.insert(id.into(), 22);
        write(&codex.join("rollout-other.jsonl"), &codex_rows("other"), 1);
        for owned in [&records[..], &[]] {
            let board = build_board_recording(&roots, now, &snapshot, false, owned, |_, _| {});
            let session = all(&board)
                .into_iter()
                .find(|s| s.provider == "codex" && s.id == id)
                .unwrap();
            assert_eq!(session.writer, Writer::Unknown);
            assert_eq!(
                session.writer_app,
                (!owned.is_empty()).then_some("terminal")
            );
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn owned_asks_make_their_session_need_the_user() {
        let (base, mut roots) = temp_roots("owned-ask");
        let codex = roots.codex_sessions.clone().unwrap();
        for id in ["t-own", "t-other"] {
            write(
                &codex.join(format!("2026/12/01/rollout-{id}.jsonl")),
                &[
                    json!({"type": "session_meta", "payload": {"id": id, "cwd": "/work/app", "timestamp": "2026-12-01T01:00:00Z"}}),
                ],
                if id == "t-own" { 100_000 } else { 0 },
            );
        }
        let ask = crate::approvals::Approval {
            id: "a1".into(),
            source: crate::approvals::OWNED,
            provider: "codex".into(),
            session_id: "t-own".into(),
            tool: "shell".into(),
            detail: "rm -rf build".into(),
            project: None,
            created_at: chrono::Utc::now(),
            questions: None,
            allow_always: false,
            truncated: false,
        };
        retain_owned_asks(&mut roots, std::slice::from_ref(&ask));
        let mut board = build_board_from(
            &roots,
            SystemTime::now(),
            &ProcessSnapshot::reliable_empty(),
            false,
        );
        let total = board.total_sessions;
        apply_owned_asks(&mut board, &[ask]);
        let own = board.groups.needs.iter().find(|s| s.id == "t-own").unwrap();
        assert_eq!(own.status, Status::Needs);
        assert!(!own.actively_running);
        let needs = own.needs.as_ref().unwrap();
        assert_eq!(needs.source, NeedsSource::Owned);
        assert_eq!(needs.kind, "permission");
        assert_eq!(needs.command.as_deref(), Some("rm -rf build"));
        assert!(all(&board).iter().filter(|s| s.id == "t-own").count() == 1);
        assert!(board.groups.needs.iter().all(|s| s.id != "t-other"));
        let c = board.counts;
        assert_eq!(
            c.running + c.needs + c.failed + c.stopped + c.unknown + c.done,
            total
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn plain_request_skips_injected_wrappers() {
        assert_eq!(
            plain_request("# AGENTS.md instructions for /x\n<INSTRUCTIONS>...</INSTRUCTIONS>"),
            ""
        );
        assert_eq!(
            plain_request(
                "<system-reminder>\nhidden\n</system-reminder>\n\nAGENTS.md 를 고쳐 주세요. 그리고 테스트도."
            ),
            "AGENTS.md 를 고쳐 주세요."
        );
        assert_eq!(plain_request("<local-command-stdout>x"), "");
        assert_eq!(first_sentence("버전 1.2 확인"), "버전 1.2 확인");
        assert_eq!(first_sentence("Done! Next"), "Done!");
    }

    #[test]
    fn title_precedence_and_cached_claude_metadata_match_board_and_history() {
        use std::io::Write;
        let (base, mut roots) = temp_roots("native-titles");
        let path = roots
            .claude_projects
            .as_ref()
            .unwrap()
            .join("project/session.jsonl");
        write(
            &path,
            &[
                json!({"type":"user","cwd":"/work/project","message":{"role":"user","content":"[TASK] <system-reminder>hidden</system-reminder> First real request"}}),
                json!({"type":"summary","summary":"Provider summary","leafUuid":"leaf"}),
                json!({"type":"ai-title","aiTitle":"Generated title","sessionId":"session"}),
                // The title must survive after its record moves out of both windows.
                json!({"type":"ignored","body":"a".repeat(512 * 1024)}),
            ],
            0,
        );
        let title = |roots: &Roots| {
            let board = build_board_from(
                roots,
                SystemTime::now(),
                &ProcessSnapshot::reliable_empty(),
                true,
            );
            let board_title = all(&board)
                .into_iter()
                .find(|s| s.id == "session")
                .unwrap()
                .title
                .clone();
            let past = history::history_from(roots, "", Some("claude"), 20);
            assert_eq!(past.items[0].title, board_title);
            board_title
        };
        assert_eq!(title(&roots), "Generated title");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(
            file,
            "{}",
            json!({"type":"custom-title","customTitle":"CLI rename","sessionId":"session"})
        )
        .unwrap();
        writeln!(
            file,
            "{}",
            json!({"type":"ignored","body":"b".repeat(512 * 1024)})
        )
        .unwrap();
        writeln!(
            file,
            "{}",
            json!({"type":"ai-title","aiTitle":"New generated title"})
        )
        .unwrap();
        assert_eq!(title(&roots), "CLI rename");
        writeln!(file, "{}", json!({"type":"custom-title","customTitle":"Inherited name","sessionId":"parent-session"})).unwrap();
        assert_eq!(
            title(&roots),
            "CLI rename",
            "a fork must not inherit a foreign rename"
        );
        roots
            .renamed_titles
            .insert("claude:session".into(), "My SeeAgents name".into());
        assert_eq!(title(&roots), "My SeeAgents name");
        let hit = history::history_from(&roots, "My SeeAgents name", None, 20);
        assert_eq!(hit.total, 1);
        roots.renamed_titles.clear();
        drop(file);
        write(
            &path,
            &[
                json!({"type":"user","cwd":"/work/project","message":{"role":"user","content":"[TASK] <system-reminder>hidden</system-reminder> First real request"}}),
                json!({"type":"summary","summary":"Provider summary"}),
            ],
            0,
        );
        assert_eq!(title(&roots), "Provider summary");
        write(
            &path,
            &[
                json!({"type":"user","cwd":"/work/project","message":{"role":"user","content":"[TASK] <system-reminder>hidden</system-reminder> First real request"}}),
            ],
            0,
        );
        assert_eq!(title(&roots), "First real request");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn title_fallback_removes_wrappers_and_bounds_unicode() {
        let prompt = format!(
            "# AGENTS.md instructions for /fixture\n<INSTRUCTIONS>injected</INSTRUCTIONS>\n<environment_context>hidden</environment_context>\n<USER_REQUEST>[TASK] {}\nsecond line</USER_REQUEST>",
            "작".repeat(90)
        );
        let name = prompt_title(&plain_request(&prompt));
        assert_eq!(name, format!("{}…", "작".repeat(59)));
        assert_eq!(name.chars().count(), 60);
        assert_eq!(plain_request("<system-reminder>\nnever a title"), "");
        assert_eq!(
            plain_request("Fix AGENTS.md. Next sentence"),
            "Fix AGENTS.md."
        );
        assert_eq!(format_title("  Provider\n name  "), "Provider name");
    }

    #[test]
    fn same_prompt_header_sessions_get_their_own_line_in_the_title() {
        let (base, roots) = temp_roots("same-title");
        let codex = roots.codex_sessions.clone().unwrap();
        let rollout = |id: &str, group: &str| {
            vec![
                json!({"type": "session_meta", "payload": {"id": id, "cwd": "/work/.fixes", "timestamp": "2026-12-01T01:00:00Z"}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": format!("# Round 2: fix the failed items\n## Where\n- folder /work/.fixes\n## Your group\n- {group}\n")}]}}),
            ]
        };
        for (id, group) in [
            ("t-a", "W1 payroll export"),
            ("t-b", "W2 login lockout"),
            ("t-c", "W3 photo storage"),
        ] {
            write(
                &codex.join(format!("2026/12/01/rollout-{id}.jsonl")),
                &rollout(id, group),
                0,
            );
        }
        // Same header in another folder: left alone.
        let mut other = rollout("t-d", "W9 elsewhere");
        other[0]["payload"]["cwd"] = json!("/work/other");
        write(&codex.join("2026/12/01/rollout-t-d.jsonl"), &other, 0);

        let board = build_board_from(
            &roots,
            SystemTime::now(),
            &ProcessSnapshot::reliable_empty(),
            false,
        );
        let title = |id: &str| {
            all(&board)
                .iter()
                .find(|s| s.id == id)
                .unwrap()
                .title
                .clone()
        };
        assert_eq!(
            title("t-a"),
            "Round 2: fix the failed items · W1 payroll export"
        );
        assert_eq!(
            title("t-b"),
            "Round 2: fix the failed items · W2 login lockout"
        );
        assert_eq!(
            title("t-c"),
            "Round 2: fix the failed items · W3 photo storage"
        );
        assert_eq!(
            title("t-d"),
            "Round 2: fix the failed items",
            "no twin in its folder, no heading marker"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    // Ported from test_sessions.py::test_sessions_models_names_feeds_children_and_expiry
    #[test]
    fn board_groups_sessions_with_children_and_expiry() {
        let (base, roots) = temp_roots("main");
        let claude = roots.claude_projects.clone().unwrap();
        let codex = roots.codex_sessions.clone().unwrap();
        write(
            &codex.join("2026/11/12/rollout-one.jsonl"),
            &codex_rows("codex-one"),
            0,
        );
        write(
            &claude.join("project/session.jsonl"),
            &claude_rows("claude-one", ""),
            200,
        );
        write(
            &claude.join("project/session/subagents/agent-child.jsonl"),
            &claude_rows("claude-one", "child"),
            201,
        );
        write(
            &codex.join("2026/11/12/rollout-old.jsonl"),
            &codex_rows("old"),
            EXPIRE_SECONDS as u64 + 60,
        );

        let now = SystemTime::now();
        let board = build_board_from(&roots, now, &ProcessSnapshot::reliable_empty(), false);
        assert_eq!(
            board.total_sessions, 2,
            "expired rollout must not be discovered"
        );
        assert!(all(&board).iter().all(|s| s.id != "old"));

        let codex_session = board
            .groups
            .done
            .iter()
            .find(|s| s.provider == "codex")
            .unwrap();
        assert_eq!(codex_session.id, "codex-one");
        assert!(!codex_session.actively_running);
        assert_eq!(codex_session.model.as_deref(), Some("gpt-6-astra"));
        assert_eq!(codex_session.effort.as_deref(), Some("high"));
        assert_eq!(codex_session.project.as_deref(), Some("project"));
        assert!(codex_session.title.starts_with("기능을 수정해 주세요"));
        assert!(!codex_session.title.contains("synthetic@example.com"));
        assert!(
            codex_session
                .events
                .iter()
                .any(|e| e.kind == "add" && e.text.contains("+new"))
        );
        assert!(codex_session.events.iter().any(|e| e.kind == "remove"));
        assert_eq!(codex_session.doing, "수정했습니다");
        assert_eq!(codex_session.tool_calls, 2);
        assert_eq!(
            codex_session.started_at.as_deref(),
            Some("2033-05-18T03:30:00Z")
        );

        // 200s old with a final text answer: done, and so is its child.
        let parent = board
            .groups
            .done
            .iter()
            .find(|s| s.provider == "claude")
            .unwrap();
        assert_eq!(parent.id, "session");
        assert_eq!(parent.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(parent.title, format!("첫 요청 {}…", "길".repeat(54)));
        assert_eq!(parent.project.as_deref(), Some("claude-project"));
        assert_eq!(parent.subagents.len(), 1);
        assert_eq!(parent.subagents[0].agent_id, "child");
        assert_eq!(parent.subagents[0].status, Status::Done);
        assert_eq!(parent.subagent_counts.done, 1);
        assert_eq!(board.total_subagents, 1);
        assert_eq!(
            board.counts,
            StatusCounts {
                done: 2,
                ..Default::default()
            }
        );

        // Completed cards stay in the recent list.
        let later = now + Duration::from_secs(181);
        let board = build_board_from(&roots, later, &ProcessSnapshot::reliable_empty(), false);
        assert_eq!(
            board.counts,
            StatusCounts {
                done: 2,
                ..Default::default()
            }
        );
        let much_later = now + Duration::from_secs(1801);
        let board = build_board_from(
            &roots,
            much_later,
            &ProcessSnapshot::reliable_empty(),
            false,
        );
        assert_eq!((board.total_sessions, board.hidden_done), (2, 0));
        let board = build_board_from(&roots, much_later, &ProcessSnapshot::reliable_empty(), true);
        assert_eq!(board.counts.done, 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn inherited_parent_headers_do_not_replace_the_active_codex_transcript() {
        let (base, roots) = temp_roots("inherited-meta");
        let root = roots.codex_sessions.as_ref().unwrap();
        let parent = root.join("parent.jsonl");
        let child = root.join("child.jsonl");
        let records = codex_rows("parent");
        write(&parent, &records, 2);
        let header = json!({"type":"session_meta","payload":{"id":"child","parent_thread_id":"parent","thread_source":"subagent","cwd":"/child"}});
        let mut inherited = vec![header];
        inherited.extend(records);
        write(&child, &inherited, 0);
        let meta = parse_session(LogKind::Codex, &child).unwrap();
        assert_eq!(
            (&*meta.id, &*meta.cwd, &*meta.codex_parent),
            ("child", "/child", "parent")
        );
        let mut selected = Vec::new();
        let board = build_board_recording(
            &roots,
            SystemTime::now(),
            &ProcessSnapshot::reliable_empty(),
            true,
            &[],
            |id, path| selected.push((id.to_owned(), path.to_owned())),
        );
        assert_eq!(selected, vec![("parent".to_string(), parent)]);
        assert_eq!(board.total_subagents, 1);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn duplicates_and_renamed_panes_use_the_displayed_transcript() {
        let (base, mut roots) = temp_roots("duplicates");
        let old = roots
            .codex_sessions
            .as_ref()
            .unwrap()
            .join("rollout-copy.jsonl");
        let extra = base.join("extra");
        let selected = extra.join("renamed.jsonl");
        roots.extra_codex_sessions.push(extra);
        let now = SystemTime::now();
        let snapshot = ProcessSnapshot::reliable_empty();
        write(&old, &codex_rows("copy"), 200_000);
        assert_eq!(
            cached_session_path(&roots, "codex", "copy"),
            Some(old.clone())
        );
        write(&selected, &codex_rows("copy"), 100_000);
        roots.keep.insert("codex:copy".into());
        let mut displayed = None;
        let board = build_board_recording(&roots, now, &snapshot, false, &[], |_, path| {
            displayed = Some(path.to_owned())
        });
        assert_eq!(board.total_sessions, 1);
        assert_eq!(displayed.as_ref(), Some(&selected));
        assert_eq!(cached_session_path(&roots, "codex", "copy"), displayed);
        let trash = base.join("trash");
        write(&old, &codex_rows("copy"), 0);
        assert!(trash_selected(&roots, "codex", "copy", &trash, displayed.as_deref()).is_err());
        assert!(old.is_file() && selected.is_file());
        write(&old, &codex_rows("copy"), 200_000);
        trash_selected(&roots, "codex", "copy", &trash, displayed.as_deref()).unwrap();
        assert!(old.is_file() && !selected.exists());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn concurrent_trash_moves_preserve_both_same_named_files() {
        let (base, mut roots) = temp_roots("trash-race");
        let extra = base.join("extra");
        roots.extra_codex_sessions.push(extra.clone());
        write(
            &roots.codex_sessions.as_ref().unwrap().join("copy.jsonl"),
            &codex_rows("one"),
            0,
        );
        write(&extra.join("copy.jsonl"), &codex_rows("two"), 0);
        let barrier = std::sync::Barrier::new(2);
        let trash = base.join("trash");
        let move_id = |id| {
            barrier.wait();
            let paths = trash_session_from(&roots, "codex", id, &trash).unwrap();
            assert_eq!(codex_file_id(&paths[0]), id);
            paths[0].clone()
        };
        let (one, two) = std::thread::scope(|scope| {
            let worker = scope.spawn(|| move_id("one"));
            let two = move_id("two");
            (worker.join().unwrap(), two)
        });
        assert_ne!(one, two);
        assert_eq!(codex_file_id(&one), "one");
        assert_eq!(codex_file_id(&two), "two");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn trash_moves_the_transcript_and_its_subagents() {
        let (base, roots) = temp_roots("trash");
        let claude = roots.claude_projects.clone().unwrap();
        write(&claude.join("p/gone.jsonl"), &claude_rows("gone", ""), 10);
        std::fs::create_dir_all(claude.join("p/gone/subagents")).unwrap();
        let trash = base.join("Trash");
        let moved = trash_session_from(&roots, "claude", "gone", &trash).unwrap();
        assert_eq!(moved.len(), 2);
        assert!(!claude.join("p/gone.jsonl").exists());
        assert!(trash.join("gone.jsonl").is_file());
        assert!(trash.join("gone").is_dir());
        assert!(trash_session_from(&roots, "claude", "gone", &trash).is_err());
        assert!(trash_session_from(&roots, "claude", "../x", &trash).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn newest_copy_of_a_duplicate_claude_id_is_shown() {
        let (base, mut roots) = temp_roots("dup-id");
        roots.thresholds.expire_seconds = 3600.0;
        let claude = roots.claude_projects.clone().unwrap();
        // `a` sorts first by name but is too old for the board.
        write(&claude.join("a/dup.jsonl"), &claude_rows("dup", ""), 86_400);
        let mut rows = claude_rows("dup", "");
        for row in &mut rows {
            row["cwd"] = json!("/synthetic/newer");
        }
        write(&claude.join("b/dup.jsonl"), &rows, 10);
        let board = build_board_from(
            &roots,
            SystemTime::now(),
            &ProcessSnapshot::reliable_empty(),
            true,
        );
        let shown: Vec<_> = all(&board).into_iter().filter(|s| s.id == "dup").collect();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].actual_cwd.as_deref(), Some("/synthetic/newer"));
        assert_eq!(
            session_file(&roots, "claude", "dup").map(|(_, p)| p),
            Some(claude.join("b/dup.jsonl"))
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn recycle_list_is_double_nul_terminated_without_verbatim_prefix() {
        let list =
            recycle_list(&[PathBuf::from(r"\\?\C:\a\b.jsonl"), PathBuf::from(r"C:\a\b")]).unwrap();
        let text = String::from_utf16(&list).unwrap();
        assert_eq!(text, "C:\\a\\b.jsonl\0C:\\a\\b\0\0");
    }

    // Leaves a small file in the real Recycle Bin: run by hand with `--ignored`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn recycle_sends_files_and_folders_to_the_recycle_bin() {
        let dir = std::env::temp_dir().join(format!("seeagents-recycle-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("s.jsonl"), "{}\n").unwrap();
        recycle(&[dir.join("s.jsonl"), dir.join("sub")]).unwrap();
        assert!(!dir.join("s.jsonl").exists() && !dir.join("sub").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archived_sessions_survive_age_limits_and_settings_roundtrip() {
        let (base, mut roots) = temp_roots("archive");
        let claude = roots.claude_projects.clone().unwrap();
        let now = chrono::Utc::now();
        for id in [
            "archived",
            "pinned",
            "restored",
            "expired-restore",
            "normal",
        ] {
            write(
                &claude.join(format!("p/{id}.jsonl")),
                &claude_rows(id, ""),
                2 * 86400,
            );
        }
        roots.thresholds.expire_seconds = 3600.0;
        let saved = crate::settings::apply_patch(&crate::settings::Settings::default(), &json!({
            "sessionMeta": {
                "claude:archived": { "archived": true, "archiveUpdatedAt": "2026-01-01T00:00:00Z", "title": "Saved" },
                "claude:pinned": { "pinned": true },
                "claude:restored": { "archived": false, "archiveRestoredAt": now.to_rfc3339() },
                "claude:expired-restore": { "archived": false, "archiveRestoredAt": (now - chrono::Duration::days(31)).to_rfc3339() },
                "claude:normal": { "archived": false }
            }
        })).unwrap();
        let restored = crate::settings::from_stored(&saved.to_value());
        roots.keep_session_meta(&restored, now);
        let board = build_board_from(
            &roots,
            SystemTime::now(),
            &ProcessSnapshot::reliable_empty(),
            false,
        );
        let mut ids: Vec<&str> = all(&board).iter().map(|s| s.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["archived", "pinned", "restored"]);
        assert_eq!(
            restored.to_value()["sessionMeta"]["claude:archived"]["title"],
            "Saved"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn settings_drive_roots_and_thresholds() {
        let (base, mut roots) = temp_roots("settings");
        let claude = roots.claude_projects.clone().unwrap();
        // Only a prompt, quiet for 12 minutes; and a finished session, quiet for 10 minutes.
        write(
            &claude.join("p/open.jsonl"),
            &claude_rows("open", "")[..1],
            12 * 60,
        );
        write(
            &claude.join("p/finished.jsonl"),
            &claude_rows("finished", ""),
            10 * 60,
        );
        // A session that only exists in an extra root (given as the parent of `projects/`).
        let extra = base.join("elsewhere");
        write(
            &extra.join("projects/q/far.jsonl"),
            &claude_rows("far", ""),
            10,
        );

        let now = SystemTime::now();
        let snapshot = ProcessSnapshot::reliable_empty();
        let board = build_board_from(&roots, now, &snapshot, false);
        assert_eq!(
            board.counts,
            StatusCounts {
                unknown: 1,
                done: 1,
                ..Default::default()
            }
        );

        // A stale open session changes status. A completed session remains visible.
        roots.thresholds.stale_seconds = 600.0;
        let board = build_board_from(&roots, now, &snapshot, false);
        assert_eq!(
            board.counts,
            StatusCounts {
                stopped: 1,
                done: 1,
                ..Default::default()
            }
        );
        assert_eq!(board.hidden_done, 0);

        let mut managed = crate::sessions::owned::registry::Record::new(
            crate::models::ProviderKind::Claude,
            "finished",
            crate::sessions::owned::registry::Role::Session,
        );
        managed.state = crate::sessions::owned::registry::State::Idle;
        let owned = build_board_recording(&roots, now, &snapshot, false, &[managed], |_, _| {});
        assert!(all(&owned).iter().any(|s| s.id == "finished" && s.managed));

        // Narrow the discovery window to test open-pane retention.
        roots.thresholds.expire_seconds = 11.0 * 60.0;
        let board = build_board_from(&roots, now, &snapshot, true);
        assert_eq!(
            all(&board)
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["finished"]
        );

        // A session open in a pane stays listed (and visible) however old it is.
        roots.keep.insert("claude:open".into());
        let board = build_board_from(&roots, now, &snapshot, false);
        let mut ids: Vec<&str> = all(&board).iter().map(|s| s.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["finished", "open"]);
        roots.keep.clear();

        // Extra roots are scanned too, and listing the main root twice changes nothing.
        roots.thresholds = Thresholds::default();
        roots.extra_claude_projects = vec![
            resolve_extra_root(&extra.to_string_lossy(), "projects"),
            claude.clone(),
        ];
        let board = build_board_from(&roots, now, &snapshot, true);
        let mut ids: Vec<_> = all(&board).iter().map(|s| s.id.clone()).collect();
        ids.sort();
        assert_eq!(ids, ["far", "finished", "open"]);

        // A provider that is switched off is not scanned.
        let mut settings = crate::settings::Settings::default();
        settings.providers.claude = false;
        settings.sessions.stale_minutes = 5;
        settings.sessions.board_hours = 2;
        let from_settings = Roots::from_settings(&settings);
        assert!(
            from_settings.claude_projects.is_none()
                && from_settings.extra_claude_projects.is_empty()
        );
        assert_eq!(
            from_settings.thresholds,
            Thresholds {
                stale_seconds: 300.0,
                expire_seconds: 30.0 * 86400.0
            }
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn session_owner_uses_registry_then_working_directory() {
        let (base, roots) = temp_roots("owner");
        let claude = roots.claude_projects.clone().unwrap();
        let codex = roots.codex_sessions.clone().unwrap();
        write(&claude.join("p/reg.jsonl"), &claude_rows("reg", ""), 5);
        write(
            &codex.join("2026/11/12/rollout-new.jsonl"),
            &codex_rows("codex-new"),
            5,
        );
        write(
            &codex.join("2026/11/12/rollout-old.jsonl"),
            &codex_rows("codex-old"),
            50,
        );

        let mut snapshot = ProcessSnapshot::reliable_empty();
        snapshot.claude_sessions.insert(
            "reg".into(),
            process::ClaudeSessionPid {
                pid: 77,
                session_id: "reg".into(),
                status: Some("idle".into()),
                alive: true,
                entrypoint: Some("claude-desktop".into()),
            },
        );
        for (pid, start_time) in [(201, 100), (202, 900)] {
            snapshot.processes.push(process::AgentProcess {
                pid,
                kind: LogKind::Codex,
                cwd: Some(PathBuf::from("/synthetic/project")),
                start_time,
                multi_session_host: false,
            });
        }
        let now = SystemTime::now();
        let owner = session_owner_from(&roots, "claude", "reg", now, &snapshot);
        assert_eq!(
            (owner.found, owner.pid, owner.desktop_hosted),
            (true, Some(77), true)
        );
        assert_eq!(owner.cwd.as_deref(), Some("/synthetic/claude-project"));
        snapshot.interactive_resumes.insert("codex-old".into(), 201);
        // Two indistinguishable processes must not focus an arbitrary window.
        assert_eq!(
            session_owner_from(&roots, "codex", "codex-new", now, &snapshot).pid,
            None
        );
        assert_eq!(
            session_owner_from(&roots, "codex", "codex-old", now, &snapshot).pid,
            None
        );
        let missing = session_owner_from(&roots, "codex", "nope", now, &snapshot);
        assert_eq!(missing, SessionOwner::default());
        assert!(!session_owner_from(&roots, "antigravity", "reg", now, &snapshot).found);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn session_events_page_backwards_without_splitting_records() {
        let (base, roots) = temp_roots("events");
        let claude = roots.claude_projects.clone().unwrap();
        let codex = roots.codex_sessions.clone().unwrap();
        let mut rows = vec![
            json!({"type":"user","sessionId":"sess","cwd":"/synthetic/p",
            "message":{"content":"시작 password=hunter2"}}),
        ];
        for i in 0..7 {
            // Two events per record: a command and a message.
            rows.push(json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":format!("t{i}"),"name":"Bash","input":{"command":format!("step {i}")}},
                {"type":"text","text":format!("note {i}")}]}}));
        }
        write(&claude.join("p/sess.jsonl"), &rows, 5);
        write(
            &codex.join("2026/11/12/rollout-2026-cx-1.jsonl"),
            &codex_rows("cx-1"),
            5,
        );

        // Newest page: limit 5 falls inside a record, so that record is kept whole (6 events).
        let page = session_events_from(&roots, "claude", "sess", None, 5).unwrap();
        let texts = |p: &SessionEvents| p.events.iter().map(|e| e.text.clone()).collect::<Vec<_>>();
        assert_eq!(
            texts(&page),
            ["step 4", "note 4", "step 5", "note 5", "step 6", "note 6"]
        );
        assert_eq!(page.events[0].tool, "Bash");
        assert!(page.has_older && page.next_before.is_some());

        // Walk up to the top; every event is seen exactly once, in order.
        let mut all_texts = texts(&page);
        let mut cursor = page.next_before;
        let mut pages = 1;
        while let Some(before) = cursor {
            let older = session_events_from(&roots, "claude", "sess", Some(before), 5).unwrap();
            let mut merged = texts(&older);
            merged.extend(all_texts);
            all_texts = merged;
            cursor = older.next_before;
            pages += 1;
            assert!(pages < 10);
        }
        assert_eq!(all_texts.len(), 15);
        assert_eq!(all_texts[0], "시작 password=[REDACTED]");
        assert_eq!(&all_texts[1..3], ["step 0", "note 0"]);
        assert_eq!(pages, 3);

        let codex_page = session_events_from(&roots, "codex", "cx-1", None, 400).unwrap();
        assert_eq!(codex_page.events.len(), 6);
        assert!(!codex_page.has_older && codex_page.next_before.is_none());

        for (provider, id) in [
            ("claude", "nope"),
            ("claude", "../sess"),
            ("claude", "sess.jsonl"),
            ("codex", "nope"),
            ("antigravity", "sess"),
        ] {
            assert!(
                session_events_from(&roots, provider, id, None, 400).is_none(),
                "{provider} {id}"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn registered_session_is_visible_before_its_transcript_and_merges_by_id() {
        let (base, roots) = temp_roots("waiting-for-file");
        let mut snapshot = ProcessSnapshot::reliable_empty();
        snapshot.claude_sessions.insert(
            "new".into(),
            process::ClaudeSessionPid {
                pid: 123,
                session_id: "new".into(),
                status: Some("busy".into()),
                alive: true,
                entrypoint: None,
            },
        );
        let now = SystemTime::now();
        let first = build_board_from(&roots, now, &snapshot, false);
        assert_eq!(first.total_sessions, 1);
        assert_eq!(first.groups.running[0].id, "new");
        assert!(first.groups.running[0].events.is_empty());
        write(
            &roots.claude_projects.as_ref().unwrap().join("p/new.jsonl"),
            &claude_rows("new", ""),
            EXPIRE_SECONDS as u64 + 10,
        );
        let second = build_board_from(&roots, now, &snapshot, false);
        assert_eq!(second.total_sessions, 1);
        assert!(!second.groups.running[0].events.is_empty());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn unreliable_snapshot_never_reports_stopped() {
        let (base, roots) = temp_roots("unreliable");
        let claude = roots.claude_projects.clone().unwrap();
        // Only a user prompt: no final answer, quiet for an hour.
        write(
            &claude.join("p/s1.jsonl"),
            &claude_rows("s1", "")[..1],
            3600,
        );
        let now = SystemTime::now();
        let stopped = build_board_from(&roots, now, &ProcessSnapshot::reliable_empty(), false);
        assert_eq!(
            stopped.counts,
            StatusCounts {
                stopped: 1,
                ..Default::default()
            }
        );
        assert_eq!(stopped.groups.stopped[0].writer, Writer::Absent);
        let unknown = build_board_from(&roots, now, &ProcessSnapshot::unreliable(), false);
        assert_eq!(
            unknown.counts,
            StatusCounts {
                unknown: 1,
                ..Default::default()
            }
        );
        assert_eq!(unknown.groups.unknown[0].writer, Writer::Unknown);
        assert!(!unknown.groups.unknown[0].actively_running);
        assert!(!unknown.writer_detection.claude_reliable);
        let _ = std::fs::remove_dir_all(&base);
    }

    fn usage_row(
        sid: &str,
        message_id: &str,
        request_id: &str,
        output: u64,
        block: Value,
    ) -> Value {
        json!({"type":"assistant","sessionId":sid,"cwd":"/synthetic/tok","requestId":request_id,
               "timestamp":"2033-05-18T03:31:00Z",
               "message":{"id":message_id,"model":"claude-sonnet-5-5","stop_reason":"end_turn",
                          "usage":{"input_tokens":10,"output_tokens":output,
                                   "cache_creation_input_tokens":0,"cache_read_input_tokens":0},
                          "content":[block]}})
    }

    #[test]
    fn session_tokens_include_subagents_once_and_live_registry_marks_needs() {
        let (base, roots) = temp_roots("tokens");
        let claude = roots.claude_projects.clone().unwrap();
        let text = json!({"type":"text","text":"부모 답"});
        let parent_rows = vec![
            json!({"type":"user","sessionId":"sess","cwd":"/synthetic/tok","timestamp":"2033-05-18T03:30:00Z",
                   "message":{"content":"토큰 합계를 확인해 주세요"}}),
            usage_row("sess", "msg_p", "req_p", 100, text.clone()),
            usage_row("sess", "msg_p", "req_p", 100, text.clone()),
            // Parent's record of the finished subagent: totals here must NOT be added again.
            json!({"type":"user","sessionId":"sess","toolUseResult":{"agentId":"kid","status":"completed","totalTokens":777777},
                   "message":{"content":[{"type":"tool_result","tool_use_id":"toolu_agent","content":"sub done"}]}}),
            json!({"type":"assistant","sessionId":"sess","requestId":"req_q",
                   "message":{"id":"msg_q","stop_reason":"tool_use",
                              "usage":{"input_tokens":1,"output_tokens":9,"cache_creation_input_tokens":0,"cache_read_input_tokens":0},
                              "content":[{"type":"tool_use","id":"toolu_wait","name":"Bash","input":{"command":"deploy --prod"}}]}}),
        ];
        write(&claude.join("p/sess.jsonl"), &parent_rows, 60);
        let kid_rows = vec![
            json!({"type":"user","sessionId":"sess","agentId":"kid","isSidechain":true,"message":{"content":"하위 작업"}}),
            usage_row(
                "sess",
                "msg_k",
                "req_k",
                30,
                json!({"type":"text","text":"하위 완료"}),
            ),
            usage_row(
                "sess",
                "msg_k",
                "req_k",
                50,
                json!({"type":"text","text":"하위 완료"}),
            ),
        ];
        write(
            &claude.join("p/sess/subagents/agent-kid.jsonl"),
            &kid_rows,
            90,
        );
        std::fs::write(
            claude.join("p/sess/subagents/agent-kid.meta.json"),
            json!({"agentType":"general-purpose","description":"하위 작업","spawnDepth":1,"finished":true}).to_string(),
        )
        .unwrap();

        // Claude Code's pid registry says the owning process is alive.
        let mut snapshot = ProcessSnapshot::reliable_empty();
        snapshot.claude_registry_present = true;
        snapshot.claude_sessions.insert(
            "sess".into(),
            process::ClaudeSessionPid {
                pid: 1,
                session_id: "sess".into(),
                status: Some("waiting".into()),
                alive: true,
                entrypoint: None,
            },
        );
        let board = build_board_from(&roots, SystemTime::now(), &snapshot, false);
        assert_eq!(
            board.counts,
            StatusCounts {
                needs: 1,
                ..Default::default()
            }
        );
        let session = &board.groups.needs[0];
        assert_eq!(session.writer, Writer::Alive);
        assert_eq!(session.reported_status.as_deref(), Some("waiting"));
        let needs = session.needs.as_ref().expect("needs info");
        assert_eq!(
            (needs.source, needs.kind),
            (NeedsSource::Registry, "permission")
        );
        assert_eq!(needs.tool.as_deref(), Some("Bash"));
        assert_eq!(needs.command.as_deref(), Some("deploy --prod"));
        assert_eq!(
            serde_json::to_value(needs).unwrap()["source"],
            json!("registry")
        );
        assert_eq!(session.doing, "$ deploy --prod");
        // own: msg_p (10+100) + msg_q (1+9) = 120; child: msg_k max(30,50)+10 = 60.
        assert_eq!(
            (session.own_tokens.total, session.own_tokens.requests),
            (120, 2)
        );
        assert_eq!((session.tokens.total, session.tokens.requests), (180, 3));
        assert!(session.tokens.estimated);
        assert_eq!(session.subagents[0].tokens.total, 60);
        assert_eq!(session.tool_calls, 1);
        assert_eq!(session.title, "토큰 합계를 확인해 주세요");

        // The same log while Claude Code reports itself busy: the tool is running, nobody is asked.
        if let Some(entry) = snapshot.claude_sessions.get_mut("sess") {
            entry.status = Some("busy".into());
        }
        let board = build_board_from(&roots, SystemTime::now(), &snapshot, false);
        assert_eq!(
            board.counts,
            StatusCounts {
                running: 1,
                ..Default::default()
            }
        );
        assert!(board.groups.running[0].needs.is_none());

        // Without a live writer the same log is just a quiet running session.
        let board = build_board_from(
            &roots,
            SystemTime::now(),
            &ProcessSnapshot::reliable_empty(),
            false,
        );
        assert_eq!(
            board.counts,
            StatusCounts {
                running: 1,
                ..Default::default()
            }
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn stale_child_does_not_claim_the_parents_writer_in_detail() {
        let (base, roots) = temp_roots("writers");
        let dir = roots.codex_sessions.as_ref().unwrap();
        write(&dir.join("parent.jsonl"), &codex_rows("parent"), 3);
        let mut child = codex_rows("child");
        child.truncate(3);
        child[0]["payload"]["thread_source"] = json!("subagent");
        child[0]["payload"]["parent_thread_id"] = json!("parent");
        write(&dir.join("child.jsonl"), &child, 4000);
        let now = SystemTime::now();
        let mut snapshot = ProcessSnapshot::reliable_empty();
        snapshot.processes.push(process::AgentProcess {
            pid: 12,
            kind: LogKind::Codex,
            cwd: Some("/synthetic/project".into()),
            start_time: 0,
            multi_session_host: false,
        });
        let board = build_board_from(&roots, now, &snapshot, true);
        let status = all(&board)[0].subagents[0].status;
        assert_eq!(status, Status::Unknown);
        let detail =
            subagent_events_from(&roots, "codex", "parent", "child", now, &snapshot).unwrap();
        assert_eq!(detail.summary.unwrap().status, status);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn exec_is_read_from_the_threads_own_header() {
        for (source, expected) in [("exec", true), ("cli", false), ("vscode", false)] {
            let mut parsed = Parsed::default();
            for (id, mode) in [("this-thread", source), ("inherited", "exec")] {
                apply_record(
                    &mut parsed,
                    LogKind::Codex,
                    &json!({"type":"session_meta",
                    "payload":{"id":id,"source":mode,"thread_source":"user"}}),
                );
            }
            assert_eq!(parsed.non_interactive, expected);
            assert!(!parsed.codex_subagent);
        }
    }

    #[test]
    fn codex_subagent_rollouts_attach_to_parent_thread() {
        let (base, roots) = temp_roots("codexsub");
        let codex = roots.codex_sessions.clone().unwrap();
        write(
            &codex.join("2026/11/12/rollout-2026-parent-1.jsonl"),
            &codex_rows("parent-1"),
            10,
        );
        let mut child = codex_rows("child-1");
        child[0]["payload"]["source"] = json!({"subagent": {"other": "reviewer"}});
        child[0]["payload"]["thread_source"] = json!("subagent");
        child[0]["payload"]["parent_thread_id"] = json!("parent-1");
        child[0]["payload"]["base_instructions"] = json!("synthetic instructions ".repeat(10000));
        child.push(
            json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":
            {"input_tokens":50,"cached_input_tokens":20,"output_tokens":7,"total_tokens":57}}}}),
        );
        write(
            &codex.join("2026/11/12/rollout-2026-child-1.jsonl"),
            &child,
            20,
        );
        let mut orphan = codex_rows("orphan-1");
        orphan[0]["payload"]["thread_source"] = json!("subagent");
        orphan[0]["payload"]["parent_thread_id"] = json!("missing-parent");
        write(
            &codex.join("2026/11/12/rollout-2026-orphan-1.jsonl"),
            &orphan,
            30,
        );

        let now = SystemTime::now();
        let snapshot = ProcessSnapshot::reliable_empty();
        let board = build_board_from(&roots, now, &snapshot, false);
        assert_eq!(board.total_sessions, 2);
        let parent = all(&board)
            .into_iter()
            .find(|s| s.id == "parent-1")
            .unwrap();
        assert_eq!(parent.subagents.len(), 1);
        let child = &parent.subagents[0];
        assert!(!parent.actively_running);
        assert!(!child.actively_running);
        assert_eq!(
            (child.agent_id.as_str(), child.agent_type.as_str()),
            ("child-1", "other")
        );
        assert!(child.description.starts_with("기능을 수정해 주세요"));
        assert_eq!(
            (
                child.tokens.input,
                child.tokens.cache_read,
                child.tokens.total
            ),
            (30, 20, 57)
        );
        assert_eq!(parent.tokens.total, 57);
        assert_eq!(parent.tool_calls, 4);
        let orphan = all(&board)
            .into_iter()
            .find(|s| s.id == "orphan-1")
            .unwrap();
        assert!(orphan.orphan_subagent && orphan.subagents.is_empty());

        let detail =
            subagent_events_from(&roots, "codex", "parent-1", "child-1", now, &snapshot).unwrap();
        assert_eq!(detail.summary.unwrap().agent_id, "child-1");
        assert!(
            detail
                .events
                .iter()
                .any(|e| e.kind == "command" && e.text == "pytest -q")
        );
        assert!(
            subagent_events_from(&roots, "codex", "other-parent", "child-1", now, &snapshot)
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn subagent_events_are_redacted_bounded_and_path_safe() {
        let (base, roots) = temp_roots("detail");
        let claude = roots.claude_projects.clone().unwrap();
        let mut rows = vec![
            json!({"type":"user","sessionId":"sess","agentId":"kid","isSidechain":true,
            "message":{"content":"배포 키는 api_key=SYNTHETICSECRET123 입니다"}}),
        ];
        for i in 0..450 {
            rows.push(
                json!({"type":"assistant","agentId":"kid","timestamp":"2033-05-18T03:31:00Z",
                "message":{"content":[{"type":"text","text":format!("단계 {i}")}]}}),
            );
        }
        write(&claude.join("p/sess/subagents/agent-kid.jsonl"), &rows, 5);
        std::fs::write(claude.join("outside.jsonl"), "{}\n").unwrap();

        let now = SystemTime::now();
        let snapshot = ProcessSnapshot::reliable_empty();
        let detail = subagent_events_from(&roots, "claude", "sess", "kid", now, &snapshot).unwrap();
        assert_eq!(detail.events.len(), 400);
        assert!(detail.has_older);
        assert_eq!(detail.events.last().unwrap().text, "단계 449");
        assert_eq!(detail.events[0].text, "단계 50");
        assert_eq!(detail.summary.as_ref().unwrap().agent_type, "subagent");

        // The first (secret-bearing) event is outside the newest 400; force it into view.
        let short = &rows[..3];
        write(&claude.join("p/sess/subagents/agent-kid2.jsonl"), short, 5);
        let detail =
            subagent_events_from(&roots, "claude", "sess", "kid2", now, &snapshot).unwrap();
        let serialized = serde_json::to_string(&detail).unwrap();
        assert!(!serialized.contains("SYNTHETICSECRET123"));
        assert!(serialized.contains("api_key=[REDACTED]"));

        for (session, agent) in [
            ("..", "kid"),
            ("sess", "../../outside"),
            ("sess/..", "kid"),
            ("sess", "kid.jsonl"),
            ("", "kid"),
        ] {
            assert!(
                subagent_events_from(&roots, "claude", session, agent, now, &snapshot).is_none()
            );
        }
        assert!(subagent_events_from(&roots, "claude", "sess", "nope", now, &snapshot).is_none());
        assert!(
            subagent_events_from(&roots, "antigravity", "sess", "kid", now, &snapshot).is_none()
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn duplicate_roots_use_same_session_and_cache_respects_root_changes() {
        let (base, mut roots) = temp_roots("representative");
        let first = roots
            .claude_projects
            .clone()
            .unwrap()
            .join("p/duplicate.jsonl");
        let extra = base.join("extra");
        let second = extra.join("p/duplicate.jsonl");
        write(&first, &claude_rows("duplicate", "first prompt"), 5);
        write(&second, &claude_rows("duplicate", "second prompt"), 1);
        roots.extra_claude_projects.push(extra);
        let board = build_board_from(
            &roots,
            SystemTime::now(),
            &ProcessSnapshot::reliable_empty(),
            true,
        );
        assert_eq!(board.total_sessions, 1);
        assert_eq!(
            cached_session_path(&roots, "claude", "duplicate"),
            Some(first.clone())
        );
        let history = history::history_from(&roots, "", None, 10);
        assert_eq!(history.total, 1);
        roots.claude_projects = None;
        assert_eq!(
            cached_session_path(&roots, "claude", "duplicate"),
            Some(second)
        );
        roots.extra_claude_projects.clear();
        assert!(cached_session_path(&roots, "claude", "duplicate").is_none());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn empty_child_does_not_refresh_parent_activity() {
        let (base, roots) = temp_roots("empty-child");
        let path = roots
            .claude_projects
            .as_ref()
            .unwrap()
            .join("p/parent.jsonl");
        write(&path, &claude_rows("parent", "finished"), 400);
        let child = path.with_extension("").join("subagents/agent-empty.jsonl");
        std::fs::create_dir_all(child.parent().unwrap()).unwrap();
        std::fs::write(&child, "").unwrap();
        assert!(subagents::subagent_files(&path).is_empty());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn nested_codex_metadata_and_history_large_meta_are_resolved() {
        let (base, roots) = temp_roots("nested-meta");
        let root = roots.codex_sessions.as_ref().unwrap();
        let make = |id: &str, parent: &str| {
            let mut rows = codex_rows(id);
            if !parent.is_empty() {
                rows[0]["payload"]["source"] =
                    json!({"subagent":{"thread_spawn":{"parent_thread_id":parent}}});
            }
            rows
        };
        let mut main = make("main", "");
        main[0]["payload"]["base_instructions"] = json!("x".repeat(2 * 1024 * 1024));
        write(&root.join("rollout-main.jsonl"), &main, 4);
        write(&root.join("rollout-child.jsonl"), &make("child", "main"), 4);
        write(
            &root.join("rollout-grandchild.jsonl"),
            &make("grandchild", "child"),
            4,
        );
        let now = SystemTime::now();
        let snapshot = ProcessSnapshot::reliable_empty();
        let board = build_board_from(&roots, now, &snapshot, true);
        assert_eq!(board.total_sessions, 1);
        let card = all(&board)[0];
        assert_eq!(card.subagents.len(), 2);
        let grand = card
            .subagents
            .iter()
            .find(|s| s.agent_id == "grandchild")
            .unwrap();
        assert_eq!(grand.depth, 2);
        assert_eq!(grand.parent_agent_id.as_deref(), Some("child"));
        assert!(
            subagent_events_from(&roots, "codex", "main", "grandchild", now, &snapshot).is_some()
        );
        let page = history::history_from(&roots, "", None, 10);
        assert_eq!(page.items[0].id, "main");
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn title_uses_first_prompt_even_when_only_later_prompt_is_in_tail() {
        let (base, roots) = temp_roots("first-prompt-gap");
        let path = roots
            .codex_sessions
            .as_ref()
            .unwrap()
            .join("rollout-title.jsonl");
        let rows = [
            json!({"type":"session_meta","payload":{"id":"title","cwd":"/synthetic","base_instructions":"x".repeat(100*1024)}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"Original request"}}),
            json!({"type":"padding","value":"x".repeat(300*1024)}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"Later followup"}}),
        ];
        write(&path, &rows, 5);
        assert_eq!(
            parse_session(LogKind::Codex, &path).unwrap().request,
            "Original request"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
