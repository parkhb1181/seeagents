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
//! listed in `approvals` (Allow → the `allow_once` option, Deny → `reject_once`; an
//! `*_always` option is never picked), and `elicitation/create` forms (agy's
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
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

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

/// Model and thinking level of a conversation (already checked by `clean_choice`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<String>,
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
enum Frame {
    Response {
        id: u64,
        result: Result<Value, String>,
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
                Some(e) => Err(error_text(e)),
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

/// `session/set_config_option` calls for a choice (agy: `model`, `thought_level`).
fn config_params(id: &str, choice: &Choice) -> Vec<Value> {
    [("model", &choice.model), ("thought_level", &choice.effort)]
        .into_iter()
        .filter_map(|(k, v)| {
            v.as_ref()
                .map(|v| json!({ "sessionId": id, "configId": k, "value": v }))
        })
        .collect()
}

// ---- session updates (pure) ----

/// Splits the agent's text into messages: text after a tool call or a thought is a
/// new message in the live view.
#[derive(Debug, Default)]
struct Segments {
    count: u64,
    broken: bool,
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
            let id = update
                .get("messageId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("acp-{}", seg.count));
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

/// agy lost the session (a prompt then finds nothing): the process is let go so the
/// next message loads it again.
fn session_lost(err: &str) -> bool {
    err.contains("Session not found") || err.contains("Failed to rebuild agent")
}

// ---- requests from agy (pure) ----

/// How an ask is answered.
#[derive(Debug, Clone, PartialEq)]
enum AskKind {
    /// `session/request_permission`: the option ids for Allow and Deny.
    Permission {
        allow: Option<String>,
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
    /// (value, label) per choice; empty for a text field.
    choices: Vec<(String, String)>,
    multi: bool,
    boolean: bool,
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
            reject: pick("reject_once"),
        },
    })
}

const FORM_OTHER_SUFFIXES: [&str; 3] = ["_other", "__other", "_custom"];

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
    let companion = |k: &str| {
        FORM_OTHER_SUFFIXES
            .iter()
            .map(|x| format!("{k}{x}"))
            .find(|o| props.get(o).is_some_and(is_text) && !required.contains(&o.as_str()))
    };
    let companions: Vec<String> = props
        .iter()
        .filter(|(_, p)| !is_text(p))
        .filter_map(|(k, _)| companion(k))
        .collect();
    let mut fields = Vec::new();
    let mut questions = Vec::new();
    for (k, p) in props {
        if companions.contains(k) {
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
            _ => return None,
        };
        let other_key = (!choices.is_empty()).then(|| companion(k)).flatten();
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
            choices,
            multi,
            boolean,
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
        AskKind::Permission { allow: a, reject } => match (allow, a, reject) {
            (true, Some(a), _) => selected(a),
            (false, _, Some(r)) => selected(r),
            _ => cancelled_reply(kind),
        },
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
                if f.choices.is_empty() {
                    content.insert(f.key.clone(), json!(picked));
                    continue;
                }
                if let (Some(o), false) = (&f.other_key, typed.is_empty()) {
                    content.insert(o.clone(), json!(typed.join(", ")));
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
    tx: mpsc::UnboundedSender<String>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    /// Agy request id (JSON text) → (approval id, request id, kind), while it waits.
    asks: Mutex<HashMap<String, (String, Value, AskKind)>>,
    /// `session/load` replays the history: none of it is shown live.
    replaying: AtomicBool,
    /// The conversation it holds, once known.
    session: Mutex<Option<String>>,
    /// A failure notice seen in this turn's reply.
    notice: Mutex<Option<String>>,
    tail: Mutex<String>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Peer {
    async fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (wtx, wrx) = oneshot::channel();
        lock(&self.pending).insert(id, wtx);
        if self.tx.send(request_line(id, method, &params)).is_err() {
            lock(&self.pending).remove(&id);
            return Err("agy acp is not running".into());
        }
        let got = match timeout {
            Some(t) => match tokio::time::timeout(t, wrx).await {
                Ok(r) => r,
                Err(_) => {
                    lock(&self.pending).remove(&id);
                    return Err(format!("agy acp {method} timed out"));
                }
            },
            None => wrx.await,
        };
        got.unwrap_or_else(|_| {
            let tail = lock(&self.tail).clone();
            Err(if tail.is_empty() {
                "agy acp exited".into()
            } else {
                format!("agy acp exited: {tail}")
            })
        })
    }

    /// Answer every waiting ask `cancelled` and take it off the list.
    fn cancel_asks(&self) {
        let asks: Vec<_> = lock(&self.asks).drain().map(|(_, a)| a).collect();
        for (approval, id, kind) in asks {
            crate::approvals::close_owned(&approval);
            let _ = self.tx.send(result_line(&id, cancelled_reply(&kind)));
        }
    }
}

struct Queued {
    text: String,
    epoch: u64,
}

pub(super) struct Session {
    peer: Arc<Peer>,
    prompts: mpsc::UnboundedSender<Queued>,
    pid: u32,
    token: String,
    cwd: PathBuf,
    choice: Choice,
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

/// Registry key of a new conversation until `session/new` names it.
fn pending_key(token: &str) -> String {
    format!("antigravity:pending-{token}")
}

/// Start `agy acp` in `cwd` and initialize it.
async fn spawn(bin: &Path, cwd: &Path) -> Result<(Arc<Peer>, u32, String), String> {
    let mut cmd = crate::platform::cli_command(bin);
    cmd.env("PATH", enriched_path())
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .arg("acp")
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
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = child.stderr.take();
    // Counted against the cap (and cleaned after a crash) before it has a name.
    let mut rec = Record::new(AGY, "pending", Role::Session)
        .with_process(pid, &token)
        .with_cwd(Some(cwd));
    rec.key = pending_key(&token);
    registry::put(rec);

    // One writer, so requests and replies from any task never interleave.
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(l) = rx.recv().await {
            if stdin.write_all(l.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
    });
    let peer = Arc::new(Peer {
        tx,
        next_id: AtomicU64::new(0),
        pending: Mutex::new(HashMap::new()),
        asks: Mutex::new(HashMap::new()),
        replaying: AtomicBool::new(false),
        session: Mutex::new(None),
        notice: Mutex::new(None),
        tail: Mutex::new(String::new()),
    });
    if let Some(err) = stderr {
        let peer = peer.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                if !l.trim().is_empty() {
                    *lock(&peer.tail) = l.chars().take(400).collect();
                }
            }
        });
    }
    tokio::spawn(read(peer.clone(), stdout, child, pid, token.clone()));
    if let Err(e) = peer
        .call("initialize", initialize_params(), Some(INIT_TIMEOUT))
        .await
    {
        terminate(pid).await;
        return Err(format!("{UNAVAILABLE}did not start: {e}"));
    }
    Ok((peer, pid, token))
}

async fn read(
    peer: Arc<Peer>,
    stdout: tokio::process::ChildStdout,
    mut child: tokio::process::Child,
    pid: u32,
    token: String,
) {
    let mut seg = Segments::default();
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(raw)) = lines.next_line().await {
        match classify(&raw) {
            Frame::Response { id, result } => {
                if let Some(w) = lock(&peer.pending).remove(&id) {
                    let _ = w.send(result);
                }
            }
            Frame::Request { id, method, params } => {
                let ask = match method.as_str() {
                    "session/request_permission" => permission_ask(&params),
                    "elicitation/create" => form_ask(&params),
                    _ => None,
                };
                match (ask, method.as_str()) {
                    (Some(ask), _) => list_ask(&peer, id, ask, &params),
                    (None, "session/request_permission") => {
                        let _ = peer.tx.send(result_line(
                            &id,
                            json!({ "outcome": { "outcome": "cancelled" } }),
                        ));
                    }
                    (None, "elicitation/create") => {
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
                if peer.replaying.load(Ordering::SeqCst) {
                    continue;
                }
                let (Some(id), Some(update)) = (s(&params, "sessionId"), params.get("update"))
                else {
                    continue;
                };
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
    let waiting: Vec<_> = lock(&peer.pending).drain().map(|(_, w)| w).collect();
    let tail = lock(&peer.tail).clone();
    for w in waiting {
        let _ = w.send(Err(if tail.is_empty() {
            "agy acp exited".into()
        } else {
            format!("agy acp exited: {tail}")
        }));
    }
    let asks: Vec<String> = lock(&peer.asks).drain().map(|(_, a)| a.0).collect();
    for a in asks {
        crate::approvals::close_owned(&a);
    }
    let status = child.wait().await;
    let session = lock(&peer.session).clone();
    let Some(id) = session else {
        registry::remove(&pending_key(&token));
        return;
    };
    live::ended(AGY, &id);
    crate::approvals::clear_owned("antigravity", Some(&id));
    forget(&id, pid).await;
    let failed = status.as_ref().is_ok_and(|s| !s.success()) && !tail.is_empty();
    registry::exited(&key(AGY, &id), pid, failed.then(|| tail.clone()));
    if let Ok(mut g) = run_tracker().lock() {
        g.running.insert(key(AGY, &id), false);
        if g.pids.get(&key(AGY, &id)) == Some(&pid) {
            g.pids.remove(&key(AGY, &id));
        }
        let cancelled = g.cancelled.remove(&key(AGY, &id)).unwrap_or(false);
        if !cancelled && failed {
            g.last_error.insert(key(AGY, &id), tail);
        }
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
    let approval = crate::approvals::open_owned(
        crate::approvals::Ask {
            provider: "antigravity",
            session_id: &ask.session,
            tool: &ask.tool,
            detail: Some(ask.detail),
            input: &Value::Null,
            questions: ask.questions,
            cwd: cwd.as_deref(),
        },
        Box::new(move |reply| {
            let Some(peer) = answer_to.upgrade() else {
                return false;
            };
            // Answered once: a cancelled ask is gone from the map.
            if lock(&peer.asks).remove(&slot).is_none() {
                return false;
            }
            peer.tx
                .send(result_line(&rpc, reply_for(&kind, &reply)))
                .is_ok()
        }),
    );
    lock(&peer.asks).insert(wire, (approval, id, ask.kind));
}

/// Open a conversation in a new process: `session/load` for `resume`, else
/// `session/new`. Returns its id and the process.
async fn open(
    bin: &Path,
    cwd: &Path,
    resume: Option<&str>,
    choice: &Choice,
) -> Result<(String, Session), String> {
    let (peer, pid, token) = spawn(bin, cwd).await?;
    let opened = match resume {
        Some(id) => {
            peer.replaying.store(true, Ordering::SeqCst);
            let r = peer
                .call(
                    "session/load",
                    session_params(Some(id), cwd),
                    Some(OPEN_TIMEOUT),
                )
                .await;
            peer.replaying.store(false, Ordering::SeqCst);
            r.map(|_| id.to_owned())
        }
        None => peer
            .call("session/new", session_params(None, cwd), Some(OPEN_TIMEOUT))
            .await
            .and_then(|r| {
                s(&r, "sessionId")
                    .filter(|i| crate::sessions::is_session_id(i))
                    .map(str::to_owned)
                    .ok_or_else(|| "no session id".to_owned())
            }),
    };
    let id = match opened {
        Ok(id) => id,
        Err(e) => {
            terminate(pid).await;
            return Err(format!("{UNAVAILABLE}could not open the conversation: {e}"));
        }
    };
    *lock(&peer.session) = Some(id.clone());
    apply_choice(&peer, &id, choice).await;

    let turns = Arc::new(AtomicUsize::new(0));
    let epoch = Arc::new(AtomicU64::new(0));
    let current = Arc::new(AtomicU64::new(0));
    let (ptx, prx) = mpsc::unbounded_channel();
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
            prompts: ptx,
            pid,
            token,
            cwd: cwd.to_path_buf(),
            choice: choice.clone(),
            last_used: Instant::now(),
            turns,
            epoch,
            current,
        },
    ))
}

/// Set the model and thinking level; a value agy does not take is noted, the
/// message still goes.
async fn apply_choice(peer: &Peer, id: &str, choice: &Choice) {
    for p in config_params(id, choice) {
        if let Err(e) = peer
            .call(
                "session/set_config_option",
                p.clone(),
                Some(REQUEST_TIMEOUT),
            )
            .await
        {
            tracing::warn!(error = %e, "agy acp did not take a model choice");
            set_error(
                AGY,
                id,
                &format!(
                    "Antigravity did not take {} {}: {e}",
                    p["configId"].as_str().unwrap_or(""),
                    p["value"].as_str().unwrap_or("")
                ),
            );
        }
    }
}

/// Runs the conversation's messages one after the other.
async fn drive(
    peer: Arc<Peer>,
    id: String,
    pid: u32,
    mut prompts: mpsc::UnboundedReceiver<Queued>,
    turns: Arc<AtomicUsize>,
    (epoch, current): (Arc<AtomicU64>, Arc<AtomicU64>),
) {
    while let Some(q) = prompts.recv().await {
        if q.epoch < epoch.load(Ordering::SeqCst) {
            // Stopped before it began.
            finish_turn(&peer, &id, &turns, None);
            continue;
        }
        set_busy(AGY, &id, true);
        registry::touch(&key(AGY, &id));
        *lock(&peer.notice) = None;
        current.store(q.epoch + 1, Ordering::SeqCst);
        let result = peer
            .call("session/prompt", prompt_params(&id, &q.text), None)
            .await;
        current.store(0, Ordering::SeqCst);
        let failure = turn_failure(&result).or_else(|| lock(&peer.notice).take());
        let lost = result.as_ref().err().is_some_and(|e| session_lost(e));
        finish_turn(&peer, &id, &turns, failure);
        if lost
            || result
                .as_ref()
                .err()
                .is_some_and(|e| e.starts_with("agy acp exited"))
        {
            if lost {
                terminate(pid).await;
            }
            // Messages still queued behind it never reach Antigravity: say so.
            prompts.close();
            while prompts.try_recv().is_ok() {
                finish_turn(
                    &peer,
                    &id,
                    &turns,
                    Some("Antigravity stopped before this message was sent; send it again.".into()),
                );
            }
            break;
        }
    }
}

/// A turn ended (or a queued message was dropped).
fn finish_turn(peer: &Peer, id: &str, turns: &AtomicUsize, failure: Option<String>) {
    let left = turns
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            Some(n.saturating_sub(1))
        })
        .unwrap_or(0)
        .saturating_sub(1);
    // Nothing asked in the turn can be answered after it.
    peer.cancel_asks();
    crate::approvals::clear_owned("antigravity", Some(id));
    let cancelled = run_tracker()
        .lock()
        .map(|g| g.cancelled.contains_key(&key(AGY, id)))
        .unwrap_or(false);
    if let Some(msg) = failure
        && !cancelled
    {
        set_error(AGY, id, &msg);
    }
    if left == 0 {
        live::apply(AGY, id, live::Ev::End);
        set_busy(AGY, id, false);
        if let Ok(mut g) = run_tracker().lock() {
            g.cancelled.remove(&key(AGY, id));
        }
    }
}

fn register(owned: &mut HashMap<String, Session>, id: &str, run: Session) {
    if let Ok(mut g) = run_tracker().lock() {
        g.pids.insert(key(AGY, id), run.pid);
    }
    registry::remove(&pending_key(&run.token));
    registry::put(
        Record::new(AGY, id, Role::Session)
            .with_process(run.pid, &run.token)
            .with_cwd(Some(&run.cwd)),
    );
    registry::set_busy(&key(AGY, id), run.turns.load(Ordering::SeqCst) > 0);
    owned.insert(key(AGY, id), run);
}

/// Queue a message in a held conversation.
fn queue(run: &mut Session, id: &str, prompt: &str) -> Result<(), String> {
    clear_error(AGY, id);
    live::sent(AGY, id, prompt);
    run.turns.fetch_add(1, Ordering::SeqCst);
    run.last_used = Instant::now();
    set_busy(AGY, id, true);
    registry::touch(&key(AGY, id));
    run.prompts
        .send(Queued {
            text: prompt.to_owned(),
            epoch: run.epoch.load(Ordering::SeqCst),
        })
        .map_err(|_| {
            run.turns.fetch_sub(1, Ordering::SeqCst);
            set_busy(AGY, id, false);
            live::ended(AGY, id);
            "the Antigravity session ended".to_owned()
        })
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
    !run.prompts.is_closed()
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
    {
        // A model change can take a while (one request per option): never hold the
        // map lock over it, or every other Antigravity stop and sweep waits.
        let change = {
            let mut owned = OWNED.lock().await;
            match owned.get_mut(&key(AGY, id)).filter(|r| alive(r)) {
                Some(run) if run.choice == *choice => return queue(run, id, prompt),
                Some(run) => Some(run.peer.clone()),
                None => {
                    owned.remove(&key(AGY, id));
                    None
                }
            }
        };
        if let Some(peer) = change {
            apply_choice(&peer, id, choice).await;
            let mut owned = OWNED.lock().await;
            if let Some(run) = owned.get_mut(&key(AGY, id)).filter(|r| alive(r)) {
                run.choice = choice.clone();
                return queue(run, id, prompt);
            }
        }
    }
    // Room first, without our lock: letting go of another session never waits on it.
    super::make_room(None).await?;
    let (opened, mut run) = open(bin, &dir_of(cwd), Some(id), choice).await?;
    let mut owned = OWNED.lock().await;
    if let Some(other) = owned.get_mut(&key(AGY, &opened)).filter(|r| alive(r)) {
        // Another message opened it meanwhile: use that one.
        let pid = run.pid;
        drop(run);
        terminate(pid).await;
        return queue(other, id, prompt);
    }
    queue(&mut run, &opened, prompt)?;
    register(&mut owned, &opened, run);
    Ok(())
}

/// Start a new Antigravity conversation in `cwd` with `prompt`. Returns its id.
pub async fn start(
    bin: &Path,
    cwd: &Path,
    prompt: &str,
    choice: &Choice,
) -> Result<String, String> {
    super::make_room(None).await?;
    let (id, mut run) = open(bin, cwd, None, choice).await?;
    let mut owned = OWNED.lock().await;
    queue(&mut run, &id, prompt)?;
    register(&mut owned, &id, run);
    Ok(id)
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
pub async fn stop(id: &str) -> bool {
    let owned = OWNED.lock().await;
    let Some(run) = owned.get(&key(AGY, id)) else {
        return false;
    };
    if run.turns.load(Ordering::SeqCst) == 0 {
        return true;
    }
    if let Ok(mut g) = run_tracker().lock() {
        g.cancelled.insert(key(AGY, id), true);
        g.running.insert(key(AGY, id), false);
    }
    let stopped = run.epoch.fetch_add(1, Ordering::SeqCst) + 1;
    run.peer.cancel_asks();
    crate::approvals::clear_owned("antigravity", Some(id));
    let _ = run.peer.tx.send(notification_line(
        "session/cancel",
        &json!({ "sessionId": id }),
    ));
    let (pid, current) = (run.pid, run.current.clone());
    tokio::spawn(async move {
        tokio::time::sleep(CANCEL_GRACE).await;
        // Still in a turn from before Stop: end the process.
        let c = current.load(Ordering::SeqCst);
        if c != 0 && c - 1 < stopped {
            terminate(pid).await;
        }
    });
    true
}

/// Whether a process may be let go now: no turn runs or waits, nothing is asked.
fn idle(id: &str, run: &Session) -> bool {
    run.turns.load(Ordering::SeqCst) == 0 && !crate::approvals::waiting("antigravity", id)
}

/// Let go of one conversation (the cap): its process is ended, its reader records
/// the exit.
pub(super) async fn release(k: &str) {
    let mut owned = OWNED.lock().await;
    let id = k.trim_start_matches("antigravity:");
    if owned.get(k).is_some_and(|r| idle(id, r))
        && let Some(run) = owned.remove(k)
    {
        terminate(run.pid).await;
    }
}

/// Let go of conversations idle past `limit`.
pub(super) async fn sweep(limit: Duration) {
    let mut owned = OWNED.lock().await;
    let stale: Vec<String> = owned
        .iter()
        .filter(|(k, run)| {
            run.last_used.elapsed() >= limit && idle(k.trim_start_matches("antigravity:"), run)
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

/// Drop the conversation's entry unless a newer process took its place.
async fn forget(id: &str, pid: u32) {
    let mut owned = OWNED.lock().await;
    if owned.get(&key(AGY, id)).is_some_and(|r| r.pid == pid) {
        owned.remove(&key(AGY, id));
    }
}

/// App shutdown: cancel running turns and SIGTERM every process. Returns the pids
/// to wait for (unnamed ones are in the registry; `stream::close_all` lists those).
pub(super) async fn close_all() -> Vec<u32> {
    let runs: Vec<(String, Session)> = OWNED.lock().await.drain().collect();
    let mut pids = Vec::new();
    for (k, run) in runs {
        if run.turns.load(Ordering::SeqCst) > 0 {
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
                result: Err("Internal error: Session not found: abc".into())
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
        let c = config_params(
            "s",
            &Choice {
                model: Some("gemini-4-neon".into()),
                effort: Some("low".into()),
            },
        );
        assert_eq!(c[0]["configId"], "model");
        assert_eq!(
            c[1],
            json!({ "sessionId": "s", "configId": "thought_level", "value": "low" })
        );
        assert!(config_params("s", &Choice::default()).is_empty());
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
        // Allow picks allow_once, Deny reject_once; nothing picks *_always.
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
    fn always_options_are_never_chosen() {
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
        assert_eq!(turn_failure(&result), None);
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
}
