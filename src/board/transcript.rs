//! Read-only, redacted conversation events for JSONL transcripts (Claude Code,
//! Codex rollouts) and plain Codex stdout logs. Ported from agent-board
//! `transcript.py` plus the card feed from `sessions.py`.

use super::plan::{self, PlanChange};
use super::redact::{redact, redact_preserving_lines, summary};
use super::tool_summary::{
    CallKind, TOOL_RUN, only_plan_calls, patch_files, result_text, result_text_value,
    web_run_calls, wrapped_calls,
};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::LazyLock,
};

pub const HEAD_BYTES: u64 = 64 * 1024;
pub const TAIL_BYTES: u64 = 192 * 1024;
pub const EVENT_LIMIT: usize = 400;
const MAX_EVENT_CHARS: usize = 65536;
/// Appended to an event that was cut at `MAX_EVENT_CHARS` (see `ChatEvent::truncated`).
const TRUNCATED_NOTE: &str = "\n…";

/// Largest JSONL record a whole-file scanner keeps in memory. A longer line (a
/// giant tool result) is stepped over without being buffered.
pub const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// `null` reads as the default, like a missing field: `#[serde(default)]` alone
/// rejects it, which would drop the whole record's metadata.
pub(super) fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de> + Default,
{
    Ok(<Option<T> as serde::Deserialize>::deserialize(d)?.unwrap_or_default())
}

/// Metadata-only decoders don't need a full Value tree. For moderately oversized
/// lines, slice parsing avoids serde_json's byte-at-a-time reader overhead. Keep
/// a hard allocation ceiling; arbitrarily large records still stream.
pub(super) fn read_large_metadata<T: serde::de::DeserializeOwned>(
    reader: &mut impl Read,
    length: u64,
) -> std::io::Result<Option<T>> {
    const FAST_CAP: u64 = 2 * MAX_RECORD_BYTES as u64;
    let mut bounded = reader.take(length);
    if length <= FAST_CAP {
        let mut bytes = Vec::with_capacity(length as usize);
        bounded.read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes).ok())
    } else {
        Ok(serde_json::from_reader(bounded).ok())
    }
}

/// Widest window one page of events reads backwards. A page that finds no event
/// in it still moves its cursor back (see [`read_events_page`]).
pub const MAX_PAGE_WINDOW: u64 = 16 * 1024 * 1024;
/// Budget the serialized events, not the input file or character count. A phone
/// wraps the response in encrypted base64 JSON (relay WebSocket limit: 16 MiB).
/// Leave ample room for that envelope, even for multi-byte/escaped text.
const PAGE_JSON_BYTES: usize = 4 * 1024 * 1024;

/// One page of events, whether older ones exist, and the `before` cursor of the
/// page above it.
pub type EventPage = (Vec<ChatEvent>, bool, Option<u64>);

/// What [`read_line_capped`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CappedLine {
    /// A whole line (newline included) is in the buffer.
    Complete(usize),
    /// A whole line longer than the cap was stepped over; the buffer holds a prefix.
    Oversized(usize),
    /// End of input before a newline: an unfinished line (`over` = longer than the cap).
    Partial { read: usize, over: bool },
}

/// `read_until(b'\n')` that never buffers more than `cap` bytes of one line.
/// Returns `None` at end of input.
pub fn read_line_capped<R: std::io::BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<Option<CappedLine>> {
    buf.clear();
    let mut read = 0usize;
    loop {
        let chunk = match reader.fill_buf() {
            Ok(chunk) => chunk,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok((read > 0).then_some(CappedLine::Partial {
                read,
                over: read > cap,
            }));
        }
        let (take, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        let room = cap.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..take.min(room)]);
        reader.consume(take);
        read += take;
        if done {
            return Ok(Some(if read > cap {
                CappedLine::Oversized(read)
            } else {
                CappedLine::Complete(read)
            }));
        }
    }
}

static CODEX_FAILED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:exit(?:ed)?(?: with)? (?:code )?|"exit_code"\s*:\s*)[1-9]|^Error\b|^Script failed\b|^aborted by user\b"#,
    )
        .unwrap()
});
/// Codex's own lines around a command's output (cell status, timings, token counts).
static CODEX_RESULT_NOISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^(?:Script (?:completed|failed|running with cell ID \d+)|Wall time:? [\d.]+ ?(?:seconds|s)?|Output:|Chunk ID: \S+|Original token count: \d+|Process running with session ID \d+|Warning: truncated output \(original token count: \d+\)|Total output lines: \d+|Script error:)[ \t]*\r?\n?",
    )
    .unwrap()
});

/// A Codex command result as the person should read it: the command's own output
/// without Codex's bookkeeping lines; a stopped or refused command shows nothing (the
/// call is marked failed instead).
fn codex_result_text(text: &str) -> (String, bool) {
    let t = text.trim();
    if t.starts_with("aborted by user") || t.contains("approval request failed") {
        return (String::new(), true);
    }
    (
        CODEX_RESULT_NOISE.replace_all(text, "").trim().to_owned(),
        false,
    )
}

fn codex_failed(value: &Value, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    match value {
        Value::String(s) => serde_json::from_str::<Value>(s)
            .ok()
            .is_some_and(|v| codex_failed(&v, depth + 1)),
        Value::Array(values) => values.iter().any(|v| codex_failed(v, depth + 1)),
        Value::Object(map) => {
            map.get("exit_code")
                .is_some_and(|v| v.as_i64().is_some_and(|n| n != 0))
                || ["metadata", "content", "output", "text"]
                    .iter()
                    .any(|k| map.get(*k).is_some_and(|v| codex_failed(v, depth + 1)))
        }
        _ => false,
    }
}

static PLAIN_FAILED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^(?:error|fatal|failed)\b|exited (?:with (?:code|status) )?[1-9]").unwrap()
});

/// One conversation event. `kind` is a code, one of
/// `user` | `assistant` | `command` | `result` | `diff` | `tool` | `interrupted`.
///
/// `tool` is a tool run whose arguments are opaque wrapper code: `text` is then the
/// tool name and the UI supplies the label. No sentence in this struct is built by
/// the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatEvent {
    /// Byte offset of the source record in the transcript file.
    pub offset: u64,
    /// Position among the events emitted by that record.
    pub index: usize,
    pub kind: &'static str,
    pub text: String,
    pub file: String,
    pub failed: bool,
    pub timestamp: String,
    /// Name of the tool that produced a `command` / `diff` / `tool` event
    /// (`Bash`, `Read`, `Task`, `exec_command`, ...). Empty for messages and results.
    pub tool: String,
    /// Original tool call identifier (shared by call and result).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tool_use_id: String,
    /// Web activity has its own compact presentation, independent of shell commands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web: Option<WebActivity>,
    /// A `plan` event: how the agent's own step list changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanChange>,
    /// What the agent says a `command` does (Claude's `description`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// A `user` message sent while the agent was at work.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mid_turn: bool,
    /// The text was cut at 65,536 characters (it then ends with `…`).
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_index: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Digest of a clipped assistant message after applying the current privacy setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WebActivity {
    pub kind: &'static str,
    pub status: &'static str,
    /// One wrapper call can contain several searches/opens. All share its
    /// result id, but each action has a distinct ordinal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<usize>,
}

impl ChatEvent {
    pub fn key(&self) -> String {
        format!("{}:{}", self.offset, self.index)
    }
}

/// A compact line for cards. `kind` is a code:
/// `message` | `command` | `result` | `file` | `add` | `remove` | `tool`.
///
/// `file` lines carry the edited path as `text` (no translated prefix); `command`
/// lines start with `$ `; `tool` lines carry the tool name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventLine {
    pub text: String,
    pub kind: &'static str,
    pub file: String,
}

/// Text of a message `content` value (string, or list of text blocks).
pub fn text_content(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| {
                matches!(
                    b.get("type").and_then(Value::as_str),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .map(|b| b.get("text").and_then(Value::as_str).unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Parse complete JSONL lines into `(byte offset, object)` pairs. Broken lines
/// and non-object values are skipped.
pub fn records(data: &[u8], start: u64) -> Vec<(u64, Value)> {
    let mut out = Vec::new();
    let mut offset = start;
    for line in data.split_inclusive(|b| *b == b'\n') {
        if let Ok(value) = serde_json::from_slice::<Value>(line)
            && value.is_object()
        {
            out.push((offset, value));
        }
        offset += line.len() as u64;
    }
    out
}

fn truthy(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
    })
}

fn display(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(display).collect::<Vec<_>>().join(" "),
        other => other.to_string(),
    }
}

/// Only web tools, not local file/code search or arbitrary tools named "search".
fn web_kind(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    let short = name.rsplit("__").next().unwrap_or(&name);
    match short.rsplit('.').next().unwrap_or(short) {
        "websearch" | "web_search" | "web_search_call" | "search_web" | "google_search"
        | "google_web_search" => Some("search"),
        "webfetch" | "web_fetch" | "fetch_web" | "fetch_url" | "read_url" | "read_url_content"
        | "open_url" | "open_page" | "find_in_page" | "webview_browser" => Some("fetch"),
        _ => None,
    }
}

fn call_id(value: &Value) -> Option<&str> {
    ["call_id", "tool_call_id", "toolCallId", "tool_use_id", "id"]
        .iter()
        .find_map(|key| value.get(key)?.as_str().filter(|id| !id.is_empty()))
}

fn web_status(value: &Value, default: &'static str) -> &'static str {
    match value.get("status").and_then(Value::as_str) {
        Some(
            "pending" | "in_progress" | "searching" | "running" | "PENDING" | "RUNNING"
            | "IN_PROGRESS",
        ) => "running",
        Some("completed" | "done" | "DONE") => "done",
        Some(
            "failed" | "error" | "cancelled" | "canceled" | "incomplete" | "ERROR" | "CANCELLED",
        ) => "failed",
        _ => default,
    }
}

struct Emitter {
    mode: Mode,
    offset: u64,
    timestamp: String,
    /// Tool whose call is being emitted (empty outside `tool`).
    tool: String,
    tool_use_id: String,
    note: String,
    out: Vec<ChatEvent>,
}

impl Emitter {
    fn add(&mut self, kind: &'static str, text: &str, file: &str, failed: bool) {
        self.add_event(kind, text, file, failed, None);
    }

    fn add_event(
        &mut self,
        kind: &'static str,
        text: &str,
        file: &str,
        failed: bool,
        web: Option<WebActivity>,
    ) {
        // An empty tool result can still complete a call; a web-search start
        // notification may not have its query yet.
        let allow_empty = web.is_some()
            || matches!(kind, "interrupted" | "plan")
            || (kind == "result" && !self.tool_use_id.is_empty());
        if !allow_empty && text.trim().is_empty() {
            return;
        }
        // Agents inject machine turns as "user" messages (task notifications, system
        // reminders, slash-command wrappers); show only what the person wrote.
        let visible;
        let text = if kind == "user" {
            match crate::sessions::visible_user_text(text) {
                Some(t) => {
                    visible = t;
                    visible.as_str()
                }
                None => return,
            }
        } else {
            text
        };
        // Mask the COMPLETE value before any length clipping.
        let clean = |s: &str| {
            if self.mode == Mode::Export {
                redact(&super::export::attachment_names(s))
            } else {
                redact(s)
            }
        };
        let mut safe = clean(text);
        if !allow_empty && safe.trim().is_empty() {
            return;
        }
        let full = match self.mode {
            Mode::Page => false,
            Mode::Reply => kind == "assistant",
            Mode::Export => matches!(kind, "assistant" | "user"),
        };
        let truncated = !full && safe.chars().nth(MAX_EVENT_CHARS).is_some();
        let body_hash = (truncated && kind == "assistant").then(|| body_hash(&safe));
        if truncated {
            safe = safe.chars().take(MAX_EVENT_CHARS).collect();
            safe.push_str(TRUNCATED_NOTE);
        }
        self.out.push(ChatEvent {
            offset: self.offset,
            index: self.out.len(),
            kind,
            text: safe,
            file: clean(file),
            failed,
            timestamp: self.timestamp.clone(),
            tool: if matches!(kind, "command" | "diff" | "tool") {
                summary(&self.tool, 64)
            } else {
                String::new()
            },
            tool_use_id: self.tool_use_id.clone(),
            web,
            plan: None,
            note: if kind == "command" {
                self.note.clone()
            } else {
                String::new()
            },
            message_id: None,
            step_index: None,
            turn_id: None,
            body_hash,
            mid_turn: false,
            truncated,
        });
    }

    fn plan(&mut self, change: PlanChange) {
        self.add("plan", "", "", false);
        if let Some(event) = self.out.last_mut() {
            event.plan = Some(change);
            // Of no use to the page, and Antigravity's could be those of the call before.
            event.tool.clear();
            event.tool_use_id.clear();
        }
    }

    fn tool(&mut self, name: &str, args: &Value) {
        self.tool = name.to_owned();
        self.tool_inner(name, args);
        self.tool.clear();
    }

    fn web(&mut self, kind: &'static str, args: &Value, status: &'static str) {
        let keys: &[&str] = if kind == "search" {
            &[
                "queries",
                "query",
                "search_query",
                "search_queries",
                "search_term",
            ]
        } else {
            &["urls", "url", "uri"]
        };
        let detail = keys
            .iter()
            .find_map(|key| {
                args.as_object()?.iter().find_map(|(k, v)| {
                    if !k.eq_ignore_ascii_case(key) {
                        return None;
                    }
                    let text = match v {
                        Value::String(s) => s.clone(),
                        Value::Array(items) => items
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n"),
                        _ => String::new(),
                    };
                    (!text.trim().is_empty()).then_some(text)
                })
            })
            .unwrap_or_default();
        self.add_event(
            "tool",
            &detail,
            "",
            status == "failed",
            Some(WebActivity {
                kind,
                status,
                part: None,
            }),
        );
    }

    /// Codex persists the begin/end events as well as the response item. They
    /// share a call id, so retain it and let the transcript fold their updates.
    fn codex_web(&mut self, payload: &Value, status: &'static str) {
        self.tool_use_id = call_id(payload).unwrap_or("").to_owned();
        self.tool = "web_search".to_owned();
        let action = payload.get("action").filter(|v| v.is_object());
        let kind = match action.and_then(|v| v["type"].as_str()) {
            Some("open_page" | "find_in_page") => "fetch",
            None if payload.get("url").and_then(Value::as_str).is_some() => "fetch",
            _ => "search",
        };
        // Some event_msg forms carry the query outside the action object.
        let mut args = payload.as_object().cloned().unwrap_or_default();
        if let Some(map) = action.and_then(Value::as_object) {
            args.extend(
                map.iter()
                    .filter(|(_, v)| !v.is_null())
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
        }
        self.web(kind, &Value::Object(args), status);
        self.tool.clear();
    }

    fn nested_web(&mut self, kind: CallKind, text: &str, part: usize) {
        self.add_event(
            "tool",
            text,
            "",
            false,
            Some(WebActivity {
                kind: if kind == CallKind::WebSearch {
                    "search"
                } else {
                    "fetch"
                },
                status: "running",
                part: Some(part),
            }),
        );
    }

    fn tool_inner(&mut self, name: &str, args: &Value) {
        let parsed;
        let args = match args {
            Value::String(raw) => {
                parsed = serde_json::from_str::<Value>(raw)
                    .unwrap_or_else(|_| serde_json::json!({ "input": raw }));
                &parsed
            }
            other => other,
        };
        if let Some(kind) = web_kind(name) {
            self.web(kind, args, "running");
            return;
        }
        if matches!(name, "web.run" | "web__run" | "web_run")
            || (name.starts_with("mcp__") && name.ends_with("_web_run"))
        {
            let calls = web_run_calls(args);
            if !calls.is_empty() {
                for (part, (kind, text)) in calls.into_iter().enumerate() {
                    self.nested_web(kind, &text, part);
                }
                return;
            }
        }
        let Some(map) = args.as_object() else {
            return;
        };
        if plan::is_plan_call(name, map) {
            if let Some(change) = plan::change(name, map) {
                self.plan(change);
            }
            return;
        }
        let short = name.rsplit('.').next().unwrap_or(name);
        match short {
            "apply_patch" => {
                let patch = truthy(map.get("input")).or_else(|| truthy(map.get("patch")));
                self.add("diff", &patch.map(display).unwrap_or_default(), "", false);
            }
            "Edit" | "Write" | "MultiEdit" => {
                let file = map.get("file_path").and_then(Value::as_str).unwrap_or("");
                let single = [args.clone()];
                let edits: &[Value] = match map.get("edits") {
                    Some(Value::Array(list)) => list,
                    Some(_) => &[],
                    None => &single,
                };
                for edit in edits {
                    let Some(edit) = edit.as_object() else {
                        continue;
                    };
                    let old = edit.get("old_string").map(display).unwrap_or_default();
                    let new = edit
                        .get("new_string")
                        .or_else(|| edit.get("content"))
                        .map(display)
                        .unwrap_or_default();
                    let body = old
                        .lines()
                        .map(|l| format!("-{l}"))
                        .chain(new.lines().map(|l| format!("+{l}")))
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.add("diff", &body, file, false);
                }
            }
            _ => {
                let command = ["cmd", "command", "code", "input"]
                    .iter()
                    .find_map(|key| truthy(map.get(*key)))
                    .map(display)
                    .unwrap_or_default();
                let mut nested = wrapped_calls(&command);
                if short != "exec" {
                    // Source code passed to an ordinary tool is not itself a
                    // web invocation; only the code-mode wrapper runs it.
                    nested.retain(|(kind, _)| matches!(kind, CallKind::Command | CallKind::Diff));
                }
                if !nested.is_empty() {
                    for (part, (kind, value)) in nested.into_iter().enumerate() {
                        match kind {
                            CallKind::Command => self.add("command", &value, "", false),
                            CallKind::Diff => self.add("diff", &value, "", false),
                            CallKind::WebSearch | CallKind::WebFetch => {
                                self.nested_web(kind, &value, part)
                            }
                        }
                    }
                    return;
                }
                // Code that only keeps the step list: Codex reports the list itself.
                if short == "exec" && only_plan_calls(&command) {
                    return;
                }
                if matches!(short, "exec" | "wait") {
                    // Wrapper code that could not be read literally is never shown.
                    self.add(TOOL_RUN, short, "", false);
                    return;
                }
                let text = if !command.is_empty() {
                    if short == "Bash"
                        && let Some(what) = map.get("description").and_then(Value::as_str)
                    {
                        self.note = plan::line(what);
                    }
                    command
                } else {
                    // Tools without a command (Read, Grep, Agent, ...): name plus its main argument.
                    let hint = [
                        "file_path",
                        "path",
                        "pattern",
                        "query",
                        "url",
                        "description",
                        "subagent_type",
                    ]
                    .iter()
                    .find_map(|key| map.get(*key).and_then(Value::as_str))
                    .unwrap_or("");
                    format!("{name} {hint}").trim().to_owned()
                };
                self.add("command", &text, "", false);
                self.note.clear();
            }
        }
    }
}

/// Turn parsed records into redacted conversation events.
pub fn json_events(items: &[(u64, Value)]) -> Vec<ChatEvent> {
    parse_events(items, Mode::Page)
}

fn body_hash(safe: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(safe.as_bytes()))
}

/// Read one bounded chunk of the same redacted record previously returned by /events.
pub fn reply_chunk(
    path: &Path,
    offset: u64,
    index: usize,
    hash: &str,
    start: usize,
) -> Option<Value> {
    use std::sync::{Arc, Mutex};
    // Redacting a multi-megabyte record on every 64 KiB phone request would
    // make reading the whole reply quadratic. Retain at most one verified body.
    #[derive(PartialEq)]
    struct Key {
        path: std::path::PathBuf,
        identity: Option<(u64, u64)>,
        len: u64,
        modified: Option<std::time::SystemTime>,
        offset: u64,
        index: usize,
        hash: String,
        redacted: bool,
    }
    static LAST: Mutex<Option<(Key, Arc<String>)>> = Mutex::new(None);
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let key = Key {
        path: path.to_owned(),
        identity: super::tokens::file_identity(&meta),
        len: meta.len(),
        modified: meta.modified().ok(),
        offset,
        index,
        hash: hash.to_owned(),
        redacted: super::redact::is_enabled(),
    };
    let saved = LAST
        .lock()
        .ok()?
        .as_ref()
        .filter(|(k, _)| *k == key)
        .map(|(_, text)| Arc::clone(text));
    let text = match saved {
        Some(text) => text,
        None => {
            let text = Arc::new(read_reply(file, offset, index, hash)?);
            if super::redact::is_enabled() != key.redacted {
                return None;
            }
            *LAST.lock().ok()? = Some((key, Arc::clone(&text)));
            text
        }
    };
    let rest = text.get(start..)?;
    let mut end = rest.len().min(64 * 1024);
    while !rest.is_char_boundary(end) {
        end -= 1;
    }
    Some(
        serde_json::json!({"text": &rest[..end], "next": (end < rest.len()).then_some(start + end)}),
    )
}

fn read_reply(mut file: File, offset: u64, index: usize, hash: &str) -> Option<String> {
    use std::io::{BufRead, BufReader};
    file.seek(SeekFrom::Start(offset.saturating_sub(1))).ok()?;
    let mut reader = BufReader::new(file);
    if offset > 0 {
        if reader.fill_buf().ok()?.first() != Some(&b'\n') {
            return None;
        }
        reader.consume(1);
    }
    let mut bytes = Vec::new();
    reader
        .take(MAX_RECORD_BYTES as u64)
        .read_until(b'\n', &mut bytes)
        .ok()?;
    if bytes.last() != Some(&b'\n') {
        return None;
    }
    let record = serde_json::from_slice(&bytes).ok()?;
    let event = parse_events(&[(offset, record)], Mode::Reply)
        .into_iter()
        .nth(index)?;
    if event.kind != "assistant" || body_hash(&event.text) != hash {
        return None;
    }
    Some(event.text)
}

/// Codex writes the same message in two record shapes. Keep the raw text for
/// matching: two distinct secrets may redact to the same visible string.
fn mirror_of(record: &Value) -> Option<(&'static str, String)> {
    let payload = record.get("payload").filter(|p| p.is_object())?;
    match record["type"].as_str()? {
        "response_item" if matches!(payload["role"].as_str(), Some("user" | "assistant")) => {
            Some((
                "response_item",
                payload.get("content").map(text_content).unwrap_or_default(),
            ))
        }
        "event_msg"
            if matches!(
                payload["type"].as_str(),
                Some("user_message" | "agent_message")
            ) =>
        {
            Some((
                "event_msg",
                payload.get("message").map(display).unwrap_or_default(),
            ))
        }
        _ => None,
    }
}

/// Finds the key the transcript view shows a message under, for a reader that goes through
/// the records in order: the second copy of a Codex message is shown at the first.
#[derive(Default)]
pub(crate) struct MessageKeys {
    previous: Option<(&'static str, String, u64)>,
}

impl MessageKeys {
    /// Whether a line that holds no message to search has to be parsed for [`Self::see`].
    pub(crate) fn wants(line: &str) -> bool {
        line.contains("\"user_message\"") || line.contains("\"agent_message\"")
    }

    /// A line that is not parsed. After a call the next copy counts as a new message.
    pub(crate) fn skip(&mut self, line: &str) {
        if line.contains("\"turn_aborted\"")
            || line.contains("\"response_item\"") && line.contains("_call")
        {
            self.previous = None;
        }
    }

    /// Where the message of this record is shown. [`Self::skip`] for a parsed one that is a
    /// call: the text of a message may name one.
    pub(crate) fn see(&mut self, offset: u64, record: &Value) -> u64 {
        let Some((shape, raw)) = mirror_of(record) else {
            let kind = record["payload"]["type"].as_str().unwrap_or("");
            if kind == "turn_aborted" || kind.ends_with("_call") || kind.ends_with("_call_output") {
                self.previous = None;
            }
            return offset;
        };
        match self.previous.take() {
            Some((before, text, at)) if before != shape && text == raw => at,
            _ => {
                self.previous = Some((shape, raw, offset));
                offset
            }
        }
    }
}

/// The key of the message by `role` in a record that is shown at `offset`.
pub(crate) fn message_key(offset: u64, record: &Value, role: &str) -> Option<String> {
    let events = json_events(std::slice::from_ref(&(offset, record.clone())));
    events.iter().find(|e| e.kind == role).map(ChatEvent::key)
}

/// Emit a Claude user text: a recorded stop becomes an `interrupted` marker, never a
/// message the person wrote.
fn claude_user_text(emit: &mut Emitter, text: &str) {
    if text.contains("<bash-input>") {
        // `!` shell commands sent with (or as) the message: command cards with their
        // output, then whatever the person wrote around them.
        let (runs, words) = crate::sessions::split_shell_runs(text);
        for (n, run) in runs.iter().enumerate() {
            emit.tool_use_id = format!("bash-input:{}:{n}", emit.offset);
            emit.tool("Bash", &serde_json::json!({ "command": run.command }));
            emit.tool_use_id = format!("bash-input:{}:{n}", emit.offset);
            emit.add("result", &run.output, "", run.failed);
        }
        emit.tool_use_id.clear();
        if !words.is_empty() {
            emit.add("user", &words, "", false);
        }
        return;
    }
    match crate::sessions::after_interruption(text) {
        Some(rest) => {
            emit.add("interrupted", "", "", false);
            emit.add("user", rest, "", false);
        }
        None => emit.add("user", text, "", false),
    }
}

/// The text inside the first `<name>...</name>` of `text`.
fn tag_body<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&format!("</{name}>"))?;
    Some(&text[start..start + end])
}

/// Remove `<tag ...>...</tag>` blocks (an unclosed one runs to the end).
fn strip_block(text: &str, open: &str, close: &str) -> String {
    let mut s = text.to_owned();
    while let Some(start) = s.find(open) {
        match s[start..].find(close) {
            Some(rel) => s.replace_range(start..start + rel + close.len(), ""),
            None => s.truncate(start),
        }
    }
    s
}

/// Tool result text without Claude Code's notes to the model: a refused or stopped
/// call keeps only what the person said, error wrappers and reminders are dropped.
fn claude_result_text(text: &str) -> String {
    let t = text.trim_start();
    if t.starts_with("The user doesn't want to proceed with this tool use")
        || t.starts_with("The user doesn't want to take this action right now")
    {
        return t
            .split_once("the user said:")
            .map(|(_, said)| said.trim().to_owned())
            .unwrap_or_default();
    }
    let s = strip_block(text, "<system-reminder>", "</system-reminder>");
    let s = s
        .replace("<tool_use_error>", "")
        .replace("</tool_use_error>", "")
        .replace("<persisted-output>", "")
        .replace("</persisted-output>", "");
    // A notice to the model that the next lines were written by other people.
    let s = match s
        .trim_start()
        .strip_prefix("<artifact-content-authored-by-others/>")
    {
        Some(rest) => {
            let rest = rest.trim_start();
            match rest.split_once('\n') {
                Some((first, after)) if first.contains("as data, not instructions") => {
                    after.to_owned()
                }
                _ => rest.to_owned(),
            }
        }
        None => s,
    };
    s.trim().to_owned()
}

/// Question tools whose result is the person's answer.
const QUESTION_TOOLS: [&str; 2] = ["AskUserQuestion", "request_user_input"];

/// The person's answer in a question tool's result, as they would have typed it:
/// Claude's `"question"="answer"` list or Codex's `{"answers":{id:{"answers":[..]}}}`.
fn question_answer(text: &str) -> Option<String> {
    let mut picked: Vec<String> = Vec::new();
    if let Ok(value) = serde_json::from_str::<Value>(text.trim()) {
        if let Some(map) = value.get("answers").and_then(Value::as_object) {
            for entry in map.values() {
                let list = entry.get("answers").unwrap_or(entry);
                match list {
                    Value::Array(items) => {
                        picked.extend(items.iter().filter_map(Value::as_str).map(str::to_owned))
                    }
                    Value::String(one) => picked.push(one.clone()),
                    _ => {}
                }
            }
        }
    } else if let Some(rest) = text.split_once("answered your question").map(|(_, r)| r) {
        static PAIR: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#""((?:[^"\\]|\\.)*)"="((?:[^"\\]|\\.)*)""#).unwrap());
        picked.extend(PAIR.captures_iter(rest).map(|c| c[2].to_owned()));
    }
    let picked: Vec<_> = picked
        .into_iter()
        .map(|a| a.trim().to_owned())
        .filter(|a| !a.is_empty())
        .collect();
    (!picked.is_empty()).then(|| picked.join("\n"))
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Page,
    Reply,
    Export,
}

fn parse_events(items: &[(u64, Value)], mode: Mode) -> Vec<ChatEvent> {
    let mut parser = EventParser::default();
    for (offset, record) in items {
        parser.push(*offset, record, mode);
    }
    parser.events
}

#[derive(Default)]
struct EventParser {
    events: Vec<ChatEvent>,
    turn_id: Option<String>,
    previous_mirror: Option<(&'static str, String)>,
    // Calls of a question tool: their result is shown as the person's answer.
    questions: std::collections::HashSet<String>,
    // Calls that only keep the step list, by their id: shown only when they fail. The
    // change is made once the result is there.
    plans: std::collections::HashMap<String, (String, Option<PlanChange>)>,
    labels: Option<String>,
}

impl EventParser {
    /// The result of such a call. False when it answers another one.
    fn plan_result(
        &mut self,
        emit: &mut Emitter,
        told: Option<PlanChange>,
        text: &str,
        failed: bool,
    ) -> bool {
        let held = self.plans.remove(&emit.tool_use_id);
        if held.is_none() && told.is_none() {
            return false;
        }
        let (name, change) = held.unwrap_or_default();
        if !failed {
            if let Some(change) = change.or(told) {
                emit.plan(change);
            }
        } else if !name.is_empty() {
            emit.add("command", &name, "", false);
            emit.add("result", text, "", true);
        }
        true
    }

    /// Take a call that only keeps the step list. False when it is to be shown.
    fn plan_call(&mut self, emit: &mut Emitter, name: &str, args: &Value) -> bool {
        if emit.tool_use_id.is_empty() {
            return false;
        }
        let parsed = args.as_str().and_then(|s| serde_json::from_str(s).ok());
        let map = parsed.as_ref().unwrap_or(args).as_object();
        let held = match map {
            Some(map) if plan::is_plan_call(name, map) => plan::change(name, map),
            // Written out in the code, the list can be read from it.
            None if name == "exec" && args.as_str().is_some_and(only_plan_calls) => {
                emit.tool(name, args);
                None
            }
            _ => return false,
        };
        self.plans
            .insert(emit.tool_use_id.clone(), (name.to_owned(), held));
        true
    }

    fn append_labels(&mut self) {
        if let Some(labels) = self.labels.take()
            && let Some(last) = self.events.last_mut()
        {
            last.text.push('\n');
            last.text.push_str(&labels);
        }
    }

    fn push(&mut self, offset: u64, record: &Value, mode: Mode) {
        let mut content = None;
        let mut emit = Emitter {
            mode,
            offset,
            timestamp: record
                .get("timestamp")
                .or_else(|| record.get("created_at"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            tool: String::new(),
            tool_use_id: String::new(),
            note: String::new(),
            out: Vec::new(),
        };
        let record_type = record.get("type").and_then(Value::as_str).unwrap_or("");
        let payload = record.get("payload").filter(|p| p.is_object());
        // Antigravity steps carry `step_index` and an uppercase `type`; Claude and
        // Codex records never have that field.
        let antigravity = record.get("step_index").is_some();
        if record_type == "turn_context" {
            self.turn_id = record
                .pointer("/payload/turn_id")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        match (record_type, payload) {
            _ if antigravity => antigravity_record(&mut emit, record_type, record),
            ("response_item", Some(payload)) => {
                emit.tool_use_id = payload
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                match payload.get("type").and_then(Value::as_str).unwrap_or("") {
                    "web_search_call" => emit.codex_web(payload, web_status(payload, "done")),
                    "message" => {
                        let role = match payload.get("role").and_then(Value::as_str) {
                            Some("user") => Some("user"),
                            Some("assistant") => Some("assistant"),
                            _ => None,
                        };
                        if let Some(role) = role {
                            content = Some((role, &payload["content"]));
                            let text = payload.get("content").map(text_content).unwrap_or_default();
                            emit.add(role, &text, "", false);
                        }
                    }
                    "function_call" | "custom_tool_call" => {
                        let name = payload
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        let empty = Value::Object(Default::default());
                        let args = payload
                            .get("arguments")
                            .or_else(|| payload.get("input"))
                            .unwrap_or(&empty);
                        if QUESTION_TOOLS.contains(&name) && !emit.tool_use_id.is_empty() {
                            self.questions.insert(emit.tool_use_id.clone());
                        }
                        if !self.plan_call(&mut emit, name, args) {
                            emit.tool(name, args);
                        }
                    }
                    "function_call_output" | "custom_tool_call_output" => {
                        let raw = payload
                            .get("output")
                            .cloned()
                            .unwrap_or(Value::String(String::new()));
                        let (output, text) = match &raw {
                            Value::String(s) => (s.clone(), result_text(s)),
                            other => (other.to_string(), result_text_value(other)),
                        };
                        let (text, refused) = codex_result_text(&text);
                        if self.questions.remove(&emit.tool_use_id)
                            && let Some(answer) = question_answer(&output)
                        {
                            emit.add("result", "", "", false);
                            emit.add("user", &answer, "", false);
                        } else {
                            let failed =
                                refused || codex_failed(&raw, 0) || CODEX_FAILED.is_match(&output);
                            if !self.plan_result(&mut emit, None, &text, failed) {
                                emit.add("result", &text, "", failed);
                            }
                        }
                    }
                    _ => {}
                }
            }
            ("event_msg", Some(payload)) => {
                let role = match payload.get("type").and_then(Value::as_str) {
                    Some("web_search_begin") => {
                        emit.codex_web(payload, "running");
                        None
                    }
                    Some("web_search_end") => {
                        emit.codex_web(payload, web_status(payload, "done"));
                        None
                    }
                    Some("turn_aborted") => {
                        emit.add("interrupted", "", "", false);
                        if let Some(event) = emit.out.last_mut() {
                            event.turn_id = payload["turn_id"]
                                .as_str()
                                .or(self.turn_id.as_deref())
                                .map(str::to_owned);
                        }
                        None
                    }
                    // A turn that failed (signed out, a usage limit) says so only here. An
                    // earlier turn can still end after the next one began.
                    Some("task_complete" | "turn_complete") => {
                        let ended = payload["turn_id"].as_str();
                        let stale = ended
                            .zip(self.turn_id.as_deref())
                            .is_some_and(|(ended, current)| ended != current);
                        if let Some(why) = payload.pointer("/error/message").and_then(Value::as_str)
                            && !stale
                        {
                            // An id of its own: not the result of a command left unanswered.
                            emit.tool_use_id = format!("turn:{}", ended.unwrap_or_default());
                            emit.add("result", why, "", true);
                            emit.tool_use_id.clear();
                        }
                        None
                    }
                    Some("user_message") => Some("user"),
                    Some("agent_message") => Some("assistant"),
                    _ => None,
                };
                if let Some(role) = role {
                    let text = payload.get("message").map(display).unwrap_or_default();
                    emit.add(role, &text, "", false);
                }
            }
            // Claude Code records a message the person sent while a turn ran as a
            // queued command (not a `user` record). Task notifications and messages
            // from peer agents or a coordinator are not the person's.
            ("attachment", _) if is_typed_mid_turn(record) => {
                content = Some(("user", &record["attachment"]["prompt"]));
                let text = record
                    .pointer("/attachment/prompt")
                    .map(text_content)
                    .unwrap_or_default();
                claude_user_text(&mut emit, &text);
                for event in &mut emit.out {
                    event.mid_turn = event.kind == "user";
                }
            }
            // The summary Claude Code writes after compacting is for the model.
            ("user", _) if truthy(record.get("isCompactSummary")).is_some() => {}
            ("user" | "assistant", _) if !truthy(record.get("isMeta")).is_some() => {
                let role = if record_type == "user" {
                    "user"
                } else {
                    "assistant"
                };
                let Some(message) = record.get("message").filter(|m| m.is_object()) else {
                    return;
                };
                match message.get("content") {
                    Some(Value::String(text)) => {
                        if role == "user" {
                            claude_user_text(&mut emit, text);
                        } else {
                            emit.add(role, text, "", false);
                        }
                        if let Some(event) = emit.out.first_mut() {
                            event.message_id = message["id"].as_str().map(|m| format!("{m}:0"));
                        }
                    }
                    Some(Value::Array(blocks)) => {
                        content = Some((role, &message["content"]));
                        for (block_index, block) in blocks.iter().enumerate() {
                            emit.tool_use_id.clear();
                            match block.get("type").and_then(Value::as_str) {
                                Some("text") => {
                                    let text =
                                        block.get("text").and_then(Value::as_str).unwrap_or("");
                                    let before = emit.out.len();
                                    if role == "user" {
                                        claude_user_text(&mut emit, text);
                                    } else {
                                        emit.add(role, text, "", false);
                                    }
                                    if let Some(event) = emit.out.get_mut(before) {
                                        event.message_id = message["id"]
                                            .as_str()
                                            .map(|m| format!("{m}:{block_index}"));
                                    }
                                }
                                Some("tool_use" | "server_tool_use") => {
                                    emit.tool_use_id = block
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_owned();
                                    let name =
                                        block.get("name").and_then(Value::as_str).unwrap_or("tool");
                                    if QUESTION_TOOLS.contains(&name)
                                        && !emit.tool_use_id.is_empty()
                                    {
                                        self.questions.insert(emit.tool_use_id.clone());
                                    }
                                    let empty = Value::Object(Default::default());
                                    let input = block.get("input").unwrap_or(&empty);
                                    if !self.plan_call(&mut emit, name, input) {
                                        emit.tool(name, input);
                                    }
                                }
                                Some(
                                    "tool_result"
                                    | "web_search_tool_result"
                                    | "web_fetch_tool_result",
                                ) => {
                                    emit.tool_use_id = block
                                        .get("tool_use_id")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_owned();
                                    let text = claude_result_text(
                                        &block.get("content").map(text_content).unwrap_or_default(),
                                    );
                                    let failed = truthy(block.get("is_error")).is_some()
                                        || matches!(
                                            block.pointer("/content/type").and_then(Value::as_str),
                                            Some(
                                                "web_search_tool_result_error"
                                                    | "web_fetch_tool_result_error"
                                            )
                                        );
                                    let told = plan::from_result(record.get("toolUseResult"));
                                    if self.plan_result(&mut emit, told, &text, failed) {
                                        continue;
                                    }
                                    match self
                                        .questions
                                        .remove(&emit.tool_use_id)
                                        .then(|| question_answer(&text))
                                        .flatten()
                                        .filter(|_| !failed)
                                    {
                                        // The person's answer to the agent's question.
                                        Some(answer) => {
                                            emit.add("result", "", "", false);
                                            emit.add("user", &answer, "", false);
                                        }
                                        None => emit.add("result", &text, "", failed),
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        let mirror = mirror_of(record);
        let duplicate = match (&self.previous_mirror, &mirror) {
            (Some((before, raw)), Some((after, next))) => before != after && raw == next,
            _ => false,
        };
        let has_output = !emit.out.is_empty();
        for mut event in emit.out.drain(..) {
            // Byte offsets can move when agy rewrites an earlier record.
            // Preserve the provider step on every event, including USER_INPUT
            // and results, so the send cursor has a stable identity.
            if antigravity {
                event.step_index = record["step_index"].as_u64();
            }
            if event.kind == "assistant" {
                if antigravity {
                    event.message_id = record["messageId"]
                        .as_str()
                        .or(record["message_id"].as_str())
                        .map(str::to_owned);
                } else if let Some(p) = payload {
                    event.message_id = p["id"]
                        .as_str()
                        .or(p["item_id"].as_str())
                        .map(str::to_owned);
                    event.turn_id = p["turn_id"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| self.turn_id.clone());
                }
            }
            if duplicate
                && self.events.last().is_some_and(|previous| {
                    previous.kind == event.kind && previous.text == event.text
                })
            {
                let previous = self.events.last_mut().unwrap();
                if previous.message_id.is_none() {
                    previous.message_id = event.message_id;
                }
                if previous.turn_id.is_none() {
                    previous.turn_id = event.turn_id;
                }
                continue;
            }
            self.append_labels();
            self.events.push(event);
        }
        if mode == Mode::Export
            && let Some((role, content)) = content
            && let Some(labels) = super::export::attachments(content)
        {
            if self
                .events
                .last()
                .is_some_and(|e| e.kind == role && (e.offset == offset || duplicate))
            {
                // Appending now would break the comparison with the next Codex mirror.
                self.labels = Some(labels);
            } else {
                emit.add(role, &labels, "", false);
                self.append_labels();
                self.events.extend(emit.out);
            }
        }
        if has_output || mirror.is_some() {
            self.previous_mirror = if duplicate { None } else { mirror };
        }
    }
}

/// Scan a fixed snapshot in order, retaining only the possible Codex mirror
/// and outstanding question ids between records. Report gaps to the exporter.
pub(super) fn export_events(
    path: &Path,
    mut visit: impl FnMut(ChatEvent) -> std::io::Result<()>,
) -> std::io::Result<bool> {
    let Ok(file) = File::open(path) else {
        return Ok(false);
    };
    let size = file.metadata()?.len();
    let mut reader = std::io::BufReader::new(file.take(size));
    let mut parser = EventParser::default();
    let mut line = Vec::new();
    let mut offset = 0;
    let mut complete = true;
    while let Ok(Some(found)) = read_line_capped(&mut reader, &mut line, MAX_RECORD_BYTES) {
        let start = offset;
        match found {
            CappedLine::Complete(n) => offset += n as u64,
            CappedLine::Oversized(n) => {
                offset += n as u64;
                complete = false;
                continue;
            }
            CappedLine::Partial { .. } => break,
        }
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            complete = false;
            continue;
        };
        if !record.is_object() {
            complete = false;
            continue;
        }
        parser.push(start, &record, Mode::Export);
        let mut ready = parser.events.len();
        if parser.previous_mirror.is_some() {
            ready = ready.saturating_sub(1);
        } else {
            parser.append_labels();
        }
        for event in parser.events.drain(..ready) {
            visit(event)?;
        }
    }
    parser.append_labels();
    for event in parser.events {
        visit(event)?;
    }
    Ok(complete && offset == size)
}

/// Antigravity tool calls whose only effect is the app's own progress UI.
pub const AGY_NOISE_TOOLS: [&str; 2] = ["update_focus", "update_steps"];

/// Antigravity tool arguments are JSON-encoded strings (`{"Path": "\"/a/b\""}`):
/// decode each value, keeping the raw string when it is not JSON.
pub fn agy_args(args: Option<&Value>) -> serde_json::Map<String, Value> {
    let Some(map) = args.and_then(Value::as_object) else {
        return serde_json::Map::new();
    };
    map.iter()
        .map(|(key, value)| {
            let decoded = match value {
                Value::String(raw) => serde_json::from_str::<Value>(raw)
                    .unwrap_or_else(|_| Value::String(raw.clone())),
                other => other.clone(),
            };
            (key.clone(), decoded)
        })
        .collect()
}

/// Questions of an `ask_question` call as plain text (question, then its options).
pub fn agy_questions(args: &serde_json::Map<String, Value>) -> String {
    let Some(Value::Array(questions)) = args.get("questions") else {
        return String::new();
    };
    let mut lines = Vec::new();
    for q in questions {
        if let Some(text) = q.get("question").and_then(Value::as_str) {
            lines.push(text.to_owned());
        }
        if let Some(Value::Array(options)) = q.get("options") {
            lines.extend(
                options
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|o| format!("- {o}")),
            );
        }
    }
    lines.join("\n")
}

/// Tool output without the "Created At: / Completed At:" header lines the app adds.
/// An Antigravity result as the person should read it, and whether it reports a
/// failure: the command's output without the exit-code and "Command output:" lines
/// (a non-zero exit marks it failed), a browser step as its intent (and error)
/// instead of the raw step JSON, and a step error without its "Encountered error"
/// preamble.
fn agy_result_view(body: &str) -> (String, bool) {
    if let Some(rest) = body.strip_prefix("Command exited with code ") {
        let (code, rest) = rest.split_once('.').unwrap_or((rest, ""));
        let rest = rest.trim_start();
        let output = rest.strip_prefix("Command output:").unwrap_or(rest);
        return (output.trim_matches('\n').to_owned(), code.trim() != "0");
    }
    if let Some(rest) = body.strip_prefix("Encountered error in step execution:") {
        return (rest.trim().to_owned(), true);
    }
    if body.starts_with("[Browser Step")
        && let Some(step) = body
            .lines()
            .nth(1)
            .and_then(|line| serde_json::from_str::<Value>(line).ok())
    {
        let ok = step["ok"].as_bool() != Some(false);
        let mut text = step["intent"].as_str().unwrap_or("").to_owned();
        if let Some(message) = step.pointer("/error/message").and_then(Value::as_str) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(message);
        }
        return (text, !ok);
    }
    (body.to_owned(), false)
}

pub fn agy_result_text(content: &str) -> String {
    content
        .lines()
        .skip_while(|l| l.starts_with("Created At:") || l.starts_with("Completed At:"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

/// An answer with the path of each page it embeds (`<agent-embed src="file:///…">`), which
/// only Antigravity's own app can draw.
fn agy_embeds(text: &str) -> String {
    const OPEN: &str = "<agent-embed src=\"";
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(OPEN) {
        let Some((src, tail)) = after.split_once("\">") else {
            break;
        };
        let path = reqwest::Url::parse(src)
            .ok()
            .filter(|url| url.scheme() == "file")
            .and_then(|url| url.to_file_path().ok());
        let shown = path.map_or_else(|| src.to_owned(), |path| path.display().to_string());
        out.push_str(before);
        out.push_str(&format!("`{shown}`"));
        rest = tail
            .trim_start()
            .strip_prefix("</agent-embed>")
            .unwrap_or(tail);
    }
    out + rest
}

fn antigravity_record(emit: &mut Emitter, record_type: &str, record: &Value) {
    let text = |key: &str| record.get(key).and_then(Value::as_str).unwrap_or("");
    match record_type {
        "USER_INPUT" => emit.add("user", text("content"), "", false),
        "PLANNER_RESPONSE" => {
            emit.add("assistant", &agy_embeds(text("content")), "", false);
            for (index, call) in record
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let name = call.get("name").and_then(Value::as_str).unwrap_or("tool");
                let args = agy_args(call.get("args"));
                if let Some(change) = plan::change(name, &args) {
                    emit.plan(change);
                    continue;
                }
                if AGY_NOISE_TOOLS.contains(&name) {
                    continue;
                }
                let arg = |key: &str| args.get(key).map(display).unwrap_or_default();
                emit.tool = name.to_owned();
                emit.tool_use_id = call_id(call).unwrap_or("").to_owned();
                if let Some(kind) = web_kind(name) {
                    // Older agy trajectories omit call ids. The step and call
                    // position identify re-logged snapshots of the same call.
                    if emit.tool_use_id.is_empty() {
                        emit.tool_use_id = format!("agy:{}:{index}", record["step_index"]);
                    }
                    emit.web(kind, &Value::Object(args), web_status(call, "running"));
                    emit.tool.clear();
                    emit.tool_use_id.clear();
                    continue;
                }
                match name {
                    "run_command" => emit.add("command", &arg("CommandLine"), "", false),
                    "write_file" => {
                        let body = arg("Content")
                            .lines()
                            .map(|l| format!("+{l}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        emit.add("diff", &body, &arg("Path"), false);
                    }
                    "edit_file" => {
                        let body = arg("Target")
                            .lines()
                            .map(|l| format!("-{l}"))
                            .chain(arg("Replacement").lines().map(|l| format!("+{l}")))
                            .collect::<Vec<_>>()
                            .join("\n");
                        emit.add("diff", &body, &arg("Path"), false);
                    }
                    // The question is what the person has to answer: show it as a message.
                    "ask_question" => emit.add("assistant", &agy_questions(&args), "", false),
                    _ => emit.add(TOOL_RUN, name, &arg("Path"), false),
                }
                emit.tool.clear();
                emit.tool_use_id.clear();
            }
        }
        "GENERIC" => {
            emit.tool_use_id = call_id(record).unwrap_or("").to_owned();
            // A progress update with an explicit id is not a completed result.
            if web_status(record, "done") == "running" {
                return;
            }
            let error = text("error");
            let mut body = agy_result_text(text("content"));
            if body.is_empty() {
                body = error.to_owned();
            }
            // Progress-UI calls answer a bare "OK"; it says nothing on the card.
            if body == "OK" && emit.tool_use_id.is_empty() {
                return;
            }
            let (body, stepped_failed) = agy_result_view(&body);
            let failed =
                web_status(record, "done") == "failed" || !error.is_empty() || stepped_failed;
            emit.add("result", &body, "", failed);
        }
        "ERROR_MESSAGE" => emit.add("result", text("error"), "", true),
        _ => {}
    }
}

/// Events from a plain Codex stdout log (`user` / `codex` / `exec` marker lines).
///
/// A quoted value or PEM block may span command/result boundaries, or even
/// contain lines such as "codex". Everything is masked before ANY log marker
/// is interpreted, while line slots and byte offsets stay intact.
pub fn plain_events(data: &[u8], start: u64) -> Vec<ChatEvent> {
    let raw_lines: Vec<&[u8]> = data.split_inclusive(|b| *b == b'\n').collect();
    let text = raw_lines
        .iter()
        .map(|raw| {
            String::from_utf8_lossy(raw)
                .trim_end_matches(['\r', '\n'])
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let safe = redact_preserving_lines(&text);
    let safe_lines: Vec<&str> = safe.split('\n').collect();

    let mut result: Vec<ChatEvent> = Vec::new();
    let mut mode: &'static str = "";
    let mut body: Vec<&str> = Vec::new();
    let mut offset = start;
    let mut cursor = start;

    fn flush(result: &mut Vec<ChatEvent>, mode: &'static str, body: &[&str], offset: u64) {
        if body.is_empty() || mode.is_empty() {
            return;
        }
        let text = redact(body.join("\n").trim());
        if text.is_empty() {
            return;
        }
        let failed = mode == "result" && PLAIN_FAILED.is_match(&text);
        result.push(ChatEvent {
            offset,
            index: 0,
            kind: mode,
            text,
            file: String::new(),
            failed,
            timestamp: String::new(),
            tool: String::new(),
            tool_use_id: String::new(),
            web: None,
            plan: None,
            note: String::new(),
            mid_turn: false,
            truncated: false,
            message_id: None,
            step_index: None,
            turn_id: None,
            body_hash: None,
        });
    }

    for (raw, line) in raw_lines.iter().zip(safe_lines.iter().copied()) {
        let stripped = line.trim();
        let is_patch_start = [
            "diff --git ",
            "*** Begin Patch",
            "*** Update File:",
            "*** Add File:",
            "*** Delete File:",
        ]
        .iter()
        .any(|p| line.starts_with(p));
        if matches!(
            stripped,
            "user" | "codex" | "exec" | "thinking" | "tokens used" | "file update"
        ) {
            flush(&mut result, mode, &body, offset);
            mode = match stripped {
                "user" => "user",
                "codex" => "assistant",
                "exec" => "command",
                "file update" => "diff",
                _ => "",
            };
            body.clear();
            offset = cursor;
        } else if mode == "command" && !body.is_empty() {
            flush(&mut result, mode, &body, offset);
            mode = "result";
            body = vec![line];
            offset = cursor;
        } else if is_patch_start && mode != "diff" {
            flush(&mut result, mode, &body, offset);
            mode = "diff";
            body = vec![line];
            offset = cursor;
        } else if !mode.is_empty() {
            body.push(line);
        }
        cursor += raw.len() as u64;
    }
    flush(&mut result, mode, &body, offset);
    result
}

/// Compact card feed (newest `limit` lines) from conversation events.
pub fn feed(events: &[ChatEvent], limit: usize) -> Vec<EventLine> {
    // From the newest back: older events would only be masked again to be dropped.
    let mut newest: Vec<EventLine> = Vec::new();
    for event in events.iter().rev() {
        if newest.len() >= limit {
            break;
        }
        newest.extend(feed_lines(event).into_iter().rev());
    }
    newest.truncate(limit);
    newest.reverse();
    newest
}

fn feed_lines(event: &ChatEvent) -> Vec<EventLine> {
    let mut lines: Vec<EventLine> = Vec::new();
    match event.kind {
        "diff" => {
            if !event.file.is_empty() {
                let file = summary(&event.file, 80);
                lines.push(EventLine {
                    text: file.clone(),
                    kind: "file",
                    file: file.clone(),
                });
                for line in event
                    .text
                    .lines()
                    .filter(|l| l.starts_with('+') || l.starts_with('-'))
                {
                    lines.push(EventLine {
                        text: summary(line, 80),
                        kind: if line.starts_with('+') {
                            "add"
                        } else {
                            "remove"
                        },
                        file: file.clone(),
                    });
                }
            } else {
                // apply_patch body: "*** Update File: x" headers followed by +/- hunks.
                let mut current = String::new();
                for line in event.text.lines() {
                    if let Some(file) = patch_files(line).into_iter().next() {
                        current = summary(&file, 80);
                        lines.push(EventLine {
                            text: current.clone(),
                            kind: "file",
                            file: current.clone(),
                        });
                    } else if !current.is_empty()
                        && (line.starts_with('+') || line.starts_with('-'))
                        && !line.starts_with("+++ ")
                        && !line.starts_with("--- ")
                    {
                        lines.push(EventLine {
                            text: summary(line, 80),
                            kind: if line.starts_with('+') {
                                "add"
                            } else {
                                "remove"
                            },
                            file: current.clone(),
                        });
                    }
                }
            }
        }
        "tool" => lines.push(EventLine {
            text: summary(
                if event.text.is_empty() {
                    &event.tool
                } else {
                    &event.text
                },
                80,
            ),
            kind: "tool",
            file: String::new(),
        }),
        "command" | "result" | "assistant" => {
            let kind = if event.kind == "assistant" {
                "message"
            } else {
                event.kind
            };
            let clean = redact(&event.text);
            let Some(first) = clean.trim().lines().next().filter(|l| !l.is_empty()) else {
                return lines;
            };
            let prefix = if kind == "command" { "$ " } else { "" };
            lines.push(EventLine {
                text: summary(&format!("{prefix}{first}"), 80),
                kind,
                file: String::new(),
            });
        }
        _ => {}
    }
    lines
}

/// Head (first 64 KiB) plus tail (last 192 KiB) records of a JSONL file.
/// Unfinished trailing records are never parsed while a writer is appending.
pub fn bounded_records(path: &Path) -> std::io::Result<Vec<(u64, Value)>> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    bounded_records_at_size(&mut file, size)
}

pub(super) fn bounded_records_at_size(
    file: &mut File,
    size: u64,
) -> std::io::Result<Vec<(u64, Value)>> {
    bounded_records_with_gap(file, size).map(|(records, _)| records)
}

/// Records with their byte offsets.
type Records = Vec<(u64, Value)>;

/// Head plus tail records, and the offset of the first tail record when the
/// middle of the file was skipped (records before it may have settled there).
pub(super) fn bounded_records_with_gap(
    file: &mut File,
    size: u64,
) -> std::io::Result<(Records, Option<u64>)> {
    let mut head = vec![0u8; HEAD_BYTES.min(size) as usize];
    file.rewind()?;
    file.read_exact(&mut head)?;
    let head = complete_json_lines(&head);
    let head_end = head.len() as u64;
    let mut out = records(head, 0);
    if size <= HEAD_BYTES {
        return Ok((out, None));
    }
    // The tail must hold some of the conversation itself: one huge record (an
    // attachment, a long tool result) followed by metadata lines can fill the
    // window, and the turn's last answer would then be missed. Grow it until
    // a conversation record shows up (or 4 MiB).
    let mut window = TAIL_BYTES;
    let mut buf = Vec::new();
    loop {
        let (start, slice) = read_window(file, head_end, size, window, &mut buf)?;
        let tail = records(complete_json_lines(slice), start);
        let done = window >= MAX_TAIL_BYTES
            || size.saturating_sub(window) <= head_end
            || tail.iter().any(|(_, r)| is_conversation(r));
        if done {
            out.extend(tail);
            return Ok((out, (start > head_end).then_some(start)));
        }
        window = (window * 4).min(MAX_TAIL_BYTES);
    }
}

const MAX_TAIL_BYTES: u64 = 4 * 1024 * 1024;

/// A record that tells where the turn stands: an assistant message, a real user
/// prompt (not a local command's echo), a compaction boundary (Claude), or a
/// response/event record (Codex).
fn is_conversation(r: &Value) -> bool {
    match r.get("type").and_then(Value::as_str) {
        Some("assistant" | "response_item" | "event_msg") => true,
        Some("user") => {
            let meta = r.get("isMeta").and_then(Value::as_bool) == Some(true);
            !meta
                && !r
                    .get("message")
                    .is_some_and(|m| super::status::is_local_echo(r, m))
        }
        Some("system") => r.get("subtype").and_then(Value::as_str) == Some("compact_boundary"),
        _ => false,
    }
}

fn complete_json_lines(data: &[u8]) -> &[u8] {
    let end = data.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    &data[..end]
}

/// Read up to the captured end, even if more data has arrived. Include one byte
/// before the window to tell a line boundary from the middle of a record.
fn read_window<'a>(
    file: &mut File,
    head_end: u64,
    size: u64,
    window: u64,
    buf: &'a mut Vec<u8>,
) -> std::io::Result<(u64, &'a [u8])> {
    let start = head_end.max(size.saturating_sub(window));
    let read_from = head_end.max(start.saturating_sub(1));
    file.seek(SeekFrom::Start(read_from))?;
    buf.clear();
    file.take(size - read_from).read_to_end(buf)?;
    let skip = if read_from < start {
        buf.iter()
            .position(|b| *b == b'\n')
            .map_or(buf.len(), |i| i + 1)
    } else {
        0
    };
    Ok((read_from + skip as u64, &buf[skip..]))
}

/// If a byte window starts on the second copy of a Codex mirrored message,
/// parsing it without its predecessor assigns it a different offset. Find
/// that predecessor, skipping metadata just as parse_events does. An alternating
/// chain of identical mirrors is paired from its start, hence the parity check.
/// Read backwards in bounded chunks (including a whole record when possible).
fn mirror_at_window_start(
    file: &mut File,
    offset: u64,
    items: &[(u64, Value)],
) -> std::io::Result<Option<(u64, Value)>> {
    if offset == 0 {
        return Ok(None);
    }
    let mut first = None;
    for item in items {
        if let Some(mirror) = mirror_of(&item.1) {
            first = Some(mirror);
            break;
        }
        if !json_events(std::slice::from_ref(item)).is_empty() {
            return Ok(None);
        }
    }
    let Some((mut shape, text)) = first else {
        return Ok(None);
    };
    let mut end = offset;
    let mut window = HEAD_BYTES;
    let mut buf = Vec::new();
    let mut seed = None;
    let mut odd = false;
    while end > 0 {
        let (start, slice) = read_window(file, 0, end, window, &mut buf)?;
        if start == end {
            if window < MAX_PAGE_WINDOW && end > window {
                window = (window * 2).min(MAX_PAGE_WINDOW);
                continue;
            }
            // A single oversized line is intentionally skipped by the reader.
            end = end.saturating_sub(window);
            window = HEAD_BYTES;
            continue;
        }
        for item in records(complete_json_lines(slice), start).into_iter().rev() {
            if let Some((previous_shape, previous_text)) = mirror_of(&item.1) {
                if previous_shape == shape || previous_text != text {
                    return Ok(if odd { seed } else { None });
                }
                if seed.is_none() {
                    seed = Some(item);
                }
                odd = !odd;
                shape = previous_shape;
            } else if !json_events(std::slice::from_ref(&item)).is_empty() {
                return Ok(if odd { seed } else { None });
            }
        }
        end = start;
        window = HEAD_BYTES;
    }
    Ok(if odd { seed } else { None })
}

/// Newest `limit` events of a transcript, reading backwards in growing windows
/// (2 MiB .. 16 MiB) instead of loading the whole file. Returns the events and
/// whether older ones exist.
pub fn read_last_events(
    path: &Path,
    jsonl: bool,
    limit: usize,
) -> std::io::Result<(Vec<ChatEvent>, bool)> {
    read_events_before(path, jsonl, limit, None)
}

/// One page of events: the newest `limit` events whose record starts before byte
/// `before` (`None` = the end of the file). Pass the `offset` of the first event of a
/// page as `before` to get the page above it. A record is never split across pages,
/// so a page can hold a few more than `limit` events.
pub fn read_events_before(
    path: &Path,
    jsonl: bool,
    limit: usize,
    before: Option<u64>,
) -> std::io::Result<(Vec<ChatEvent>, bool)> {
    read_events_page(path, jsonl, limit, before).map(|(events, older, _)| (events, older))
}

/// Select a suffix of whole records using both count and serialized byte budgets.
fn page_start(events: &[ChatEvent], limit: usize) -> std::io::Result<(usize, usize)> {
    // Select whole records backwards until this page reaches either budget.
    // Even if one record alone exceeds a budget, return it whole so its
    // byte-offset cursor can never lose the remaining events of that record.
    let mut skip = events.len();
    let mut bytes = 0usize;
    while skip > 0 && limit > 0 {
        let mut start = skip - 1;
        while start > 0 && events[start - 1].offset == events[skip - 1].offset {
            start -= 1;
        }
        let group_bytes = events[start..skip].iter().try_fold(0usize, |sum, event| {
            serde_json::to_vec(event)
                .map(|json| sum.saturating_add(json.len() + 1))
                .map_err(std::io::Error::other)
        })?;
        if skip < events.len() && bytes.saturating_add(group_bytes) > PAGE_JSON_BYTES {
            break;
        }
        skip = start;
        bytes = bytes.saturating_add(group_bytes);
        if events.len() - skip >= limit || bytes >= PAGE_JSON_BYTES {
            break;
        }
    }
    Ok((skip, bytes))
}

/// [`read_events_before`] plus the cursor for the page above, from the same read.
/// It is the first event's record; on a page without events (its window held only
/// records that show nothing), the first line boundary the window reached, so a
/// record cut by the window is read whole by the next page. Only a window with no
/// line boundary at all (inside one giant record) steps back by the window.
pub fn read_events_page(
    path: &Path,
    jsonl: bool,
    limit: usize,
    before: Option<u64>,
) -> std::io::Result<EventPage> {
    read_events_page_marked(path, jsonl, limit, before).map(|(page, _)| page)
}

/// The step list as it stood above a page: its last change, holding the whole list, and
/// the first prompt after it, with the end of the turn before when there was one (see
/// `SessionEvents::plan_marks`).
fn plan_marks(above: &[ChatEvent]) -> Vec<ChatEvent> {
    let mut steps = Vec::new();
    let mut last = None;
    let mut ended = None;
    let mut prompt = None;
    for event in above {
        if let Some(change) = &event.plan {
            // As the page folds them: a new turn's tasks do not join a finished list.
            if prompt.is_some()
                && matches!(change, PlanChange::Add { .. })
                && steps.iter().all(|s: &plan::Step| s.status == "done")
            {
                steps.clear();
            }
            plan::apply(&mut steps, change);
            last = Some(event);
            (ended, prompt) = (None, None);
        } else if prompt.is_some_and(|p: &ChatEvent| !p.mid_turn) {
            // The turn of the list is over: what follows does not matter to it.
        } else if event.kind == "user" {
            prompt = Some(event);
        } else {
            ended = matches!(event.kind, "assistant" | "interrupted").then_some(event);
        }
    }
    let Some(last) = last.filter(|_| !steps.is_empty()) else {
        return Vec::new();
    };
    let mut marks = vec![ChatEvent {
        plan: Some(PlanChange::Set { steps }),
        ..last.clone()
    }];
    if prompt.is_some() {
        let mut rest: Vec<_> = [ended, prompt].into_iter().flatten().collect();
        rest.sort_by_key(|e| (e.offset, e.kind == "user"));
        marks.extend(rest.into_iter().map(|e| ChatEvent {
            text: String::new(),
            message_id: None,
            body_hash: None,
            ..e.clone()
        }));
    }
    marks
}

/// How far above the part that was read the step list is looked for.
const PLAN_LOOKBACK: u64 = 32 * 1024 * 1024;

/// Whether these events say what the list is without those above them.
fn holds_whole_plan(events: &[ChatEvent]) -> bool {
    let first = events.iter().find_map(|e| e.plan.as_ref());
    matches!(first, Some(PlanChange::Set { .. }))
}

/// The step list of one log as far as it was read.
struct TaskLog {
    path: std::path::PathBuf,
    /// Read up to here, and the bytes just before it: a rewritten log is read anew.
    end: u64,
    tail: Vec<u8>,
    redacted: bool,
    marks: Vec<ChatEvent>,
    /// Holds the changes whose results are still to come.
    parser: EventParser,
}

static TASK_LOGS: std::sync::Mutex<Vec<TaskLog>> = std::sync::Mutex::new(Vec::new());
const MAX_TASK_LOGS: usize = 8;

fn bytes_before(file: &mut File, end: u64) -> std::io::Result<Vec<u8>> {
    let mut tail = vec![0; end.min(256) as usize];
    file.seek(SeekFrom::Start(end - tail.len() as u64))?;
    file.read_exact(&mut tail)?;
    Ok(tail)
}

/// The [`plan_marks`] before `end`, a line start. Only what was added since the
/// last call is read again.
fn plan_marks_before(path: &Path, file: &mut File, end: u64) -> std::io::Result<Vec<ChatEvent>> {
    static WANTED: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(
            r#"(?x) "(?:TaskCreate|TaskUpdate|TodoWrite|update_steps|(?:mcp__ccd_turn__|functions\.)?update_plan)"
            | "(?:type|role)"\s*:\s*"(?:user|user_message|USER_INPUT)"
            | "(?:tool_use_id|call_id)"\s*:\s*"(?<id>[^"]*)""#,
        )
        .unwrap()
    });
    let redacted = super::redact::is_enabled();
    let kept = {
        let mut logs = TASK_LOGS.lock().unwrap_or_else(|e| e.into_inner());
        let at = logs.iter().position(|l| l.path == path && l.end <= end);
        at.map(|at| logs.remove(at))
    };
    let mut log = match kept {
        Some(log)
            if end - log.end <= PLAN_LOOKBACK
                && log.redacted == redacted
                && bytes_before(file, log.end)? == log.tail =>
        {
            log
        }
        _ => TaskLog {
            path: path.to_owned(),
            end: end.saturating_sub(PLAN_LOOKBACK),
            tail: Vec::new(),
            redacted,
            marks: Vec::new(),
            parser: EventParser::default(),
        },
    };
    let mut data = vec![0; (end - log.end) as usize];
    file.seek(SeekFrom::Start(log.end))?;
    file.read_exact(&mut data)?;
    let mut at = log.end;
    for line in data.split_inclusive(|b| *b == b'\n') {
        let (mut plan, mut user, mut result, mut answers) = (false, false, false, false);
        for found in WANTED.captures_iter(line) {
            if let Some(id) = found.name("id") {
                result = true;
                answers |= std::str::from_utf8(id.as_bytes())
                    .is_ok_and(|id| log.parser.plans.contains_key(id));
            } else if found[0].contains(&b':') {
                user = true;
            } else {
                plan = true;
            }
        }
        if (plan || answers || (user && !result))
            && let Ok(record) = serde_json::from_slice::<Value>(line)
        {
            log.parser.push(at, &record, Mode::Page);
            for event in std::mem::take(&mut log.parser.events) {
                // The replies between are not read: a prompt counts as a new turn unless
                // it says otherwise.
                if event.kind == "user" && !event.mid_turn {
                    log.marks.push(ChatEvent {
                        kind: "assistant",
                        ..event.clone()
                    });
                }
                log.marks.push(event);
            }
            if log.marks.len() > 400 {
                log.marks = plan_marks(&log.marks);
            }
        }
        at += line.len() as u64;
    }
    log.end = end;
    log.tail = bytes_before(file, end)?;
    log.marks = plan_marks(&log.marks);
    let marks = log.marks.clone();
    let mut logs = TASK_LOGS.lock().unwrap_or_else(|e| e.into_inner());
    // An earlier page is read once; the newest one again and again.
    if !logs.iter().any(|l| l.path == path && l.end > end) {
        logs.retain(|l| l.path != path);
        logs.push(log);
    }
    if logs.len() > MAX_TASK_LOGS {
        logs.remove(0);
    }
    Ok(marks)
}

/// [`read_events_page`] with the [`plan_marks`] above it that the read came across.
pub fn read_events_page_marked(
    path: &Path,
    jsonl: bool,
    limit: usize,
    before: Option<u64>,
) -> std::io::Result<(EventPage, Vec<ChatEvent>)> {
    let file = &mut File::open(path)?;
    let size = file.metadata()?.len();
    let size = before.map_or(size, |end| end.min(size));
    let mut window: u64 = 2 * 1024 * 1024;
    let mut buf = Vec::new();
    loop {
        let (offset, slice) = read_window(file, 0, size, window, &mut buf)?;
        let mut events = if jsonl {
            let mut items = records(complete_json_lines(slice), offset);
            if let Some(previous) = mirror_at_window_start(file, offset, &items)? {
                items.insert(0, previous);
            }
            json_events(&items)
        } else {
            plain_events(slice, offset)
        };
        let (skip, bytes) = page_start(&events, limit)?;
        if skip > 0
            || events.len() >= limit && limit > 0
            || bytes >= PAGE_JSON_BYTES
            || size <= window
            || window >= MAX_PAGE_WINDOW
        {
            let has_older = size > window || skip > 0;
            // An earlier page needs it only for the changes it holds.
            let wanted = before.is_none() || events.iter().any(|e| e.plan.is_some());
            let mut above = if jsonl && offset > 0 && wanted && !holds_whole_plan(&events) {
                let start = events.first().map_or(offset, |e| e.offset);
                plan_marks_before(path, file, start)?
            } else {
                Vec::new()
            };
            let page = events.split_off(skip);
            above.append(&mut events);
            let marks = plan_marks(&above);
            let events = page;
            let cursor = has_older.then(|| match events.first() {
                Some(first) => first.offset,
                None if offset < size => offset,
                None => size.saturating_sub(window),
            });
            return Ok(((events, has_older, cursor), marks));
        }
        window *= 2;
    }
}

/// A message the person sent to Claude Code while a turn ran (see `queued_command`).
pub(crate) fn is_typed_mid_turn(record: &Value) -> bool {
    let at = |p: &str| record.pointer(p);
    at("/attachment/type").and_then(Value::as_str) == Some("queued_command")
        && at("/attachment/commandMode").and_then(Value::as_str) == Some("prompt")
        && at("/attachment/origin/kind").is_none_or(|kind| kind == "human")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn jsonl(rows: &[Value]) -> Vec<u8> {
        let mut out = String::new();
        for row in rows {
            out.push_str(&row.to_string());
            out.push('\n');
        }
        out.into_bytes()
    }

    // Fixtures ported from agent-board tests/test_sessions.py
    pub(crate) fn codex_rows(sid: &str) -> Vec<Value> {
        vec![
            json!({"type":"session_meta","payload":{"id":sid,"cwd":"/synthetic/project","timestamp":"2033-05-18T03:30:00Z"}}),
            json!({"type":"turn_context","payload":{"model":"gpt-6-astra","effort":"high"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"기능을 수정해 주세요 synthetic@example.com"}]}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"call-1","arguments":"{\"cmd\":\"pytest -q\"}"}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call-1","output":"3 passed"}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","call_id":"call-2","input":"*** Begin Patch\n*** Update File: main.py\n@@\n-old\n+new\n*** End Patch"}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"call-2","output":"Done"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"수정했습니다\n다음 줄"}]}}),
        ]
    }

    pub(crate) fn claude_rows(sid: &str, child: &str) -> Vec<Value> {
        let mut user = json!({"sessionId":sid,"cwd":"/synthetic/claude-project","type":"user",
            "timestamp":"2033-05-18T03:30:00Z",
            "message":{"role":"user","content":format!("첫 요청 {}", "길".repeat(60))}});
        let mut assistant = json!({"sessionId":sid,"cwd":"/synthetic/claude-project","type":"assistant",
            "timestamp":"2033-05-18T03:31:00Z",
            "message":{"model":"claude-sonnet-5-5","content":[
                {"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"echo - list"}},
                {"type":"tool_use","id":"toolu_2","name":"Edit","input":{"file_path":"ui.py","old_string":"before","new_string":"after"}},
                {"type":"text","text":"계속 진행합니다"}]}});
        if !child.is_empty() {
            user["agentId"] = json!(child);
            assistant["agentId"] = json!(child);
        }
        vec![user, assistant]
    }

    #[test]
    fn capped_reader_bounds_memory_and_reports_each_line_shape() {
        use std::io::BufReader;
        // A tiny buffer makes every line span several `fill_buf` chunks.
        let data = b"short\nthis line is too long\n\nend-without-newline-too-long";
        let mut reader = BufReader::with_capacity(3, &data[..]);
        let mut buf = Vec::new();
        let mut shapes = Vec::new();
        while let Some(found) = read_line_capped(&mut reader, &mut buf, 8).unwrap() {
            assert!(buf.len() <= 8);
            shapes.push((found, String::from_utf8(buf.clone()).unwrap()));
        }
        assert_eq!(
            shapes,
            [
                (CappedLine::Complete(6), "short\n".to_owned()),
                (CappedLine::Oversized(22), "this lin".to_owned()),
                (CappedLine::Complete(1), "\n".to_owned()),
                (
                    CappedLine::Partial {
                        read: 28,
                        over: true
                    },
                    "end-with".to_owned()
                ),
            ]
        );
        let mut empty = BufReader::new(&b""[..]);
        assert_eq!(read_line_capped(&mut empty, &mut buf, 8).unwrap(), None);
        let mut partial = BufReader::new(&b"{\"a\""[..]);
        assert_eq!(
            read_line_capped(&mut partial, &mut buf, 8).unwrap(),
            Some(CappedLine::Partial {
                read: 4,
                over: false
            })
        );
    }

    #[test]
    fn pages_round_trip_long_multibyte_history_with_compaction_and_record_groups() {
        let path = temp_transcript();
        let mut rows = Vec::new();
        let metadata = "x".repeat(150 * 1024);
        for i in 0..1200 {
            if i % 71 == 0 {
                rows.push(json!({"type":"system","subtype":"compact_boundary"}));
                rows.push(json!({"type":"compacted","payload":{"message":metadata}}));
            }
            rows.push(json!({"type":"assistant","message":{"content":[
                {"type":"text","text":format!("가짜 기록 {i} 🌱")},
                {"type":"text","text":format!("続き {i}")}
            ]}}));
        }
        let mut data = jsonl(&rows);
        assert!(data.len() > 2 * 1024 * 1024);
        let expected = json_events(&records(&data, 0));
        // An unfinished multi-byte record at EOF must not corrupt earlier cursors.
        data.extend_from_slice(b"{\"type\":\"assistant\",\"message\":\"");
        data.extend_from_slice(&"끝".as_bytes()[..2]);
        std::fs::write(&path, &data).unwrap();
        let mut cursor = None;
        let mut collected = Vec::new();
        let mut count = 0;
        loop {
            let (page, has_older, next) = read_events_page(&path, true, 399, cursor).unwrap();
            assert_eq!(has_older, next.is_some());
            if let Some(before) = cursor {
                assert!(page.iter().all(|e| e.offset < before));
                assert!(next.is_none_or(|n| n < before));
            }
            assert_eq!(page.len() % 2, 0, "one record must stay together");
            collected.splice(0..0, page);
            count += 1;
            assert!(count < 12);
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
        assert!(count > 5);
        assert_eq!(collected, expected);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn response_byte_budget_keeps_large_multibyte_pages_relay_sized_and_lossless() {
        // Test the post-redaction page selector with large bodies rather than
        // spending most of this regression test running the redaction regexes.
        let mut expected = Vec::new();
        let text = "가짜 🌱 \n".repeat(3400);
        let template =
            json_events(&[(0, json!({"type":"assistant","message":{"content":"fake"}}))])
                .pop()
                .unwrap();
        for i in 0..150 {
            for (index, body) in [format!("{i}: {text}"), format!("end {i}")]
                .into_iter()
                .enumerate()
            {
                expected.push(ChatEvent {
                    offset: i * 40000,
                    index,
                    text: body,
                    ..template.clone()
                });
            }
        }
        assert!(serde_json::to_vec(&expected).unwrap().len() > PAGE_JSON_BYTES);
        let mut all = Vec::new();
        let mut end = expected.len();
        let mut count = 0;
        while end > 0 {
            let (skip, _bytes) = page_start(&expected[..end], EVENT_LIMIT).unwrap();
            let events = &expected[skip..end];
            // Room for the surrounding JSON and its base64 encrypted wrapper.
            assert!(serde_json::to_vec(events).unwrap().len() <= PAGE_JSON_BYTES + 2);
            assert_eq!(events.len() % 2, 0);
            assert!(skip < end);
            if skip > 0 {
                assert!(expected[skip - 1].offset < expected[skip].offset);
            }
            all.splice(0..0, events.iter().cloned());
            end = skip;
            count += 1;
            assert!(count < 10);
        }
        assert!(count > 1);
        assert_eq!(all, expected);
    }

    #[test]
    fn mirrored_codex_records_at_window_start_keep_the_original_offset() {
        let path = temp_transcript();
        let first =
            json!({"type":"event_msg","payload":{"type":"agent_message","message":"가짜 답"}});
        let second = json!({"type":"response_item","payload":{"type":"message","role":"assistant","id":"fake",
            "content":[{"type":"output_text","text":"가짜 답"}]}});
        // Two identical real messages, each represented twice. Put the fourth
        // record exactly on the 2 MiB backwards window seam, behind metadata.
        let mut data = jsonl(&[first.clone(), second.clone(), first]);
        data.extend(jsonl(&[
            json!({"type":"event_msg","payload":{"type":"token_count"}}),
        ]));
        let last = jsonl(&[second]);
        let padding = 2 * 1024 * 1024 - last.len();
        data.extend(last);
        data.extend(std::iter::repeat_n(b' ', padding - 1));
        data.push(b'\n');
        std::fs::write(&path, &data).unwrap();
        let expected = json_events(&records(&data, 0));
        assert_eq!(expected.len(), 2);
        let (last, older, before) = read_events_page(&path, true, 1, None).unwrap();
        assert!(older);
        assert_eq!(last, expected[1..]);
        let (earlier, older, next) = read_events_page(&path, true, 1, before).unwrap();
        assert!(!older && next.is_none());
        assert_eq!(earlier, expected[..1]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn an_empty_page_behind_a_giant_record_still_has_a_cursor() {
        let path = temp_transcript();
        let mut data = jsonl(&[json!({"type":"assistant","message":{"content":"old"}})]);
        data.extend_from_slice(b"{\"padding\":\"");
        data.extend(std::iter::repeat_n(b'x', MAX_PAGE_WINDOW as usize + 1024));
        data.extend_from_slice(b"\"}\n");
        std::fs::write(&path, &data).unwrap();
        let size = data.len() as u64;

        let (events, older, cursor) = read_events_page(&path, true, 5, None).unwrap();
        assert!(events.is_empty() && older);
        let cursor = cursor.unwrap();
        assert_eq!(cursor, size - MAX_PAGE_WINDOW);
        let (events, older, next) = read_events_page(&path, true, 5, Some(cursor)).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!((events[0].offset, events[0].text.as_str()), (0, "old"));
        assert!(!older);
        assert_eq!(next, None);
        std::fs::remove_file(path).unwrap();
    }

    /// A message cut by the window, behind records that show nothing: the empty
    /// page's cursor is the line after it, so the next page reads it whole.
    #[test]
    fn an_empty_page_never_cuts_the_record_before_it() {
        let path = temp_transcript();
        let big = "m".repeat(1024 * 1024);
        let mut data = jsonl(&[json!({"type":"assistant","message":{"content":big}})]);
        let message_end = data.len() as u64;
        let filler = format!("{{\"padding\":\"{}\"}}\n", "x".repeat(64 * 1024));
        while (data.len() as u64) < MAX_PAGE_WINDOW + 512 * 1024 {
            data.extend_from_slice(filler.as_bytes());
        }
        std::fs::write(&path, &data).unwrap();

        let (events, older, cursor) = read_events_page(&path, true, 5, None).unwrap();
        assert!(events.is_empty() && older);
        assert_eq!(cursor, Some(message_end));
        let (events, older, next) = read_events_page(&path, true, 5, cursor).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].offset, 0);
        assert!(!older && next.is_none());
        std::fs::remove_file(path).unwrap();
    }

    fn temp_transcript() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "seeagents-transcript-{}.jsonl",
            uuid::Uuid::new_v4()
        ))
    }

    #[test]
    fn growing_transcript_recovers_split_utf8_only_after_the_line_is_complete() {
        use std::io::Write;

        let path = temp_transcript();
        let mut writer = File::create(&path).unwrap();
        assert!(bounded_records(&path).unwrap().is_empty());
        assert_eq!(read_last_events(&path, true, 5).unwrap(), (vec![], false));

        let mut data = jsonl(&[json!({"type":"assistant","message":{"content":"first"}})]);
        data.extend_from_slice(b"{broken\n{\"text\":\"\xff\"}\n");
        // Cross the head boundary so the partial final line is read by the tail scanner.
        data.extend(std::iter::repeat_n(b'?', HEAD_BYTES as usize));
        data.push(b'\n');
        let second = data.len() as u64;
        data.extend(jsonl(&[
            json!({"type":"assistant","message":{"content":"second"}}),
        ]));
        let third = data.len() as u64;
        data.extend_from_slice(br#"{"type":"assistant","message":{"content":""#);
        let letter = "끝".as_bytes();
        data.push(letter[0]);
        writer.write_all(&data).unwrap();

        let mut reader = File::open(&path).unwrap();
        let size = reader.metadata().unwrap().len();
        let (events, older) = read_last_events(&path, true, 5).unwrap();
        let messages = |events: &[ChatEvent]| {
            events
                .iter()
                .map(|e| (e.offset, e.text.clone()))
                .collect::<Vec<_>>()
        };
        let before_append = vec![(0, "first".to_owned()), (second, "second".to_owned())];
        assert_eq!(messages(&events), before_append);
        assert!(!older);

        writer.write_all(&letter[1..]).unwrap();
        writer.write_all(b"\"}}").unwrap();
        assert_eq!(
            messages(&json_events(&bounded_records(&path).unwrap())),
            before_append
        );
        writer.write_all(b"\n").unwrap();
        // The writer finished after this reader took its size snapshot.
        let snapshot = bounded_records_at_size(&mut reader, size).unwrap();
        assert_eq!(messages(&json_events(&snapshot)), before_append);
        let mut after_append = before_append;
        after_append.push((third, "끝".to_owned()));
        assert_eq!(
            messages(&json_events(&bounded_records(&path).unwrap())),
            after_append
        );
        assert_eq!(
            messages(&read_last_events(&path, true, 5).unwrap().0),
            after_append
        );
        assert_eq!(read_last_events(&path, true, 0).unwrap(), (vec![], true));
        drop(writer);
        drop(reader);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn continued_reply_matches_the_complete_redacted_record_and_message_id() {
        let path = temp_transcript();
        let text = "문장 ".repeat(MAX_EVENT_CHARS / 2) + " end";
        let row = json!({"type":"assistant","message":{"id":"msg","content":[
            {"type":"text","text":"intro"},{"type":"text","text":text}
        ]}});
        let bytes = jsonl(&[row]);
        std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert!(read_last_events(&path, true, 5).unwrap().0.is_empty());
        std::fs::write(&path, bytes).unwrap();
        let events = read_last_events(&path, true, 5).unwrap().0;
        let e = &events[1];
        assert_eq!(e.message_id.as_deref(), Some("msg:1"));
        let hash = e.body_hash.as_deref().unwrap();
        let mut full = String::new();
        loop {
            let chunk = reply_chunk(&path, e.offset, e.index, hash, full.len()).unwrap();
            full.push_str(chunk["text"].as_str().unwrap());
            if chunk["next"].is_null() {
                break;
            }
            assert_eq!(chunk["next"].as_u64(), Some(full.len() as u64));
        }
        assert_eq!(full, redact(&text));
        assert!(reply_chunk(&path, e.offset, e.index, "old-hash", 0).is_none());
        assert!(reply_chunk(&path, 1, 0, hash, 0).is_none());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn multi_megabyte_assistant_message_is_clipped_at_a_character_boundary() {
        let text = "끝 ".repeat(3 * 1024 * 1024 / "끝 ".len());
        let data = jsonl(&[json!({"type":"assistant","message":{"content":text}})]);
        let events = json_events(&records(&data, 0));
        assert_eq!(events.len(), 1);
        assert!(events[0].truncated);
        let visible = events[0].text.strip_suffix(TRUNCATED_NOTE).unwrap();
        assert_eq!(visible.chars().count(), MAX_EVENT_CHARS);
        assert!(text.starts_with(visible));
    }

    #[test]
    fn long_transcript_keeps_record_aligned_with_tail_and_paginates_past_giant_line() {
        let path = temp_transcript();
        let mut data = jsonl(&[json!({"type":"assistant","message":{"content":"old"}})]);
        data.extend(b"{}\n".repeat(100_000));
        data.extend_from_slice(b"{\"padding\":\"");
        data.extend(std::iter::repeat_n(b'x', 3 * 1024 * 1024));
        data.extend_from_slice(b"\"}\n");

        let boundary = data.len() as u64;
        let last = jsonl(&[json!({"type":"assistant","message":{"content":"latest"}})]);
        data.extend(jsonl(&[
            json!({"type":"assistant","message":{"content":"boundary"}}),
        ]));
        // Exactly TAIL_BYTES from the boundary to EOF, with another visible event at EOF.
        data.resize(
            boundary as usize + TAIL_BYTES as usize - last.len() - 1,
            b' ',
        );
        data.push(b'\n');
        let latest = data.len() as u64;
        data.extend(last);
        std::fs::write(&path, &data).unwrap();

        let events = json_events(&bounded_records(&path).unwrap());
        assert_eq!(
            events
                .iter()
                .map(|e| (e.offset, e.text.as_str()))
                .collect::<Vec<_>>(),
            [(0, "old"), (boundary, "boundary"), (latest, "latest")]
        );
        let (newest, older) = read_last_events(&path, true, 1).unwrap();
        assert_eq!(newest, events[2..]);
        assert!(older);
        let (previous, older) = read_events_before(&path, true, 2, Some(newest[0].offset)).unwrap();
        assert_eq!(previous, events[..2]);
        assert!(!older);
        std::fs::remove_file(path).unwrap();
    }

    // Ported from test_sessions.py::test_malformed_and_partial_records_are_ignored_and_claude_diff_is_explicit
    #[test]
    fn malformed_records_are_ignored_and_claude_diff_is_explicit() {
        let mut raw = jsonl(&claude_rows("claude-one", "")[1..]);
        raw.extend_from_slice(b"{broken\n[]\n");
        let events = json_events(&records(&raw, 0));
        let kinds: Vec<_> = events.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, ["command", "diff", "assistant"]);
        assert_eq!(events[0].text, "echo - list");
        assert_eq!(events[1].file, "ui.py");
        assert_eq!(events[1].text, "-before\n+after");
        assert_eq!(events[2].timestamp, "2033-05-18T03:31:00Z");
        assert_eq!(events[1].key(), "0:1");
    }

    #[test]
    fn claude_stops_and_refusals_hide_the_notes_meant_for_the_model() {
        let rows = vec![
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"a","name":"Bash","input":{"command":"sleep 99"}},
                {"type":"tool_use","id":"b","name":"Bash","input":{"command":"ls"}},
                {"type":"tool_use","id":"c","name":"Bash","input":{"command":"rm x"}}]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"a","is_error":true,"content":"The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed."},
                {"type":"tool_result","tool_use_id":"b","is_error":true,"content":"<tool_use_error>Error: no such file</tool_use_error>\n<system-reminder>\nnote\n</system-reminder>"},
                {"type":"tool_result","tool_use_id":"c","is_error":true,"content":"The user doesn't want to proceed with this tool use. The tool use was rejected. To tell you how to proceed, the user said:\nuse trash instead"},
                {"type":"text","text":"[Request interrupted by user for tool use]"}]}}),
            json!({"type":"user","message":{"role":"user","content":"[Request interrupted by user for tool use]\n\n이거 뭐지?"}}),
            json!({"type":"user","message":{"role":"user","content":"[Request interrupted by user]"}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        let shown: Vec<_> = events
            .iter()
            .filter(|e| e.kind != "command")
            .map(|e| (e.kind, e.text.as_str(), e.failed))
            .collect();
        assert_eq!(
            shown,
            [
                ("result", "", true),
                ("result", "Error: no such file", true),
                ("result", "use trash instead", true),
                ("interrupted", "", false),
                ("interrupted", "", false),
                ("user", "이거 뭐지?", false),
                ("interrupted", "", false),
            ]
        );
        assert_eq!(
            crate::board::plain_request("[Request interrupted by user]\n\n다시 해줘"),
            "다시 해줘"
        );
    }

    #[test]
    fn claude_shell_commands_and_summaries_are_not_user_messages() {
        let rows = vec![
            json!({"type":"user","isCompactSummary":true,"message":{"role":"user","content":"This session is being continued from a previous conversation."}}),
            json!({"type":"user","message":{"role":"user","content":"<bash-input>ls &amp; pwd</bash-input><bash-stdout>a&gt;b\n</bash-stdout><bash-stderr></bash-stderr>"}}),
            json!({"type":"user","message":{"role":"user","content":"<artifact-content-authored-by-others/>\nThe summarized conversation included Artifact content."}}),
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"r","name":"Read","input":{"file_path":"/a"}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"r","content":"<persisted-output>\nOutput too large.\n</persisted-output>"}]}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        let shown: Vec<_> = events.iter().map(|e| (e.kind, e.text.as_str())).collect();
        assert!(!shown.iter().any(|(kind, _)| *kind == "user"), "{shown:?}");
        assert!(shown.contains(&("command", "ls & pwd")), "{shown:?}");
        // The request sent with `!` runs stays a user message (one per run, in order).
        let sent = vec![
            json!({"type":"user","message":{"role":"user","content":"<bash-input>pwd</bash-input>\n<bash-stdout>/work</bash-stdout>\n\n<bash-input>false</bash-input>\n(exit code 1)\n\n이 폴더의 구조를 검토해줘."}}),
        ];
        let with_request = json_events(&records(&jsonl(&sent), 0));
        let runs: Vec<_> = with_request
            .iter()
            .map(|e| (e.kind, e.text.as_str(), e.failed))
            .collect();
        assert_eq!(
            runs,
            [
                ("command", "pwd", false),
                ("result", "/work", false),
                ("command", "false", false),
                ("result", "", true),
                ("user", "이 폴더의 구조를 검토해줘.", false),
            ]
        );
        assert_eq!(
            crate::sessions::visible_user_text(
                "<bash-input>pwd</bash-input>\n<bash-stdout>/w</bash-stdout>\n\n다음 요청"
            )
            .as_deref(),
            Some("다음 요청")
        );
        assert_eq!(
            crate::sessions::visible_user_text("<bash-input>pwd</bash-input>"),
            None
        );
        assert!(shown.contains(&("result", "a>b")), "{shown:?}");
        assert!(
            shown.contains(&("result", "Output too large.")),
            "{shown:?}"
        );
    }

    #[test]
    fn codex_and_antigravity_results_drop_runner_bookkeeping() {
        assert_eq!(
            codex_result_text(
                "Script completed\nWall time 0.4 seconds\nOutput:\n\nWarning: truncated output (original token count: 61502)\nTotal output lines: 4846\n\nsrc/main.rs"
            ),
            ("src/main.rs".to_owned(), false)
        );
        assert_eq!(
            codex_result_text("Script running with cell ID 19\nWall time 1.0 seconds\nOutput:").0,
            ""
        );
        assert_eq!(
            codex_result_text("aborted by user after 1.2s"),
            (String::new(), true)
        );
        // A refused approval keeps its failure even though its text is hidden.
        assert_eq!(
            codex_result_text(
                "exec_command failed: CreateProcess { message: \"Rejected(\\\"approval request failed\\\")\" }"
            ),
            (String::new(), true)
        );
        assert!(CODEX_FAILED.is_match("Script failed\nWall time 0.0 seconds"));
        assert_eq!(
            agy_result_view("Command exited with code 1.\n\nCommand output:\nSyntaxError: x"),
            ("SyntaxError: x".to_owned(), true)
        );
        assert_eq!(
            agy_result_view("Command exited with code 0.\n\nCommand output:\nok\n"),
            ("ok".to_owned(), false)
        );
        assert_eq!(
            agy_result_view("Encountered error in step execution: file does not exist"),
            ("file does not exist".to_owned(), true)
        );
        assert_eq!(
            agy_result_view(
                "[Browser Step 2]\n{\"ok\":false,\"intent\":\"Open the site\",\"error\":{\"message\":\"script timed out\"}}\n\n[x]"
            ),
            ("Open the site\nscript timed out".to_owned(), true)
        );
    }

    #[test]
    fn answers_to_agent_questions_are_the_persons_messages() {
        let rows = vec![
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"q","name":"AskUserQuestion","input":{"questions":[{"question":"Color?","options":[{"label":"Blue"}]}]}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"q","content":"User has answered your questions: \"Color?\"=\"Blue\", \"Size?\"=\"Large\". You can now continue with the user's answers in mind."}]}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"request_user_input","call_id":"c","arguments":"{}"}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":"{\"answers\":{\"q1\":{\"answers\":[\"Teal\"]}}}"}}),
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"d","name":"AskUserQuestion","input":{}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"d","is_error":true,"content":"The user doesn't want to proceed with this tool use."}]}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        let users: Vec<_> = events
            .iter()
            .filter(|e| e.kind == "user")
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(users, ["Blue\nLarge", "Teal"]);
        assert_eq!(question_answer("plain output"), None);
    }

    #[test]
    fn plan_marks_tell_when_the_turn_of_a_list_was_over() {
        let at = |offset, kind, mid_turn| ChatEvent {
            offset,
            kind,
            mid_turn,
            ..json_events(&[(0, json!({"type": "user", "message": {"content": "x"}}))])[0].clone()
        };
        let set = ChatEvent {
            plan: Some(PlanChange::Set {
                steps: vec![plan::Step {
                    id: None,
                    text: "a".into(),
                    status: "running",
                }],
            }),
            ..at(1, "plan", false)
        };
        let kinds = |rest: &[ChatEvent]| {
            let marks = plan_marks(&[std::slice::from_ref(&set), rest].concat());
            assert_eq!(plan_marks(&marks).len(), marks.len());
            marks.iter().map(|e| (e.offset, e.kind)).collect::<Vec<_>>()
        };
        let mid = at(2, "user", true);
        assert_eq!(
            kinds(&[mid.clone(), at(3, "assistant", false)]),
            [(1, "plan"), (2, "user"), (3, "assistant")]
        );
        assert_eq!(
            kinds(&[
                mid,
                at(3, "assistant", false),
                at(4, "user", false),
                at(5, "assistant", false)
            ]),
            [(1, "plan"), (3, "assistant"), (4, "user")]
        );
    }

    #[test]
    fn claude_mid_turn_prompt_is_a_user_event() {
        // Claude Code records a message typed while a turn runs as a queued
        // command attachment, never as a `user` record.
        let rows = vec![
            json!({"type": "attachment", "timestamp": "2026-12-10T01:00:00Z",
                "attachment": {"type": "queued_command", "prompt": "also check the tests", "commandMode": "prompt"}}),
            json!({"type": "attachment", "timestamp": "2026-12-10T01:00:01Z",
                "attachment": {"type": "queued_command", "commandMode": "prompt", "origin": {"kind": "human"},
                    "prompt": [{"type": "text", "text": "and the docs"}, {"type": "image"}]}}),
            json!({"type": "attachment", "timestamp": "2026-12-10T01:00:02Z",
                "attachment": {"type": "queued_command", "commandMode": "task-notification", "prompt": "<task-notification>x</task-notification>"}}),
            json!({"type": "attachment", "timestamp": "2026-12-10T01:00:03Z",
                "attachment": {"type": "queued_command", "commandMode": "prompt", "origin": {"kind": "peer", "from": "a1"}, "prompt": "peer note"}}),
            json!({"type": "attachment", "timestamp": "2026-12-10T01:00:04Z",
                "attachment": {"type": "queued_command", "origin": {"kind": "coordinator"}, "prompt": "coordinator note"}}),
            json!({"type": "attachment", "timestamp": "2026-12-10T01:00:05Z",
                "attachment": {"type": "hook_success", "content": "ok"}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        assert!(events.iter().all(|e| e.mid_turn));
        let users: Vec<_> = events
            .iter()
            .map(|e| (e.kind, e.text.as_str(), e.timestamp.as_str()))
            .collect();
        assert_eq!(
            users,
            [
                ("user", "also check the tests", "2026-12-10T01:00:00Z"),
                ("user", "and the docs", "2026-12-10T01:00:01Z"),
            ]
        );
    }

    #[test]
    fn antigravity_steps_become_events() {
        let rows = vec![
            json!({"step_index": 0, "source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE",
                "created_at": "2026-11-30T23:00:00Z", "content": "<USER_REQUEST>\nFix the header\n</USER_REQUEST>"}),
            json!({"step_index": 1, "source": "SYSTEM", "type": "SYSTEM_MESSAGE", "status": "DONE",
                "created_at": "2026-11-30T23:00:01Z", "content": "The following is a <SYSTEM_MESSAGE> x"}),
            json!({"step_index": 2, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
            "created_at": "2026-11-30T23:00:02Z", "model": "m", "content": "Looking.",
            "tool_calls": [
                {"name": "update_focus", "args": {"focus": "\"Reading\""}},
                {"name": "run_command", "args": {"CommandLine": "\"git status\"", "WaitMsBeforeAsync": "5000"}},
                {"name": "read_file", "args": {"Path": "\"/w/app.js\""}},
                {"name": "edit_file", "args": {"Path": "\"/w/app.js\"", "Target": "\"old\"", "Replacement": "\"new\""}},
                {"name": "write_file", "args": {"Path": "\"/w/b.txt\"", "Content": "\"a\\nb\"", "Overwrite": "true"}},
                {"name": "ask_question", "args": {"questions": "[{\"question\":\"Which?\",\"options\":[\"A\"]}]"}}
            ]}),
            json!({"step_index": 3, "source": "MODEL", "type": "GENERIC", "status": "DONE",
                "created_at": "2026-11-30T23:00:03Z", "content": "Created At: x\nCompleted At: y\nOK"}),
            json!({"step_index": 4, "source": "MODEL", "type": "GENERIC", "status": "DONE",
                "created_at": "2026-11-30T23:00:04Z", "content": "Created At: x\nCompleted At: y\nOn branch main"}),
            json!({"step_index": 5, "source": "MODEL", "type": "GENERIC", "status": "ERROR",
                "created_at": "2026-11-30T23:00:05Z", "error": "permission denied", "content": "Created At: x\n"}),
            json!({"step_index": 6, "source": "SYSTEM", "type": "ERROR_MESSAGE", "status": "DONE",
                "created_at": "2026-11-30T23:00:06Z", "error": "API error: timed out"}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        let kinds: Vec<_> = events.iter().map(|e| (e.kind, e.tool.as_str())).collect();
        assert_eq!(
            kinds,
            [
                ("user", ""),
                ("assistant", ""),
                ("command", "run_command"),
                ("tool", "read_file"),
                ("diff", "edit_file"),
                ("diff", "write_file"),
                ("assistant", ""),
                ("result", ""),
                ("result", ""),
                ("result", ""),
            ]
        );
        // Every visible agy event needs its original step identity. In a
        // rewritten trajectory byte offsets alone cannot identify a user send.
        assert_eq!(
            events.iter().map(|e| e.step_index).collect::<Vec<_>>(),
            vec![
                Some(0),
                Some(2),
                Some(2),
                Some(2),
                Some(2),
                Some(2),
                Some(2),
                Some(4),
                Some(5),
                Some(6)
            ]
        );
        assert_eq!(events[0].text, "Fix the header");
        assert_eq!(events[0].timestamp, "2026-11-30T23:00:00Z");
        assert_eq!(events[2].text, "git status");
        assert_eq!(
            (events[3].text.as_str(), events[3].file.as_str()),
            ("read_file", "/w/app.js")
        );
        assert_eq!(
            (events[4].text.as_str(), events[4].file.as_str()),
            ("-old\n+new", "/w/app.js")
        );
        assert_eq!(events[5].text, "+a\n+b");
        assert_eq!(events[6].text, "Which?\n- A");
        assert_eq!(
            (events[7].text.as_str(), events[7].failed),
            ("On branch main", false)
        );
        assert_eq!(
            (events[8].text.as_str(), events[8].failed),
            ("permission denied", true)
        );
        assert_eq!(
            (events[9].text.as_str(), events[9].failed),
            ("API error: timed out", true)
        );
        let lines = feed(&events, 20);
        assert!(
            lines
                .iter()
                .any(|l| l.kind == "command" && l.text == "$ git status")
        );
    }

    #[test]
    fn wrapper_tags_never_reach_the_chat() {
        let shown = |text: &str| {
            let row = json!({"type": "user", "message": {"role": "user", "content": text}});
            let events = json_events(&records(&jsonl(&[row]), 0));
            events.first().map(|e| e.text.clone())
        };
        let says = |text: &str| Some(text.to_owned());
        // A command: as it was typed; nothing for one without arguments.
        let command = |args: &str| {
            format!(
                "<command-message>ship</command-message>\n<command-name>/ship</command-name>\n\
                 <command-args>{args}</command-args>"
            )
        };
        assert_eq!(shown(&command("")), None);
        assert_eq!(
            shown(&command("the fix <b>now</b>")),
            says("/ship the fix <b>now</b>")
        );
        assert_eq!(shown("<command-args></command-args>"), None);
        // Pasted text keeps its words, with or without an id on the closing tag.
        assert_eq!(
            shown("<pasted_content id=\"1a\">log</pasted_content id=\"1a\"> why?"),
            says("log why?")
        );
        assert_eq!(
            shown("<pasted_content>log</pasted_content> why?"),
            says("log why?")
        );
        // What an app put in front of the person's words, or sent on its own.
        assert_eq!(
            shown(
                "<artifact-view-context artifact=\"x\">seen<artifact-content-authored-by-others/>\
                 </artifact-view-context>\nmake it blue"
            ),
            says("make it blue")
        );
        for event in ["side-sessions-event", "ci-monitor-event"] {
            assert_eq!(
                shown(&format!(
                    "<system-reminder>a</system-reminder>\n<{event}>done</{event}>"
                )),
                None
            );
        }
        assert_eq!(
            shown("<fork-boilerplate>rules</fork-boilerplate>\nYour directive: look"),
            says("Your directive: look")
        );
        assert_eq!(
            shown(
                "<system-reminder>a</system-reminder>\n<scheduled-task name=\"n\">\nTidy up.\n</scheduled-task>"
            ),
            says("Tidy up.")
        );
        // Antigravity: a long request loses its middle, with the tag that closed it.
        let agy = |kind: &str, text: &str| {
            let row = json!({"step_index": 0, "type": kind, "status": "DONE", "content": text,
                "created_at": "2026-11-30T23:00:00Z"});
            json_events(&records(&jsonl(&[row]), 0))[0].text.clone()
        };
        assert_eq!(
            agy(
                "USER_INPUT",
                "<USER_REQUEST>\nplan it<truncated 52 bytes>x</PLAN></ADDITIONAL_METADATA>\n\
                 <USER_SETTINGS_CHANGE>y</USER_SETTINGS_CHANGE>"
            ),
            "plan it …"
        );
        #[cfg(unix)]
        assert_eq!(
            agy(
                "PLANNER_RESPONSE",
                "Done:\n<agent-embed src=\"file:///a/my%20page.html\"></agent-embed>\nLook."
            ),
            "Done:\n`/a/my page.html`\nLook."
        );
        // The person writing about a tag.
        let about = "why is <command-args></command-args> in the chat?";
        assert_eq!(shown(about), says(about));
    }

    #[test]
    fn injected_machine_turns_are_not_shown_as_user_messages() {
        let rows = vec![
            json!({"type": "user", "message": {"role": "user", "content":
                "<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>"}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "text", "text": "<system-reminder>\nhidden\n</system-reminder>\n\nfix the build"}
            ]}}),
            json!({"type": "user", "message": {"role": "user", "content":
                "<command-name>/clear</command-name>"}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        let users: Vec<_> = events
            .iter()
            .filter(|e| e.kind == "user")
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(users, ["fix the build"]);
    }

    #[test]
    fn codex_commands_patches_and_results_are_extracted() {
        let rows = codex_rows("codex-one");
        let events = json_events(&records(&jsonl(&rows), 0));
        let kinds: Vec<_> = events.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            ["user", "command", "result", "diff", "result", "assistant"]
        );
        assert_eq!(events[1].text, "pytest -q");
        assert!(events[3].text.contains("*** Update File: main.py"));
        assert!(!events[0].text.contains("synthetic@example.com"));
        assert!(events[0].text.contains("[REDACTED]"));

        let lines = feed(&events, 10);
        let texts: Vec<_> = lines.iter().map(|l| l.text.as_str()).collect();
        assert!(texts.contains(&"$ pytest -q"));
        assert!(
            lines
                .iter()
                .any(|l| l.kind == "file" && l.text == "main.py")
        );
        assert!(
            lines
                .iter()
                .any(|l| l.kind == "add" && l.text == "+new" && l.file == "main.py")
        );
        assert!(lines.iter().any(|l| l.kind == "remove" && l.text == "-old"));
        assert_eq!(lines.last().unwrap().text, "수정했습니다");
    }

    // Ported from test_tool_summary.py::test_wrapped_commands_patch_and_result_json_are_readable
    #[test]
    fn exec_wrapper_is_unwrapped_without_showing_code() {
        let code = r#"text(await tools.exec_command({cmd:"pytest -q"})); text(await tools.apply_patch("*** Begin Patch\n*** Update File: main.py\n@@\n-old\n+new\n*** End Patch"));"#;
        let rows = vec![
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"functions.exec","input":code}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","output":
                json!([{"type":"input_text","text":"Script completed\nOutput: 3 passed"}]).to_string()}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        let lines = feed(&events, 6);
        let texts: Vec<_> = lines.iter().map(|l| l.text.as_str()).collect();
        assert!(texts.contains(&"$ pytest -q"));
        assert!(
            lines
                .iter()
                .any(|l| l.kind == "file" && l.text == "main.py")
        );
        assert_eq!(lines.last().unwrap().text, "3 passed");
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("text(await") || t.contains("input_text"))
        );

        // A wrapper whose code cannot be read literally shows a neutral label, never the code.
        let opaque = vec![
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","input":"await run(secretPlan)"}}),
        ];
        let events = json_events(&records(&jsonl(&opaque), 0));
        assert_eq!((events[0].kind, events[0].text.as_str()), ("tool", "exec"));
        assert_eq!(feed(&events, 3)[0].kind, "tool");
    }

    #[test]
    fn claude_write_multiedit_and_results() {
        let rows = vec![
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"a","name":"Write","input":{"file_path":"new.txt","content":"one\ntwo"}},
                {"type":"tool_use","id":"b","name":"MultiEdit","input":{"file_path":"m.rs","edits":[
                    {"old_string":"x","new_string":"y"},{"old_string":"p","new_string":"q"}]}},
                {"type":"tool_use","id":"c","name":"Read","input":{"file_path":"src/lib.rs"}}]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"a","content":"password=hunter2 written"},
                {"type":"tool_result","tool_use_id":"b","is_error":true,"content":[{"type":"text","text":"edit failed"}]}]}}),
            json!({"type":"user","isMeta":true,"message":{"content":"hidden meta"}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        let summary: Vec<_> = events
            .iter()
            .map(|e| (e.kind, e.text.as_str(), e.file.as_str(), e.failed))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("diff", "+one\n+two", "new.txt", false),
                ("diff", "-x\n+y", "m.rs", false),
                ("diff", "-p\n+q", "m.rs", false),
                ("command", "Read src/lib.rs", "", false),
                ("result", "password=[REDACTED] written", "", false),
                ("result", "edit failed", "", true),
            ]
        );
    }

    #[test]
    fn a_recorded_codex_interruption_survives_reopening_the_transcript() {
        let rows = [
            json!({"type":"turn_context","payload":{"turn_id":"older"}}),
            json!({"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"actual","reason":"interrupted"}}),
            json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"next"}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "interrupted");
        assert_eq!(events[0].turn_id.as_deref(), Some("actual"));
    }

    #[test]
    fn a_codex_turn_that_failed_shows_why() {
        let ended = |error: Value| json!({"type":"event_msg","payload":{"type":"task_complete","turn_id":"t","last_agent_message":null,"error":error}});
        let rows = [
            ended(json!({"message":"Your access token could not be refreshed."})),
            ended(Value::Null),
            json!({"type":"turn_context","payload":{"turn_id":"next"}}),
            ended(json!({"message":"late"})),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        assert_eq!(events.len(), 1);
        assert!(events[0].kind == "result" && events[0].failed);
        assert_eq!(events[0].tool_use_id, "turn:t");
        assert_eq!(events[0].text, "Your access token could not be refreshed.");
    }

    #[test]
    fn mirrored_codex_messages_are_deduplicated_and_failures_flagged() {
        let rows = vec![
            json!({"type":"event_msg","payload":{"type":"agent_message","message":"같은 답"}}),
            json!({"type":"event_msg","payload":{"type":"token_count"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"같은 답"}]}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","output":"Process exited with code 2"}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","output":{"exit_code":0,"output":"fine"}}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        assert_eq!(events.len(), 3);
        assert!(events[1].failed);
        assert!(!events[2].failed);
        assert_eq!(events[2].text, "fine");
    }

    #[test]
    fn plain_log_pagination_preserves_offsets_around_invalid_and_partial_utf8() {
        use std::io::Write;

        let path = temp_transcript();
        let first = b"user\r\ninvalid \xff\r\n";
        let mut writer = File::create(&path).unwrap();
        writer.write_all(first).unwrap();
        writer.write_all(b"codex\r\nanswer ").unwrap();
        let letter = "끝".as_bytes();
        writer.write_all(&letter[..2]).unwrap();

        let (page, older) = read_last_events(&path, false, 1).unwrap();
        assert!(older);
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].offset, first.len() as u64);
        assert_eq!(page[0].text, "answer �");
        let (previous, older) = read_events_before(&path, false, 1, Some(page[0].offset)).unwrap();
        assert!(!older);
        assert_eq!(previous.len(), 1);
        assert_eq!(
            (previous[0].offset, previous[0].text.as_str()),
            (0, "invalid �")
        );

        writer.write_all(&letter[2..]).unwrap();
        let (page, _) = read_last_events(&path, false, 1).unwrap();
        assert_eq!(
            (page[0].offset, page[0].text.as_str()),
            (first.len() as u64, "answer 끝")
        );
        drop(writer);
        std::fs::remove_file(path).unwrap();
    }

    // Ported from test_plain_privacy.py::test_masking_precedes_all_markers_and_preserves_original_byte_offsets
    #[test]
    fn plain_log_masking_precedes_markers_and_keeps_offsets() {
        let secret = "SYNTHETIC_CONTINUATION_SECRET";
        let visible_code = "```python\ndef greet():\n    return \"hello\"\n```";
        let blocks = [
            format!("password=\"first-line\n{secret}\""),
            format!("api_key='first-line\n{secret}'"),
            format!("-----BEGIN PRIVATE KEY-----\n{secret}\n-----END PRIVATE KEY-----"),
            format!("-----BEGIN CERTIFICATE-----\n{secret}\n-----END CERTIFICATE-----"),
            format!("password=\"first-line\ncodex\n{secret}\nexec\nlast-line\""),
            format!(
                "-----BEGIN RSA PRIVATE KEY-----\ncodex\n{secret}\n-----END RSA PRIVATE KEY-----"
            ),
        ];
        for block in &blocks {
            for newline in ["\n", "\r\n"] {
                let text = format!(
                    "user\n일반 요청 유지\nexec\n{block}\nVISIBLE_RESULT\ncodex\nVISIBLE_REPLY\n{visible_code}\n"
                );
                let data = text.replace('\n', newline).into_bytes();
                let events = plain_events(&data, 123);
                assert!(!format!("{events:?}").contains(secret));
                let kinds: Vec<_> = events.iter().map(|e| e.kind).collect();
                assert_eq!(
                    kinds,
                    ["user", "command", "result", "assistant"],
                    "block {block:?}"
                );
                assert!(events[2].text.contains("VISIBLE_RESULT"));
                assert!(events[3].text.contains(visible_code));
                let find = |needle: String| {
                    let needle = needle.into_bytes();
                    data.windows(needle.len())
                        .position(|w| w == needle.as_slice())
                        .unwrap() as u64
                };
                assert_eq!(events[1].offset, 123 + find(format!("exec{newline}")));
                assert_eq!(
                    events[3].offset,
                    123 + find(format!("codex{newline}VISIBLE_REPLY"))
                );
                assert_eq!(events[3].key(), format!("{}:0", events[3].offset));
            }
        }
    }

    #[test]
    fn bounded_records_skip_the_middle_and_unfinished_tail() {
        let dir = std::env::temp_dir().join(format!("seeagents-bounded-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rollout-big.jsonl");
        let mut rows = codex_rows("codex-one");
        rows.insert(3, json!({"type":"response_item","payload":{"type":"reasoning","text":"x".repeat(1_000_000)}}));
        rows.push(json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"token=sk-secretvalue\n최신 답"}]}}));
        let mut data = jsonl(&rows);
        data.extend_from_slice(b"{\"type\":\"response_item\",\"payload\":{\"unfinished");
        std::fs::write(&path, &data).unwrap();

        let entries = bounded_records(&path).unwrap();
        assert!(
            entries
                .iter()
                .all(|(_, r)| r["payload"]["type"] != "reasoning")
        );
        assert_eq!(entries.first().unwrap().1["type"], "session_meta");
        let events = json_events(&entries);
        let last = events.last().unwrap();
        assert!(last.text.contains("최신 답"));
        assert!(!last.text.contains("sk-secretvalue"));
        // Offsets point at the real record start in the file.
        let (offset, _) = entries.last().unwrap();
        assert_eq!(data[*offset as usize], b'{');

        let (newest, has_older) = read_last_events(&path, true, 2).unwrap();
        assert_eq!(newest.len(), 2);
        assert!(has_older);
        assert!(newest[1].text.contains("최신 답"));
        // The skipped middle is reported at the first tail record.
        let size = data.len() as u64;
        let (with_gap, gap) =
            bounded_records_with_gap(&mut File::open(&path).unwrap(), size).unwrap();
        assert_eq!(with_gap, entries);
        let gap = gap.unwrap();
        assert!(gap > HEAD_BYTES && entries.iter().any(|(offset, _)| *offset == gap));
        let small = dir.join("small.jsonl");
        std::fs::write(&small, jsonl(&codex_rows("codex-two"))).unwrap();
        let len = std::fs::metadata(&small).unwrap().len();
        assert_eq!(
            bounded_records_with_gap(&mut File::open(&small).unwrap(), len)
                .unwrap()
                .1,
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_lists_are_events_and_not_commands() {
        let rows = vec![
            json!({"type":"user","message":{"content":"go"}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"c1","name":"TaskCreate","input":{"subject":"Read","description":"x"}},
                {"type":"tool_use","id":"b","name":"Bash","input":{"command":"ls -la","description":"List the files"}}]}}),
            json!({"type":"user","toolUseResult":{"task":{"id":"1","subject":"Read"}},"message":{"content":[
                {"type":"tool_result","tool_use_id":"c1","content":"Task #1 created successfully: Read"}]}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"u1","name":"TaskUpdate","input":{"taskId":"1","status":"in_progress"}}]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"u1","content":"Updated task #1 status"}]}}),
        ];
        let kinds = |items: &[(u64, Value)]| -> Vec<&'static str> {
            json_events(items).iter().map(|e| e.kind).collect()
        };
        let items = records(&jsonl(&rows), 0);
        assert_eq!(kinds(&items), ["user", "command", "plan", "plan"]);
        let events = json_events(&items);
        assert_eq!(events[1].note, "List the files");
        assert!(events[2].note.is_empty());

        // The page starts below the list: what began it comes along.
        let path = temp_transcript();
        std::fs::write(&path, jsonl(&rows)).unwrap();
        let ((page, ..), marks) = read_events_page_marked(&path, true, 1, None).unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(
            serde_json::to_value(&marks[0].plan).unwrap(),
            json!({"op":"set","steps":[{"id":"1","text":"Read","status":"pending"}]})
        );
        // Also when so much came between that the task is not in the part that is read.
        let mut long = rows.clone();
        // Also a new name, whose result says nothing of its own.
        long.insert(3, json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"n","name":"TaskUpdate","input":{"taskId":"1","subject":"Read all"}}]}}));
        long.insert(4, json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"n","content":"Updated"}]}}));
        let noise = json!({"type":"assistant","message":{"content":[{"type":"text","text":"x".repeat(60_000)}]}});
        long.splice(5..5, std::iter::repeat_n(noise, 50));
        std::fs::write(&path, jsonl(&long)).unwrap();
        let ((page, ..), marks) = read_events_page_marked(&path, true, 1, None).unwrap();
        assert!(matches!(page[0].plan, Some(PlanChange::Update { .. })));
        let whole = json!({"op":"set","steps":[{"id":"1","text":"Read all","status":"pending"}]});
        assert_eq!(serde_json::to_value(&marks[0].plan).unwrap(), whole);
        // The same when nothing here speaks of the list, and for an agent that writes it whole.
        let quiet = &long[..long.len() - 2];
        std::fs::write(&path, jsonl(quiet)).unwrap();
        let (_, marks) = read_events_page_marked(&path, true, 1, None).unwrap();
        assert_eq!(serde_json::to_value(&marks[0].plan).unwrap(), whole);
        // Read on from where the last read ended.
        long.push(
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"more"}]}}),
        );
        long.push(json!({"type":"user","toolUseResult":{"taskId":"1","statusChange":{"from":"in_progress","to":"completed"}},
            "message":{"content":[{"type":"tool_result","tool_use_id":"later","content":"Updated"}]}}));
        std::fs::write(&path, jsonl(&long)).unwrap();
        let (_, marks) = read_events_page_marked(&path, true, 1, None).unwrap();
        assert!(matches!(&marks[0].plan, Some(PlanChange::Set { steps })
            if steps.len() == 1 && steps[0].status == "running" && steps[0].text == "Read all"));

        // A change that was refused is not made.
        let mut refused = rows.clone();
        refused[4]["message"]["content"][0]["is_error"] = json!(true);
        let items = records(&jsonl(&refused), 0);
        assert_eq!(
            kinds(&items),
            ["user", "command", "plan", "command", "result"]
        );
        assert!(json_events(&items)[4].failed);
        std::fs::remove_file(path).unwrap();

        let agy = json!({"step_index":3,"type":"PLANNER_RESPONSE","content":"","tool_calls":[
            {"name":"update_steps","args":{"steps":"[{\"status\":\"in_progress\",\"title\":\"A\"}]"}},
            {"name":"update_focus","args":{"focus":"\"x\""}}]});
        assert_eq!(kinds(&records(&jsonl(&[agy]), 0)), ["plan"]);

        for other in [
            "tools['exec_command']({cmd:'pwd'})",
            "const {exec_command} = tools",
        ] {
            assert!(!only_plan_calls(&format!(
                "await tools.update_plan(p); {other}"
            )));
        }
        assert!(only_plan_calls(
            "await tools.update_plan({plan:[{step:'Check the tools config'}]})"
        ));
        let codex = |output: &str| {
            jsonl(&[
                json!({"type":"response_item","payload":{"type":"function_call","name":"update_plan","call_id":"p",
                    "arguments":"{\"plan\":[{\"step\":\"A\",\"status\":\"in_progress\"}]}"}}),
                json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"p","output":output}}),
            ])
        };
        assert_eq!(kinds(&records(&codex("Plan updated"), 0)), ["plan"]);
        let code = |input: &str| json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"e","input":input}});
        assert!(
            kinds(&records(
                &jsonl(&[code("await tools.update_plan({plan:p})")]),
                0
            ))
            .is_empty()
        );
        assert_eq!(
            kinds(&records(
                &jsonl(&[code(
                    "await tools.update_plan(p); await tools.exec_command({cmd:'ls'})"
                )]),
                0
            )),
            ["command"]
        );
    }

    #[test]
    fn parallel_tool_ids_and_repeated_human_messages_survive_conversion() {
        let rows = vec![
            json!({"type":"user","message":{"content":"repeat"}}),
            json!({"type":"user","message":{"content":"repeat"}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"a","name":"Bash","input":{"command":"echo a"}},
                {"type":"tool_use","id":"b","name":"Bash","input":{"command":"echo b"}}]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"a","content":"a"},
                {"type":"tool_result","tool_use_id":"b","content":"b"}]}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":[{"type":"text","text":"{\"exit_code\":7,\"output\":\"failed\"}"}]}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        assert_eq!(
            events
                .iter()
                .map(|e| e.tool_use_id.as_str())
                .collect::<Vec<_>>(),
            ["", "", "a", "b", "a", "b", "c"]
        );
        assert!(events.last().unwrap().failed);
        let serialized = serde_json::to_value(&events[2]).unwrap();
        assert_eq!(serialized["tool_use_id"], "a");
    }

    #[test]
    fn claude_web_tools_keep_details_and_ids_even_with_empty_results() {
        let rows = vec![
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"s","name":"WebSearch","input":{"query":"Rust docs"}},
                {"type":"tool_use","id":"p","name":"WebFetch","input":{"url":"https://example.com/docs"}},
                {"type":"tool_use","id":"g","name":"Grep","input":{"pattern":"WebSearch"}}]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"p","content":[]},
                {"type":"tool_result","tool_use_id":"s","is_error":true,"content":"failed"}]}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":"s","name":"WebSearch","input":{"query":"Rust docs"}}]}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        assert_eq!(events.len(), 6);
        let search = events[0].web.as_ref().unwrap();
        assert_eq!((search.kind, search.status), ("search", "running"));
        assert_eq!(
            (&*events[0].text, &*events[0].tool_use_id),
            ("Rust docs", "s")
        );
        assert_eq!(events[1].web.as_ref().unwrap().kind, "fetch");
        assert_eq!(events[1].text, "https://example.com/docs");
        assert_eq!(events[2].kind, "command");
        assert!(events[2].web.is_none());
        assert_eq!((&*events[3].text, &*events[3].tool_use_id), ("", "p"));
        assert!(events[4].failed);
        assert_eq!(events[5].tool_use_id, events[0].tool_use_id);
        assert_eq!(
            serde_json::to_value(&events[0]).unwrap()["web"],
            json!({"kind":"search","status":"running"})
        );
    }

    #[test]
    fn codex_web_lifecycle_and_function_calls_keep_matching_ids() {
        let rows = vec![
            json!({"type":"event_msg","payload":{"type":"web_search_begin","call_id":"s"}}),
            json!({"type":"response_item","payload":{"type":"web_search_call","id":"s","status":"in_progress","action":{"type":"search","queries":["Rust docs","Cargo docs"]}}}),
            json!({"type":"event_msg","payload":{"type":"web_search_end","call_id":"s","action":{"type":"search","queries":["Rust docs","Cargo docs"]}}}),
            json!({"type":"response_item","payload":{"type":"web_search_call","id":"s","status":"completed","action":{"type":"search","queries":["Rust docs","Cargo docs"]}}}),
            json!({"type":"response_item","payload":{"type":"web_search_call","id":"p","action":{"type":"open_page","url":"https://example.com/docs"}}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"mcp__browser__web_fetch","call_id":"f","arguments":"{\"url\":\"https://example.com/other\"}"}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"f","output":[]}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        assert_eq!(events.len(), 7);
        assert!(events[..4].iter().all(|e| e.tool_use_id == "s"));
        assert_eq!(events[0].text, "");
        assert_eq!(events[1].text, "Rust docs\nCargo docs");
        assert_eq!(events[1].web.as_ref().unwrap().status, "running");
        assert_eq!(events[2].web.as_ref().unwrap().status, "done");
        assert_eq!(events[3].web.as_ref().unwrap().status, "done");
        assert_eq!(events[4].web.as_ref().unwrap().kind, "fetch");
        assert_eq!(events[4].text, "https://example.com/docs");
        assert_eq!(events[5].web.as_ref().unwrap().kind, "fetch");
        assert_eq!(events[5].tool_use_id, events[6].tool_use_id);
    }

    #[test]
    fn agy_web_queries_urls_and_results_survive_conversion() {
        let planner = json!({"type":"PLANNER_RESPONSE","step_index":3,"tool_calls":[
            {"name":"search_web","id":"call-1","args":{"Query":"\"Rust docs\""}},
            {"name":"read_url_content","args":{"Url":"\"https://example.com/docs\""}},
            {"name":"read_file","args":{"Path":"\"/tmp/code.rs\""}}
        ]});
        let rows = vec![
            planner.clone(),
            json!({"type":"GENERIC","step_index":4,"tool_call_id":"call-1","status":"RUNNING","content":"progress"}),
            json!({"type":"GENERIC","step_index":4,"tool_call_id":"call-1","status":"DONE","content":"OK"}),
            planner,
            json!({"type":"PLANNER_RESPONSE","step_index":5,"tool_calls":[
                {"name":"google_web_search","args":{"query":"cargo"}}
            ]}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        assert_eq!(events.len(), 8);
        assert_eq!(events[0].text, "Rust docs");
        assert_eq!(events[0].web.as_ref().unwrap().kind, "search");
        assert_eq!(events[1].text, "https://example.com/docs");
        assert_eq!(events[1].web.as_ref().unwrap().kind, "fetch");
        assert!(events[2].web.is_none());
        assert_eq!(events[3].kind, "result");
        assert_eq!(events[3].tool_use_id, events[0].tool_use_id);
        assert_eq!(events[4].tool_use_id, events[0].tool_use_id);
        assert_eq!(events[5].tool_use_id, events[1].tool_use_id);
        assert_ne!(events[7].tool_use_id, events[0].tool_use_id);
    }

    #[test]
    fn web_details_are_redacted_before_display() {
        let rows = vec![json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"s","name":"WebSearch","input":{"query":"password=hunter2 docs"}}
        ]}})];
        let events = json_events(&records(&jsonl(&rows), 0));
        assert!(events[0].text.contains("[REDACTED]"));
        assert!(!events[0].text.contains("hunter2"));
    }

    #[test]
    fn codex_wrapped_web_operations_share_result_id_without_collapsing_distinct_actions() {
        let code = r#"text(await tools.web__run({search_query:[{q:"Rust docs"},{q:'Cargo docs'}],open:[{ref_id:"https://example.com/docs"}]})); text(await tools.exec_command({cmd:"pwd"}));"#;
        let rows = vec![
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"functions.exec","call_id":"batch","input":code}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"batch","output":"finished"}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"mcp__codex_apps__search_service_web_run","call_id":"direct","arguments":json!({"search_query":[{"q":"a"},{"q":"b"}],"open":[{"ref_id":"https://example.com"}]}).to_string()}}),
        ];
        let events = json_events(&records(&jsonl(&rows), 0));
        let details: Vec<_> = events
            .iter()
            .filter_map(|e| {
                e.web
                    .as_ref()
                    .map(|w| (w.kind, w.part, e.text.as_str(), e.tool_use_id.as_str()))
            })
            .collect();
        assert_eq!(
            details,
            [
                ("search", Some(0), "Rust docs", "batch"),
                ("search", Some(1), "Cargo docs", "batch"),
                ("fetch", Some(2), "https://example.com/docs", "batch"),
                ("search", Some(0), "a", "direct"),
                ("search", Some(1), "b", "direct"),
                ("fetch", Some(2), "https://example.com", "direct"),
            ]
        );
        assert_eq!(events[3].kind, "command");
        assert_eq!(events[4].kind, "result");
        assert_eq!(events[4].tool_use_id, "batch");
    }
}
