//! Status classification ported from agent-board (`sessions.py`, `data.py`),
//! extended with input waits and unconfirmed activity.
//!
//! States: `running` | `needs` | `failed` | `stopped` | `unknown` | `done`.

use super::redact::{redact, summary};
use super::transcript::{json_events, text_content};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::sync::LazyLock;

/// A native session written within this window is running.
pub const ACTIVE_SECONDS: f64 = 180.0;
/// Quiet for longer than this with no live writer means stopped.
pub const STALE_SECONDS: f64 = 30.0 * 60.0;
/// Registry/stdout logs: written within this window means running.
pub const RECENT_SECONDS: f64 = 90.0;
/// After 30 days without activity, ordinary sessions move to Past sessions.
pub const RECENT_SESSION_DAYS: u32 = 30;
pub const EXPIRE_SECONDS: f64 = RECENT_SESSION_DAYS as f64 * 86400.0;
/// Quiet time before a direct signal (registry status, approval event, a question) counts as "needs input".
pub const NEEDS_QUIET_REGISTRY_SECONDS: f64 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Needs,
    Failed,
    Stopped,
    Unknown,
    Done,
}

impl Status {
    pub const ALL: [Status; 6] = [
        Status::Running,
        Status::Needs,
        Status::Failed,
        Status::Stopped,
        Status::Unknown,
        Status::Done,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Needs => "needs",
            Status::Failed => "failed",
            Status::Stopped => "stopped",
            Status::Unknown => "unknown",
            Status::Done => "done",
        }
    }

    pub fn is_live(self) -> bool {
        matches!(self, Status::Running | Status::Needs)
    }
}

/// How the last turn of a session SeeAgents runs ended, from what its runtime
/// recorded once the turn was over: a failed turn (an error, `refusal`,
/// `max_tokens`) is failed, a stopped one stopped. The same for every provider, as
/// the transcript can lag behind or never record a stop. `None` when the runtime
/// recorded nothing, so the transcript decides.
pub fn managed_end(failed: bool, end_reason: Option<&str>) -> Option<Status> {
    if failed {
        return Some(Status::Failed);
    }
    match end_reason {
        Some("interrupted") => Some(Status::Stopped),
        Some("completed") => Some(Status::Done),
        _ => None,
    }
}

/// What the process snapshot says about a session's writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Writer {
    /// A live agent process is attributed to this session.
    Alive,
    /// The snapshot is reliable and no process owns this session.
    Absent,
    /// The snapshot could not prove absence. Never turn this into `stopped`.
    Unknown,
}

/// Whether a tool call can stop and wait for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallGate {
    /// Runs without asking (Read, Grep, Task, ...). A long quiet period is just a long tool.
    Open,
    /// May show a permission prompt (shell commands, edits, network, MCP tools).
    Permission,
    /// Always waits for the user (a question, a plan to approve).
    Question,
}

/// Classify a tool by name. Unknown tools count as `Open`, so a tool we have never
/// seen can not produce a false "needs input".
pub fn call_gate(tool: &str) -> CallGate {
    let short = tool.rsplit('.').next().unwrap_or(tool);
    match short {
        "AskUserQuestion" | "ExitPlanMode" | "request_user_input" => CallGate::Question,
        "Bash" | "PowerShell" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "WebFetch"
        | "WebSearch" | "shell" | "shell_command" | "local_shell" | "exec_command" | "exec"
        | "apply_patch" => CallGate::Permission,
        _ if short.starts_with("mcp__") => CallGate::Permission,
        _ => CallGate::Open,
    }
}

/// What the readable end of a transcript says about the current turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailState {
    /// The last turn ended with a final (non-commentary) answer.
    pub final_response: bool,
    /// A tool call was issued and no result has been recorded for it yet.
    pub pending_tool_call: bool,
    /// The last meaningful record is an error reported by the agent runtime.
    pub ended_with_error: bool,
    pub aborted: bool,
    /// One of the outstanding calls is a kind that can show a permission prompt.
    pub pending_gated: bool,
    /// One of the outstanding calls is a question to the user.
    pub pending_question: bool,
    /// Codex recorded an approval request that has not been answered yet.
    pub approval_requested: bool,
    /// Tool the user is most likely being asked about (redacted, at most 64 chars).
    pub pending_tool: String,
    /// Its main argument: the command line or file path (redacted, at most 200 chars).
    pub pending_hint: String,
    /// The error that ended the turn says a usage limit was hit (`Some(reset)` when known).
    pub limit: Option<Option<chrono::DateTime<chrono::Utc>>>,
    /// An outstanding call looks something up: web search or fetch, code or file search.
    pub researching: bool,
    /// When the person sent the newest message that was not stopped, as recorded.
    pub turn_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Tools that look things up rather than change them: web search and fetch, code
/// and file search (Claude Code, Codex and MCP names).
pub fn is_research_tool(tool: &str) -> bool {
    let t = tool.to_ascii_lowercase();
    let t = t.rsplit("__").next().unwrap_or(&t);
    matches!(
        t,
        "websearch"
            | "webfetch"
            | "web_search"
            | "web_fetch"
            | "web.run"
            | "web_search_call"
            | "grep"
            | "glob"
            | "search"
            | "fetch"
            | "toolsearch"
    ) || t.contains("search")
        || t.contains("fetch")
        || t.ends_with("_query")
}

#[derive(Debug, Clone)]
struct Outstanding {
    id: String,
    tool: String,
    gate: CallGate,
    hint: String,
}

fn payload_of(record: &Value) -> Option<&Value> {
    record.get("payload").filter(|p| p.is_object())
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn is_true(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(false)
}

/// Main argument of a tool call, for the "waiting for your input" card.
fn call_hint(args: Option<&Value>) -> String {
    let parsed;
    let args = match args {
        Some(Value::String(raw)) => match serde_json::from_str::<Value>(raw) {
            Ok(value) => {
                parsed = value;
                &parsed
            }
            Err(_) => return String::new(),
        },
        Some(other) => other,
        None => return String::new(),
    };
    let Some(map) = args.as_object() else {
        return String::new();
    };
    for key in [
        "command",
        "cmd",
        "file_path",
        "path",
        "url",
        "query",
        "pattern",
    ] {
        match map.get(key) {
            Some(Value::String(s)) if !s.trim().is_empty() => return summary(s, 200),
            Some(Value::Array(parts)) if !parts.is_empty() => {
                let joined = parts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ");
                return summary(&joined, 200);
            }
            _ => {}
        }
    }
    String::new()
}

/// Keep completed turns done, without treating tools/commentary as results.
/// Ported from agent-board `has_final_response`.
pub fn has_final_response(items: &[(u64, Value)]) -> bool {
    tail_state(items).final_response
}

/// Claude writes a compaction summary and a local slash command's input and output
/// as user records; none of them is a prompt the agent answers.
pub(crate) fn is_local_echo(record: &Value, message: &Value) -> bool {
    if is_true(record.get("isCompactSummary")) {
        return true;
    }
    let text = match message.get("content") {
        Some(Value::String(s)) => s.as_str(),
        Some(Value::Array(blocks)) if blocks.len() == 1 => {
            blocks[0].get("text").and_then(Value::as_str).unwrap_or("")
        }
        _ => "",
    };
    let t = text.trim_start();
    [
        "<command-name>",
        "<local-command-stdout>",
        "<local-command-stderr>",
        "<local-command-caveat>",
    ]
    .iter()
    .any(|p| t.starts_with(p))
}

/// A Codex user-role record may contain only injected context or a `!` command the
/// person ran. Only a human text or image prompt starts a new turn when the usual
/// start marker is missing.
fn codex_user_prompt(content: Option<&Value>) -> bool {
    // Checked here only: the transcript and search still show the command.
    let visible = |s: &str| {
        !s.trim_start().starts_with("<user_shell_command>")
            && crate::sessions::visible_user_text(s).is_some()
    };
    match content {
        Some(Value::String(s)) => visible(s),
        Some(Value::Array(blocks)) => blocks.iter().any(|block| match str_of(block, "type") {
            "input_image" => true,
            "text" | "input_text" => visible(str_of(block, "text")),
            _ => false,
        }),
        _ => false,
    }
}

/// Single pass over the tail records: final answer, outstanding tool calls, runtime errors.
pub fn tail_state(items: &[(u64, Value)]) -> TailState {
    tail_state_after_gap(items, None)
}

/// `tail_state` over head and tail records split at `gap` (the first tail
/// offset, when the middle was skipped). Calls issued before the gap may have
/// been answered inside it, so they are not left outstanding.
pub fn tail_state_after_gap(items: &[(u64, Value)], gap: Option<u64>) -> TailState {
    let mut final_response = false;
    let mut ended_with_error = false;
    let mut limit: Option<Option<chrono::DateTime<chrono::Utc>>> = None;
    let mut aborted = false;
    let mut turn_id: Option<&str> = None;
    let mut outstanding: Vec<Outstanding> = Vec::new();
    // Codex `approval_policy: never` means a pending call can not be waiting for approval.
    let mut approvals_off = false;
    // Codex approval request (`exec_approval_request`, ...) not answered yet: (tool, hint).
    let mut approvals: Vec<(String, String, String)> = Vec::new();
    let mut turn_at = None;

    fn settle(outstanding: &mut Vec<Outstanding>, id: &str) {
        outstanding.retain(|call| call.id != id);
    }

    let mut gap = gap;
    for (offset, record) in items {
        if gap.is_some_and(|start| *offset >= start) {
            gap = None;
            turn_id = None;
            outstanding.clear();
            approvals.clear();
        }
        let record_type = str_of(record, "type");
        let recorded_at = || str_of(record, "timestamp").parse().ok();
        match (record_type, payload_of(record)) {
            ("turn_context", Some(payload)) => {
                let policy = str_of(payload, "approval_policy");
                if !policy.is_empty() {
                    approvals_off = policy == "never";
                }
            }
            ("event_msg", Some(payload)) => match str_of(payload, "type") {
                "task_complete" | "turn_complete" => {
                    if turn_id
                        .zip(payload.get("turn_id").and_then(Value::as_str))
                        .is_some_and(|(current, ended)| current != ended)
                    {
                        continue;
                    }
                    aborted = false;
                    let error = payload.get("error").filter(|e| !e.is_null());
                    final_response = error.is_none();
                    ended_with_error = error.is_some();
                    if let Some(error) = error {
                        let at = str_of(record, "timestamp")
                            .parse()
                            .unwrap_or_else(|_| chrono::Utc::now());
                        limit = super::limits::limit_reset(str_of(error, "message"), at);
                    }
                    outstanding.clear();
                    approvals.clear();
                }
                "agent_message" => {
                    aborted = false;
                    final_response = str_of(payload, "phase") != "commentary"
                        && !payload
                            .get("message")
                            .map(text_or_display)
                            .unwrap_or_default()
                            .is_empty();
                    ended_with_error = false;
                }
                "task_started" | "turn_started" => {
                    // No `turn_at`: a `!` command alone is a task too.
                    turn_id = payload.get("turn_id").and_then(Value::as_str);
                    aborted = false;
                    final_response = false;
                    ended_with_error = false;
                    outstanding.clear();
                    approvals.clear();
                }
                "user_message" => {
                    turn_at = recorded_at().or(turn_at);
                    aborted = false;
                    final_response = false;
                    ended_with_error = false;
                    // A steer can arrive while previously issued calls still await approval.
                    if !approvals.iter().any(|(id, _, _)| !id.is_empty()) {
                        outstanding.clear();
                        approvals.clear();
                    }
                }
                "agent_reasoning" => final_response = false,
                "turn_aborted" => {
                    if turn_id
                        .zip(payload.get("turn_id").and_then(Value::as_str))
                        .is_some_and(|(current, ended)| current != ended)
                    {
                        continue;
                    }
                    aborted = true;
                    // It never finishes, so a later `!` command must not report it.
                    turn_at = None;
                    ended_with_error = false;
                    final_response = false;
                    outstanding.clear();
                    approvals.clear();
                }
                "error" | "stream_error" => {
                    aborted = false;
                    final_response = false;
                    ended_with_error = true;
                    let text = payload
                        .get("message")
                        .map(text_or_display)
                        .unwrap_or_default();
                    let at = str_of(record, "timestamp")
                        .parse()
                        .unwrap_or_else(|_| chrono::Utc::now());
                    limit = super::limits::limit_reset(&text, at);
                    approvals.clear();
                    outstanding.clear();
                }
                // Event names from the Codex protocol. They were NOT present in the local
                // rollouts inspected while writing this (Codex persists few event_msg kinds),
                // so this path is best effort.
                kind @ ("exec_approval_request"
                | "apply_patch_approval_request"
                | "request_user_input"
                | "request_permissions"
                | "elicitation_request") => {
                    final_response = false;
                    let tool = match kind {
                        "exec_approval_request" => "exec_command",
                        "apply_patch_approval_request" => "apply_patch",
                        other => other,
                    };
                    let id = str_of(payload, "call_id");
                    approvals.retain(|(key, _, _)| key != id);
                    approvals.push((id.to_owned(), tool.to_owned(), call_hint(Some(payload))));
                }
                // The request was granted and the tool started.
                "exec_command_begin" | "patch_apply_begin" | "exec_command_end"
                | "patch_apply_end" => {
                    approvals.retain(|(id, _, _)| id != str_of(payload, "call_id"))
                }
                _ => {}
            },
            ("response_item", Some(payload)) => {
                let kind = str_of(payload, "type");
                let role = str_of(payload, "role");
                if role == "assistant" {
                    aborted = false;
                    final_response = str_of(payload, "phase") != "commentary"
                        && !payload
                            .get("content")
                            .map(text_content)
                            .unwrap_or_default()
                            .is_empty();
                    ended_with_error = false;
                } else if role == "user" {
                    if !codex_user_prompt(payload.get("content")) {
                        continue;
                    }
                    turn_at = recorded_at().or(turn_at);
                    final_response = false;
                    ended_with_error = false;
                    aborted = false;
                    if !approvals.iter().any(|(id, _, _)| !id.is_empty()) {
                        outstanding.clear();
                        approvals.clear();
                    }
                } else if matches!(
                    kind,
                    "function_call"
                        | "custom_tool_call"
                        | "function_call_output"
                        | "custom_tool_call_output"
                        | "reasoning"
                ) {
                    final_response = false;
                    ended_with_error = false;
                    let call_id = str_of(payload, "call_id");
                    if matches!(kind, "function_call" | "custom_tool_call") {
                        aborted = false;
                    }
                    if kind.ends_with("_output") {
                        approvals.retain(|(id, _, _)| id != call_id);
                    }
                    if !call_id.is_empty() {
                        if kind.ends_with("_output") {
                            settle(&mut outstanding, call_id);
                        } else if kind != "reasoning" {
                            let tool = str_of(payload, "name");
                            let gate = match call_gate(tool) {
                                CallGate::Permission if approvals_off => CallGate::Open,
                                gate => gate,
                            };
                            settle(&mut outstanding, call_id);
                            outstanding.push(Outstanding {
                                id: call_id.to_owned(),
                                tool: summary(tool, 64),
                                gate,
                                hint: call_hint(
                                    payload.get("arguments").or_else(|| payload.get("input")),
                                ),
                            });
                        }
                    }
                }
            }
            // A manual compaction runs between turns; one during a turn is followed
            // by the turn's own records, which decide again.
            ("system", _) if str_of(record, "subtype") == "compact_boundary" => {
                final_response = true;
                ended_with_error = false;
                outstanding.clear();
            }
            ("user" | "assistant", _) if !is_true(record.get("isMeta")) => {
                let Some(message) = record.get("message").filter(|m| m.is_object()) else {
                    continue;
                };
                let blocks: &[Value] = message
                    .get("content")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if record_type == "user" && is_local_echo(record, message) {
                    // A summary or a local command's echo (`/compact`, `/model`) starts
                    // no turn: the session is as finished as it was.
                    continue;
                }
                aborted = false;
                if record_type == "user" {
                    final_response = false;
                    ended_with_error = false;
                    // Esc in Claude Code ends the turn with this marker and nothing else;
                    // a marker followed by the person's next message starts a new turn.
                    let interrupted = |text: &str| {
                        crate::sessions::after_interruption(text).is_some_and(str::is_empty)
                    };
                    if message
                        .get("content")
                        .and_then(Value::as_str)
                        .is_some_and(interrupted)
                        || blocks.iter().any(|block| {
                            str_of(block, "type") == "text" && interrupted(str_of(block, "text"))
                        })
                    {
                        aborted = true;
                        outstanding.clear();
                        continue;
                    }
                    let mut had_result = false;
                    for block in blocks {
                        if str_of(block, "type") == "tool_result" {
                            had_result = true;
                            settle(&mut outstanding, str_of(block, "tool_use_id"));
                        }
                    }
                    if !had_result {
                        // A new human prompt starts a new turn; calls of an interrupted turn are moot.
                        turn_at = recorded_at().or(turn_at);
                        outstanding.clear();
                    }
                } else {
                    for block in blocks {
                        if str_of(block, "type") == "tool_use" {
                            let id = str_of(block, "id");
                            if !id.is_empty() {
                                let tool = str_of(block, "name");
                                settle(&mut outstanding, id);
                                outstanding.push(Outstanding {
                                    id: id.to_owned(),
                                    tool: summary(tool, 64),
                                    gate: call_gate(tool),
                                    hint: call_hint(block.get("input")),
                                });
                            }
                        }
                    }
                    if is_true(record.get("isApiErrorMessage")) || truthy_field(record, "error") {
                        final_response = false;
                        ended_with_error = true;
                        let text = message
                            .get("content")
                            .map(text_or_display)
                            .unwrap_or_default();
                        let at = str_of(record, "timestamp")
                            .parse()
                            .unwrap_or_else(|_| chrono::Utc::now());
                        limit = super::limits::limit_reset(&text, at);
                        approvals.clear();
                        outstanding.clear();
                        continue;
                    }
                    ended_with_error = false;
                    let reason = message.get("stop_reason").and_then(Value::as_str);
                    let ends_with_text = || {
                        json_events(&[(0, record.clone())])
                            .last()
                            .is_some_and(|event| event.kind == "assistant")
                    };
                    final_response = matches!(reason, Some("end_turn" | "stop_sequence"))
                        || (reason.is_none() && ends_with_text());
                }
            }
            _ => {}
        }
    }

    if !approvals.is_empty() {
        final_response = false;
    }
    // A limit only matters while the turn is still stopped by that error.
    let limit = limit.filter(|_| ended_with_error);
    if final_response {
        return TailState {
            final_response,
            ended_with_error,
            aborted,
            limit,
            turn_at,
            ..TailState::default()
        };
    }
    // The call the user is most likely being asked about: a question first, then a
    // permission-gated call, then whatever is outstanding.
    let focus = [CallGate::Question, CallGate::Permission, CallGate::Open]
        .iter()
        .find_map(|gate| outstanding.iter().find(|call| call.gate == *gate));
    let (pending_tool, pending_hint) = match (approvals.first(), focus) {
        (Some((_, tool, hint)), _) => (tool.clone(), hint.clone()),
        (None, Some(call)) => (call.tool.clone(), call.hint.clone()),
        (None, None) => (String::new(), String::new()),
    };
    TailState {
        final_response,
        pending_tool_call: !outstanding.is_empty(),
        ended_with_error,
        pending_gated: outstanding
            .iter()
            .any(|call| call.gate == CallGate::Permission),
        pending_question: outstanding
            .iter()
            .any(|call| call.gate == CallGate::Question),
        approval_requested: !approvals.is_empty(),
        aborted,
        researching: outstanding.iter().any(|call| is_research_tool(&call.tool)),
        pending_tool,
        pending_hint,
        limit,
        turn_at,
    }
}

fn truthy_field(record: &Value, key: &str) -> bool {
    match record.get(key) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn text_or_display(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// What Claude Code says about a session in its pid registry
/// (`~/.claude/sessions/<pid>.json`, field `status`). Only read for live entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reported {
    /// Working: generating, or running a tool.
    Busy,
    /// At the prompt.
    Idle,
    /// Explicitly waiting for the user (value seen in newer Claude Code builds; unverified here).
    Waiting,
    /// A value this build does not know.
    Other,
}

impl Reported {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "busy" | "running" | "working" => Reported::Busy,
            "idle" => Reported::Idle,
            "waiting" | "waiting_for_input" | "needs_input" | "blocked" => Reported::Waiting,
            _ => Reported::Other,
        }
    }
}

/// Which signal decided that a session needs the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedsSource {
    /// Claude Code's own registry says it is not busy while a tool call is outstanding.
    Registry,
    /// Codex recorded an approval request.
    ApprovalEvent,
    /// Antigravity's last step is an `ask_question` call nobody has answered yet.
    QuestionEvent,
    /// A session SeeAgents runs waits on an approval or question listed in SeeAgents.
    Owned,
}

/// Everything status classification looks at for one session.
#[derive(Debug, Clone, Copy)]
pub struct Probe<'a> {
    pub age_seconds: f64,
    pub writer: Writer,
    pub tail: &'a TailState,
    /// Registry status of the live owning process, when there is one.
    pub reported: Option<Reported>,
    /// `sessions.staleMinutes` in seconds.
    pub stale_seconds: f64,
}

impl<'a> Probe<'a> {
    pub fn new(age_seconds: f64, writer: Writer, tail: &'a TailState) -> Self {
        Self {
            age_seconds,
            writer,
            tail,
            reported: None,
            stale_seconds: STALE_SECONDS,
        }
    }
}

/// Is the agent waiting for the user (a permission prompt or a question)?
///
/// A waiting registry entry, unanswered approval or explicit question identifies
/// user input. An outstanding ordinary tool can stay quiet for its entire run.
pub fn needs_input(probe: &Probe) -> Option<NeedsSource> {
    let tail = probe.tail;
    if probe.writer == Writer::Absent {
        return None;
    }
    if probe.reported == Some(Reported::Waiting) {
        return Some(NeedsSource::Registry);
    }
    if tail.final_response || tail.aborted || tail.ended_with_error {
        return None;
    }
    if tail.approval_requested {
        return Some(NeedsSource::ApprovalEvent);
    }
    if tail.pending_question {
        return Some(NeedsSource::QuestionEvent);
    }
    None
}

/// Runtime reports and completed turns precede filesystem activity. A recent
/// unfinished transcript is evidence of activity even between process scans.
pub fn classify(probe: &Probe) -> Status {
    let (age_seconds, writer, tail) = (probe.age_seconds, probe.writer, probe.tail);
    if tail.aborted {
        return Status::Stopped;
    }
    if needs_input(probe).is_some() {
        return Status::Needs;
    }
    match probe.reported {
        Some(Reported::Busy) => return Status::Running,
        Some(Reported::Idle) if !tail.ended_with_error => return Status::Done,
        Some(Reported::Idle) if tail.ended_with_error => return Status::Failed,
        _ => {}
    }
    // Nothing will retry a turn stopped by a usage limit or whose process is gone.
    if tail.ended_with_error {
        return if tail.limit.is_none() && writer != Writer::Absent && age_seconds <= ACTIVE_SECONDS
        {
            Status::Unknown
        } else {
            Status::Failed
        };
    }
    if tail.final_response {
        return Status::Done;
    }
    if age_seconds <= ACTIVE_SECONDS.min(probe.stale_seconds) {
        return Status::Running;
    }
    if writer == Writer::Alive && !tail.final_response && !tail.ended_with_error {
        return Status::Running;
    }
    if writer == Writer::Absent && age_seconds > probe.stale_seconds {
        return Status::Stopped;
    }
    Status::Unknown
}

/// Use the same verdict for cards and their running-agent counter.
pub fn actively_running(status: Status, _probe: &Probe) -> bool {
    status == Status::Running
}

/// [`classify`] with no registry data and the default stale threshold.
pub fn classify_native(age_seconds: f64, writer: Writer, tail: &TailState) -> Status {
    classify(&Probe::new(age_seconds, writer, tail))
}

static FOOTER_COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\d,]+$").unwrap());
static ERROR_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:error\b|fatal\b|failed\b|failure\b|\w+(?:Error|Exception):|시작 실패|오류|실패)",
        r"|(?:command not found|no such file or directory|permission denied",
        r"|exited (?:with (?:code|status) )?[1-9]\d*|종료 코드\s*[1-9])",
    ))
    .unwrap()
});

/// Redacted, non-empty, trimmed lines of a plain log.
pub fn meaningful_lines(log: &str) -> Vec<String> {
    redact(log)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Does a plain stdout log end in an error? Only the known Codex usage footer
/// is skipped, never arbitrary later output. Ported from agent-board `ended_in_error`.
pub fn ended_in_error(log: &str) -> bool {
    let mut lines = meaningful_lines(log);
    let n = lines.len();
    if n >= 2 && lines[n - 2] == "tokens used" && FOOTER_COUNT.is_match(&lines[n - 1]) {
        lines.truncate(n - 2);
    } else if lines.last().is_some_and(|l| l == "tokens used") {
        lines.pop();
    }
    lines.last().is_some_and(|last| ERROR_LINE.is_match(last))
}

/// Classify a registry / plain stdout log. `writing`: Some(true) = a writer has the
/// file open, Some(false) = known not to, None = the process snapshot is unreliable.
/// Ported from agent-board `data.classify`.
pub fn classify_log(
    age_seconds: f64,
    writing: Option<bool>,
    has_result: bool,
    log: &str,
) -> Status {
    if writing == Some(true) || age_seconds <= RECENT_SECONDS {
        return Status::Running;
    }
    if has_result {
        return Status::Done;
    }
    if ended_in_error(log) {
        return Status::Failed;
    }
    // Unknown process snapshots must never turn a quiet live task into stopped.
    if writing == Some(false) && age_seconds > STALE_SECONDS {
        return Status::Stopped;
    }
    Status::Running
}

#[cfg(test)]
mod tests {
    use super::super::transcript::tests::{claude_rows, codex_rows};
    use super::*;
    use serde_json::json;

    #[test]
    fn a_managed_turn_ends_from_what_its_runtime_recorded() {
        assert_eq!(managed_end(true, Some("completed")), Some(Status::Failed));
        assert_eq!(managed_end(true, None), Some(Status::Failed));
        assert_eq!(
            managed_end(false, Some("interrupted")),
            Some(Status::Stopped)
        );
        assert_eq!(managed_end(false, Some("completed")), Some(Status::Done));
        assert_eq!(managed_end(false, None), None);
    }

    fn items(rows: Vec<Value>) -> Vec<(u64, Value)> {
        rows.into_iter()
            .enumerate()
            .map(|(i, r)| (i as u64, r))
            .collect()
    }

    // Ported from test_data.py::test_status_precedence
    #[test]
    fn log_status_precedence() {
        let cases: [(f64, bool, bool, &str, Status); 15] = [
            (0.0, false, false, "", Status::Running),
            (90.0, false, true, "error: bad", Status::Running),
            (91.0, true, true, "", Status::Running),
            (91.0, false, true, "error: bad", Status::Done),
            (
                91.0,
                false,
                false,
                "시작 실패: timeout command not found",
                Status::Failed,
            ),
            (91.0, false, false, "ERROR: failed to start", Status::Failed),
            (
                91.0,
                false,
                false,
                "Traceback (most recent call last):\nRuntimeError: execution failed",
                Status::Failed,
            ),
            (
                91.0,
                false,
                false,
                "exec\ncmd exited with code 1",
                Status::Failed,
            ),
            (
                91.0,
                false,
                false,
                "ERROR: old\nexec\ncmd succeeded in 1s",
                Status::Running,
            ),
            (
                200.0,
                false,
                false,
                "ERROR: temporary\nRetry completed successfully\nAll tasks finished",
                Status::Running,
            ),
            (
                200.0,
                false,
                false,
                "ERROR: temporary\nRetry completed successfully\ntokens used\n123",
                Status::Running,
            ),
            (
                200.0,
                false,
                false,
                "ERROR: temporary\n복구 완료\n정상 종료",
                Status::Running,
            ),
            (
                200.0,
                false,
                false,
                "ERROR: temporary\n다음 작업을 처리하는 중",
                Status::Running,
            ),
            (
                200.0,
                false,
                false,
                "Retry completed successfully\nERROR: final failure\ntokens used\n123",
                Status::Failed,
            ),
            (200.0, false, false, "codex\n계속 확인 중", Status::Running),
        ];
        for (age, writing, out, log, expected) in cases {
            assert_eq!(
                classify_log(age, Some(writing), out, log),
                expected,
                "age {age} log {log:?}"
            );
        }
    }

    // Ported from test_stopped.py::test_stale_threshold_and_writer_precedence
    // and test_terminal_results_keep_precedence_over_stopped
    #[test]
    fn log_stale_threshold_and_writer_precedence() {
        let log = "exec\necho synthetic\n";
        assert_eq!(
            classify_log(STALE_SECONDS - 1.0, Some(false), false, log),
            Status::Running
        );
        assert_eq!(
            classify_log(STALE_SECONDS, Some(false), false, log),
            Status::Running
        );
        assert_eq!(
            classify_log(STALE_SECONDS + 1.0, Some(false), false, log),
            Status::Stopped
        );
        assert_eq!(
            classify_log(115.0 * 3600.0, Some(false), false, log),
            Status::Stopped
        );
        assert_eq!(
            classify_log(115.0 * 3600.0, Some(true), false, log),
            Status::Running
        );
        assert_eq!(
            classify_log(115.0 * 3600.0, None, false, log),
            Status::Running
        );
        assert_eq!(classify_log(36000.0, Some(false), true, ""), Status::Done);
        assert_eq!(
            classify_log(36000.0, Some(false), false, "Error: synthetic failure"),
            Status::Failed
        );
    }

    // Ported from test_stopped.py::test_incomplete_native_session_uses_same_stale_rule
    #[test]
    fn incomplete_native_session_uses_stale_rule() {
        let mut codex = codex_rows("codex-one");
        codex.pop();
        let claude = claude_rows("claude-one", "")[..1].to_vec();
        for rows in [codex, claude] {
            let tail = tail_state(&items(rows));
            assert!(!tail.final_response);
            for (age, expected) in [
                (STALE_SECONDS - 1.0, Status::Unknown),
                (STALE_SECONDS, Status::Unknown),
                (STALE_SECONDS + 1.0, Status::Stopped),
            ] {
                assert_eq!(classify_native(age, Writer::Absent, &tail), expected);
                assert_eq!(classify_native(age, Writer::Alive, &tail), Status::Running);
                // An unreliable snapshot must never produce `stopped`.
                assert_eq!(
                    classify_native(age, Writer::Unknown, &tail),
                    Status::Unknown
                );
            }
        }
    }

    // Ported from test_stopped.py::test_commentary_and_tool_use_are_not_final_responses
    #[test]
    fn commentary_and_tool_use_are_not_final_responses() {
        let mut codex = codex_rows("codex-one");
        let last = codex.len() - 1;
        codex[last]["payload"]["phase"] = json!("commentary");
        let mut claude = claude_rows("claude-one", "");
        claude[1]["message"]["stop_reason"] = json!("tool_use");
        for rows in [codex, claude] {
            let tail = tail_state(&items(rows));
            assert!(!tail.final_response);
            assert_eq!(
                classify_native(3600.0, Writer::Absent, &tail),
                Status::Stopped
            );
        }
    }

    // Ported from test_stopped.py::test_codex_completion_markers_and_new_turn
    #[test]
    fn codex_completion_markers_and_new_turn() {
        for ending in ["agent_message", "task_complete", "turn_complete"] {
            let mut rows = codex_rows("codex-one");
            rows.pop();
            rows.push(json!({"type":"event_msg","payload":{"type":ending,"message":"합성 완료"}}));
            let tail = tail_state(&items(rows.clone()));
            assert!(tail.final_response, "{ending}");
            assert_eq!(classify_native(300.0, Writer::Absent, &tail), Status::Done);
            rows.push(
                json!({"type":"event_msg","payload":{"type":"user_message","message":"새 요청"}}),
            );
            let tail = tail_state(&items(rows));
            assert!(!tail.final_response);
            assert_eq!(
                classify_native(STALE_SECONDS + 1.0, Writer::Absent, &tail),
                Status::Stopped
            );
        }
    }

    #[test]
    fn a_codex_turn_that_ended_with_an_error_failed() {
        let mut rows = codex_rows("codex-one");
        rows.pop();
        rows.push(json!({"type":"event_msg","payload":{"type":"task_complete","error":{"message":"Your access token could not be refreshed."}}}));
        let tail = tail_state(&items(rows.clone()));
        assert!(tail.ended_with_error && !tail.final_response);
        assert_eq!(
            classify_native(300.0, Writer::Absent, &tail),
            Status::Failed
        );
        rows.push(json!({"type":"event_msg","payload":{"type":"task_complete","error":null}}));
        assert!(!tail_state(&items(rows)).ended_with_error);
    }

    #[test]
    fn claude_final_response_rules() {
        // Text with no stop_reason counts (older logs); end_turn counts; a later user/tool record resets.
        let rows = claude_rows("claude-one", "");
        assert!(has_final_response(&items(rows.clone())));
        let mut done = rows.clone();
        done.push(json!({"type":"assistant","message":{"stop_reason":"end_turn","content":[{"type":"text","text":"끝"}]}}));
        assert!(has_final_response(&items(done.clone())));
        done.push(json!({"type":"user","message":{"content":"다음 요청"}}));
        assert!(!has_final_response(&items(done)));
        let mut meta = rows;
        meta.push(json!({"type":"user","isMeta":true,"message":{"content":"meta"}}));
        assert!(has_final_response(&items(meta)));
    }

    #[test]
    fn recent_write_is_running_and_done_needs_final_answer() {
        let done = TailState {
            final_response: true,
            ..Default::default()
        };
        assert_eq!(classify_native(0.0, Writer::Absent, &done), Status::Done);
        assert_eq!(
            classify_native(ACTIVE_SECONDS, Writer::Absent, &done),
            Status::Done
        );
        assert_eq!(
            classify_native(ACTIVE_SECONDS + 1.0, Writer::Absent, &done),
            Status::Done
        );
        // An idle interactive process after a finished turn is done, not running.
        assert_eq!(
            classify_native(ACTIVE_SECONDS + 1.0, Writer::Alive, &done),
            Status::Done
        );
        assert_eq!(
            classify_native(ACTIVE_SECONDS + 1.0, Writer::Unknown, &done),
            Status::Done
        );
    }

    #[test]
    fn running_counter_excludes_grace_period_and_stale_unknown_writers() {
        let done = TailState {
            final_response: true,
            ..Default::default()
        };
        let open = TailState::default();
        let approval = TailState {
            approval_requested: true,
            ..Default::default()
        };
        let error = TailState {
            ended_with_error: true,
            ..Default::default()
        };
        for (tail, status) in [
            (&done, Status::Done),
            (&approval, Status::Needs),
            (&error, Status::Unknown),
        ] {
            let probe = Probe::new(1.0, Writer::Unknown, tail);
            assert_eq!(classify(&probe), status);
            assert!(!actively_running(classify(&probe), &probe));
        }
        let old = Probe::new(STALE_SECONDS + 1.0, Writer::Unknown, &open);
        assert_eq!(classify(&old), Status::Unknown);
        assert!(!actively_running(classify(&old), &old));
        let quiet = Probe::new(ACTIVE_SECONDS + 1.0, Writer::Absent, &open);
        assert_eq!(classify(&quiet), Status::Unknown);
        assert!(!actively_running(classify(&quiet), &quiet));
        let long_running = Probe {
            writer: Writer::Alive,
            ..old
        };
        assert!(actively_running(classify(&long_running), &long_running));
        let fresh = Probe::new(10.0, Writer::Unknown, &open);
        assert!(actively_running(classify(&fresh), &fresh));
        let idle = Probe {
            reported: Some(Reported::Idle),
            writer: Writer::Alive,
            ..fresh
        };
        assert!(!actively_running(classify(&idle), &idle));
        for status in [Status::Needs, Status::Done, Status::Failed, Status::Stopped] {
            assert!(!actively_running(status, &fresh));
        }
    }

    fn claude_pending(tool: &str, input: Value) -> TailState {
        let call = json!({"type":"assistant","message":{"stop_reason":"tool_use","content":[
            {"type":"tool_use","id":"toolu_9","name":tool,"input":input}]}});
        tail_state(&items(vec![call]))
    }

    fn probe<'a>(
        age: f64,
        writer: Writer,
        tail: &'a TailState,
        reported: Option<&str>,
    ) -> Probe<'a> {
        Probe {
            reported: reported.map(Reported::parse),
            ..Probe::new(age, writer, tail)
        }
    }

    #[test]
    fn pending_calls_are_tracked_and_settled() {
        let pending = json!({"type":"assistant","message":{"stop_reason":"tool_use","content":[
            {"type":"tool_use","id":"toolu_9","name":"Bash","input":{"command":"rm -rf build --token abcdef"}}]}});
        let tail = tail_state(&items(vec![pending.clone()]));
        assert!(tail.pending_tool_call && tail.pending_gated && !tail.pending_question);
        assert_eq!(tail.pending_tool, "Bash");
        // The hint is redacted like everything else.
        assert_eq!(tail.pending_hint, "rm -rf build --token [REDACTED]");

        // Once the result arrives the call is no longer pending.
        let result = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_9","content":"ok"}]}});
        let tail = tail_state(&items(vec![pending.clone(), result]));
        assert_eq!(tail, TailState::default());

        // Codex: call without output is pending; output clears it.
        let call = json!({"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"c1","arguments":"{\"cmd\":\"cargo build\"}"}});
        let output = json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"ok"}});
        let tail = tail_state(&items(vec![call.clone()]));
        assert!(tail.pending_tool_call && tail.pending_gated);
        assert_eq!(
            (tail.pending_tool.as_str(), tail.pending_hint.as_str()),
            ("exec_command", "cargo build")
        );
        assert!(!tail_state(&items(vec![call, output])).pending_tool_call);

        // A new human prompt abandons the calls of an interrupted turn.
        let prompt = json!({"type":"user","message":{"content":"그만하고 다른 것 해줘"}});
        assert!(!tail_state(&items(vec![pending, prompt])).pending_tool_call);
    }

    #[test]
    fn tools_are_classified_by_whether_they_can_ask() {
        for tool in [
            "Bash",
            "Edit",
            "Write",
            "WebFetch",
            "mcp__github__create_issue",
            "exec_command",
            "functions.exec",
            "apply_patch",
        ] {
            assert_eq!(call_gate(tool), CallGate::Permission, "{tool}");
        }
        for tool in ["AskUserQuestion", "ExitPlanMode", "request_user_input"] {
            assert_eq!(call_gate(tool), CallGate::Question, "{tool}");
        }
        for tool in [
            "Read",
            "Grep",
            "Glob",
            "Task",
            "Agent",
            "TodoWrite",
            "",
            "something_new",
        ] {
            assert_eq!(call_gate(tool), CallGate::Open, "{tool}");
        }
    }

    // Path 1: Claude Code's pid registry status.
    #[test]
    fn needs_input_from_registry_status() {
        let tail = claude_pending("Bash", json!({"command":"build"}));
        for age in [0.0, 20.0, 900.0] {
            for (report, expected) in [
                ("waiting", Status::Needs),
                ("busy", Status::Running),
                ("idle", Status::Done),
                ("other", Status::Running),
            ] {
                assert_eq!(
                    classify(&probe(age, Writer::Alive, &tail, Some(report))),
                    expected
                );
            }
        }
    }

    #[test]
    fn quiet_tools_only_wait_for_an_explicit_question_or_approval() {
        for tool in ["Bash", "Edit", "Read", "Task", "mcp__tool"] {
            let tail = claude_pending(tool, json!({"command":"build"}));
            for age in [0.0, 20.0, 120.0, 600.0] {
                assert_eq!(classify_native(age, Writer::Alive, &tail), Status::Running);
                assert!(needs_input(&Probe::new(age, Writer::Alive, &tail)).is_none());
            }
        }
        let ask = claude_pending("AskUserQuestion", json!({"questions":[]}));
        assert_eq!(classify_native(0.0, Writer::Alive, &ask), Status::Needs);
    }

    // Path 3: Codex approval policy and approval-request events.
    #[test]
    fn codex_approval_policy_and_request_events() {
        let call = json!({"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"c1","arguments":"{\"cmd\":\"npm publish\"}"}});
        let policy = |value: &str| json!({"type":"turn_context","payload":{"model":"gpt-6-astra","approval_policy":value}});

        // approval_policy=never: a pending command can not be waiting for approval.
        let never = tail_state(&items(vec![policy("never"), call.clone()]));
        assert!(never.pending_tool_call && !never.pending_gated);
        assert_eq!(
            classify_native(600.0, Writer::Alive, &never),
            Status::Running
        );

        // A policy permitting approvals does not itself request approval.
        let on_request = tail_state(&items(vec![policy("on-request"), call.clone()]));
        assert!(on_request.pending_gated);
        assert_eq!(
            classify_native(19.0, Writer::Alive, &on_request),
            Status::Running
        );
        assert_eq!(
            classify_native(20.0, Writer::Alive, &on_request),
            Status::Running
        );

        // An approval-request event is a direct signal: 3 quiet seconds, writer alive or unknown.
        let request = json!({"type":"event_msg","payload":{"type":"exec_approval_request","call_id":"c1",
            "command":["npm","publish","--token","abcdef"],"cwd":"/synthetic/project"}});
        let asked = tail_state(&items(vec![policy("never"), call.clone(), request.clone()]));
        assert!(asked.approval_requested);
        assert_eq!(asked.pending_tool, "exec_command");
        assert_eq!(asked.pending_hint, "npm publish --token [REDACTED]");
        assert_eq!(classify_native(2.0, Writer::Alive, &asked), Status::Needs);
        assert_eq!(classify_native(3.0, Writer::Alive, &asked), Status::Needs);
        assert_eq!(classify_native(3.0, Writer::Unknown, &asked), Status::Needs);
        assert_eq!(
            needs_input(&Probe::new(3.0, Writer::Unknown, &asked)),
            Some(NeedsSource::ApprovalEvent)
        );
        assert_eq!(
            classify_native(600.0, Writer::Absent, &asked),
            Status::Unknown
        );

        // Answered: the tool started, or its output arrived, or the turn ended.
        let begin =
            json!({"type":"event_msg","payload":{"type":"exec_command_begin","call_id":"c1"}});
        let output = json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"ok"}});
        let aborted = json!({"type":"event_msg","payload":{"type":"turn_aborted"}});
        for after in [begin, output, aborted] {
            let tail = tail_state(&items(vec![call.clone(), request.clone(), after]));
            assert!(!tail.approval_requested);
        }
        let patch = json!({"type":"event_msg","payload":{"type":"apply_patch_approval_request","call_id":"c2"}});
        assert_eq!(tail_state(&items(vec![patch])).pending_tool, "apply_patch");
    }

    #[test]
    fn previous_turn_cannot_end_a_new_turn() {
        for end in ["task_complete", "turn_aborted"] {
            let event = |kind, id| json!({"type":"event_msg","payload":{"type":kind,"turn_id":id}});
            let recent = items(vec![
                event("task_started", "a"),
                event("task_started", "b"),
                event(end, "a"),
            ]);
            let tail = tail_state(&recent);
            assert!(!tail.aborted && !tail.final_response);
        }
    }

    #[test]
    fn stale_threshold_comes_from_the_probe() {
        let tail = TailState::default();
        let mut p = Probe::new(700.0, Writer::Absent, &tail);
        assert_eq!(classify(&p), Status::Unknown);
        p.stale_seconds = 600.0;
        assert_eq!(classify(&p), Status::Stopped);
    }

    #[test]
    fn calls_before_a_skipped_middle_are_not_left_waiting() {
        let ask = json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"q","name":"AskUserQuestion","input":{}}]}});
        let other = json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"r","name":"Read","input":{}}]}});
        let result = json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"r","content":"ok"}]}});
        let rows = vec![(0, ask), (900_000, other), (901_000, result)];
        assert!(tail_state(&rows).pending_question);
        let tail = tail_state_after_gap(&rows, Some(900_000));
        assert!(!tail.pending_tool_call && !tail.pending_question);
    }

    #[test]
    fn claude_esc_interrupt_stops_the_turn() {
        let call = json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"b","name":"Bash","input":{"command":"sleep 99"}}]}});
        let interrupted = json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"b","is_error":true,"content":"The user doesn't want to proceed with this tool use."},
            {"type":"text","text":"[Request interrupted by user for tool use]"}]}});
        let tail = tail_state(&items(vec![call.clone(), interrupted.clone()]));
        assert!(tail.aborted && !tail.pending_tool_call);
        assert_eq!(
            classify_native(600.0, Writer::Alive, &tail),
            Status::Stopped
        );
        let streaming = json!({"type":"user","message":{"content":[
            {"type":"text","text":"[Request interrupted by user]"}]}});
        assert!(tail_state(&items(vec![streaming])).aborted);
        // A new prompt starts a new turn.
        let prompt = json!({"type":"user","message":{"content":"다시 해줘"}});
        assert!(!tail_state(&items(vec![call.clone(), interrupted.clone(), prompt])).aborted);
        // Claude Code puts the stop marker in front of the next message: still a new turn.
        let marked = json!({"type":"user","message":{"content":[
            {"type":"text","text":"[Request interrupted by user for tool use]\n\n이거 뭐지?"}]}});
        assert!(!tail_state(&items(vec![call, interrupted, marked])).aborted);
    }

    #[test]
    fn runtime_errors_mark_failed() {
        let api_error = json!({"type":"assistant","isApiErrorMessage":true,"message":{"content":[{"type":"text","text":"API Error: 529"}]}});
        let tail = tail_state(&items(vec![
            claude_rows("s", "")[0].clone(),
            api_error.clone(),
        ]));
        assert!(tail.ended_with_error && !tail.final_response);
        // A live process may still retry; a gone one never will.
        assert_eq!(
            classify_native(60.0, Writer::Unknown, &tail),
            Status::Unknown
        );
        assert_eq!(classify_native(60.0, Writer::Absent, &tail), Status::Failed);
        let idle = Probe {
            reported: Some(Reported::Idle),
            ..Probe::new(60.0, Writer::Alive, &tail)
        };
        assert_eq!(classify(&idle), Status::Failed);
        // A usage limit is not retried within the grace period.
        let limited = tail_state(&items(vec![
            json!({"type":"event_msg","timestamp":"2026-01-02T10:00:00Z","payload":{"type":"error","message":"You've hit your usage limit. Try again in 2 hours."}}),
        ]));
        assert!(limited.limit.is_some());
        assert_eq!(
            classify_native(10.0, Writer::Alive, &limited),
            Status::Failed
        );
        assert_eq!(
            classify_native(600.0, Writer::Absent, &tail),
            Status::Failed
        );
        assert_eq!(classify_native(600.0, Writer::Alive, &tail), Status::Failed);
        assert_eq!(
            classify_native(36000.0, Writer::Absent, &tail),
            Status::Failed
        );

        // A retry that succeeds clears the error.
        let recovered = json!({"type":"assistant","message":{"stop_reason":"end_turn","content":[{"type":"text","text":"완료"}]}});
        let tail = tail_state(&items(vec![api_error, recovered]));
        assert!(!tail.ended_with_error);
        assert_eq!(classify_native(600.0, Writer::Absent, &tail), Status::Done);

        let codex_error =
            json!({"type":"event_msg","payload":{"type":"error","message":"stream disconnected"}});
        let tail = tail_state(&items(vec![codex_error]));
        assert_eq!(
            classify_native(600.0, Writer::Absent, &tail),
            Status::Failed
        );
    }

    #[test]
    fn status_changes_only_when_a_growing_file_completes_the_new_prompt() {
        use super::super::transcript::bounded_records;
        use std::io::{BufWriter, Write};

        let path = std::env::temp_dir().join(format!("seeagents-status-{}", uuid::Uuid::new_v4()));
        let mut writer = BufWriter::new(std::fs::File::create_new(&path).unwrap());
        let state = || tail_state(&bounded_records(&path).unwrap());
        assert_eq!(state(), TailState::default());

        for _ in 0..12_000 {
            writer.write_all(b"{\"type\":\"metadata\"}\n").unwrap();
        }
        writeln!(
            writer,
            r#"{{"type":"metadata","blob":"{}"}}"#,
            "x".repeat(3 * 1024 * 1024)
        )
        .unwrap();
        writer.write_all(b"{\"type\":\"event_msg\",\"payload\":{\"type\":\"error\",\"message\":\"Usage limit reached\"}}\n").unwrap();
        // The usual turn-start marker is damaged. The next readable user prompt
        // is sufficient evidence that the previous error no longer ends the log.
        writer
            .write_all(b"{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}\n")
            .unwrap();
        writer.write_all(b"{\"text\":\"\xff\"}\n").unwrap();
        let prompt = r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"재시도"}]}}"#;
        let split = prompt.find('재').unwrap() + 1;
        writer.write_all(&prompt.as_bytes()[..split]).unwrap();
        writer.flush().unwrap();
        let failed = state();
        assert_eq!(failed.limit, Some(None));
        assert_eq!(
            classify_native(600.0, Writer::Alive, &failed),
            Status::Failed
        );

        writer.write_all(&prompt.as_bytes()[split..]).unwrap();
        writer.write_all(b"\n").unwrap();
        writer.flush().unwrap();
        assert_eq!(state(), TailState::default());
        assert_eq!(
            classify_native(600.0, Writer::Alive, &state()),
            Status::Running
        );
        drop(writer);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn new_codex_prompt_drops_pending_calls_even_if_turn_start_is_missing() {
        let waiting = json!({"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"old"}});
        let approval = json!({"type":"event_msg","payload":{"type":"exec_approval_request"}});
        let user = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"try again"}]}});
        let mut rows = items(vec![waiting, approval]);
        assert_eq!(
            classify_native(600.0, Writer::Alive, &tail_state(&rows)),
            Status::Needs
        );
        let before_context = tail_state(&rows);
        let mut context = user.clone();
        context["payload"]["content"][0]["text"] =
            json!("<environment_context>workspace</environment_context>");
        rows.push((2, context));
        assert_eq!(tail_state(&rows), before_context);
        rows.push((3, user));
        assert_eq!(tail_state(&rows), TailState::default());
    }

    #[test]
    fn a_codex_shell_command_is_not_a_message_from_the_person() {
        let at = |second: u32| format!("2026-12-01T10:00:{second:02}Z");
        let event = |second, kind: &str| json!({"type":"event_msg","timestamp":at(second),"payload":{"type":kind}});
        let user = |second, text: &str| json!({"type":"response_item","timestamp":at(second),"payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}});
        let shell = |second| {
            user(
                second,
                "<user_shell_command>\n<command>\nls\n</command>\n<result>\nExit code: 0\n</result>\n</user_shell_command>",
            )
        };
        // `!ls` on its own is a whole task without a message.
        let command = [
            event(5, "task_started"),
            json!({"type":"event_msg","timestamp":at(6),"payload":{"type":"exec_command_end","call_id":"u","source":"user_shell"}}),
            shell(6),
            event(7, "task_complete"),
        ];
        let turn = |end: &str| {
            let mut rows = vec![event(1, "task_started"), user(2, "go"), event(3, end)];
            rows.extend(command.clone());
            tail_state(&items(rows))
        };
        let done = turn("task_complete");
        assert!(done.final_response);
        assert_eq!(done.turn_at, at(2).parse().ok());
        // The stopped turn before it did not finish with the command.
        let stopped = turn("turn_aborted");
        assert!(stopped.final_response);
        assert_eq!(stopped.turn_at, None);
        assert_eq!(tail_state(&items(command.to_vec())).turn_at, None);

        // Run while the agent works, it leaves that turn as it was.
        let call = json!({"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"c"}});
        let mut rows = vec![event(1, "task_started"), user(2, "go"), call];
        let before = tail_state(&items(rows.clone()));
        assert!(before.pending_tool_call);
        rows.push(shell(4));
        assert_eq!(tail_state(&items(rows)), before);
    }

    #[test]
    fn ended_in_error_ignores_only_the_usage_footer() {
        assert!(ended_in_error(
            "work\nValueError: synthetic\ntokens used\n1,234"
        ));
        assert!(ended_in_error("work\npermission denied\ntokens used"));
        assert!(!ended_in_error("ERROR: early\nall good"));
        assert!(!ended_in_error(""));
        assert!(ended_in_error("종료 코드 2"));
    }

    #[test]
    fn compaction_and_local_commands_keep_a_turn_finished() {
        let items: Vec<(u64, Value)> = [
            json!({"type":"assistant","message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"ok"}]}}),
            json!({"type":"system","subtype":"compact_boundary"}),
            json!({"type":"user","isCompactSummary":true,"message":{"role":"user","content":"This session is being continued..."}}),
            json!({"type":"user","isMeta":true,"message":{"role":"user","content":"<local-command-caveat>x</local-command-caveat>"}}),
            json!({"type":"user","message":{"role":"user","content":"<command-name>/compact</command-name>"}}),
            json!({"type":"user","message":{"role":"user","content":"<local-command-stdout>Compacted</local-command-stdout>"}}),
        ]
        .into_iter()
        .map(|v| (0, v))
        .collect();
        assert!(tail_state(&items).final_response);
        // The answer before the boundary may be out of the tail window.
        assert!(tail_state(&items[1..]).final_response);
        let mut more = items.clone();
        more.push((
            0,
            json!({"type":"user","message":{"role":"user","content":"next question"}}),
        ));
        assert!(!tail_state(&more).final_response);
    }

    #[test]
    fn approval_survives_parallel_output_and_steer_until_matching_call() {
        let request = |id| json!({"type":"event_msg","payload":{"type":"exec_approval_request","call_id":id}});
        let output = |id| json!({"type":"response_item","payload":{"type":"function_call_output","call_id":id,"output":"ok"}});
        let steer =
            json!({"type":"event_msg","payload":{"type":"user_message","message":"keep going"}});
        let mut rows = items(vec![request("a"), request("b"), output("b"), steer]);
        let tail = tail_state(&rows);
        assert!(tail.approval_requested);
        assert_eq!(classify_native(30.0, Writer::Unknown, &tail), Status::Needs);
        rows.push((4, output("a")));
        assert!(!tail_state(&rows).approval_requested);
    }

    #[test]
    fn aborted_turn_is_stopped_until_new_turn_and_relative_limit_uses_record_time() {
        let abort = json!({"type":"event_msg","payload":{"type":"turn_aborted"}});
        let mut rows = items(vec![abort]);
        assert_eq!(
            classify_native(0.0, Writer::Alive, &tail_state(&rows)),
            Status::Stopped
        );
        rows.push((
            1,
            json!({"type":"event_msg","payload":{"type":"task_started"}}),
        ));
        assert_eq!(
            classify_native(0.0, Writer::Alive, &tail_state(&rows)),
            Status::Running
        );
        let error = json!({"type":"event_msg","timestamp":"2026-01-02T10:00:00Z","payload":{"type":"error","message":"You've hit your usage limit. Try again in 2 hours."}});
        assert_eq!(
            classify_native(
                ACTIVE_SECONDS + 1.0,
                Writer::Alive,
                &tail_state(&items(vec![
                    json!({"type":"event_msg","payload":{"type":"turn_aborted"}}),
                    error.clone()
                ]))
            ),
            Status::Failed
        );
        assert_eq!(
            tail_state(&items(vec![error]))
                .limit
                .unwrap()
                .unwrap()
                .to_rfc3339(),
            "2026-01-02T12:00:00+00:00"
        );
    }
}
