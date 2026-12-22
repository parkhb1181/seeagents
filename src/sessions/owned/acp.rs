//! Antigravity conversations SeeAgents drives over ACP (Agent Client Protocol): one
//! long-lived `agy acp` per conversation, JSON-RPC 2.0 over stdio, one object per line.
//!
//! Flow: `initialize` (we advertise form elicitation only: no `fs/*`, no `terminal/*`),
//! then `session/load` (an existing conversation; old stream-json CLI conversations load
//! too) or `session/new` (cwd); then `session/prompt` per message, whose reply
//! (`stopReason`) ends the turn. Messages sent while a turn runs wait here and go one
//! after the other. Stop is `session/cancel` (the process is ended if the turn does not
//! end within a few seconds). `session/update` `agent_message_chunk`s feed the live view.
//!
//! Approvals and questions are answered in SeeAgents: `session/request_permission` is
//! listed in `approvals` (Allow → `allow_once`, Deny → `reject_once`, and an explicit
//! session approval → the offered `allow_always` option), and `elicitation/create` forms (agy's
//! `ask_question`) become question cards. Anything still waiting when the turn or the
//! process ends is answered `cancelled`.
//!
//! agy serves several sessions per process (`session/list`, `session/close`), but one
//! process per conversation keeps the cap, the sweep and Stop the same as for Claude.
//!
//! Protocol flow follows Orca (stablyai/orca, MIT): src/main/acp/protocol/acp-session-setup.ts,
//! src/main/acp/acp-dialects/antigravity-dialect.ts,
//! src/main/acp/requests/acp-structured-permission-handler.ts,
//! src/main/acp/requests/acp-form-elicitation.ts.

use super::registry::{self, Record, Role};
use super::{clear_error, key, live, set_busy, set_error, terminate};
use crate::approvals::{Decision, Question, QuestionOption, Reply};
use crate::models::ProviderKind;
use crate::sessions::{enriched_path, run_tracker};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, oneshot};

mod metadata;

const AGY: ProviderKind = ProviderKind::Antigravity;
const INIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Loading replays the whole history: give it time.
const OPEN_TIMEOUT: Duration = Duration::from_secs(120);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a cancelled turn may take to end before the process is ended instead.
const CANCEL_GRACE: Duration = Duration::from_secs(5);
/// Errors with this prefix mean ACP could not be used at all (the caller may fall
/// back to stream-json).
const UNAVAILABLE: &str = "agy acp: ";
/// How long agy may stay quiet after work it resumed on its own before that work
/// counts as finished.
const WAKE_QUIET: Duration = Duration::from_secs(4);
/// agy's JSON-RPC code for "sign in first" (ACP `auth_required`).
/// Follows Orca (stablyai/orca, MIT): src/main/acp/protocol/acp-session-setup.ts
const AUTH_REQUIRED: i64 = -32000;
const UNSENT: &str = "Antigravity stopped before this message was sent; send it again.";
const SIGN_IN: &str = "Sign in to Antigravity (run agy once) and try again";
/// agy lost the model key of a conversation; it cannot go on.
/// Follows Orca (stablyai/orca, MIT): src/main/acp/acp-dialects/antigravity-executor-error.ts
const POISONED_MODEL: &str = "unknown model key MODEL_PLACEHOLDER_";
const POISONED: &str = "Antigravity lost the model setting of this conversation and cannot continue it; start a new conversation.";

/// Model, thinking level and permission mode of a conversation (already checked by
/// `clean_choice` / `perm::clean`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// agy's execution mode: `default`, `accept-edits`, `auto`, `plan`.
    pub mode: Option<String>,
    /// `agy acp --dangerously-skip-permissions`: a flag of the process, so a change
    /// starts a new one.
    pub skip_permissions: bool,
}

// ---- framing (pure) ----

fn line(v: Value) -> String {
    let mut s = v.to_string();
    s.push('\n');
    s
}

fn request_line(id: u64, method: &str, params: &Value) -> String {
    line(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
}

fn notification_line(method: &str, params: &Value) -> String {
    line(json!({ "jsonrpc": "2.0", "method": method, "params": params }))
}

fn result_line(id: &Value, result: Value) -> String {
    line(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn error_line(id: &Value, code: i64, message: &str) -> String {
    line(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }))
}

#[derive(Debug, PartialEq)]
enum CallError {
    AuthRequired(String),
    Disconnected(String),
    Other(String),
}

impl CallError {
    fn message(self) -> String {
        match self {
            Self::AuthRequired(detail) => format!("{SIGN_IN} ({detail})"),
            Self::Disconnected(message) | Self::Other(message) => message,
        }
    }
}

type CallResult = Result<Value, CallError>;
struct PendingCall {
    reply: oneshot::Sender<CallResult>,
    opens_session: bool,
    loads_session: bool,
}

type PendingCalls = HashMap<u64, PendingCall>;

#[derive(Debug, PartialEq)]
enum Frame {
    Response {
        id: u64,
        result: CallResult,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Other,
}

/// A JSON-RPC error as one line: its message, and its data when that says more.
fn error_text(e: &Value) -> String {
    let msg = e.get("message").and_then(Value::as_str).unwrap_or("");
    let data = match e.get("data") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(d) => d
            .get("details")
            .or_else(|| d.get("message"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| d.to_string()),
    };
    let text = match (msg.is_empty(), data.is_empty() || data == msg) {
        (true, true) => e.to_string(),
        (false, true) => msg.to_owned(),
        (true, false) => data,
        (false, false) => format!("{msg}: {data}"),
    };
    text.chars().take(400).collect()
}

fn classify(raw: &str) -> Frame {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return Frame::Other;
    };
    let method = v.get("method").and_then(Value::as_str).map(str::to_owned);
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    match (v.get("id").filter(|i| !i.is_null()), method) {
        (Some(id), Some(method)) => Frame::Request {
            id: id.clone(),
            method,
            params,
        },
        (None, Some(method)) => Frame::Notification { method, params },
        (Some(id), None) => {
            let Some(id) = id.as_u64() else {
                return Frame::Other;
            };
            let result = match v.get("error") {
                Some(e) if e.get("code").and_then(Value::as_i64) == Some(AUTH_REQUIRED) => {
                    Err(CallError::AuthRequired(error_text(e)))
                }
                Some(e) => Err(CallError::Other(error_text(e))),
                None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
            };
            Frame::Response { id, result }
        }
        (None, None) => Frame::Other,
    }
}

/// What we tell agy we can do: answer form questions. No file system or terminal
/// access is offered, so agy uses its own tools (and asks before risky ones).
fn initialize_params() -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
            "elicitation": { "form": {} }
        },
        "clientInfo": { "name": "seeagents", "title": "SeeAgents", "version": env!("CARGO_PKG_VERSION") }
    })
}

/// `session/new` (no id) or `session/load` params.
fn session_params(id: Option<&str>, cwd: &Path) -> Value {
    let mut p = json!({ "cwd": cwd.display().to_string(), "mcpServers": [] });
    if let Some(id) = id {
        p["sessionId"] = json!(id);
    }
    p
}

fn prompt_params(id: &str, text: &str) -> Value {
    json!({ "sessionId": id, "prompt": [{ "type": "text", "text": text }] })
}

/// The id of the session's config option of `category` (agy 1.4+: `model` is
/// `model`, `thought_level` is `thinking_level`), else `fallback`.
/// Follows Orca (stablyai/orca, MIT): src/main/acp/options/acp-structured-options.ts
fn option_id(options: &[Value], category: &str, fallback: &str) -> String {
    options
        .iter()
        .find(|o| {
            o.get("category").and_then(Value::as_str) == Some(category)
                || (category == "model" && o.get("id").and_then(Value::as_str) == Some("model"))
        })
        .and_then(|o| s(o, "id"))
        .unwrap_or(fallback)
        .to_owned()
}

/// The model option's value for a picked slug, and a level to set apart: a slug
/// agy lists as is goes as is; `gemini-4-neon-high` where only `gemini-4-neon` is
/// listed becomes that model with thinking level `high`.
fn model_value(options: &[Value], slug: &str) -> (String, Option<String>) {
    let listed: Vec<&str> = options
        .iter()
        .find(|o| {
            o.get("category").and_then(Value::as_str) == Some("model")
                || o.get("id").and_then(Value::as_str) == Some("model")
        })
        .map(|o| {
            option_items(o)
                .into_iter()
                .filter_map(|i| s(i, "value"))
                .collect()
        })
        .unwrap_or_default();
    if listed.is_empty() || listed.contains(&slug) {
        return (slug.to_owned(), None);
    }
    match crate::sessions::agy_models::split_level(slug) {
        Some((base, level)) if listed.contains(&base) => (base.to_owned(), Some(level.to_owned())),
        _ => (slug.to_owned(), None),
    }
}

/// `session/set_config_option` calls for a choice, ids looked up in the session's
/// `configOptions` by category.
fn config_params(id: &str, choice: &Choice, options: &[Value]) -> Vec<Value> {
    let (model, level) = match &choice.model {
        Some(m) => {
            let (v, level) = model_value(options, m);
            (Some(v), level)
        }
        None => (None, None),
    };
    let effort = choice.effort.clone().or(level);
    [
        (option_id(options, "model", "model"), &model),
        (
            option_id(options, "thought_level", "thinking_level"),
            &effort,
        ),
    ]
    .into_iter()
    .filter_map(|(k, v)| {
        v.as_ref()
            .map(|v| json!({ "sessionId": id, "configId": k, "value": v }))
    })
    .collect()
}

/// Lowercase letters and digits only: `accept-edits`, `accept_edits` and
/// `Accept Edits` are one mode.
fn squash(v: &str) -> String {
    v.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The choices of a select option, groups flattened.
fn option_items(option: &Value) -> Vec<&Value> {
    let mut items: Vec<&Value> = Vec::new();
    for o in option
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match o.get("options").and_then(Value::as_array) {
            Some(group) => items.extend(group),
            None => items.push(o),
        }
    }
    items
}

/// The value agy lists for `mode` in a select option (flat or grouped), else `mode`.
fn listed_value(option: &Value, mode: &str) -> String {
    let want = squash(mode);
    let items = option_items(option);
    items
        .iter()
        .filter_map(|o| s(o, "value"))
        .find(|v| squash(v) == want)
        // The name when the value is an opaque id.
        .or_else(|| {
            items
                .iter()
                .find(|o| s(o, "name").is_some_and(|n| squash(n) == want))
                .and_then(|o| s(o, "value"))
        })
        .unwrap_or(mode)
        .to_owned()
}

/// The call that sets the permission mode: the session's `mode` config option when it
/// lists one (agy 1.4+), else ACP's `session/set_mode`.
/// Follows Orca (stablyai/orca, MIT): src/main/acp/protocol/acp-session-runtime.ts
fn mode_call(id: &str, mode: &str, options: &[Value]) -> (&'static str, Value) {
    match options
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("mode"))
    {
        Some(o) => (
            "session/set_config_option",
            json!({
                "sessionId": id,
                "configId": s(o, "id").unwrap_or("mode"),
                "value": listed_value(o, mode),
            }),
        ),
        None => (
            "session/set_mode",
            json!({ "sessionId": id, "modeId": mode }),
        ),
    }
}

/// The `configOptions` of a `session/new` or `session/load` reply.
fn config_options(result: &Value) -> Vec<Value> {
    result
        .get("configOptions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

// ---- session updates (pure) ----

/// Splits the agent's text into messages: text after a tool call or a thought is a
/// new message in the live view.
#[derive(Debug, Default)]
struct Segments {
    count: u64,
    broken: bool,
    prompt: u64,
    /// Provider IDs are stable across replay. Keep their history separate from
    /// the synthetic local segment counter, which is process-local.
    current_ids: HashSet<String>,
    retired_ids: VecDeque<String>,
    /// For old ACP builds without messageId, remember only a fingerprint of
    /// the last answer, not another copy of the conversation text.
    answer: Option<(String, Sha256)>,
    previous_answer: Option<[u8; 32]>,
}

impl Segments {
    fn retire(&mut self, id: String) {
        if self.retired_ids.contains(&id) {
            return;
        }
        if self.retired_ids.len() >= 256 {
            self.retired_ids.pop_front();
        }
        self.retired_ids.push_back(id);
    }

    fn end_turn(&mut self) {
        if let Some((_, hash)) = self.answer.take() {
            self.previous_answer = Some(hash.finalize().into());
        }
        for id in std::mem::take(&mut self.current_ids) {
            self.retire(id);
        }
        self.broken = true;
        self.prompt = 0;
    }

    fn replayed(&self, update: &Value, current_prompt: bool) -> bool {
        if update["sessionUpdate"] != "agent_message_chunk" {
            return false;
        }
        if let Some(id) = s(update, "messageId") {
            return self.retired_ids.iter().any(|old| old == id);
        }
        // An anonymous full copy at a segment boundary is indistinguishable
        // from an intentional identical reply. Hide the copy in live only;
        // the transcript still shows any newly recorded identical answer.
        !current_prompt
            && (self.broken || self.answer.is_none())
            && update
                .pointer("/content/text")
                .and_then(Value::as_str)
                .is_some_and(|text| {
                    self.previous_answer
                        .is_some_and(|hash| hash == <[u8; 32]>::from(Sha256::digest(text)))
                })
    }

    fn remember(&mut self, id: &str, text: &str) {
        // A synthetic local segment changes after tools/thoughts. An explicit
        // message ID may span them, so continue its fingerprint.
        if self.answer.as_ref().is_none_or(|(old, _)| old != id) {
            self.answer = Some((id.to_owned(), Sha256::new()));
        }
        if let Some((_, hash)) = &mut self.answer {
            hash.update(text);
        }
    }
}

/// agy 1.5+ sends this each time it retries an empty model reply.
fn is_retry_notice(text: &str) -> bool {
    text.trim() == "\u{26a0} Model produced invalid output."
}

/// A reply notice from agy that means the turn failed (it still ends as `end_turn`).
/// Follows Orca (stablyai/orca, MIT): src/main/acp/acp-dialects/antigravity-dialect.ts
fn failure_notice(text: &str) -> Option<String> {
    let t = text.trim();
    let failed = [
        "\u{26a0} UNAUTHENTICATED (code 401)",
        "\u{26a0} agent executor error:",
        "\u{26a0} failed to construct executor:",
        "API key not valid.",
        "Agent execution error: failed to create Gemini client:",
        "Agent connection was lost and could not be re-established:",
        // Quota notices (Orca: src/main/acp/acp-dialects/antigravity-quota-notice.ts).
        "\u{26a0} Individual quota reached",
        "\u{26a0} You have exhausted your quota on this model",
        "\u{26a0} You have exhausted your capacity on this model",
    ]
    .iter()
    .any(|p| t.starts_with(p));
    failed.then(|| {
        t.trim_start_matches('\u{26a0}')
            .trim()
            .chars()
            .take(400)
            .collect()
    })
}

/// What a `session/update` adds to the live view.
fn update_event(update: &Value, seg: &mut Segments) -> Option<live::Ev> {
    match update.get("sessionUpdate").and_then(Value::as_str)? {
        "agent_message_chunk" => {
            let c = update.get("content")?;
            if c.get("type").and_then(Value::as_str) != Some("text") {
                return None;
            }
            let text = c.get("text").and_then(Value::as_str)?;
            if text.is_empty() || is_retry_notice(text) || failure_notice(text).is_some() {
                return None;
            }
            if seg.broken || seg.count == 0 {
                seg.count += 1;
                seg.broken = false;
            }
            let id = if let Some(id) = s(update, "messageId") {
                seg.current_ids.insert(id.to_owned());
                id.to_owned()
            } else {
                format!("local-acp:{}", seg.count)
            };
            seg.remember(&id, text);
            Some(live::Ev::Append {
                seg: Some(id),
                text: text.to_owned(),
            })
        }
        "tool_call" | "tool_call_update" | "agent_thought_chunk" | "plan" => {
            seg.broken = true;
            None
        }
        _ => None,
    }
}

/// A turn's end from the `session/prompt` reply: `Some(msg)` when it failed.
fn turn_failure(result: &Result<Value, String>) -> Option<String> {
    match result {
        Err(e) => Some(e.clone()),
        Ok(r) => match r.get("stopReason").and_then(Value::as_str) {
            Some("refusal") => Some("Antigravity refused to continue this turn".into()),
            Some("max_tokens") => Some("Antigravity stopped: the reply hit its token limit".into()),
            Some("max_turn_requests") => {
                Some("Antigravity stopped: too many model requests in one turn".into())
            }
            _ => None,
        },
    }
}

/// agy lost the conversation's model key (a load or prompt fails with it from then on).
fn poisoned(text: &str) -> bool {
    text.contains(POISONED_MODEL)
}

/// agy lost the session (a prompt then finds nothing): the process is let go so the
/// next message loads it again.
fn session_lost(err: &str) -> bool {
    err.contains("Session not found") || err.contains("Failed to rebuild agent") || poisoned(err)
}

/// A reply notice after which the session is gone although the prompt ended normally.
/// Follows Orca (stablyai/orca, MIT): antigravity-dialect.ts `sessionLostNotice`.
fn notice_lost(notice: &str) -> bool {
    notice.contains("Failed to rebuild agent: ")
        || notice.starts_with("Agent connection was lost")
        || poisoned(notice)
}

/// What the user is told about a failure: a lost model key in plain words.
fn shown_failure(msg: String) -> String {
    if poisoned(&msg) {
        POISONED.to_owned()
    } else {
        msg
    }
}

/// Updates that mean agy is working (on its own when no prompt is open).
fn is_work(update: &Value) -> bool {
    matches!(
        update.get("sessionUpdate").and_then(Value::as_str),
        Some(
            "agent_message_chunk"
                | "agent_thought_chunk"
                | "tool_call"
                | "tool_call_update"
                | "plan"
        )
    )
}

// ---- requests from agy (pure) ----

/// How an ask is answered.
#[derive(Debug, Clone, PartialEq)]
enum AskKind {
    /// `session/request_permission`: the option ids for Allow and Deny.
    Permission {
        allow: Option<String>,
        allow_always: Option<String>,
        reject: Option<String>,
    },
    /// A formless question (`interaction_` permission): option id per label.
    Choice { options: Vec<(String, String)> },
    /// `elicitation/create` form.
    Form { fields: Vec<Field> },
}

#[derive(Debug, Clone, PartialEq)]
struct Field {
    key: String,
    /// Where typed text goes (`<key>_other`), when the form takes it.
    other_key: Option<String>,
    /// The field lists an `other` choice (hidden): typed text also sends it.
    other_choice: bool,
    /// (value, label) per choice; empty for a text field.
    choices: Vec<(String, String)>,
    multi: bool,
    boolean: bool,
    /// A number field: `Some(true)` for an integer.
    number: Option<bool>,
    /// The question text the answers are keyed by.
    question: String,
}

#[derive(Debug, PartialEq)]
struct AgyAsk {
    session: String,
    tool: String,
    detail: String,
    questions: Option<Vec<Question>>,
    kind: AskKind,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|t| !t.trim().is_empty())
}

/// The command a tool call runs, in any of agy's spellings.
fn command_of(input: &Value) -> Option<(&str, Option<&str>)> {
    let cmd = ["CommandLine", "command_line", "commandLine", "command"]
        .iter()
        .find_map(|k| s(input, k))?;
    let cwd = [
        "Cwd",
        "WorkingDirectory",
        "working_dir",
        "workingDir",
        "cwd",
    ]
    .iter()
    .find_map(|k| s(input, k));
    Some((cmd, cwd))
}

/// What a permission request is about, for the approval card.
fn permission_detail(call: &Value, warning: Option<&str>) -> String {
    let input = call.get("rawInput").unwrap_or(&Value::Null);
    let mut out = Vec::new();
    if let Some(w) = warning {
        out.push(format!("\u{26a0} {w}"));
    }
    if let Some((cmd, cwd)) = command_of(input) {
        out.push(cmd.to_owned());
        if let Some(c) = cwd {
            out.push(format!("in {c}"));
        }
    } else if let Some(t) = s(call, "title") {
        out.push(t.to_owned());
    }
    // File changes show what would be written.
    for c in call
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if c.get("type").and_then(Value::as_str) == Some("diff") {
            let path = s(c, "path").unwrap_or("");
            let old = c.get("oldText").and_then(Value::as_str).unwrap_or("");
            let new = c.get("newText").and_then(Value::as_str).unwrap_or("");
            let mut d = path.to_owned();
            if !old.is_empty() {
                d.push_str(&format!("\n- {}", old.replace('\n', "\n- ")));
            }
            d.push_str(&format!("\n+ {}", new.replace('\n', "\n+ ")));
            out.push(d);
        }
    }
    let paths: Vec<&str> = call
        .get("locations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| s(l, "path"))
        .filter(|p| !out.iter().any(|o| o.contains(p)))
        .collect();
    if !paths.is_empty() {
        out.push(paths.join("\n"));
    }
    if out.is_empty() {
        out.push(input.to_string());
    }
    out.join("\n")
}

/// `session/request_permission` → an ask.
fn permission_ask(params: &Value) -> Option<AgyAsk> {
    let session = s(params, "sessionId")?.to_owned();
    let call = params.get("toolCall")?;
    let options: Vec<&Value> = params.get("options")?.as_array()?.iter().collect();
    let pick = |kind: &str| {
        options
            .iter()
            .find(|o| o.get("kind").and_then(Value::as_str) == Some(kind))
            .and_then(|o| s(o, "optionId"))
            .map(str::to_owned)
    };
    // Formless servers ask questions as `interaction_` permissions.
    if s(call, "toolCallId").is_some_and(|i| i.starts_with("interaction_")) {
        let question = s(call, "title").unwrap_or("Question").to_owned();
        let choices: Vec<(String, String)> = options
            .iter()
            .filter_map(|o| Some((s(o, "optionId")?.to_owned(), s(o, "name")?.to_owned())))
            .collect();
        return Some(AgyAsk {
            session,
            tool: crate::approvals::ASK_TOOL.into(),
            detail: question.clone(),
            questions: Some(vec![Question {
                question,
                header: String::new(),
                options: choices
                    .iter()
                    .map(|(_, l)| QuestionOption {
                        label: l.clone(),
                        description: String::new(),
                    })
                    .collect(),
                multi_select: false,
                other: false,
            }]),
            kind: AskKind::Choice { options: choices },
        });
    }
    let warning = options.iter().find_map(|o| {
        let w = o.pointer("/_meta/agy.security.warning")?;
        s(w, "message").or_else(|| s(w, "title"))
    });
    let tool = s(call, "name")
        .or_else(|| s(call, "kind"))
        .unwrap_or("tool")
        .to_owned();
    Some(AgyAsk {
        session,
        tool,
        detail: permission_detail(call, warning),
        questions: None,
        kind: AskKind::Permission {
            allow: pick("allow_once"),
            allow_always: pick("allow_always"),
            reject: pick("reject_once"),
        },
    })
}

const FORM_OTHER_SUFFIXES: [&str; 3] = ["__other", "_custom", "_other"];
const OTHER_CHOICE: &str = "other";

/// `elicitation/create` in form mode → question cards. `None` for anything we cannot
/// show (it is declined).
fn form_ask(params: &Value) -> Option<AgyAsk> {
    if params.get("mode").and_then(Value::as_str) != Some("form") {
        return None;
    }
    let session = s(params, "sessionId")?.to_owned();
    let schema = params.get("requestedSchema")?;
    let props = schema.get("properties")?.as_object()?;
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let message = s(params, "message").unwrap_or("");
    // agy's question forms open with only a count; the field titles are the questions.
    let generic = message.starts_with("The agent has ");
    let is_text = |p: &Value| {
        p.get("type").and_then(Value::as_str) == Some("string")
            && p.get("enum").is_none()
            && p.get("oneOf").is_none()
    };
    // An optional text field (`<key>_other`) that takes a choice field's typed answer.
    let is_companion = |o: &str| {
        props
            .get(o)
            .is_some_and(|p| is_text(p) && p.get("format").is_none())
            && !required.contains(&o)
    };
    let lists_other = |p: &Value| {
        let list = p
            .get("oneOf")
            .or_else(|| p.get("enum"))
            .or_else(|| p.pointer("/items/anyOf"))
            .or_else(|| p.pointer("/items/enum"));
        list.and_then(Value::as_array).is_some_and(|l| {
            l.iter().any(|c| {
                c.as_str()
                    .or_else(|| c.get("const").and_then(Value::as_str))
                    == Some(OTHER_CHOICE)
            })
        })
    };
    // Choice field → (its text companion, whether it lists an `other` choice). A field
    // with an `other` choice pairs with `<key>_other` even when required (the text
    // stands in for that choice); otherwise only an optional choice field pairs.
    // Follows Orca (stablyai/orca, MIT): src/main/acp/requests/acp-form-elicitation.ts
    let pairs: HashMap<&str, (String, bool)> = props
        .iter()
        .filter_map(|(k, p)| {
            let other = format!("{k}_other");
            if lists_other(p) && is_companion(&other) {
                return Some((k.as_str(), (other, true)));
            }
            let ty = p.get("type").and_then(Value::as_str);
            let choice = match ty {
                Some("string") => !is_text(p),
                Some("array") => true,
                _ => false,
            };
            if !choice || required.contains(&k.as_str()) {
                return None;
            }
            FORM_OTHER_SUFFIXES
                .iter()
                .map(|x| format!("{k}{x}"))
                .find(|o| is_companion(o))
                .map(|o| (k.as_str(), (o, false)))
        })
        .collect();
    let companions: Vec<&String> = pairs.values().map(|(o, _)| o).collect();
    let mut fields = Vec::new();
    let mut questions = Vec::new();
    for (k, p) in props {
        if companions.contains(&k) {
            continue;
        }
        let ty = p.get("type").and_then(Value::as_str)?;
        let listed = |v: Option<&Value>| -> Option<Vec<(String, String)>> {
            let list = v?.as_array()?;
            Some(
                list.iter()
                    .filter_map(|c| match c {
                        Value::String(x) => Some((x.clone(), x.clone())),
                        _ => {
                            let v = c.get("const")?.as_str()?.to_owned();
                            let l = s(c, "title")
                                .map(str::to_owned)
                                .unwrap_or_else(|| v.clone());
                            Some((v, l))
                        }
                    })
                    .collect(),
            )
        };
        let (choices, multi, boolean) = match ty {
            "boolean" => (
                vec![("true".into(), "Yes".into()), ("false".into(), "No".into())],
                false,
                true,
            ),
            "array" => {
                let items = p.get("items")?;
                let c = listed(items.get("anyOf")).or_else(|| listed(items.get("enum")))?;
                (c, true, false)
            }
            "string" => (
                listed(p.get("oneOf"))
                    .or_else(|| listed(p.get("enum")))
                    .unwrap_or_default(),
                false,
                false,
            ),
            // Typed in the text box, sent back as a number.
            "number" | "integer" => (Vec::new(), false, false),
            _ => return None,
        };
        let number = match ty {
            "integer" => Some(true),
            "number" => Some(false),
            _ => None,
        };
        let (other_key, other_choice) = match pairs.get(k.as_str()) {
            Some((o, c)) if !choices.is_empty() => (Some(o.clone()), *c),
            _ => (None, false),
        };
        // The listed `other` choice is the text box.
        let choices: Vec<(String, String)> = choices
            .into_iter()
            .filter(|(v, _)| !other_choice || v != OTHER_CHOICE)
            .collect();
        let own = [s(p, "title"), s(p, "description")]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n");
        let mut text = match (own.is_empty(), generic || message.is_empty()) {
            (false, true) => own,
            (false, false) if fields.is_empty() => format!("{message}\n{own}"),
            (false, false) => own,
            (true, _) if !message.is_empty() => message.to_owned(),
            (true, _) => k.clone(),
        };
        // Answers are keyed by the question text: keep it unique.
        if questions.iter().any(|q: &Question| q.question == text) {
            text = format!("{text} ({k})");
        }
        // Labels must be unique for an answer to name one.
        let mut labels: Vec<String> = Vec::new();
        let choices: Vec<(String, String)> = choices
            .into_iter()
            .map(|(v, l)| {
                let l = if labels.contains(&l) {
                    format!("{l} ({v})")
                } else {
                    l
                };
                labels.push(l.clone());
                (v, l)
            })
            .collect();
        // The shared answer format joins multi-select labels with ", ". Keep
        // a comma in the visible wording, but reserve the wire separator.
        // Number the choices to distinguish labels that normalize identically.
        let mut choices = choices;
        if multi && choices.iter().any(|(_, label)| label.contains(", ")) {
            for (index, (_, label)) in choices.iter_mut().enumerate() {
                *label = format!("{}. {}", index + 1, label.replace(", ", ",\u{a0}"));
            }
        }
        questions.push(Question {
            question: text.clone(),
            header: s(p, "title")
                .filter(|t| *t != text)
                .unwrap_or("")
                .chars()
                .take(40)
                .collect(),
            options: choices
                .iter()
                .map(|(_, l)| QuestionOption {
                    label: l.clone(),
                    description: String::new(),
                })
                .collect(),
            multi_select: multi,
            other: choices.is_empty() || other_key.is_some(),
        });
        fields.push(Field {
            key: k.clone(),
            other_key,
            other_choice,
            choices,
            multi,
            boolean,
            number,
            question: text,
        });
    }
    if fields.is_empty() {
        return None;
    }
    Some(AgyAsk {
        session,
        tool: crate::approvals::ASK_TOOL.into(),
        detail: questions
            .iter()
            .map(|q| q.question.clone())
            .collect::<Vec<_>>()
            .join("\n"),
        questions: Some(questions),
        kind: AskKind::Form { fields },
    })
}

/// The reply when nobody answered (the turn or process ended, or Stop).
fn cancelled_reply(kind: &AskKind) -> Value {
    match kind {
        AskKind::Form { .. } => json!({ "action": "cancel" }),
        _ => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

fn selected(option: &str) -> Value {
    json!({ "outcome": { "outcome": "selected", "optionId": option } })
}

/// The reply to agy for the user's answer.
fn reply_for(kind: &AskKind, reply: &Reply) -> Value {
    let allow = reply.decision == Decision::Allow;
    match kind {
        AskKind::Permission {
            allow,
            allow_always,
            reject,
        } => {
            let option = match reply.decision {
                Decision::Allow => allow,
                Decision::AllowAlways => allow_always,
                Decision::Deny | Decision::None => reject,
            };
            option
                .as_deref()
                .map(selected)
                .unwrap_or_else(|| cancelled_reply(kind))
        }
        AskKind::Choice { options } => {
            let picked = reply
                .answers
                .as_ref()
                .and_then(|a| a.values().next())
                .and_then(|l| options.iter().find(|(_, name)| name == l));
            match (allow, picked) {
                (true, Some((id, _))) => selected(id),
                _ => cancelled_reply(kind),
            }
        }
        AskKind::Form { fields } => {
            let Some(answers) = reply.answers.as_ref().filter(|_| allow) else {
                return json!({ "action": "decline" });
            };
            let mut content = Map::new();
            for f in fields {
                let Some(picked) = answers.get(&f.question) else {
                    continue;
                };
                let labels: Vec<&str> = if f.multi {
                    picked.split(", ").collect()
                } else {
                    vec![picked.as_str()]
                };
                let mut values = Vec::new();
                let mut typed = Vec::new();
                for l in labels {
                    match f.choices.iter().find(|(_, name)| name == l) {
                        Some((v, _)) => values.push(v.clone()),
                        None if !l.trim().is_empty() => typed.push(l.to_owned()),
                        None => {}
                    }
                }
                if f.choices.is_empty() && f.other_key.is_none() {
                    let typed = picked.trim();
                    let value = match f.number {
                        None => Some(json!(picked)),
                        Some(true) => typed.parse::<i64>().ok().map(|n| json!(n)),
                        Some(false) => typed
                            .parse::<f64>()
                            .ok()
                            .and_then(serde_json::Number::from_f64)
                            .map(Value::Number),
                    };
                    // Text that is no number is left out rather than sent mistyped.
                    if let Some(v) = value {
                        content.insert(f.key.clone(), v);
                    }
                    continue;
                }
                if let (Some(o), false) = (&f.other_key, typed.is_empty()) {
                    content.insert(o.clone(), json!(typed.join(", ")));
                    if f.other_choice {
                        values.push(OTHER_CHOICE.to_owned());
                    }
                }
                if f.multi {
                    content.insert(f.key.clone(), json!(values));
                } else if let Some(v) = values.first() {
                    let v = if f.boolean {
                        json!(v == "true")
                    } else {
                        json!(v)
                    };
                    content.insert(f.key.clone(), v);
                }
            }
            json!({ "action": "accept", "content": content })
        }
    }
}

// ---- the processes ----

/// One `agy acp` process: requests out, replies in.
struct Peer {
    tx: super::Wire,
    next_id: AtomicU64,
    /// Taken at EOF, so calls made after the last response cannot wait forever.
    pending: Mutex<Option<PendingCalls>>,
    /// Agy request id (JSON text) → (approval id, request id, kind), while it waits.
    asks: Mutex<HashMap<String, (String, Value, AskKind)>>,
    /// `session/load` replays the history: none of it is shown live.
    replaying: AtomicBool,
    /// The conversation it holds, once known.
    session: Mutex<Option<String>>,
    /// A failure notice seen in this turn's reply.
    notice: Mutex<Option<String>>,
    tail: Mutex<String>,
    /// Request id of the open `session/prompt`; 0 when none.
    prompt: AtomicU64,
    /// Messages sent and not finished yet (the running turn and those waiting).
    turns: Arc<AtomicUsize>,
    /// Work agy resumed on its own after a turn ended.
    wake: Mutex<Wake>,
    /// `configOptions` of the open session (`session/new`, `session/load`, updates).
    options: Mutex<Vec<Value>>,
    applied: tokio::sync::Mutex<Applied>,

    metadata: Mutex<metadata::SessionMetadata>,
    /// Held by Stop while it bumps the epoch and writes `session/cancel`, and by the
    /// turn driver while it checks the epoch and writes `session/prompt`: a message
    /// Stop dropped never reaches agy after the cancel.
    gate: Mutex<()>,
    /// Why the driver gave up on the conversation (a lost session, unsent messages):
    /// kept over the exit status, which says less.
    fatal: Mutex<Option<String>>,
    /// Set once the turn driver is done: the reader waits for it before it records
    /// the exit, so `fatal` and the stop are known by then.
    driven: tokio::sync::watch::Sender<bool>,
}

#[derive(Default)]
struct Applied {
    choice: Choice,
    /// A live permission change supersedes permission snapshots in queued sends.
    permission: Option<(String, bool)>,
}

/// agy goes on after `end_turn` (commands past their wait, subagents, schedules) and
/// sends `session/update`s with no prompt open: that work keeps the session busy.
/// Follows Orca (stablyai/orca, MIT): antigravity-dialect.ts `reactiveWakeups`,
/// src/main/acp/timeline/acp-agent-turns.ts.
#[derive(Debug, Default)]
struct Wake {
    /// Such work runs (the live view shows it and the process is kept).
    active: bool,
    /// Its last update.
    last: Option<Instant>,
    /// When Stop was pressed: updates trailing it are not new work.
    stopped: Option<Instant>,
    tools: std::collections::HashSet<String>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A request on its way: its id, its reply, and whether it was written.
type Requested = (u64, oneshot::Receiver<CallResult>, oneshot::Receiver<bool>);

impl Peer {
    fn is_closed(&self) -> bool {
        lock(&self.pending).is_none()
    }

    fn take_call(&self, id: u64) -> Option<PendingCall> {
        lock(&self.pending).as_mut()?.remove(&id)
    }

    fn disconnected(&self) -> CallError {
        let tail = lock(&self.tail);
        CallError::Disconnected(if tail.is_empty() {
            "agy acp exited".into()
        } else {
            format!("agy acp exited: {tail}")
        })
    }

    /// The connection is gone: every waiting call fails now and none can be made.
    fn close(&self) {
        lock(&self.pending).take();
    }

    /// Write a request (no await, so it can run under `gate`); its reply comes on
    /// the first receiver, and whether Antigravity's input took it on the second.
    fn request(&self, method: &str, params: &Value) -> Result<Requested, CallError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (wtx, wrx) = oneshot::channel();
        lock(&self.pending)
            .as_mut()
            .ok_or_else(|| self.disconnected())?
            .insert(
                id,
                PendingCall {
                    reply: wtx,
                    opens_session: method == "session/new",
                    loads_session: method == "session/load",
                },
            );
        if method == "session/prompt" {
            self.prompt.store(id, Ordering::SeqCst);
        }
        let Some(written) = self.tx.enqueue_confirmed(request_line(id, method, params)) else {
            if method == "session/prompt" {
                self.prompt.store(0, Ordering::SeqCst);
            }
            self.take_call(id);
            return Err(self.disconnected());
        };
        Ok((id, wrx, written))
    }

    async fn call(&self, method: &str, params: Value, timeout: Option<Duration>) -> CallResult {
        let (id, wrx, _) = self.request(method, &params)?;
        self.reply(method, id, wrx, timeout).await
    }

    async fn reply(
        &self,
        method: &str,
        id: u64,
        wrx: oneshot::Receiver<CallResult>,
        timeout: Option<Duration>,
    ) -> CallResult {
        let got = match timeout {
            Some(t) => match tokio::time::timeout(t, wrx).await {
                Ok(r) => r,
                Err(_) => {
                    self.take_call(id);
                    return Err(CallError::Other(format!("agy acp {method} timed out")));
                }
            },
            None => wrx.await,
        };
        got.unwrap_or_else(|_| Err(self.disconnected()))
    }

    /// Answer every waiting ask `cancelled` and take it off the list.
    fn cancel_asks(&self) {
        let asks: Vec<_> = lock(&self.asks).drain().map(|(_, a)| a).collect();
        for (approval, id, kind) in asks {
            crate::approvals::close_owned(&approval);
            let _ = self.tx.send(result_line(&id, cancelled_reply(&kind)));
        }
    }

    /// Work agy resumed on its own is running.
    fn woke(&self) -> bool {
        lock(&self.wake).active
    }
}

/// An update arrived with no prompt open: agy works on its own. The session is busy
/// (not let go by the cap or the sweep) until it has been quiet for `WAKE_QUIET`.
/// Returns false for updates trailing Stop, which would reopen the live turn.
fn wake(peer: &Arc<Peer>, id: &str) -> bool {
    let first = {
        let mut w = lock(&peer.wake);
        w.last = Some(Instant::now());
        if w.stopped.is_some_and(|t| t.elapsed() < CANCEL_GRACE) {
            return false;
        }
        !std::mem::replace(&mut w.active, true)
    };
    if !first {
        return true;
    }
    set_busy(AGY, id, true);
    registry::touch(&key(AGY, id));
    let (peer, id) = (peer.clone(), id.to_owned());
    tokio::spawn(async move {
        loop {
            // An ask agy waits on keeps it working.
            let asking = crate::approvals::waiting("antigravity", &id);
            let wait = {
                let mut w = lock(&peer.wake);
                if !w.active || peer.is_closed() {
                    // A prompt or Stop took over, or the process exited.
                    return;
                }
                let left = WAKE_QUIET.saturating_sub(w.last.map_or(WAKE_QUIET, |t| t.elapsed()));
                match (left.is_zero(), asking || !w.tools.is_empty()) {
                    (true, false) => {
                        w.active = false;
                        None
                    }
                    (true, true) => Some(WAKE_QUIET),
                    (false, _) => Some(left),
                }
            };
            match wait {
                Some(d) => tokio::time::sleep(d).await,
                None => break,
            }
        }
        let _gate = lock(&peer.gate);
        if !peer.woke()
            && peer.prompt.load(Ordering::SeqCst) == 0
            && peer.turns.load(Ordering::SeqCst) == 0
        {
            live::apply(AGY, &id, live::Ev::End);
            set_busy(AGY, &id, false);
        }
    });
    true
}

/// Read one line (lossy UTF-8, so a stray byte never ends the reader); `None` at the end.
async fn next_line<R: tokio::io::AsyncRead + Unpin>(
    r: &mut BufReader<R>,
    buf: &mut Vec<u8>,
) -> Option<String> {
    buf.clear();
    match r.read_until(b'\n', buf).await {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(
            String::from_utf8_lossy(buf)
                .trim_end_matches(['\n', '\r'])
                .to_owned(),
        ),
    }
}

struct Queued {
    text: String,
    at: i64,
    choice: Choice,
    epoch: u64,
    /// Hears whether the message went out.
    told: super::codex::Told,
}

pub(super) struct Session {
    peer: Arc<Peer>,
    /// A model choice agy did not take, shown once the message is queued.
    note: Option<String>,
    prompts: mpsc::Sender<Queued>,
    pid: u32,
    token: String,
    cwd: PathBuf,
    skip_permissions: bool,
    last_used: Instant,
    /// Messages sent and not finished yet (the running turn and those waiting).
    turns: Arc<AtomicUsize>,
    /// Bumped by Stop: messages queued before it are dropped.
    epoch: Arc<AtomicU64>,
    /// Epoch + 1 of the turn running now; 0 when none.
    current: Arc<AtomicU64>,
}

static OWNED: LazyLock<tokio::sync::Mutex<HashMap<String, Session>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));

/// Sessions whose last turn failed (an error, `refusal`, `max_tokens`, ...), not
/// stopped by the user: the board shows them failed, not done. Cleared when the
/// next message is queued. `last_error` alone cannot tell, as a model choice agy
/// did not take is shown there too.
static FAILED_TURNS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// The last turn of this held conversation failed (see [`FAILED_TURNS`]).
pub fn turn_failed(id: &str) -> bool {
    lock(&FAILED_TURNS).contains(&key(AGY, id))
}

/// Metadata from the held conversation only; no process is started to discover it.
pub fn context(id: &str) -> Option<crate::board::tokens::ContextUse> {
    let owned = OWNED.try_lock().ok()?;
    let run = owned.get(&key(AGY, id)).filter(|run| alive(run))?;
    lock(&run.peer.metadata).context(id)
}

pub async fn commands(id: &str) -> Vec<crate::sessions::SlashCommand> {
    let owned = OWNED.lock().await;
    let Some(run) = owned.get(&key(AGY, id)).filter(|run| alive(run)) else {
        return Vec::new();
    };
    lock(&run.peer.metadata).commands(id)
}

/// The most recent failed turn, including quota notices that do not become
/// transcript ERROR_MESSAGE records. Cleared when a new message is queued.
pub fn quota_error(id: &str) -> Option<(String, Option<std::time::SystemTime>)> {
    let owned = OWNED.try_lock().ok()?;
    let key = key(AGY, id);
    owned.get(&key).filter(|run| alive(run))?;
    let tracker = lock(run_tracker());
    let error = tracker.last_error.get(&key).cloned()?;
    let at = tracker.error_at.get(&key).copied();
    Some((error, at))
}

/// Registry key of a new conversation until `session/new` names it.
fn pending_key(token: &str) -> String {
    format!("antigravity:pending-{token}")
}

/// `agy acp` and its flags.
fn acp_args(skip_permissions: bool) -> Vec<&'static str> {
    let mut args = vec!["acp"];
    if skip_permissions {
        args.push("--dangerously-skip-permissions");
    }
    args
}

/// Start `agy acp` in `cwd` and initialize it.
/// Ends an `agy acp` process whose opener gave up on it (its future dropped while
/// it opened): unnamed and unregistered, nothing else would end it, and it would
/// keep a slot of the cap. `keep` once the process is handed on or ended.
struct Abandoned(Option<u32>);

impl Abandoned {
    fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for Abandoned {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            rt.spawn(terminate(pid));
        }
    }
}

async fn spawn(
    bin: &Path,
    cwd: &Path,
    skip_permissions: bool,
    reservation: registry::Reservation,
) -> Result<(Arc<Peer>, u32, String), String> {
    let mut cmd = crate::platform::cli_command(bin);
    crate::provider_login::configure(&mut cmd, AGY).await?;
    cmd.env("PATH", enriched_path())
        // Orca (stablyai/orca, MIT): antigravity-acp-launch-spec.ts.
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .args(acp_args(skip_permissions))
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(false);
    let token = super::own(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{UNAVAILABLE}could not start: {e}"))?;
    let pid = child
        .id()
        .ok_or_else(|| format!("{UNAVAILABLE}exited at once"))?;
    let abandoned = Abandoned(Some(pid));
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| format!("{UNAVAILABLE}no stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{UNAVAILABLE}no stdout"))?;
    let stderr = child.stderr.take();
    // Counted against the cap (and cleaned after a crash) before it has a name.
    let mut rec = Record::new(AGY, "pending", Role::Session)
        .with_process(pid, &token)
        .with_cwd(Some(cwd));
    rec.key = pending_key(&token);
    registry::put(rec);
    drop(reservation);

    let tx = super::writer(stdin);
    let peer = Arc::new(Peer {
        tx,
        next_id: AtomicU64::new(0),
        pending: Mutex::new(Some(HashMap::new())),
        asks: Mutex::new(HashMap::new()),
        replaying: AtomicBool::new(false),
        session: Mutex::new(None),
        notice: Mutex::new(None),
        tail: Mutex::new(String::new()),
        prompt: AtomicU64::new(0),
        turns: Arc::new(AtomicUsize::new(0)),
        wake: Mutex::new(Wake::default()),
        options: Mutex::new(Vec::new()),
        applied: tokio::sync::Mutex::new(Applied::default()),
        metadata: Mutex::new(metadata::SessionMetadata::default()),
        gate: Mutex::new(()),
        fatal: Mutex::new(None),
        driven: tokio::sync::watch::Sender::new(false),
    });
    let stderr_task = stderr.map(|err| {
        let peer = peer.clone();
        tokio::spawn(async move {
            let (mut r, mut buf) = (BufReader::new(err), Vec::new());
            while let Some(l) = next_line(&mut r, &mut buf).await {
                if !l.trim().is_empty() {
                    *lock(&peer.tail) = l.chars().take(400).collect();
                }
            }
        })
    });
    tokio::spawn(read(
        peer.clone(),
        stdout,
        child,
        pid,
        token.clone(),
        stderr_task,
    ));
    if let Err(e) = peer
        .call("initialize", initialize_params(), Some(INIT_TIMEOUT))
        .await
    {
        abandoned.keep();
        terminate(pid).await;
        return Err(match e {
            CallError::AuthRequired(_) => e.message(),
            other => format!("{UNAVAILABLE}did not start: {}", other.message()),
        });
    }
    abandoned.keep();
    Ok((peer, pid, token))
}

async fn read(
    peer: Arc<Peer>,
    stdout: tokio::process::ChildStdout,
    mut child: tokio::process::Child,
    pid: u32,
    token: String,
    stderr_task: Option<tokio::task::JoinHandle<()>>,
) {
    let mut seg = Segments::default();
    let (mut r, mut buf) = (BufReader::new(stdout), Vec::new());
    let mut status = None;
    let mut drain = None;
    let mut writer_failed = false;
    loop {
        let n = tokio::select! {
            n = super::read_frame(&mut r, &mut buf) => n,
            () = peer.tx.failure(), if status.is_none() && !writer_failed => {
                writer_failed = true;
                terminate(pid).await;
                continue;
            }
            s = child.wait(), if status.is_none() => {
                status = Some(s);
                drain = Some(tokio::time::Instant::now() + Duration::from_millis(300));
                continue;
            }
            () = tokio::time::sleep_until(drain.unwrap_or_else(tokio::time::Instant::now)), if drain.is_some() => break,
        };
        if !matches!(n, Ok(n) if n > 0) {
            break;
        }
        // A frame already read before dispatch cannot become part of the
        // next RPC merely because the driver won the gate while we parsed it.
        let received_prompt = peer.prompt.load(Ordering::SeqCst);
        let raw = String::from_utf8_lossy(&buf)
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        buf.clear();
        match classify(&raw) {
            Frame::Response { id, result } => {
                let _gate = lock(&peer.gate);
                // The prompt is over: updates from here on are agy's own work.
                if peer
                    .prompt
                    .compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    seg.end_turn();
                    // End only the asks that existed at this response, not those
                    // from autonomous work arriving immediately afterwards.
                    peer.cancel_asks();
                }
                if let Some(call) = peer.take_call(id) {
                    // Bind the id before reading any frames following session/new.
                    if call.opens_session
                        && let Ok(response) = &result
                        && let Some(session) = opened_id(response)
                    {
                        *lock(&peer.session) = Some(session.to_owned());
                    }
                    if call.loads_session {
                        // The load response is the replay boundary, not the
                        // scheduling of the task awaiting the response.
                        seg.end_turn();
                        peer.replaying.store(false, Ordering::SeqCst);
                    }
                    let _ = call.reply.send(result);
                }
            }
            Frame::Request { id, method, params } => {
                let ask = match method.as_str() {
                    "session/request_permission" => permission_ask(&params),
                    "elicitation/create" => form_ask(&params),
                    _ => None,
                };
                match (ask, method.as_str()) {
                    (Some(ask), _) => {
                        if lock(&peer.session).as_deref() != Some(ask.session.as_str())
                            || (peer.prompt.load(Ordering::SeqCst) == 0
                                && !wake(&peer, &ask.session))
                        {
                            let _ = peer.tx.send(result_line(&id, cancelled_reply(&ask.kind)));
                        } else {
                            list_ask(&peer, id, ask, &params);
                        }
                    }
                    (None, "session/request_permission") => {
                        let _ = peer.tx.send(result_line(
                            &id,
                            json!({ "outcome": { "outcome": "cancelled" } }),
                        ));
                    }
                    (None, "elicitation/create") => {
                        tracing::warn!(provider = "antigravity", "unsupported elicitation request");
                        let _ = peer
                            .tx
                            .send(result_line(&id, json!({ "action": "decline" })));
                    }
                    // No fs/* or terminal/*: we never offered them.
                    _ => {
                        let _ = peer.tx.send(error_line(
                            &id,
                            -32601,
                            "Method not supported by SeeAgents",
                        ));
                    }
                }
            }
            Frame::Notification { method, params } if method == "session/update" => {
                // Do not let a frame classified for one prompt cross the
                // driver's reset of the live snapshot into another prompt.
                let _gate = lock(&peer.gate);
                let (Some(id), Some(update)) = (s(&params, "sessionId"), params.get("update"))
                else {
                    continue;
                };
                if lock(&peer.session).as_deref() != Some(id) {
                    continue;
                }
                if peer.replaying.load(Ordering::SeqCst) {
                    lock(&peer.metadata).update(id, update);
                    // Collect identities/fingerprint without sending any
                    // replayed history to the live snapshot.
                    if update["sessionUpdate"] == "user_message_chunk" {
                        seg.end_turn();
                    } else {
                        let _ = update_event(update, &mut seg);
                    }
                    continue;
                }
                let prompt = peer.prompt.load(Ordering::SeqCst);
                // Standard ACP notifications are session-scoped. If a provider
                // includes a prompt request ID, it is a stronger boundary than
                // receipt time: late frames for a completed RPC are not wakeups
                // and must never be attributed to the next RPC.
                let request_id = params.get("requestId").and_then(Value::as_u64);
                if is_work(update)
                    && (received_prompt != prompt
                        || request_id.is_some_and(|request| request != prompt || prompt == 0))
                {
                    continue;
                }
                lock(&peer.metadata).update(id, update);
                if prompt != 0 && prompt != seg.prompt {
                    seg.end_turn();
                    seg.prompt = prompt;
                }
                // A replay of a known previous message is not new work, even
                // when it arrives after the next prompt or with no prompt open.
                if seg.replayed(update, request_id.is_some()) {
                    continue;
                }
                if update.get("sessionUpdate").and_then(Value::as_str)
                    == Some("config_option_update")
                    && let Some(o) = update.get("configOptions").and_then(Value::as_array)
                {
                    *lock(&peer.options) = o.clone();
                }
                if is_work(update) {
                    live::progress(AGY, id);
                }
                if prompt == 0 && is_work(update) {
                    if let Some(tool) = s(update, "toolCallId") {
                        let mut w = lock(&peer.wake);
                        match s(update, "status") {
                            Some("completed" | "failed" | "cancelled") => {
                                w.tools.remove(tool);
                            }
                            Some("pending" | "in_progress") => {
                                w.tools.insert(tool.to_owned());
                            }
                            _ => {}
                        }
                    }
                    if !wake(&peer, id) {
                        continue;
                    }
                }
                if update.get("sessionUpdate").and_then(Value::as_str)
                    == Some("agent_message_chunk")
                    && let Some(n) = update
                        .pointer("/content/text")
                        .and_then(Value::as_str)
                        .and_then(failure_notice)
                {
                    *lock(&peer.notice) = Some(n);
                }
                if let Some(ev) = update_event(update, &mut seg) {
                    live::apply(AGY, id, ev);
                }
            }
            _ => {}
        }
    }
    // The process is gone: nothing it was asked can be answered any more.
    peer.close();
    peer.tx.close();
    if let Some(task) = stderr_task {
        task.abort();
    }
    if status.is_none() {
        terminate(pid).await;
    }
    let asks: Vec<String> = lock(&peer.asks).drain().map(|(_, a)| a.0).collect();
    for a in asks {
        crate::approvals::close_owned(&a);
    }
    // A message of ours was out: its driver says why the conversation ended (and
    // sees a Stop's mark) before the exit is recorded. It wakes at once: every call
    // fails now.
    if peer.turns.load(Ordering::SeqCst) > 0 {
        let mut driven = peer.driven.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(2), driven.wait_for(|d| *d)).await;
    }
    let status = match status {
        Some(s) => s,
        None => child.wait().await,
    };
    registry::remove(&pending_key(&token));
    let Some(id) = lock(&peer.session).clone() else {
        return;
    };
    let k = key(AGY, &id);
    let mut owned = OWNED.lock().await;
    // A losing concurrent load can exit after another process takes over.
    if owned.get(&k).is_some_and(|run| run.pid != pid) {
        return;
    }
    owned.remove(&k);
    lock(&FAILED_TURNS).remove(&k);
    // Never registered (it lost a concurrent load), or the session went to another
    // process since (the stream-json fallback): its state is not this one's.
    if lock(run_tracker()).pids.get(&k) != Some(&pid) {
        registry::exited(&k, pid, None);
        return;
    }
    live::ended(AGY, &id);
    crate::approvals::clear_owned("antigravity", Some(&id));
    let tail = lock(&peer.tail).clone();
    let failed = status.as_ref().is_ok_and(|s| !s.success()) && !tail.is_empty();
    let mut tracker = lock(run_tracker());
    tracker.running.insert(k.clone(), false);
    tracker.pids.remove(&k);
    let cancelled = tracker.cancelled.remove(&k).unwrap_or(false);
    // The turn driver may already have said why the conversation ended (a lost
    // session, messages to resend): that stays over the exit status.
    let error = lock(&peer.fatal).clone().or(failed.then_some(tail));
    // Ended by the user's stop: not a failure of the conversation.
    registry::exited(&k, pid, error.clone().filter(|_| !cancelled));
    if !cancelled && let Some(error) = error {
        tracker.last_error.insert(k, error);
    }
}

/// List an ask; the user's answer goes back as the reply to agy's request `id`.
fn list_ask(peer: &Arc<Peer>, id: Value, ask: AgyAsk, params: &Value) {
    let wire = id.to_string();
    let cwd = lock(&peer.session)
        .as_deref()
        .and_then(|s| registry::get(&key(AGY, s)))
        .and_then(|r| r.cwd)
        .or_else(|| {
            params
                .pointer("/toolCall/rawInput/Cwd")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let answer_to = Arc::downgrade(peer);
    let (rpc, kind, slot) = (id.clone(), ask.kind.clone(), wire.clone());
    // An answer or Stop can arrive as soon as open_owned publishes the card.
    let mut asks = lock(&peer.asks);
    let approval = crate::approvals::open_owned(
        crate::approvals::Ask {
            provider: "antigravity",
            session_id: &ask.session,
            tool: &ask.tool,
            detail: Some(ask.detail),
            input: &Value::Null,
            questions: ask.questions,
            allow_always: matches!(
                &ask.kind,
                AskKind::Permission {
                    allow_always: Some(_),
                    ..
                }
            ),
            cwd: cwd.as_deref(),
        },
        Box::new(move |reply| {
            Box::pin(async move {
                let Some(peer) = answer_to.upgrade() else {
                    return false;
                };
                // Answered once: a cancelled ask is gone from the map.
                let receipt = {
                    let mut asks = lock(&peer.asks);
                    if asks.remove(&slot).is_none() {
                        return false;
                    }
                    peer.tx
                        .enqueue_confirmed(result_line(&rpc, reply_for(&kind, &reply)))
                };
                match receipt {
                    Some(rx) => rx.await.unwrap_or(false),
                    None => false,
                }
            })
        }),
    );
    asks.insert(wire, (approval, id, ask.kind));
}

fn opened_id(response: &Value) -> Option<&str> {
    s(response, "sessionId").filter(|id| crate::sessions::is_session_id(id))
}

/// Open a conversation in a new process: `session/load` for `resume`, else
/// `session/new`. Returns its id and the process.
async fn open(
    bin: &Path,
    cwd: &Path,
    resume: Option<&str>,
    choice: &Choice,
    reservation: registry::Reservation,
) -> Result<(String, Session), String> {
    let (peer, pid, token) = spawn(bin, cwd, choice.skip_permissions, reservation).await?;
    let abandoned = Abandoned(Some(pid));
    let opened = match resume {
        Some(id) => {
            peer.replaying.store(true, Ordering::SeqCst);
            *lock(&peer.session) = Some(id.to_owned());
            let r = peer
                .call(
                    "session/load",
                    session_params(Some(id), cwd),
                    Some(OPEN_TIMEOUT),
                )
                .await;
            peer.replaying.store(false, Ordering::SeqCst);
            r.map(|r| (id.to_owned(), config_options(&r)))
                .map_err(CallError::message)
        }
        None => peer
            .call("session/new", session_params(None, cwd), Some(OPEN_TIMEOUT))
            .await
            .map_err(CallError::message)
            .and_then(|r| {
                opened_id(&r)
                    .map(|i| (i.to_owned(), config_options(&r)))
                    .ok_or_else(|| "no session id".to_owned())
            }),
    };
    // agy runs but would not open it (sign-in, a lost session, a lost model key):
    // not `unavailable`, the stream-json CLI would fail the same way.
    let id = match opened {
        Ok((id, options)) => {
            *lock(&peer.options) = options;
            id
        }
        Err(e) => {
            abandoned.keep();
            terminate(pid).await;
            return Err(if poisoned(&e) {
                POISONED.to_owned()
            } else {
                format!("Antigravity could not open the conversation: {e}")
            });
        }
    };
    let note = match apply_choice(&peer, &id, choice).await {
        Ok(note) => note,
        Err(reason) => {
            abandoned.keep();
            terminate(pid).await;
            return Err(reason);
        }
    };
    // A choice agy refused is not remembered as applied (as in `send`).
    let applied = if note.is_none() {
        choice.clone()
    } else {
        Choice {
            skip_permissions: choice.skip_permissions,
            ..Choice::default()
        }
    };

    peer.applied.lock().await.choice = applied;
    // Handed on: the caller keeps its own guard until the session is registered.
    abandoned.keep();
    let turns = peer.turns.clone();
    let epoch = Arc::new(AtomicU64::new(0));
    let current = Arc::new(AtomicU64::new(0));
    let (ptx, prx) = mpsc::channel(32);
    tokio::spawn(drive(
        peer.clone(),
        id.clone(),
        pid,
        prx,
        turns.clone(),
        (epoch.clone(), current.clone()),
    ));
    Ok((
        id,
        Session {
            peer,
            note,
            prompts: ptx,
            pid,
            token,
            cwd: cwd.to_path_buf(),
            skip_permissions: choice.skip_permissions,
            last_used: Instant::now(),
            turns,
            epoch,
            current,
        },
    ))
}

/// Set the model, thinking level and mode. A value agy does not take is returned, to
/// be shown once the message is queued (queuing clears the last error); the message
/// still goes. A rejected permission mode blocks the prompt.
async fn apply_choice(peer: &Peer, id: &str, choice: &Choice) -> Result<Option<String>, String> {
    let options = lock(&peer.options).clone();
    let mut notes = Vec::new();
    for params in config_params(id, choice, &options) {
        if let Err(e) = set_option(peer, "session/set_config_option", params.clone()).await {
            notes.push(format!(
                "Antigravity did not take {} {}: {e}",
                params["configId"].as_str().unwrap_or(""),
                params["value"].as_str().unwrap_or("")
            ));
        }
    }
    if let Some(mode) = &choice.mode {
        let (method, params) = mode_call(id, mode, &lock(&peer.options));
        set_option(peer, method, params).await.map_err(|e| {
            format!(
                "Message was not sent. Antigravity could not confirm permission mode {mode}: {e}"
            )
        })?;
    }
    Ok((!notes.is_empty()).then(|| notes.join("\n")))
}

async fn set_option(peer: &Peer, method: &str, params: Value) -> Result<(), String> {
    let result = peer
        .call(method, params, Some(REQUEST_TIMEOUT))
        .await
        .map_err(CallError::message)?;
    let options = config_options(&result);
    if !options.is_empty() {
        *lock(&peer.options) = options;
    }
    Ok(())
}

/// Runs the conversation's messages one after the other.
async fn drive(
    peer: Arc<Peer>,
    id: String,
    pid: u32,
    mut prompts: mpsc::Receiver<Queued>,
    turns: Arc<AtomicUsize>,
    (epoch, current): (Arc<AtomicU64>, Arc<AtomicU64>),
) {
    struct Driven(Arc<Peer>);
    impl Drop for Driven {
        fn drop(&mut self) {
            self.0.driven.send_replace(true);
        }
    }
    let _driven = Driven(peer.clone());
    while let Some(mut q) = prompts.recv().await {
        if q.epoch < epoch.load(Ordering::SeqCst) {
            super::codex::report(q.told, Err(super::codex::stopped_unsent()));
            finish_turn(&peer, &id, &turns, None);
            continue;
        }
        if q.told.as_ref().is_some_and(|told| told.is_closed()) {
            // Its schedule was deleted or changed while it waited.
            finish_turn(&peer, &id, &turns, None);
            continue;
        }
        // Apply a queued message's selection only once the previous prompt has
        // finished. A later message cannot change the active turn's model.
        let mut applied = peer.applied.lock().await;
        let mut choice = q.choice;
        if let Some((mode, skip)) = &applied.permission {
            if choice.skip_permissions != *skip {
                let why = "Message was not sent. Changing skip-permissions requires a new process.";
                super::codex::report(q.told, Err(why.into()));
                finish_turn(&peer, &id, &turns, Some(why.into()));
                continue;
            }
            choice.mode = Some(mode.clone());
        }
        if applied.choice != choice {
            match apply_choice(&peer, &id, &choice).await {
                Ok(None) => applied.choice = choice,
                Ok(Some(note)) => {
                    applied.choice = Choice::default();
                    set_error(AGY, &id, &note);
                }
                Err(reason) => {
                    applied.choice = Choice::default();
                    let current = q.epoch == epoch.load(Ordering::SeqCst);
                    let outcome = if current {
                        reason.clone().into()
                    } else {
                        super::codex::stopped_unsent()
                    };
                    super::codex::report(q.told, Err(outcome));
                    finish_turn(&peer, &id, &turns, current.then_some(reason));
                    continue;
                }
            }
        }
        let sent = {
            // Under the gate, Stop either drops this message here or cancels it
            // after it was written: never cancel first and prompt after.
            let _gate = lock(&peer.gate);
            // Or its schedule was deleted or changed since.
            if q.epoch < epoch.load(Ordering::SeqCst) || !super::codex::goes(&q.told) {
                None
            } else {
                // The turn takes over from work agy was doing on its own.
                *lock(&peer.wake) = Wake::default();
                *lock(&peer.notice) = None;
                current.store(q.epoch + 1, Ordering::SeqCst);
                let sent = peer.request("session/prompt", &prompt_params(&id, &q.text));
                if let Ok((rpc, ..)) = &sent {
                    // The reader also holds gate: even an immediate update
                    // cannot race ahead of this exact RPC's live boundary.
                    live::begin_prompt(AGY, &id, &q.text, q.at, *rpc);
                }
                Some(sent)
            }
        };
        drop(applied);
        let Some(sent) = sent else {
            // Stopped before it began.
            super::codex::report(q.told, Err(super::codex::stopped_unsent()));
            finish_turn(&peer, &id, &turns, None);
            continue;
        };
        set_busy(AGY, &id, true);
        registry::touch(&key(AGY, &id));
        let result = match sent {
            Ok((rpc, wrx, written)) => {
                if let Some(told) = q.told.take() {
                    // Handed over: what comes of the turn shows in the session.
                    let _ = told.send(match written.await {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(UNSENT.into()),
                        Err(_) => Err(crate::sessions::StartFailed {
                            message: "Antigravity closed while the message was sent.".into(),
                            uncertain: true,
                            stopped: false,
                        }),
                    });
                }
                peer.reply("session/prompt", rpc, wrx, None).await
            }
            Err(e) => Err(e),
        };
        let disconnected = matches!(result, Err(CallError::Disconnected(_)));
        let result = result.map_err(CallError::message);
        current.store(0, Ordering::SeqCst);
        let notice = lock(&peer.notice).take();
        // A rebuild failure or a lost model key comes as a notice and the prompt
        // still ends normally: the session is gone all the same.
        let lost = result.as_ref().err().is_some_and(|e| session_lost(e))
            || notice.as_deref().is_some_and(notice_lost);
        let failure = turn_failure(&result).or(notice).map(shown_failure);
        finish_turn(&peer, &id, &turns, failure.clone());
        if lost || disconnected || peer.is_closed() {
            // Messages still queued behind it never reach Antigravity: say so,
            // after (not instead of) what ended a lost conversation.
            let ended = failure.filter(|_| lost);
            let unsent = match &ended {
                Some(f) => format!("{f}\n{UNSENT}"),
                None => UNSENT.to_owned(),
            };
            prompts.close();
            let mut dropped = false;
            while let Ok(q) = prompts.try_recv() {
                // Dropped by a Stop already: not a message left unsent.
                if q.epoch < epoch.load(Ordering::SeqCst) {
                    super::codex::report(q.told, Err(super::codex::stopped_unsent()));
                    finish_turn(&peer, &id, &turns, None);
                    continue;
                }
                dropped = true;
                super::codex::report(q.told, Err(unsent.clone().into()));
                finish_turn(&peer, &id, &turns, Some(unsent.clone()));
            }
            *lock(&peer.fatal) = if dropped { Some(unsent) } else { ended };
            // A lost conversation, or a connection broken while agy may still run
            // (its input failed): the process goes. Its reader waits for this
            // driver before it reaps the process, so the pid is still its own.
            if lost || disconnected {
                terminate(pid).await;
            }
            break;
        }
    }
}

/// A turn ended (or a queued message was dropped).
fn finish_turn(peer: &Peer, id: &str, turns: &AtomicUsize, failure: Option<String>) {
    let _gate = lock(&peer.gate);
    let left = turns
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            Some(n.saturating_sub(1))
        })
        .unwrap_or(0)
        .saturating_sub(1);
    let cancelled = run_tracker()
        .lock()
        .map(|g| g.cancelled.contains_key(&key(AGY, id)))
        .unwrap_or(false);
    let interrupted = cancelled || failure.is_some();
    if let Some(msg) = failure
        && !cancelled
    {
        set_error(AGY, id, &msg);
        lock(&FAILED_TURNS).insert(key(AGY, id));
    }
    if !peer.woke() && !crate::approvals::waiting("antigravity", id) {
        live::apply(
            AGY,
            id,
            if interrupted {
                live::Ev::Interrupted
            } else {
                live::Ev::End
            },
        );
        if left != 0 {
            return;
        }
        set_busy(AGY, id, false);
        // The process is ending: its reader reads the stop's mark at the exit.
        if !peer.is_closed()
            && let Ok(mut g) = run_tracker().lock()
        {
            g.cancelled.remove(&key(AGY, id));
        }
    }
}

fn register(owned: &mut HashMap<String, Session>, id: &str, run: Session) {
    if let Ok(mut g) = run_tracker().lock() {
        g.pids.insert(key(AGY, id), run.pid);
    }
    registry::register_pending(
        &pending_key(&run.token),
        Record::new(AGY, id, Role::Session)
            .with_process(run.pid, &run.token)
            .with_cwd(Some(&run.cwd)),
    );
    registry::set_busy(&key(AGY, id), run.turns.load(Ordering::SeqCst) > 0);
    owned.insert(key(AGY, id), run);
}

/// Queue a message in a held conversation.
/// `epoch`: read when the message was sent, so a Stop since then drops it.
fn queue(
    run: &mut Session,
    id: &str,
    prompt: &str,
    epoch: u64,
    choice: &Choice,
) -> Result<(), String> {
    // Opening the conversation took a while: the schedule may have been deleted.
    crate::sessions::check_wanted()?;
    if run.peer.is_closed() {
        return Err(run.peer.disconnected().message());
    }
    let slot = run
        .prompts
        .try_reserve()
        .map_err(|_| "Antigravity message queue is full or closed")?;
    clear_error(AGY, id);
    lock(&FAILED_TURNS).remove(&key(AGY, id));
    // A model choice agy did not take stays visible.
    if let Some(n) = run.note.take() {
        set_error(AGY, id, &n);
    }
    let _gate = lock(&run.peer.gate);
    let at = chrono::Utc::now().timestamp_millis();
    // The outbox owns the optimistic user bubble. In particular, an idle
    // session may receive updates while this queued prompt's model/mode is
    // being set. Only the actual prompt RPC may move the live turn forward.
    run.turns.fetch_add(1, Ordering::SeqCst);
    run.last_used = Instant::now();
    set_busy(AGY, id, true);
    registry::touch(&key(AGY, id));
    slot.send(Queued {
        text: prompt.to_owned(),
        at,
        epoch,
        choice: choice.clone(),
        told: super::codex::told(),
    });
    Ok(())
}

/// The directory a conversation runs in: the given one, else the home folder.
fn dir_of(cwd: Option<&Path>) -> PathBuf {
    cwd.filter(|c| c.is_dir())
        .map(Path::to_path_buf)
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The process of an ended conversation is gone from the map.
fn alive(run: &Session) -> bool {
    !run.prompts.is_closed() && !run.peer.is_closed()
}

/// Send `prompt` to conversation `id`, loading it in a new `agy acp` when none holds it.
/// An error starting with `agy acp: ` means ACP could not be used (`unavailable`).
pub async fn send(
    bin: &Path,
    cwd: Option<&Path>,
    id: &str,
    prompt: &str,
    choice: &Choice,
) -> Result<(), String> {
    let old = {
        let mut owned = OWNED.lock().await;
        if registry::eviction_pending(&key(AGY, id)) {
            return Err(
                "The previous session process is still exiting; try again in a moment".into(),
            );
        }
        match owned.get_mut(&key(AGY, id)).filter(|r| alive(r)) {
            Some(run) if run.skip_permissions == choice.skip_permissions => {
                let epoch = run.epoch.load(Ordering::SeqCst);
                return queue(run, id, prompt, epoch, choice);
            }
            Some(run) if !idle(id, run) => {
                return Err("Cannot change skip-permissions while the conversation is busy".into());
            }
            _ => owned.remove(&key(AGY, id)),
        }
    };
    if let Some(old) = old {
        terminate(old.pid).await;
    }
    // Room first, without our lock: letting go of another session never waits on it.
    let reservation = super::make_room(None).await?;
    let (opened, mut run) = open(bin, &dir_of(cwd), Some(id), choice, reservation).await?;
    let abandoned = Abandoned(Some(run.pid));
    let mut owned = OWNED.lock().await;
    if let Some(other) = owned.get_mut(&key(AGY, &opened)).filter(|r| alive(r)) {
        let pid = run.pid;
        drop(run);
        let epoch = other.epoch.load(Ordering::SeqCst);
        let result = if other.skip_permissions == choice.skip_permissions {
            queue(other, id, prompt, epoch, choice)
        } else {
            Err("Concurrent conversation opened with different permissions".into())
        };
        drop(owned);
        abandoned.keep();
        terminate(pid).await;
        return result;
    }
    queue(&mut run, &opened, prompt, 0, choice)?;
    register(&mut owned, &opened, run);
    abandoned.keep();
    Ok(())
}

/// Start a new Antigravity conversation in `cwd` with `prompt`. Returns its id.
pub async fn start(
    bin: &Path,
    cwd: &Path,
    prompt: &str,
    choice: &Choice,
    picks: &crate::sessions::perm::Picks,
) -> Result<String, String> {
    start_bound(bin, cwd, prompt, choice, picks, |_| Ok(())).await
}

/// Link a provider-issued id to its chat before the first instruction can be delivered.
pub(crate) async fn start_bound(
    bin: &Path,
    cwd: &Path,
    prompt: &str,
    choice: &Choice,
    picks: &crate::sessions::perm::Picks,
    bind: impl FnOnce(&str) -> Result<(), String> + Send,
) -> Result<String, String> {
    let reservation = super::make_room(None).await?;
    let (id, mut run) = open(bin, cwd, None, choice, reservation).await?;
    let abandoned = Abandoned(Some(run.pid));
    if let Err(e) = crate::sessions::perm::initialize(AGY, &id, picks).await {
        abandoned.keep();
        terminate(run.pid).await;
        return Err(e);
    }
    bind(&id)?;
    let mut owned = OWNED.lock().await;
    queue(&mut run, &id, prompt, 0, choice)?;
    register(&mut owned, &id, run);
    abandoned.keep();
    Ok(id)
}

/// Switch the mode of a held conversation now. `false` when nothing holds it, when
/// the process must be replaced for `skip_permissions` (the next message does that),
/// or when agy refused: the next message then sets it.
pub async fn set_permission(id: &str, mode: Option<String>, skip_permissions: bool) -> bool {
    let (peer, process_skips) = {
        let owned = OWNED.lock().await;
        match owned.get(&key(AGY, id)).filter(|r| alive(r)) {
            Some(run) => (run.peer.clone(), run.skip_permissions),
            _ => return false,
        }
    };
    let Some(mode) = mode else {
        return process_skips == skip_permissions;
    };
    let only = Choice {
        mode: Some(mode.clone()),
        ..Choice::default()
    };
    let mut applied = peer.applied.lock().await;
    applied.permission = Some((mode.clone(), skip_permissions));
    if process_skips != skip_permissions {
        return false;
    }
    if apply_choice(&peer, id, &only).await.is_err() {
        applied.choice.mode = None;
        return false;
    }
    applied.choice.mode = Some(mode);
    true
}

/// ACP could not be used at all (an `agy` without `acp`, say): the caller may use
/// the stream-json CLI instead.
pub fn unavailable(err: &str) -> bool {
    err.starts_with(UNAVAILABLE)
}

/// Whether a process of ours holds this conversation.
pub async fn holds(id: &str) -> bool {
    OWNED.lock().await.get(&key(AGY, id)).is_some_and(alive)
}

/// Stop the turn of an owned conversation: `session/cancel`, waiting messages dropped,
/// waiting asks answered `cancelled`; the process is ended if the turn does not end
/// within a few seconds. `false` when it is not ours.
#[cfg(all(test, unix))]
pub async fn stop(id: &str) -> bool {
    stop_result(id).await == super::StopResult::Stopped
}

pub(super) async fn stop_result(id: &str) -> super::StopResult {
    use super::StopResult::*;
    let receipt = {
        let owned = OWNED.lock().await;
        let Some(run) = owned.get(&key(AGY, id)) else {
            return NotOwned;
        };
        // Messages sent before Stop are dropped, also one still setting its model.
        // Taken first (the driver's order: gate, then wake), so a prompt starting now
        // cannot clear the mark below.
        let _gate = lock(&run.peer.gate);
        // Work agy resumed on its own stops too; updates trailing Stop are not new work.
        let woke = {
            let mut w = lock(&run.peer.wake);
            w.stopped = Some(Instant::now());
            std::mem::replace(&mut w.active, false)
        };
        let stopped = run.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let running = run.turns.load(Ordering::SeqCst) > 0;
        run.peer.cancel_asks();
        crate::approvals::clear_owned("antigravity", Some(id));
        let Some(receipt) = run.peer.tx.enqueue_confirmed(notification_line(
            "session/cancel",
            &json!({ "sessionId": id }),
        )) else {
            return Failed;
        };
        if running {
            if let Ok(mut g) = run_tracker().lock() {
                g.cancelled.insert(key(AGY, id), true);
                g.running.insert(key(AGY, id), false);
            }
        } else {
            if woke {
                live::apply(AGY, id, live::Ev::End);
            }
            set_busy(AGY, id, false);
        }
        let (pid, current, epoch, peer) = (
            run.pid,
            run.current.clone(),
            run.epoch.clone(),
            run.peer.clone(),
        );
        tokio::spawn(async move {
            tokio::time::sleep(CANCEL_GRACE).await;
            // A new message or the process exit invalidates this watchdog.
            if epoch.load(Ordering::SeqCst) != stopped || peer.is_closed() {
                return;
            }
            let c = current.load(Ordering::SeqCst);
            let autonomous = {
                let w = lock(&peer.wake);
                woke && w.stopped.is_some()
                    && (!w.tools.is_empty()
                        || w.last.is_some_and(|t| {
                            w.stopped.is_some_and(|stop| t > stop) && t.elapsed() < WAKE_QUIET
                        }))
            };
            if (c != 0 && c - 1 < stopped) || autonomous {
                terminate(pid).await;
            }
        });
        receipt
    };
    if receipt.await.unwrap_or(false) {
        Stopped
    } else {
        Failed
    }
}

/// Whether a process may be let go now: no turn runs or waits, agy does no work of
/// its own, nothing is asked.
fn idle(id: &str, run: &Session) -> bool {
    run.turns.load(Ordering::SeqCst) == 0
        && !run.peer.woke()
        && !crate::approvals::waiting("antigravity", id)
}

/// How long a conversation has been left alone (by the user and by agy's own work).
fn quiet_for(run: &Session) -> Duration {
    let own = lock(&run.peer.wake).last.map(|t| t.elapsed());
    own.map_or(run.last_used.elapsed(), |o| o.min(run.last_used.elapsed()))
}

/// Remove an idle conversation; admission terminates it and waits for the exit.
pub(super) async fn release(k: &str) -> Option<u32> {
    let mut owned = OWNED.lock().await;
    let id = k.trim_start_matches("antigravity:");
    if owned.get(k).is_some_and(|r| idle(id, r))
        && let Some(run) = owned.remove(k)
    {
        registry::evicting(k, run.pid);
        Some(run.pid)
    } else {
        None
    }
}

/// Let go of conversations idle past `limit`.
pub(super) async fn sweep(limit: Duration) {
    let mut owned = OWNED.lock().await;
    let stale: Vec<String> = owned
        .iter()
        .filter(|(k, run)| {
            quiet_for(run) >= limit && idle(k.trim_start_matches("antigravity:"), run)
        })
        .map(|(k, _)| k.clone())
        .collect();
    for k in stale {
        tracing::info!(key = %k, "letting go of an idle Antigravity session");
        if let Some(run) = owned.remove(&k) {
            terminate(run.pid).await;
        }
    }
}

/// End the `agy acp` process holding conversation `id`, in a turn or not (its
/// transcript is going to the trash); its exit lets go of the conversation.
/// Returns the pid to wait for, `None` when it is not ours.
pub(super) async fn close(id: &str) -> Option<u32> {
    let pid = {
        let owned = OWNED.lock().await;
        let run = owned.get(&key(AGY, id))?;
        run.peer.cancel_asks();
        run.pid
    };
    crate::approvals::clear_owned("antigravity", Some(id));
    terminate(pid).await;
    Some(pid)
}

/// App shutdown: cancel running turns and SIGTERM every process. Returns the pids
/// to wait for (unnamed ones are in the registry; `stream::close_all` lists those).
pub(super) async fn close_all() -> Vec<u32> {
    let runs: Vec<(String, Session)> = OWNED.lock().await.drain().collect();
    let mut pids = Vec::new();
    for (k, run) in runs {
        if run.turns.load(Ordering::SeqCst) > 0 || run.peer.woke() {
            let id = k.trim_start_matches("antigravity:");
            let _ = run.peer.tx.send(notification_line(
                "session/cancel",
                &json!({ "sessionId": id }),
            ));
        }
        let pid = run.pid;
        let _ =
            tokio::task::spawn_blocking(move || registry::signal(pid, cfg!(unix), "TERM")).await;
        pids.push(pid);
    }
    pids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    mod fake;
    #[cfg(unix)]
    use fake::{FakeAgy, wait_until};
    #[cfg(unix)]
    mod asks;
    #[cfg(unix)]
    mod errors;
    #[cfg(unix)]
    mod live_turns;
    #[cfg(unix)]
    mod metadata_updates;
    #[cfg(unix)]
    mod perm;
    #[cfg(unix)]
    mod stop;

    // Captured from `agy acp` 1.5.20.
    const PERMISSION: &str = r#"{"jsonrpc":"2.0","method":"session/request_permission","params":{"sessionId":"d8d1042e-1624-459f-b69c-addd7630ac0e","toolCall":{"sessionUpdate":"tool_call","toolCallId":"call_10439073753300675262","name":"run_command","args":{"CommandLine":"touch /tmp/x/outside-denied.txt","WaitMsBeforeAsync":5000,"toolSummary":"Touch file outside workspace"},"status":"pending","kind":"execute","title":"touch /tmp/x/outside-denied.txt","rawInput":{"CommandLine":"touch /tmp/x/outside-denied.txt","WaitMsBeforeAsync":5000,"toolSummary":"Touch file outside workspace"}},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]},"id":"1"}"#;
    const QUESTION: &str = r#"{"jsonrpc":"2.0","method":"elicitation/create","params":{"sessionId":"d8d1042e-1624-459f-b69c-addd7630ac0e","toolCallId":"call_13263855976312590725","mode":"form","message":"The agent has a question.","requestedSchema":{"type":"object","properties":{"q1":{"type":"string","title":"Which color do you prefer?","oneOf":[{"const":"1","title":"Red"},{"const":"2","title":"Blue"}]},"q1_other":{"type":"string","title":"Other","description":"Optional free-form answer to: Which color do you prefer?"}}}},"id":"2"}"#;
    const CHUNK: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"d8d1042e-1624-459f-b69c-addd7630ac0e","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ACP-OK"}}}}"#;
    const DONE: &str = r#"{"jsonrpc":"2.0","result":{"stopReason":"end_turn","usage":{"inputTokens":10217,"outputTokens":29,"totalTokens":10246}},"id":3}"#;

    fn params_of(raw: &str) -> (Value, String, Value) {
        match classify(raw) {
            Frame::Request { id, method, params } => (id, method, params),
            other => panic!("not a request: {other:?}"),
        }
    }

    fn allow() -> Reply {
        Reply {
            decision: Decision::Allow,
            answers: None,
        }
    }

    fn answers(pairs: &[(&str, &str)]) -> Reply {
        Reply {
            decision: Decision::Allow,
            answers: Some(
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ),
        }
    }

    #[test]
    fn frames_are_json_rpc_lines() {
        let l = request_line(7, "session/prompt", &prompt_params("s", "hi\nthere"));
        assert!(l.ends_with('\n') && l.matches('\n').count() == 1);
        let v: Value = serde_json::from_str(l.trim()).unwrap();
        assert_eq!(v["jsonrpc"], "2.0");
        assert_eq!(v["id"], 7);
        assert_eq!(v["params"]["prompt"][0]["text"], "hi\nthere");
        // agy's request ids are strings and go back as they came.
        let r: Value = serde_json::from_str(result_line(&json!("1"), json!({})).trim()).unwrap();
        assert_eq!(r["id"], "1");
        let c: Value = serde_json::from_str(
            notification_line("session/cancel", &json!({ "sessionId": "s" })).trim(),
        )
        .unwrap();
        assert!(c.get("id").is_none());
        assert_eq!(c["method"], "session/cancel");
    }

    #[test]
    fn frames_are_told_apart() {
        assert_eq!(
            classify(DONE),
            Frame::Response {
                id: 3,
                result: Ok(
                    json!({"stopReason":"end_turn","usage":{"inputTokens":10217,"outputTokens":29,"totalTokens":10246}})
                )
            }
        );
        assert!(
            matches!(classify(PERMISSION), Frame::Request { ref method, .. } if method == "session/request_permission")
        );
        assert!(
            matches!(classify(CHUNK), Frame::Notification { ref method, .. } if method == "session/update")
        );
        let err = classify(
            r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32603,"message":"Internal error","data":"Session not found: abc"}}"#,
        );
        assert_eq!(
            err,
            Frame::Response {
                id: 4,
                result: Err(CallError::Other(
                    "Internal error: Session not found: abc".into()
                ))
            }
        );
        assert!(session_lost("Internal error: Session not found: abc"));
        assert_eq!(classify("not json"), Frame::Other);
    }

    #[test]
    fn initialize_offers_forms_only() {
        let p = initialize_params();
        assert_eq!(p["protocolVersion"], 1);
        assert_eq!(p["clientCapabilities"]["terminal"], false);
        assert_eq!(p["clientCapabilities"]["fs"]["writeTextFile"], false);
        assert_eq!(p["clientCapabilities"]["fs"]["readTextFile"], false);
        assert!(p["clientCapabilities"]["elicitation"]["form"].is_object());
        let load = session_params(Some("abc"), Path::new("/w"));
        assert_eq!(
            load,
            json!({ "cwd": "/w", "mcpServers": [], "sessionId": "abc" })
        );
        assert!(
            session_params(None, Path::new("/w"))
                .get("sessionId")
                .is_none()
        );
        let choice = Choice {
            model: Some("gemini-4-neon".into()),
            effort: Some("low".into()),
            ..Choice::default()
        };
        // Without a listing: agy's own ids.
        let c = config_params("s", &choice, &[]);
        assert_eq!(c[0]["configId"], "model");
        assert_eq!(
            c[1],
            json!({ "sessionId": "s", "configId": "thinking_level", "value": "low" })
        );
        assert!(config_params("s", &Choice::default(), &[]).is_empty());
        // Ids are looked up by category (agy 1.4.3's `session/new` reply, cut down).
        let reply = json!({ "sessionId": "s", "configOptions": [
            { "id": "model", "category": "model", "type": "select", "currentValue": "gemini-3.8-flash" },
            { "id": "thinking_level", "name": "Thinking Level", "category": "thought_level", "type": "select" },
            { "id": "mode", "category": "mode", "type": "select" }
        ]});
        let c = config_params("s", &choice, &config_options(&reply));
        assert_eq!(c[0]["configId"], "model");
        assert_eq!(c[1]["configId"], "thinking_level");
        let renamed = [
            json!({ "id": "effort", "category": "thought_level" }),
            json!({ "id": "llm", "category": "model" }),
        ];
        let c = config_params("s", &choice, &renamed);
        assert_eq!(c[0]["configId"], "llm");
        assert_eq!(c[1]["configId"], "effort");
    }

    #[test]
    fn a_model_slug_meets_the_listed_models() {
        let options = [
            json!({ "id": "model", "category": "model", "options": [
                { "value": "gemini-4-neon", "name": "Gemini 4 Neon" },
                { "value": "gemini-pro-orchestrator", "name": "Orchestrator" }
            ]}),
            json!({ "id": "thinking_level", "category": "thought_level" }),
        ];
        let pick = |m: &str| Choice {
            model: Some(m.into()),
            ..Choice::default()
        };
        // Listed by its model: the level goes to the thinking level option.
        let c = config_params("s", &pick("gemini-4-neon-high"), &options);
        assert_eq!(c[0]["value"], "gemini-4-neon");
        assert_eq!(
            c[1],
            json!({ "sessionId": "s", "configId": "thinking_level", "value": "high" })
        );
        let c = config_params("s", &pick("gemini-pro-orchestrator"), &options);
        assert_eq!(
            (c.len(), c[0]["value"].as_str()),
            (1, Some("gemini-pro-orchestrator"))
        );
        // Listed by its full slug (or no listing): as is.
        let full = [json!({ "id": "model", "category": "model", "options": [
            { "value": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)" }
        ]})];
        let c = config_params("s", &pick("gemini-4-neon-high"), &full);
        assert_eq!(
            (c.len(), c[0]["value"].as_str()),
            (1, Some("gemini-4-neon-high"))
        );
        let c = config_params("s", &pick("gemini-4-neon-high"), &[]);
        assert_eq!(
            (c.len(), c[0]["value"].as_str()),
            (1, Some("gemini-4-neon-high"))
        );
    }

    #[test]
    fn permission_modes_reach_agy() {
        // The session's `mode` option, its value looked up in agy's own listing.
        let options = [json!({
            "id": "mode", "category": "mode", "type": "select", "currentValue": "default",
            "options": [
                { "value": "default", "name": "Default" },
                { "value": "accept_edits", "name": "Accept Edits" },
                { "value": "plan", "name": "Plan" },
                { "value": "auto", "name": "Auto" }
            ]
        })];
        let (method, p) = mode_call("s", "accept-edits", &options);
        assert_eq!(method, "session/set_config_option");
        assert_eq!(
            p,
            json!({ "sessionId": "s", "configId": "mode", "value": "accept_edits" })
        );
        assert_eq!(mode_call("s", "plan", &options).1["value"], "plan");
        // Grouped options, and a value that is an opaque id.
        let grouped = [json!({
            "id": "agent_mode", "category": "mode",
            "options": [{ "group": "g", "name": "Modes", "options": [
                { "value": "m1", "name": "Accept edits" }
            ]}]
        })];
        let (_, g) = mode_call("s", "accept-edits", &grouped);
        assert_eq!(
            (g["configId"].as_str(), g["value"].as_str()),
            (Some("agent_mode"), Some("m1"))
        );
        let flat_named = [json!({
            "id": "mode", "category": "mode",
            "options": [{ "value": "m1", "name": "Accept edits" }]
        })];
        assert_eq!(mode_call("s", "accept-edits", &flat_named).1["value"], "m1");
        // No mode option listed: ACP's own call.
        let (method, p) = mode_call("s", "auto", &[]);
        assert_eq!(method, "session/set_mode");
        assert_eq!(p, json!({ "sessionId": "s", "modeId": "auto" }));
        // Skipping permissions is a process flag.
        assert_eq!(acp_args(false), ["acp"]);
        assert_eq!(acp_args(true), ["acp", "--dangerously-skip-permissions"]);
    }

    #[test]
    fn sign_in_errors_say_so() {
        let Frame::Response { result, .. } = classify(
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}"#,
        ) else {
            panic!()
        };
        let e = result.unwrap_err().message();
        assert!(e.starts_with(SIGN_IN), "{e}");
        assert!(!unavailable(&e));
    }

    #[test]
    fn lost_sessions_and_model_keys() {
        let poison = "agent executor error: unknown model key MODEL_PLACEHOLDER_M26";
        assert!(session_lost(poison));
        assert!(notice_lost(poison));
        assert_eq!(shown_failure(poison.into()), POISONED);
        assert_eq!(shown_failure("other".into()), "other");
        let rebuild = failure_notice(
            "Agent connection was lost and could not be re-established: Failed to rebuild agent: boom",
        )
        .unwrap();
        assert!(notice_lost(&rebuild));
        assert!(!notice_lost("agent executor error: Error 500"));
        assert!(is_work(&json!({ "sessionUpdate": "tool_call_update" })));
        assert!(!is_work(
            &json!({ "sessionUpdate": "available_commands_update" })
        ));
    }

    #[test]
    fn quota_notices_fail_the_turn() {
        for n in [
            "\u{26a0} Individual quota reached. Please upgrade your subscription. Resets in 2h30m0s.",
            "\u{26a0} You have exhausted your quota on this model.",
            "\u{26a0} You have exhausted your capacity on this model.",
        ] {
            let f = failure_notice(n).unwrap();
            assert!(!f.starts_with('\u{26a0}'), "{f}");
            assert!(update_event(
                &json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": n } }),
                &mut Segments::default()
            )
            .is_none());
        }
        assert_eq!(failure_notice("Your quota is fine"), None);
    }

    #[tokio::test]
    async fn lines_survive_invalid_utf8() {
        let data: &[u8] = b"one\n\xff\xfetwo\r\nthree";
        let (mut r, mut buf) = (BufReader::new(data), Vec::new());
        assert_eq!(next_line(&mut r, &mut buf).await.as_deref(), Some("one"));
        assert_eq!(
            next_line(&mut r, &mut buf).await.as_deref(),
            Some("\u{fffd}\u{fffd}two")
        );
        assert_eq!(next_line(&mut r, &mut buf).await.as_deref(), Some("three"));
        assert_eq!(next_line(&mut r, &mut buf).await, None);
    }

    #[test]
    fn other_choices_and_required_fields() {
        // A listed `other` choice is hidden; typed text sends it plus the text, even
        // when the field is required.
        let params = json!({
            "sessionId": "s", "mode": "form", "message": "The agent has a question.",
            "requestedSchema": { "type": "object", "required": ["q1", "q2"], "properties": {
                "q1": { "type": "string", "title": "Color?", "oneOf": [
                    { "const": "red", "title": "Red" }, { "const": "other", "title": "Other" } ] },
                "q1_other": { "type": "string", "title": "Other color" },
                "q2": { "type": "string", "title": "Size?", "enum": ["s", "m"] },
                "q2_other": { "type": "string", "title": "Size note" }
            }}
        });
        let ask = form_ask(&params).unwrap();
        let qs = ask.questions.clone().unwrap();
        // q2 is required without an `other` choice: its text field is its own question.
        assert_eq!(qs.len(), 3);
        let color = qs.iter().find(|q| q.question == "Color?").unwrap();
        assert_eq!(color.options.len(), 1, "the other choice is the text box");
        assert!(color.other);
        let size = qs.iter().find(|q| q.question == "Size?").unwrap();
        assert!(!size.other);
        assert!(qs.iter().any(|q| q.question == "Size note"));
        assert_eq!(
            reply_for(&ask.kind, &answers(&[("Color?", "Teal"), ("Size?", "m")])),
            json!({ "action": "accept", "content": { "q1": "other", "q1_other": "Teal", "q2": "m" } })
        );
        assert_eq!(
            reply_for(&ask.kind, &answers(&[("Color?", "Red")])),
            json!({ "action": "accept", "content": { "q1": "red" } })
        );
    }

    #[test]
    fn permission_requests_become_approvals() {
        let (id, _, params) = params_of(PERMISSION);
        assert_eq!(id, json!("1"));
        let ask = permission_ask(&params).unwrap();
        assert_eq!(ask.session, "d8d1042e-1624-459f-b69c-addd7630ac0e");
        assert_eq!(ask.tool, "run_command");
        assert_eq!(ask.detail, "touch /tmp/x/outside-denied.txt");
        assert!(ask.questions.is_none());
        // Ordinary Allow and Deny pick only their once options.
        assert_eq!(
            reply_for(&ask.kind, &allow()),
            json!({ "outcome": { "outcome": "selected", "optionId": "allow" } })
        );
        let deny = Reply {
            decision: Decision::Deny,
            answers: None,
        };
        assert_eq!(
            reply_for(&ask.kind, &deny),
            json!({ "outcome": { "outcome": "selected", "optionId": "deny" } })
        );
        assert_eq!(
            cancelled_reply(&ask.kind),
            json!({ "outcome": { "outcome": "cancelled" } })
        );
    }

    #[test]
    fn always_options_require_an_explicit_choice() {
        let params = json!({
            "sessionId": "s",
            "toolCall": { "toolCallId": "c1", "kind": "edit", "title": "Edit a.rs",
                "locations": [{ "path": "/w/a.rs" }],
                "content": [{ "type": "diff", "path": "/w/a.rs", "oldText": "a", "newText": "b" }] },
            "options": [
                { "optionId": "aa", "name": "Always", "kind": "allow_always",
                  "_meta": { "agy.security.warning": { "message": "Risky" } } },
                { "optionId": "ra", "name": "Never", "kind": "reject_always" }
            ]
        });
        let ask = permission_ask(&params).unwrap();
        assert_eq!(ask.tool, "edit");
        assert_eq!(ask.detail, "\u{26a0} Risky\nEdit a.rs\n/w/a.rs\n- a\n+ b");
        let cancelled = json!({ "outcome": { "outcome": "cancelled" } });
        assert_eq!(reply_for(&ask.kind, &allow()), cancelled);
        assert_eq!(reply_for(&ask.kind, &Reply::NONE), cancelled);
        assert_eq!(
            reply_for(
                &ask.kind,
                &Reply {
                    decision: Decision::AllowAlways,
                    answers: None
                }
            ),
            selected("aa")
        );
    }

    #[test]
    fn form_questions_become_question_cards() {
        let (_, method, params) = params_of(QUESTION);
        assert_eq!(method, "elicitation/create");
        let ask = form_ask(&params).unwrap();
        assert_eq!(ask.tool, crate::approvals::ASK_TOOL);
        let qs = ask.questions.clone().unwrap();
        assert_eq!(
            qs.len(),
            1,
            "the _other field is the typed answer, not a question"
        );
        assert_eq!(qs[0].question, "Which color do you prefer?");
        assert_eq!(
            qs[0]
                .options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            ["Red", "Blue"]
        );
        assert!(qs[0].other && !qs[0].multi_select);
        assert_eq!(
            reply_for(
                &ask.kind,
                &answers(&[("Which color do you prefer?", "Blue")])
            ),
            json!({ "action": "accept", "content": { "q1": "2" } })
        );
        assert_eq!(
            reply_for(
                &ask.kind,
                &answers(&[("Which color do you prefer?", "Green")])
            ),
            json!({ "action": "accept", "content": { "q1_other": "Green" } })
        );
        let skip = Reply {
            decision: Decision::Deny,
            answers: None,
        };
        assert_eq!(reply_for(&ask.kind, &skip), json!({ "action": "decline" }));
        assert_eq!(cancelled_reply(&ask.kind), json!({ "action": "cancel" }));
    }

    #[test]
    fn forms_with_several_kinds_of_fields() {
        let params = json!({
            "sessionId": "s", "mode": "form", "message": "Set up the project",
            "requestedSchema": { "type": "object", "required": ["name"], "properties": {
                "name": { "type": "string", "title": "Name?" },
                "parts": { "type": "array", "title": "Parts?", "items": { "anyOf": [
                    { "const": "a", "title": "A" }, { "const": "b", "title": "B" } ] } },
                "ok": { "type": "boolean", "title": "Proceed?" }
            }}
        });
        let ask = form_ask(&params).unwrap();
        let qs = ask.questions.clone().unwrap();
        assert_eq!(qs.len(), 3);
        let name = qs.iter().find(|q| q.question.ends_with("Name?")).unwrap();
        assert!(name.options.is_empty() && name.other);
        let reply = answers(&[
            (name.question.as_str(), "demo"),
            ("Parts?", "A, B"),
            ("Proceed?", "No"),
        ]);
        assert_eq!(
            reply_for(&ask.kind, &reply),
            json!({ "action": "accept", "content": { "name": "demo", "parts": ["a", "b"], "ok": false } })
        );
        assert!(
            form_ask(&json!({ "sessionId": "s", "mode": "url", "url": "https://x" })).is_none()
        );
    }

    #[test]
    fn number_fields_are_asked_and_answered_as_numbers() {
        let params = json!({
            "sessionId": "s", "mode": "form",
            "requestedSchema": { "type": "object", "properties": {
                "count": { "type": "integer", "title": "How many?" },
                "ratio": { "type": "number", "title": "Which ratio?" },
                "note": { "type": "string", "title": "Note?" }
            }}
        });
        let ask = form_ask(&params).expect("a number field no longer declines the form");
        let qs = ask.questions.clone().unwrap();
        assert_eq!(qs.len(), 3);
        assert!(qs.iter().all(|q| q.options.is_empty() && q.other));
        let reply = answers(&[
            ("How many?", " 3 "),
            ("Which ratio?", "0.5"),
            ("Note?", "x"),
        ]);
        assert_eq!(
            reply_for(&ask.kind, &reply),
            json!({ "action": "accept", "content": { "count": 3, "ratio": 0.5, "note": "x" } })
        );
        let bad = answers(&[("How many?", "many"), ("Which ratio?", "1")]);
        assert_eq!(
            reply_for(&ask.kind, &bad),
            json!({ "action": "accept", "content": { "ratio": 1.0 } })
        );
    }

    #[test]
    fn formless_questions_pick_an_offered_option() {
        let params = json!({
            "sessionId": "s",
            "toolCall": { "toolCallId": "interaction_1", "title": "Which one?" },
            "options": [
                { "optionId": "o1", "name": "First", "kind": "allow_once" },
                { "optionId": "o2", "name": "Second", "kind": "allow_once" }
            ]
        });
        let ask = permission_ask(&params).unwrap();
        assert_eq!(ask.questions.as_ref().unwrap()[0].options.len(), 2);
        assert_eq!(
            reply_for(&ask.kind, &answers(&[("Which one?", "Second")])),
            selected("o2")
        );
        assert_eq!(
            reply_for(&ask.kind, &Reply::NONE),
            json!({ "outcome": { "outcome": "cancelled" } })
        );
    }

    #[test]
    fn message_chunks_build_the_live_reply() {
        let update = |raw: &str| -> Value {
            serde_json::from_str::<Value>(raw).unwrap()["params"]["update"].clone()
        };
        let mut seg = Segments::default();
        let mut snap = live::Snapshot::default();
        let feed = |u: Value, seg: &mut Segments, snap: &mut live::Snapshot| {
            if let Some(e) = update_event(&u, seg) {
                snap.apply(e);
            }
        };
        feed(update(CHUNK), &mut seg, &mut snap);
        feed(
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "\n2" } }),
            &mut seg,
            &mut snap,
        );
        assert_eq!(snap.text, "ACP-OK\n2");
        // Text after a tool call is a new message.
        feed(
            json!({ "sessionUpdate": "tool_call", "toolCallId": "c" }),
            &mut seg,
            &mut snap,
        );
        feed(
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "after" } }),
            &mut seg,
            &mut snap,
        );
        assert_eq!(snap.text, "after");
        assert_eq!(snap.segment, 2);
        // Retry notices and thoughts are not reply text.
        feed(
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "\u{26a0} Model produced invalid output." } }),
            &mut seg,
            &mut snap,
        );
        assert_eq!(snap.text, "after");
        assert!(update_event(
            &json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "x" } }),
            &mut seg
        )
        .is_none());
    }

    #[test]
    fn turn_ends_and_failures() {
        let Frame::Response { result, .. } = classify(DONE) else {
            panic!()
        };
        assert_eq!(turn_failure(&result.map_err(CallError::message)), None);
        assert_eq!(
            turn_failure(&Ok(json!({ "stopReason": "cancelled" }))),
            None
        );
        assert!(turn_failure(&Ok(json!({ "stopReason": "refusal" }))).is_some());
        assert_eq!(turn_failure(&Err("boom".into())).as_deref(), Some("boom"));
        assert_eq!(
            failure_notice("\u{26a0} agent executor error: quota exhausted").as_deref(),
            Some("agent executor error: quota exhausted")
        );
        assert_eq!(failure_notice("all fine"), None);
        assert!(unavailable("agy acp: could not start: x"));
        assert!(!unavailable(
            "SeeAgents is already running 8 agent sessions"
        ));
    }

    #[tokio::test]
    async fn an_open_given_up_on_ends_its_process() {
        let long_running = || {
            #[cfg(windows)]
            let cmd = {
                let mut c = tokio::process::Command::new("ping");
                c.args(["-n", "30", "127.0.0.1"]);
                c
            };
            #[cfg(unix)]
            let cmd = {
                let mut c = tokio::process::Command::new("sleep");
                c.arg("30").process_group(0);
                c
            };
            let mut cmd = cmd;
            cmd.stdout(std::process::Stdio::null());
            cmd.spawn().unwrap()
        };
        let mut abandoned = long_running();
        let guard = Abandoned(abandoned.id());
        // The caller's future is dropped while the process opens.
        let opening = async move {
            let _guard = guard;
            std::future::pending::<()>().await
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(20), opening)
                .await
                .is_err()
        );
        // `taskkill` can take seconds under a loaded test run.
        let status = tokio::time::timeout(Duration::from_secs(60), abandoned.wait())
            .await
            .expect("the abandoned process was left running")
            .unwrap();
        assert!(!status.success());

        // One handed on is left alone.
        let mut kept = long_running();
        Abandoned(kept.id()).keep();
        assert!(
            tokio::time::timeout(Duration::from_millis(500), kept.wait())
                .await
                .is_err()
        );
        kept.start_kill().unwrap();
        let _ = kept.wait().await;
    }
}
