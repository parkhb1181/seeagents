//! Codex threads SeeAgents drives itself: one shared `codex app-server` child speaking
//! JSON-RPC over stdio (one JSON object per line, `{"id","method","params"}` without a
//! `"jsonrpc"` field), holding every thread SeeAgents opened.
//!
//! Flow: `initialize` + `initialized` once; per thread `thread/resume` (or
//! `thread/start` / `thread/fork`) once; then `turn/start` per message, or
//! `turn/steer` while a turn runs so the message joins it. `turn/started` /
//! `turn/completed` keep the busy flag; Stop is `turn/interrupt`. Threads idle past
//! `sessions.ownedIdleMinutes` are let go (`thread/unsubscribe`) so Codex Desktop can
//! write them again.
//!
//! Approvals are answered in SeeAgents: threads open with `approvalPolicy:
//! on-request`, and command / file-change approvals and `requestUserInput` questions
//! are listed in `approvals` until the user answers (or the turn or server ends);
//! the answer goes back as the reply to the server's request. Anything else the
//! server asks gets the schema's safe decline.
//!
//! Protocol flow follows Orca (stablyai/orca, MIT):
//! src/main/codex/structured/threads/codex-structured-thread-open.ts,
//! src/main/codex/structured/turns/codex-structured-turn-steer.ts,
//! src/main/codex/app-server/shared-servers/codex-shared-server-lease-requests.ts.

use super::registry::{self, CODEX_SERVER, Record, Role};
use super::{clear_error, key, live, set_busy, set_error, terminate};
use crate::models::ProviderKind;
use crate::sessions::{enriched_path, run_tracker};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

const CODEX: ProviderKind = ProviderKind::Codex;
/// Opening a thread loads its history and MCP servers: give it time.
const OPEN_TIMEOUT: Duration = Duration::from_secs(120);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Model, effort and service tier for a turn (already checked by `clean_choice`).
#[derive(Debug, Default, Clone)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub service_tier: Option<String>,
}

struct Conn {
    tx: mpsc::UnboundedSender<String>,
    pid: u32,
    generation: u64,
}

struct Waiter {
    tx: oneshot::Sender<Result<Value, String>>,
    /// Set for `turn/start`: the reply names the turn now running in this thread.
    starts_turn_of: Option<String>,
}

struct Thread {
    turn: Option<String>,
    last_used: Instant,
}

#[derive(Default)]
struct State {
    next_id: u64,
    generation: u64,
    pending: HashMap<u64, Waiter>,
    /// Threads the running server holds, with the turn in progress in each.
    threads: HashMap<String, Thread>,
    /// Since when the running server holds no thread (the sweep ends it after a while).
    empty_since: Option<Instant>,
    /// Server request id (as JSON text) → approval id, while it waits.
    asks: HashMap<String, String>,
    /// File-change items seen starting (item id → what they write), for their approval.
    files: HashMap<String, String>,
}

static CONN: LazyLock<tokio::sync::Mutex<Option<Conn>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(None));
static STATE: LazyLock<std::sync::Mutex<State>> =
    LazyLock::new(|| std::sync::Mutex::new(State::default()));

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- framing (pure) ----

fn line(v: Value) -> String {
    let mut s = v.to_string();
    s.push('\n');
    s
}

fn request_line(id: u64, method: &str, params: &Value) -> String {
    line(json!({ "id": id, "method": method, "params": params }))
}

fn notification_line(method: &str) -> String {
    line(json!({ "method": method }))
}

fn result_line(id: &Value, result: Value) -> String {
    line(json!({ "id": id, "result": result }))
}

fn error_line(id: &Value, code: i64, message: &str) -> String {
    line(json!({ "id": id, "error": { "code": code, "message": message } }))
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

fn classify(raw: &str) -> Frame {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return Frame::Other;
    };
    let method = v.get("method").and_then(Value::as_str).map(str::to_owned);
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    match (v.get("id"), method) {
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
                Some(e) => Err(e
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| e.to_string())),
                None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
            };
            Frame::Response { id, result }
        }
        (None, None) => Frame::Other,
    }
}

fn str_at<'a>(v: &'a Value, path: &str) -> Option<&'a str> {
    v.pointer(path)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// The thread a frame belongs to.
fn thread_of(params: &Value) -> Option<String> {
    str_at(params, "/threadId")
        .or_else(|| str_at(params, "/conversationId"))
        .or_else(|| str_at(params, "/thread/id"))
        .map(str::to_owned)
}

const NEEDS_CODEX: &str = "Codex asked for approval, which SeeAgents does not give · open this thread in Codex to allow it";

/// The reply to a request from the server. Nothing is ever approved from here: each
/// gets the schema's own decline (or an error where there is none), and approval
/// asks leave a note on the thread.
/// Protocol flow follows Orca (stablyai/orca, MIT): src/main/codex/structured/prompts/codex-server-request-disposition.ts
fn answer(method: &str, params: &Value) -> (Result<Value, (i64, String)>, Option<String>) {
    let note = |r| (r, thread_of(params));
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            note(Ok(json!({ "decision": "decline" })))
        }
        "applyPatchApproval" | "execCommandApproval" => note(Ok(json!({ "decision": "abort" }))),
        "item/permissions/requestApproval" => note(Ok(
            json!({ "permissions": {}, "scope": "turn", "strictAutoReview": true }),
        )),
        "mcpServer/elicitation/request" => note(Ok(
            json!({ "action": "decline", "content": null, "_meta": null }),
        )),
        "item/tool/requestUserInput" => note(Err((
            -32001,
            "SeeAgents cannot answer questions; open the thread in Codex".to_owned(),
        ))),
        "item/tool/call" => (Ok(json!({ "contentItems": [], "success": false })), None),
        "account/chatgptAuthTokens/refresh" | "attestation/generate" => (
            Err((-32001, format!("SeeAgents does not handle {method}"))),
            None,
        ),
        _ => (
            Err((
                -32000,
                format!("SeeAgents rejected unrecognized request {method}"),
            )),
            None,
        ),
    }
}

/// A server request the user answers in SeeAgents.
#[derive(Debug, PartialEq)]
enum AskKind {
    Command,
    FileChange,
    /// `requestUserInput`: question text → question id, to key the reply.
    Input(Vec<(String, String)>),
}

#[derive(Debug, PartialEq)]
struct CodexAsk {
    thread: String,
    kind: AskKind,
    tool: &'static str,
    detail: String,
    questions: Option<Vec<crate::approvals::Question>>,
}

/// Map an approval or question request to an ask. `file`: what the file-change item
/// writes, when it was seen starting.
/// Protocol flow follows Orca (stablyai/orca, MIT): src/main/codex/structured/prompts/codex-prompt-registry.ts
fn codex_ask(method: &str, params: &Value, file: Option<&str>) -> Option<CodexAsk> {
    use crate::approvals::{Question, QuestionOption};
    let thread = str_at(params, "/threadId")?.to_owned();
    let reason = str_at(params, "/reason");
    let join = |a: Option<&str>, b: Option<&str>| {
        [a, b].into_iter().flatten().collect::<Vec<_>>().join("\n")
    };
    match method {
        "item/commandExecution/requestApproval" => Some(CodexAsk {
            thread,
            kind: AskKind::Command,
            tool: "shell",
            detail: join(str_at(params, "/command"), reason),
            questions: None,
        }),
        "item/fileChange/requestApproval" => Some(CodexAsk {
            thread,
            kind: AskKind::FileChange,
            tool: "apply_patch",
            detail: join(file.or(str_at(params, "/grantRoot")), reason),
            questions: None,
        }),
        "item/tool/requestUserInput" => {
            let list = params.get("questions")?.as_array()?;
            if list.is_empty() {
                return None;
            }
            let mut ids = Vec::new();
            let mut questions = Vec::new();
            for q in list {
                let text = str_at(q, "/question")?.to_owned();
                let options: Vec<QuestionOption> = q
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|o| {
                        o.iter()
                            .filter_map(|o| {
                                Some(QuestionOption {
                                    label: str_at(o, "/label")?.to_owned(),
                                    description: str_at(o, "/description")
                                        .unwrap_or_default()
                                        .to_owned(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let other =
                    options.is_empty() || q.get("isOther").and_then(Value::as_bool) == Some(true);
                ids.push((text.clone(), str_at(q, "/id")?.to_owned()));
                questions.push(Question {
                    question: text,
                    header: str_at(q, "/header").unwrap_or_default().to_owned(),
                    options,
                    multi_select: false,
                    other,
                });
            }
            Some(CodexAsk {
                thread,
                kind: AskKind::Input(ids),
                tool: "request_user_input",
                detail: questions
                    .iter()
                    .map(|q| q.question.clone())
                    .collect::<Vec<_>>()
                    .join("\n"),
                questions: Some(questions),
            })
        }
        _ => None,
    }
}

/// The reply to an ask once the user answered.
fn codex_reply(kind: &AskKind, reply: &crate::approvals::Reply) -> Value {
    let allow = reply.decision == crate::approvals::Decision::Allow;
    match kind {
        AskKind::Command | AskKind::FileChange => {
            json!({ "decision": if allow { "accept" } else { "decline" } })
        }
        AskKind::Input(ids) => {
            let mut answers = serde_json::Map::new();
            if allow && let Some(given) = &reply.answers {
                for (text, id) in ids {
                    if let Some(a) = given.get(text) {
                        answers.insert(id.clone(), json!({ "answers": [a] }));
                    }
                }
            }
            json!({ "answers": answers })
        }
    }
}

/// What a file-change item writes (`item/started`), shown on its approval.
fn file_change_of(method: &str, params: &Value) -> Option<(String, String)> {
    if method != "item/started" {
        return None;
    }
    let item = params.get("item")?;
    if item.get("type").and_then(Value::as_str) != Some("fileChange") {
        return None;
    }
    let text = item
        .get("changes")?
        .as_array()?
        .iter()
        .filter_map(|c| {
            let path = str_at(c, "/path")?;
            Some(match str_at(c, "/diff") {
                Some(d) => format!("{path}\n{d}"),
                None => path.to_owned(),
            })
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some((str_at(item, "/id")?.to_owned(), text))
}

#[derive(Debug, PartialEq)]
enum TurnEvent {
    Started {
        thread: String,
        turn: String,
    },
    Completed {
        thread: String,
        error: Option<String>,
    },
}

fn turn_event(method: &str, params: &Value) -> Option<TurnEvent> {
    let thread = thread_of(params)?;
    match method {
        "turn/started" => Some(TurnEvent::Started {
            thread,
            turn: str_at(params, "/turn/id")?.to_owned(),
        }),
        "turn/completed" => {
            let failed = str_at(params, "/turn/status") == Some("failed");
            let error = failed.then(|| {
                str_at(params, "/turn/error/message")
                    .unwrap_or("The turn failed")
                    .to_owned()
            });
            Some(TurnEvent::Completed { thread, error })
        }
        _ => None,
    }
}

fn input(prompt: &str) -> Value {
    json!([{ "type": "text", "text": prompt, "text_elements": [] }])
}

/// `thread/resume` / `thread/fork` (with `thread`) or `thread/start` parameters. The
/// model is left to the turn, so a resumed thread keeps its own.
fn open_params(thread: Option<&str>, cwd: Option<&Path>) -> Value {
    let mut p = json!({ "approvalPolicy": "on-request" });
    match thread {
        Some(id) => {
            p["threadId"] = json!(id);
            p["excludeTurns"] = json!(true);
        }
        None => p["threadSource"] = json!("user"),
    }
    if let Some(dir) = cwd {
        p["cwd"] = json!(dir.display().to_string());
    }
    p
}

fn turn_params(thread: &str, prompt: &str, choice: &Choice) -> Value {
    let mut p = json!({ "threadId": thread, "input": input(prompt) });
    if let Some(m) = &choice.model {
        p["model"] = json!(m);
    }
    if let Some(e) = &choice.effort {
        p["effort"] = json!(e);
    }
    if let Some(t) = &choice.service_tier {
        p["serviceTier"] = json!(t);
    }
    p
}

fn steer_params(thread: &str, turn: &str, prompt: &str) -> Value {
    json!({ "threadId": thread, "expectedTurnId": turn, "input": input(prompt) })
}

// ---- connection ----

/// Start the shared app-server when it is not running.
async fn ensure(bin: &Path) -> Result<(), String> {
    // Room first, without the connection lock: letting go of a stream session never
    // waits on it.
    if CONN.lock().await.is_none() {
        super::make_room(None).await?;
    }
    let mut conn = CONN.lock().await;
    if conn.is_some() {
        return Ok(());
    }
    let mut cmd = crate::platform::cli_command(bin);
    cmd.env("PATH", enriched_path())
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .arg("app-server")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(false);
    let token = super::own(&mut cmd);
    let home = dirs::home_dir();
    if let Some(home) = &home {
        cmd.current_dir(home);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start codex app-server: {e}"))?;
    let pid = child.id().ok_or("codex app-server exited at once")?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = child.stderr.take();
    let generation = {
        let mut st = state();
        st.generation += 1;
        st.empty_since = Some(Instant::now());
        st.generation
    };
    registry::put(
        Record::new(CODEX, "app-server", Role::Server)
            .with_process(pid, &token)
            .with_cwd(home.as_deref()),
    );

    // One writer, so requests and replies from any task never interleave.
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(l) = rx.recv().await {
            if stdin.write_all(l.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
    });
    let tail = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(err) = stderr {
        let tail = tail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                if let Ok(mut t) = tail.lock() {
                    *t = l.chars().take(400).collect();
                }
            }
        });
    }
    tokio::spawn(read(generation, stdout, tx.clone(), child, tail));

    // Nothing else is sent before the handshake: the lock is held until it is done.
    let init = call(
        &tx,
        "initialize",
        json!({ "clientInfo": {
            "name": "seeagents",
            "title": "SeeAgents",
            "version": env!("CARGO_PKG_VERSION"),
        }}),
        None,
        Duration::from_secs(30),
    )
    .await;
    if let Err(e) = init {
        state().generation += 1;
        terminate(pid).await;
        registry::exited(CODEX_SERVER, pid, Some(e.clone()));
        return Err(format!("codex app-server did not start: {e}"));
    }
    let _ = tx.send(notification_line("initialized"));
    registry::set_busy(CODEX_SERVER, false);
    *conn = Some(Conn {
        tx,
        pid,
        generation,
    });
    Ok(())
}

async fn call(
    tx: &mpsc::UnboundedSender<String>,
    method: &str,
    params: Value,
    starts_turn_of: Option<&str>,
    timeout: Duration,
) -> Result<Value, String> {
    let (wtx, wrx) = oneshot::channel();
    let id = {
        let mut st = state();
        st.next_id += 1;
        let id = st.next_id;
        st.pending.insert(
            id,
            Waiter {
                tx: wtx,
                starts_turn_of: starts_turn_of.map(str::to_owned),
            },
        );
        id
    };
    if tx.send(request_line(id, method, &params)).is_err() {
        state().pending.remove(&id);
        return Err("codex app-server is not running".into());
    }
    match tokio::time::timeout(timeout, wrx).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => Err("codex app-server exited".into()),
        Err(_) => {
            state().pending.remove(&id);
            Err(format!("codex app-server {method} timed out"))
        }
    }
}

/// A request on the running server (none running: an error, nothing is started).
async fn request(
    method: &str,
    params: Value,
    starts_turn_of: Option<&str>,
    timeout: Duration,
) -> Result<Value, String> {
    let tx = CONN
        .lock()
        .await
        .as_ref()
        .map(|c| c.tx.clone())
        .ok_or("codex app-server is not running")?;
    call(&tx, method, params, starts_turn_of, timeout).await
}

async fn read(
    generation: u64,
    stdout: tokio::process::ChildStdout,
    tx: mpsc::UnboundedSender<String>,
    mut child: tokio::process::Child,
    tail: std::sync::Arc<std::sync::Mutex<String>>,
) {
    let pid = child.id();
    let mut lines = BufReader::new(stdout).lines();
    while let Ok(Some(raw)) = lines.next_line().await {
        match classify(&raw) {
            Frame::Response { id, result } => {
                let mut st = state();
                let Some(w) = st.pending.remove(&id) else {
                    continue;
                };
                // Noted before anything later on the wire is read, so a quick
                // `turn/completed` still clears it.
                if let (Some(thread), Ok(r)) = (&w.starts_turn_of, &result)
                    && let Some(turn) = str_at(r, "/turn/id")
                    && let Some(t) = st.threads.get_mut(thread)
                {
                    t.turn = Some(turn.to_owned());
                }
                drop(st);
                let _ = w.tx.send(result);
            }
            Frame::Request { id, method, params } => {
                let file = str_at(&params, "/itemId").and_then(|i| state().files.remove(i));
                if let Some(ask) = codex_ask(&method, &params, file.as_deref()) {
                    list_ask(&tx, id, ask, &params);
                    continue;
                }
                let (reply, note) = answer(&method, &params);
                let _ = tx.send(match reply {
                    Ok(v) => result_line(&id, v),
                    Err((code, msg)) => error_line(&id, code, &msg),
                });
                if let Some(thread) = note {
                    set_error(CODEX, &thread, NEEDS_CODEX);
                }
            }
            Frame::Notification { method, params } if method == "serverRequest/resolved" => {
                let asked = params
                    .get("requestId")
                    .and_then(|r| state().asks.remove(&r.to_string()));
                if let Some(a) = asked {
                    crate::approvals::close_owned(&a);
                }
            }
            Frame::Notification { method, params } => match turn_event(&method, &params) {
                None => {
                    if let Some((item, text)) = file_change_of(&method, &params) {
                        let mut st = state();
                        if st.files.len() > 64 {
                            st.files.clear();
                        }
                        st.files.insert(item, text);
                    }
                    if let Some(ev) = live::codex_event(&method, &params)
                        && let Some(thread) = thread_of(&params)
                    {
                        live::apply(CODEX, &thread, ev);
                    }
                }
                Some(TurnEvent::Started { thread, turn }) => {
                    if let Some(t) = state().threads.get_mut(&thread) {
                        t.turn = Some(turn);
                    }
                    registry::touch(CODEX_SERVER);
                    set_busy(CODEX, &thread, true);
                }
                Some(TurnEvent::Completed { thread, error }) => {
                    if let Some(t) = state().threads.get_mut(&thread) {
                        t.turn = None;
                        t.last_used = Instant::now();
                    }
                    // Nothing asked in the turn can be answered after it.
                    crate::approvals::clear_owned("codex", Some(&thread));
                    set_busy(CODEX, &thread, false);
                    live::apply(CODEX, &thread, live::Ev::End);
                    let cancelled = run_tracker()
                        .lock()
                        .map(|mut g| g.cancelled.remove(&key(CODEX, &thread)))
                        .ok()
                        .flatten()
                        .unwrap_or(false);
                    if let Some(e) = error
                        && !cancelled
                    {
                        set_error(CODEX, &thread, &e);
                    }
                }
            },
            Frame::Other => {}
        }
    }
    // The server is gone: its threads are not ours any more and nothing runs in them.
    let reason = tail.lock().map(|t| t.clone()).unwrap_or_default();
    let (threads, pending) = {
        let mut st = state();
        if st.generation != generation {
            (Vec::new(), Vec::new())
        } else {
            (
                st.threads.drain().map(|(k, _)| k).collect::<Vec<_>>(),
                st.pending.drain().map(|(_, w)| w).collect::<Vec<_>>(),
            )
        }
    };
    if !threads.is_empty() || !pending.is_empty() {
        state().asks.clear();
        crate::approvals::clear_owned("codex", None);
    }
    for w in pending {
        let _ = w.tx.send(Err(if reason.is_empty() {
            "codex app-server exited".into()
        } else {
            format!("codex app-server exited: {reason}")
        }));
    }
    for t in threads {
        set_busy(CODEX, &t, false);
        registry::remove(&key(CODEX, &t));
        live::ended(CODEX, &t);
    }
    let mut conn = CONN.lock().await;
    if conn.as_ref().is_some_and(|c| c.generation == generation) {
        *conn = None;
    }
    drop(conn);
    let status = child.wait().await;
    if let Some(pid) = pid {
        let failed = status.is_ok_and(|s| !s.success()) && !reason.is_empty();
        registry::exited(CODEX_SERVER, pid, failed.then_some(reason));
    }
}

/// Threads held now with no turn and nothing asked, with how long they have idled.
pub(super) fn idle_threads() -> Vec<(String, Duration)> {
    state()
        .threads
        .iter()
        .filter(|(id, t)| t.turn.is_none() && !crate::approvals::waiting("codex", id))
        .map(|(id, t)| (id.clone(), t.last_used.elapsed()))
        .collect()
}

/// Ask Codex to summarise a held thread (`thread/compact/start`); `thread/compacted`
/// reports the end.
pub(super) async fn compact(thread: &str, auto: bool) -> Result<(), String> {
    let idle = state()
        .threads
        .get(thread)
        .map(|t| t.turn.is_none())
        .ok_or("SeeAgents is not running this thread")?;
    if !idle {
        return Err("the thread is busy".into());
    }
    live::compacting(CODEX, thread, auto);
    request(
        "thread/compact/start",
        json!({ "threadId": thread }),
        None,
        OPEN_TIMEOUT,
    )
    .await
    .inspect_err(|_| live::apply(CODEX, thread, live::Ev::End))?;
    Ok(())
}

/// Lets go of threads idle past `limit` (no turn running), and of the server once it
/// has held none for that long.
pub(super) async fn sweep(limit: Duration) {
    let (idle, stop_server) = {
        let mut st = state();
        let idle: Vec<String> = st
            .threads
            .iter()
            .filter(|(id, t)| {
                t.turn.is_none()
                    && t.last_used.elapsed() >= limit
                    && !crate::approvals::waiting("codex", id)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in &idle {
            st.threads.remove(k);
        }
        if !st.threads.is_empty() {
            st.empty_since = None;
        } else if st.empty_since.is_none() {
            st.empty_since = Some(Instant::now());
        }
        let stop = st.empty_since.is_some_and(|t| t.elapsed() >= limit);
        (idle, stop)
    };
    for t in idle {
        tracing::info!(thread = %t, "letting go of an idle codex thread");
        registry::remove(&key(CODEX, &t));
        let _ = request(
            "thread/unsubscribe",
            json!({ "threadId": t }),
            None,
            REQUEST_TIMEOUT,
        )
        .await;
    }
    if stop_server && CONN.lock().await.is_some() {
        tracing::info!("letting go of the idle codex app-server");
        shutdown().await;
    }
}

/// List an ask; the user's answer goes back as the reply to request `id`.
fn list_ask(tx: &mpsc::UnboundedSender<String>, id: Value, ask: CodexAsk, params: &Value) {
    let (out, rpc) = (tx.clone(), id.clone());
    let kind = ask.kind;
    let cwd = str_at(params, "/cwd").map(str::to_owned);
    let approval = crate::approvals::open_owned(
        crate::approvals::Ask {
            provider: "codex",
            session_id: &ask.thread,
            tool: ask.tool,
            detail: Some(ask.detail),
            input: &Value::Null,
            questions: ask.questions,
            cwd: cwd.as_deref(),
        },
        Box::new(move |reply| {
            out.send(result_line(&rpc, codex_reply(&kind, &reply)))
                .is_ok()
        }),
    );
    state().asks.insert(id.to_string(), approval);
}

fn hold(thread: &str) {
    {
        let mut st = state();
        st.threads
            .entry(thread.to_owned())
            .or_insert(Thread {
                turn: None,
                last_used: Instant::now(),
            })
            .last_used = Instant::now();
        st.empty_since = None;
    }
    match registry::get(&key(CODEX, thread)) {
        Some(r) if r.state.live() => registry::touch(&r.key),
        _ => {
            let mut rec = Record::new(CODEX, thread, Role::Thread);
            rec.host = Some(CODEX_SERVER.to_owned());
            rec.state = registry::State::Idle;
            registry::put(rec);
        }
    }
    registry::touch(CODEX_SERVER);
}

fn holds(thread: &str) -> bool {
    state().threads.contains_key(thread)
}

/// `thread/resume`, unarchiving first when Codex says the thread is archived.
async fn resume(thread: &str, cwd: Option<&Path>) -> Result<(), String> {
    let params = open_params(Some(thread), cwd);
    let opened = match request("thread/resume", params.clone(), None, OPEN_TIMEOUT).await {
        Err(e) if e.contains("is archived") => {
            let _ = request(
                "thread/unarchive",
                json!({ "threadId": thread }),
                None,
                REQUEST_TIMEOUT,
            )
            .await;
            request("thread/resume", params, None, OPEN_TIMEOUT).await?
        }
        other => other?,
    };
    match str_at(&opened, "/thread/id") {
        Some(id) if id == thread => Ok(()),
        Some(id) => Err(format!("codex app-server resumed {id} instead of {thread}")),
        None => Err("codex app-server did not name the thread it opened".into()),
    }
}

/// Start a turn, or join the running one with `turn/steer`.
async fn turn(thread: &str, prompt: &str, choice: &Choice) -> Result<(), String> {
    clear_error(CODEX, thread);
    live::sent(CODEX, thread, prompt);
    let running = state().threads.get(thread).and_then(|t| t.turn.clone());
    if let Some(turn_id) = running
        && request(
            "turn/steer",
            steer_params(thread, &turn_id, prompt),
            None,
            REQUEST_TIMEOUT,
        )
        .await
        .is_ok()
    {
        set_busy(CODEX, thread, true);
        return Ok(());
    }
    // The steer missed (that turn just ended): a new turn instead.
    set_busy(CODEX, thread, true);
    match request(
        "turn/start",
        turn_params(thread, prompt, choice),
        Some(thread),
        REQUEST_TIMEOUT,
    )
    .await
    {
        Ok(_) => Ok(()),
        Err(e) => {
            set_busy(CODEX, thread, false);
            live::ended(CODEX, thread);
            set_error(CODEX, thread, &e);
            Err(e)
        }
    }
}

/// The app-server could not be started at all (an older Codex, say): the caller
/// may use `codex exec` instead.
pub fn unavailable(err: &str) -> bool {
    err.starts_with("could not start codex app-server")
        || err.starts_with("codex app-server did not start")
}

/// Send `prompt` to Codex thread `thread` through the shared app-server (with
/// `fork`, to a new branch of it). Returns the thread the message went to.
pub async fn send(
    bin: &Path,
    cwd: Option<&Path>,
    thread: &str,
    prompt: &str,
    choice: &Choice,
    fork: bool,
) -> Result<String, String> {
    ensure(bin).await?;
    let target = if fork {
        let r = request(
            "thread/fork",
            open_params(Some(thread), cwd),
            None,
            OPEN_TIMEOUT,
        )
        .await?;
        str_at(&r, "/thread/id")
            .ok_or("codex app-server did not name the fork")?
            .to_owned()
    } else {
        if !holds(thread) {
            resume(thread, cwd).await?;
        }
        thread.to_owned()
    };
    hold(&target);
    turn(&target, prompt, choice).await?;
    Ok(target)
}

/// Start a new Codex thread in `cwd` and send it `prompt`. Returns its id.
pub async fn start(
    bin: &Path,
    cwd: &Path,
    prompt: &str,
    choice: &Choice,
) -> Result<String, String> {
    ensure(bin).await?;
    let mut params = open_params(None, Some(cwd));
    if let Some(m) = &choice.model {
        params["model"] = json!(m);
    }
    let r = request("thread/start", params, None, OPEN_TIMEOUT).await?;
    let id = str_at(&r, "/thread/id")
        .ok_or("codex app-server did not name the thread it started")?
        .to_owned();
    hold(&id);
    turn(&id, prompt, choice).await?;
    Ok(id)
}

/// Interrupt the turn running in an owned thread. `false` when nothing of ours runs.
pub async fn stop(thread: &str) -> bool {
    let Some(turn_id) = state().threads.get(thread).and_then(|t| t.turn.clone()) else {
        return false;
    };
    if let Ok(mut g) = run_tracker().lock() {
        g.cancelled.insert(key(CODEX, thread), true);
    }
    set_busy(CODEX, thread, false);
    request(
        "turn/interrupt",
        json!({ "threadId": thread, "turnId": turn_id }),
        None,
        REQUEST_TIMEOUT,
    )
    .await
    .is_ok()
}

/// End the shared server (cap, or nothing held for a long while).
pub async fn shutdown() {
    close().await;
}

/// Forget the shared server and its threads and SIGTERM it (the app-server's own
/// way to stop). Returns its pid to wait for.
pub(super) async fn close() -> Option<u32> {
    let conn = CONN.lock().await.take();
    let threads: Vec<String> = {
        let mut st = state();
        st.generation += 1;
        st.pending.clear();
        st.asks.clear();
        st.files.clear();
        st.empty_since = None;
        st.threads.drain().map(|(k, _)| k).collect()
    };
    for t in threads {
        set_busy(CODEX, &t, false);
        registry::remove(&key(CODEX, &t));
    }
    registry::remove_threads_of(CODEX_SERVER);
    crate::approvals::clear_owned("codex", None);
    let c = conn?;
    let pid = c.pid;
    let _ = tokio::task::spawn_blocking(move || registry::signal(pid, cfg!(unix), "TERM")).await;
    registry::exited(CODEX_SERVER, pid, None);
    Some(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_single_json_lines() {
        let l = request_line(
            7,
            "turn/start",
            &turn_params("t1", "a\nb", &Choice::default()),
        );
        assert!(l.ends_with('\n') && l.matches('\n').count() == 1);
        let v: Value = serde_json::from_str(l.trim()).unwrap();
        assert_eq!(v["id"], 7);
        assert_eq!(v["method"], "turn/start");
        assert!(v.get("jsonrpc").is_none());
        assert_eq!(v["params"]["threadId"], "t1");
        assert_eq!(v["params"]["input"][0]["type"], "text");
        assert_eq!(v["params"]["input"][0]["text"], "a\nb");
        assert!(v["params"].get("model").is_none());
        let n: Value = serde_json::from_str(notification_line("initialized").trim()).unwrap();
        assert_eq!(n, json!({ "method": "initialized" }));
    }

    #[test]
    fn turn_params_carry_the_choice() {
        let c = Choice {
            model: Some("gpt-5.5".into()),
            effort: Some("high".into()),
            service_tier: Some("priority".into()),
        };
        let p = turn_params("t", "x", &c);
        assert_eq!(p["model"], "gpt-5.5");
        assert_eq!(p["effort"], "high");
        assert_eq!(p["serviceTier"], "priority");
        let s = steer_params("t", "turn-1", "y");
        assert_eq!(s["expectedTurnId"], "turn-1");
        assert_eq!(s["input"][0]["text"], "y");
    }

    #[test]
    fn threads_open_asking_for_approval() {
        let r = open_params(Some("t"), Some(Path::new("/w")));
        assert_eq!(r["approvalPolicy"], "on-request");
        assert_eq!(r["threadId"], "t");
        assert_eq!(r["excludeTurns"], true);
        assert_eq!(r["cwd"], "/w");
        assert!(r.get("model").is_none());
        let s = open_params(None, None);
        assert_eq!(s["approvalPolicy"], "on-request");
        assert_eq!(s["threadSource"], "user");
        assert!(s.get("threadId").is_none());
    }

    #[test]
    fn frames_are_told_apart() {
        assert_eq!(
            classify(r#"{"id":3,"result":{"turn":{"id":"u"}}}"#),
            Frame::Response {
                id: 3,
                result: Ok(json!({"turn":{"id":"u"}}))
            }
        );
        assert_eq!(
            classify(
                r#"{"id":4,"error":{"code":-32600,"message":"thread x already has an active writer"}}"#
            ),
            Frame::Response {
                id: 4,
                result: Err("thread x already has an active writer".into())
            }
        );
        assert!(matches!(
            classify(r#"{"id":0,"method":"item/commandExecution/requestApproval","params":{}}"#),
            Frame::Request { .. }
        ));
        assert!(matches!(
            classify(r#"{"method":"turn/started","params":{}}"#),
            Frame::Notification { .. }
        ));
        assert_eq!(classify("garbage"), Frame::Other);
    }

    #[test]
    fn approval_requests_become_asks() {
        use crate::approvals::{Decision, Reply};
        let cmd = codex_ask(
            "item/commandExecution/requestApproval",
            &json!({ "threadId": "t1", "turnId": "u", "itemId": "i", "command": "rm -rf dist", "reason": "outside the sandbox" }),
            None,
        )
        .unwrap();
        assert_eq!((cmd.thread.as_str(), cmd.tool), ("t1", "shell"));
        assert_eq!(cmd.detail, "rm -rf dist\noutside the sandbox");
        let allow = Reply {
            decision: Decision::Allow,
            answers: None,
        };
        assert_eq!(
            codex_reply(&cmd.kind, &allow),
            json!({ "decision": "accept" })
        );
        let deny = Reply {
            decision: Decision::Deny,
            answers: None,
        };
        assert_eq!(
            codex_reply(&cmd.kind, &deny),
            json!({ "decision": "decline" })
        );

        let file = codex_ask(
            "item/fileChange/requestApproval",
            &json!({ "threadId": "t1", "turnId": "u", "itemId": "i2" }),
            Some("/w/a.rs\n+x"),
        )
        .unwrap();
        assert_eq!(file.kind, AskKind::FileChange);
        assert_eq!(file.detail, "/w/a.rs\n+x");
        assert_eq!(codex_reply(&file.kind, &deny)["decision"], "decline");
        let seen = file_change_of(
            "item/started",
            &json!({ "threadId": "t1", "item": { "type": "fileChange", "id": "i2", "changes": [{ "path": "/w/a.rs", "kind": { "type": "update" }, "diff": "+x" }] } }),
        );
        assert_eq!(seen, Some(("i2".into(), "/w/a.rs\n+x".into())));
        assert_eq!(
            file_change_of(
                "item/started",
                &json!({ "item": { "type": "agentMessage", "id": "m" } })
            ),
            None
        );

        let q = codex_ask(
            "item/tool/requestUserInput",
            &json!({ "threadId": "t1", "turnId": "u", "itemId": "i3", "isBlocking": true, "questions": [
                { "id": "q1", "header": "Color", "question": "Which color?", "isOther": false, "isSecret": false,
                  "options": [{ "label": "Red", "description": "" }, { "label": "Blue", "description": "" }] },
                { "id": "q2", "header": "Name", "question": "Name it", "isOther": false, "isSecret": false, "options": null }
            ]}),
            None,
        )
        .unwrap();
        let qs = q.questions.as_ref().unwrap();
        assert!(!qs[0].other && qs[1].other, "no options: typed answer");
        let answered = Reply {
            decision: Decision::Allow,
            answers: Some(
                [
                    ("Which color?".to_owned(), "Blue".to_owned()),
                    ("Name it".to_owned(), "x".to_owned()),
                ]
                .into(),
            ),
        };
        assert_eq!(
            codex_reply(&q.kind, &answered),
            json!({ "answers": { "q1": { "answers": ["Blue"] }, "q2": { "answers": ["x"] } } })
        );
        assert_eq!(codex_reply(&q.kind, &deny), json!({ "answers": {} }));
        // Elicitations and anything without a thread keep the safe decline.
        assert!(
            codex_ask(
                "mcpServer/elicitation/request",
                &json!({ "threadId": "t1" }),
                None
            )
            .is_none()
        );
        assert!(codex_ask("item/commandExecution/requestApproval", &json!({}), None).is_none());
    }

    #[test]
    fn approvals_are_declined_and_noted() {
        let p = json!({ "threadId": "t1", "turnId": "u", "itemId": "i" });
        let (r, note) = answer("item/commandExecution/requestApproval", &p);
        assert_eq!(r.unwrap(), json!({ "decision": "decline" }));
        assert_eq!(note.as_deref(), Some("t1"));
        let (r, _) = answer("item/fileChange/requestApproval", &p);
        assert_eq!(r.unwrap()["decision"], "decline");
        let (r, note) = answer("applyPatchApproval", &json!({ "conversationId": "c1" }));
        assert_eq!(r.unwrap()["decision"], "abort");
        assert_eq!(note.as_deref(), Some("c1"));
        let (r, _) = answer("item/permissions/requestApproval", &p);
        assert_eq!(r.unwrap()["permissions"], json!({}));
        let (r, _) = answer("mcpServer/elicitation/request", &p);
        assert_eq!(r.unwrap()["action"], "decline");
        assert!(answer("item/tool/requestUserInput", &p).0.is_err());
        assert!(answer("something/new", &p).0.is_err());
        // Line shapes of the replies.
        let ok: Value =
            serde_json::from_str(result_line(&json!(5), json!({"a":1})).trim()).unwrap();
        assert_eq!(ok, json!({ "id": 5, "result": { "a": 1 } }));
        let err: Value =
            serde_json::from_str(error_line(&json!("s"), -32000, "no").trim()).unwrap();
        assert_eq!(err["error"]["code"], -32000);
        assert_eq!(err["id"], "s");
    }

    #[test]
    fn turn_notifications_track_the_running_turn() {
        assert_eq!(
            turn_event(
                "turn/started",
                &json!({ "threadId": "t", "turn": { "id": "u", "status": "inProgress" } })
            ),
            Some(TurnEvent::Started {
                thread: "t".into(),
                turn: "u".into()
            })
        );
        assert_eq!(
            turn_event(
                "turn/completed",
                &json!({ "threadId": "t", "turn": { "id": "u", "status": "completed" } })
            ),
            Some(TurnEvent::Completed {
                thread: "t".into(),
                error: None
            })
        );
        assert_eq!(
            turn_event(
                "turn/completed",
                &json!({ "threadId": "t", "turn": { "id": "u", "status": "failed", "error": { "message": "limit" } } })
            ),
            Some(TurnEvent::Completed {
                thread: "t".into(),
                error: Some("limit".into())
            })
        );
        assert_eq!(
            turn_event("item/started", &json!({ "threadId": "t" })),
            None
        );
    }
}
