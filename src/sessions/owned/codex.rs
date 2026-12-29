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
//! on-request`, and command / file-change / MCP tool-call approvals and
//! `requestUserInput` questions are listed in `approvals` until the user answers (or
//! the turn or server ends); the answer goes back as the reply to the server's
//! request. Anything else the server asks gets the schema's safe decline.
//!
//! Protocol flow follows Orca (stablyai/orca, MIT):
//! src/main/codex/structured/threads/codex-structured-thread-open.ts,
//! src/main/codex/structured/turns/codex-structured-turn-steer.ts,
//! src/main/codex/app-server/shared-servers/codex-shared-server-lease-requests.ts.

use super::registry::{self, CODEX_SERVER, Record, Role};
use super::{clear_error, key, live, set_busy, set_error, terminate};
use crate::models::ProviderKind;
use crate::sessions::{StartFailed, run_tracker};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;

const CODEX: ProviderKind = ProviderKind::Codex;
/// Opening a thread loads its history and MCP servers: give it time.
const OPEN_TIMEOUT: Duration = Duration::from_secs(120);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Ended turn ids remembered per thread, to ignore late replies naming them.
const ENDED_KEPT: usize = 16;
/// How long a stop waits for a turn being started to be named.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// How long a message waits for the user's Codex config (`learn_workspace`).
const CONFIG_TIMEOUT: Duration = Duration::from_millis(700);

/// Model, effort, service tier and permission policy for a turn (already checked by
/// `clean_choice` / `perm::clean`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Empty: standard speed. `None`: none was chosen and the thread's stays, or, of a
    /// thread (`applied`), its speed is not known.
    pub service_tier: Option<String>,
    /// `approvalPolicy`: `untrusted` / `on-request` / `never`.
    pub approval: Option<String>,
    /// `approvalsReviewer`: `user` / `auto_review`.
    pub reviewer: Option<String>,
    /// Sandbox mode: `read-only` / `workspace-write` / `danger-full-access`.
    pub sandbox: Option<String>,
}

fn queued_choice(choice: &Choice, picks: &crate::sessions::perm::Picks) -> Choice {
    let policy = crate::sessions::perm::codex_policy(picks);
    Choice {
        approval: policy.approval,
        reviewer: policy.reviewer,
        sandbox: policy.sandbox,
        ..choice.clone()
    }
}

/// Whether `new` asks for something the running turn does not use. A field left
/// unset keeps what the thread has, so only a set field that differs counts.
/// Follows Orca (stablyai/orca, MIT): src/main/codex/structured/turns/codex-structured-turn-steer.ts
/// ("overrides wait for a start").
fn choice_differs(new: &Choice, applied: &Choice) -> bool {
    let differs = |n: &Option<String>, a: &Option<String>| n.is_some() && n != a;
    differs(&new.model, &applied.model)
        || differs(&new.effort, &applied.effort)
        || differs(&new.service_tier, &applied.service_tier)
        || differs(&new.approval, &applied.approval)
        || differs(&new.reviewer, &applied.reviewer)
        || differs(&new.sandbox, &applied.sandbox)
}

/// Codex keeps a turn's overrides for the turns after it: fold them in.
fn merge_choice(applied: &mut Choice, new: &Choice) {
    for (a, n) in [
        (&mut applied.model, &new.model),
        (&mut applied.effort, &new.effort),
        (&mut applied.service_tier, &new.service_tier),
        (&mut applied.approval, &new.approval),
        (&mut applied.reviewer, &new.reviewer),
        (&mut applied.sandbox, &new.sandbox),
    ] {
        if n.is_some() {
            a.clone_from(n);
        }
    }
}

pub(crate) fn verified_email() -> Option<String> {
    CONN.try_lock().ok()?.as_ref()?.verified_email.clone()
}

struct Conn {
    verified_email: Option<String>,
    tx: super::Wire,
    pid: u32,
    generation: u64,
}

/// Why a request got no result.
#[derive(Debug, PartialEq)]
enum CallError {
    /// Codex answered with a JSON-RPC error: the request was refused.
    Rpc(String),
    /// No answer in time: Codex may still have acted on it.
    Timeout(String),
    /// The server exited with the request out.
    Gone(String),
    /// The server is not running: the request never went out.
    NotSent(String),
    /// The server released the thread while this turn request was pending.
    ThreadClosed,
    Congested,
}

/// Only a request Codex answered (or never received) certainly did not start a turn.
/// Opening a thread failed: no prompt was sent yet, whatever Codex did with the request.
fn not_sent(e: CallError) -> StartFailed {
    String::from(e).into()
}

/// What became of one message.
pub(super) type Outcome = Result<(), StartFailed>;
/// Who waits to hear what became of a queued message; dropped with it, it was not sent.
pub(crate) type Told = Option<Teller>;
type Queued = (String, Choice, Told);

/// Decides once whether a queued message goes out or is taken back.
#[derive(Clone, Default)]
pub(crate) struct Ticket(std::sync::Arc<std::sync::OnceLock<bool>>);

impl Ticket {
    /// `false`: it was taken back, nothing of it may go out.
    fn go(&self) -> bool {
        *self.0.get_or_init(|| true)
    }

    /// `false`: it is already on its way.
    pub(crate) fn take_back(&self) -> bool {
        !*self.0.get_or_init(|| false)
    }
}

/// The sending side of [`Later`].
pub(crate) struct Teller(oneshot::Sender<Outcome>, Ticket);

impl Teller {
    pub(crate) fn send(self, outcome: Outcome) -> Result<(), Outcome> {
        // It went out, or may have: too late to take it back.
        if outcome.as_ref().map_or_else(|e| e.uncertain, |()| true) {
            self.1.go();
        }
        self.0.send(outcome)
    }

    /// Nobody wants the message sent any more.
    pub(crate) fn is_closed(&self) -> bool {
        self.0.is_closed() || self.1.0.get() == Some(&false)
    }

    #[cfg(test)]
    pub(crate) async fn closed(&mut self) {
        self.0.closed().await;
    }
}

/// What becomes of a message left open by [`tracked`], and the means to take it back.
pub(crate) struct Later(oneshot::Receiver<Outcome>, pub(crate) Ticket);

pub(crate) fn teller() -> (Teller, Later) {
    let (tx, rx) = oneshot::channel();
    let ticket = Ticket::default();
    (Teller(tx, ticket.clone()), Later(rx, ticket))
}

/// Right before a queued message goes out: whether it still should. From here on it
/// cannot be taken back.
pub(crate) fn goes(told: &Told) -> bool {
    told.as_ref()
        .is_none_or(|told| !told.is_closed() && told.1.go())
}

tokio::task_local! {
    /// Set by [`tracked`]: how the message sent in this task turned out, when `Ok` alone
    /// does not say it.
    static TRACKED: std::sync::Arc<std::sync::Mutex<Option<Later>>>;
}

/// Run `send` and also tell what `Ok` leaves open: a message put behind a running turn,
/// or one Codex never answered. `Some`: ask [`outcome`].
pub(crate) async fn tracked<T>(
    send: impl Future<Output = Result<T, StartFailed>>,
) -> Result<(T, Option<Later>), StartFailed> {
    let slot = std::sync::Arc::default();
    let sent = TRACKED.scope(std::sync::Arc::clone(&slot), send).await?;
    let later = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    Ok((sent, later))
}

/// Wait until a message [`tracked`] left open was taken, refused or dropped.
pub(crate) async fn outcome(later: Later) -> Outcome {
    later.0.await.unwrap_or_else(|_| {
        Err("The session ended or was stopped before the message was sent".into())
    })
}

/// For the message being sent in this task, when somebody asked ([`tracked`]).
pub(super) fn told() -> Told {
    TRACKED
        .try_with(|slot| {
            let (teller, later) = teller();
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(later);
            teller
        })
        .ok()
}

/// The user stopped the session: what waited in it is not sent, now or later.
fn stopped(queued: VecDeque<Queued>) {
    for (_, _, told) in queued {
        report(told, Err(stopped_unsent()));
    }
}

pub(super) fn stopped_unsent() -> StartFailed {
    StartFailed {
        message: "Stopped before the message was sent.".into(),
        uncertain: false,
        stopped: true,
    }
}

pub(super) fn report(told: Told, outcome: Outcome) {
    if let Some(told) = told {
        let _ = told.send(outcome);
    }
}

/// Whether Codex answered; `false`: it may have taken the message all the same.
fn heard(answered: bool) -> Outcome {
    if answered {
        return Ok(());
    }
    Err(StartFailed {
        message: "Codex did not answer in time.".into(),
        uncertain: true,
        stopped: false,
    })
}

/// An `Ok` that says nothing yet: note it for whoever tracks this message.
fn tell(answered: bool) {
    if !answered && let Some(told) = told() {
        let _ = told.send(heard(false));
    }
}

impl From<CallError> for StartFailed {
    fn from(e: CallError) -> StartFailed {
        let uncertain = matches!(
            e,
            CallError::Timeout(_) | CallError::Gone(_) | CallError::ThreadClosed
        );
        StartFailed {
            message: e.into(),
            uncertain,
            stopped: false,
        }
    }
}

impl From<CallError> for String {
    fn from(e: CallError) -> String {
        match e {
            CallError::Rpc(s)
            | CallError::Timeout(s)
            | CallError::Gone(s)
            | CallError::NotSent(s) => s,
            CallError::Congested => "codex app-server input queue is full; retry shortly".into(),
            CallError::ThreadClosed => "Codex closed the thread".into(),
        }
    }
}

struct Waiter {
    tx: oneshot::Sender<Result<Value, CallError>>,
    /// A turn request cannot succeed after its thread has closed.
    turn_thread: Option<String>,
    starts_turn: bool,
    opens_thread: bool,
    /// `turn/start`: the thread's settlements when it was sent, so a timeout can
    /// tell whether a turn ended meanwhile.
    settlements: u64,
}

/// Late replies kept track of per server: `turn/start` requests that timed out.
const LATE_KEPT: usize = 64;

/// How Codex says that a summary is done: with a `contextCompaction` item inside the turn,
/// or `thread/compacted` (deprecated; no longer sent to v2 clients).
#[derive(Clone, Copy, Debug, PartialEq)]
enum SummaryNotice {
    Item,
    Thread,
}

struct Thread {
    turn: Option<String>,
    last_used: Instant,
    /// The turn `turn/started` was seen for (an unopened turn may end with a bare
    /// `error`).
    opened: Option<String>,
    /// A turn whose `turn/interrupt` was acknowledged and whose end has not come yet:
    /// it takes no steer.
    /// Follows Orca (stablyai/orca, MIT): src/main/codex/structured/turns/codex-structured-turn-cancellation.ts
    aborted: Option<String>,
    /// Recently ended turns: a `turn/start` reply read after its turn ended is stale.
    /// Follows Orca (stablyai/orca, MIT): src/main/codex/structured/turns/codex-structured-turn-start.ts
    ended: VecDeque<String>,
    /// Count of current turns settled, including completions without a turn id.
    settlements: u64,
    /// `turn/start` requests waiting for their reply.
    starting: u32,
    /// A `turn/start` went unanswered: a turn may run that we have
    /// not seen yet.
    unsure: bool,
    /// We asked for a summary: kept until the turn it runs in has ended.
    compacting: bool,
    /// Which notice told last of a finished summary: Codex can send both for one.
    summary: Option<SummaryNotice>,
    goal_active: bool,
    /// Model / effort / tier the thread's turns run with, as far as we set them or Codex
    /// said so when it opened the thread.
    applied: Choice,
    /// The workspace-write policy Codex said the thread opened with, or the one of the
    /// user's config (`learn_workspace`): the mode plus what the config adds (network,
    /// extra folders, the temporary folders).
    workspace: Option<Value>,
    /// Messages whose choice differs from the running turn's: started in order once
    /// it ends.
    queued: VecDeque<Queued>,
}

impl Thread {
    fn new() -> Self {
        Thread {
            turn: None,
            last_used: Instant::now(),
            opened: None,
            aborted: None,
            ended: VecDeque::new(),
            settlements: 0,
            starting: 0,
            unsure: false,
            compacting: false,
            summary: None,
            goal_active: false,
            applied: Choice::default(),
            workspace: None,
            queued: VecDeque::new(),
        }
    }

    /// Leaves out of a `turn/start` what the thread already runs with and Codex would
    /// take for a change, and completes the workspace-write policy.
    fn trim_params(&self, choice: &Choice, params: &mut Value) {
        let Some(p) = params.as_object_mut() else {
            return;
        };
        if choice.service_tier.as_deref() == Some("")
            && self.applied.service_tier == choice.service_tier
        {
            p.remove("serviceTier");
        }
        if choice.sandbox.as_deref() == Some(WORKSPACE_WRITE) {
            // A bare policy is narrower than the mode with the user's config.
            if self.applied.sandbox == choice.sandbox {
                p.remove("sandboxPolicy");
            } else if let Some(own) = &self.workspace {
                p.insert("sandboxPolicy".into(), own.clone());
            }
        }
    }

    /// Something of ours may be running in the thread.
    fn active(&self) -> bool {
        self.turn.is_some()
            || self.starting > 0
            || self.unsure
            || self.compacting
            || !self.queued.is_empty()
    }

    /// The end of turn `turn` (`None`: whatever runs). `true` when it ends what the
    /// thread is doing now; `false` for an end already settled or of a turn a newer
    /// one replaced (an interrupted turn ending after the message sent past it).
    fn settle(&mut self, turn: Option<&str>) -> bool {
        if let Some(id) = turn {
            if self.ended.iter().any(|e| e == id) {
                return false;
            }
            if self.ended.len() >= ENDED_KEPT {
                self.ended.pop_front();
            }
            self.ended.push_back(id.to_owned());
        }
        let superseded = turn.is_some_and(|id| {
            self.turn.as_deref().is_some_and(|t| t != id)
                || (self.starting > 0 && self.aborted.as_deref() == Some(id))
        });
        if turn.is_some() && self.aborted.as_deref() == turn {
            self.aborted = None;
        }
        if superseded {
            return false;
        }
        self.settlements += 1;
        self.turn = None;
        self.opened = None;
        self.unsure = false;
        self.compacting = false;
        self.last_used = Instant::now();
        true
    }

    /// Notifications can trail an interrupted/settled turn. Its final item can
    /// still repair the last reply while idle, but never the next running turn.
    fn accepts_live(&self, turn: &str, final_item: bool) -> bool {
        if self.ended.iter().any(|id| id == turn) {
            return final_item && !self.active() && self.ended.back().is_some_and(|id| id == turn);
        }
        self.turn.as_deref().is_none_or(|id| id == turn)
    }

    /// The next queued message, its start counted at once: between leaving the
    /// queue and its `turn/start` the thread is never idle (nothing lets go of it).
    fn take_next(&mut self) -> Option<Queued> {
        loop {
            let next = self.queued.pop_front()?;
            // Whoever waited to hear of it is gone: the schedule was deleted.
            if next.2.as_ref().is_some_and(|told| told.is_closed()) {
                continue;
            }
            self.starting += 1;
            return Some(next);
        }
    }

    /// A `turn/start` reply or `turn/started` naming `turn`; ignored for a turn that
    /// already ended.
    fn running(&mut self, turn: &str) {
        if !self.ended.iter().any(|e| e == turn) {
            self.turn = Some(turn.to_owned());
            self.unsure = false;
        }
    }
}

struct PendingAsk {
    thread: String,
    approval_id: String,
    survives_turn: bool,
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
    /// Requests still answerable over the current app-server connection, keyed by JSON-RPC id.
    asks: HashMap<String, PendingAsk>,
    /// File-change items seen starting (item id → what they write), for their approval.
    files: HashMap<String, String>,
    /// `turn/start` requests that timed out (request id → thread, and its
    /// settlements then): a late refusal still settles a thread left unsure.
    late: HashMap<u64, (String, u64)>,
    late_open: std::collections::HashSet<u64>,
    /// `turn/steer` requests that timed out (request id → thread): a late refusal is
    /// still told to the user.
    late_steer: HashMap<u64, String>,
}

static CONN: LazyLock<tokio::sync::Mutex<Option<Conn>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(None));
/// Sends hold it shared from `holds`/resume to the turn's request; letting go of
/// threads or of the server holds it alone, so neither cuts off a send in between.
/// Follows Orca (stablyai/orca, MIT): src/main/runtime/agent-session/termination/structured-agent-session-idle-sweep.ts
static OPS: LazyLock<tokio::sync::RwLock<()>> = LazyLock::new(|| tokio::sync::RwLock::new(()));
// A frame and its registry/approval side effects complete before teardown.
/// Threads being opened: they are listed only once the server has answered.
pub(super) static OPENING: AtomicUsize = AtomicUsize::new(0);

struct Opening;

impl Opening {
    fn begin() -> Self {
        OPENING.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        OPENING.fetch_sub(1, Ordering::Relaxed);
    }
}

static FRAMES: std::sync::Mutex<()> = std::sync::Mutex::new(());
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

/// An MCP tool-call approval: an elicitation Codex marks `mcp_tool_call` with no form
/// fields to fill (the same test as Codex's own TUI), raised in a turn. Turn-less
/// ones escape turn stop and cleanup, so they keep the safe decline.
/// Follows Orca (stablyai/orca, MIT): src/main/codex/structured/prompts/codex-mcp-tool-approval.ts,
/// src/main/codex/structured/prompts/codex-prompt-registry.ts
fn mcp_tool_approval(params: &Value) -> bool {
    if str_at(params, "/_meta/codex_approval_kind") != Some("mcp_tool_call")
        || str_at(params, "/turnId").is_none()
    {
        return false;
    }
    if params.get("mode").is_some_and(|m| m != "form") {
        return false;
    }
    match params.get("requestedSchema") {
        None | Some(Value::Null) => true,
        Some(s) => {
            s.get("type").and_then(Value::as_str) == Some("object")
                && s.get("properties")
                    .and_then(Value::as_object)
                    .is_some_and(|p| p.is_empty())
        }
    }
}

/// A server request the user answers in SeeAgents.
#[derive(Debug, PartialEq)]
enum AskKind {
    Command {
        allow_always: bool,
    },
    FileChange {
        allow_always: bool,
    },
    McpTool,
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
            kind: AskKind::Command {
                // Do not infer this decision for a managed human checkpoint or an
                // older server that has not advertised it.
                allow_always: str_at(params, "/kind") != Some("humanCommand")
                    && str_at(params, "/command").is_some()
                    && params
                        .get("networkApprovalContext")
                        .is_none_or(Value::is_null)
                    && params
                        .get("availableDecisions")
                        .and_then(Value::as_array)
                        .is_some_and(|choices| {
                            choices
                                .iter()
                                .any(|c| c.as_str() == Some("acceptForSession"))
                        }),
            },
            tool: "shell",
            detail: join(str_at(params, "/command"), reason),
            questions: None,
        }),
        "item/fileChange/requestApproval" => Some(CodexAsk {
            thread,
            kind: AskKind::FileChange {
                allow_always: str_at(params, "/grantRoot").is_some(),
            },
            tool: "apply_patch",
            detail: [file, str_at(params, "/grantRoot"), reason]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("\n"),
            questions: None,
        }),
        "mcpServer/elicitation/request" if mcp_tool_approval(params) => {
            let server = str_at(params, "/serverName").map(|s| format!("MCP server: {s}"));
            Some(CodexAsk {
                thread,
                kind: AskKind::McpTool,
                tool: "mcp_tool_call",
                detail: join(str_at(params, "/message"), server.as_deref()),
                questions: None,
            })
        }
        "item/tool/requestUserInput" => {
            let list = params.get("questions")?.as_array()?;
            if list.is_empty() {
                return None;
            }
            let mut ids = Vec::new();
            let mut questions = Vec::new();
            for q in list {
                // Answers go by the text of their question: two alike are told apart.
                let asked = str_at(q, "/question")?;
                let mut text = asked.to_owned();
                let mut n = 2;
                while ids
                    .iter()
                    .any(|(there, _): &(String, String)| *there == text)
                {
                    text = format!("{asked} ({n})");
                    n += 1;
                }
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
                tool: if params.get("isBlocking") == Some(&Value::Bool(false)) {
                    "request_user_input_async"
                } else {
                    "request_user_input"
                },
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
/// MCP tool-call replies mirror Codex's own TUI; Orca (stablyai/orca, MIT):
/// src/main/codex/structured/prompts/codex-structured-prompt-replies.ts
fn codex_reply(kind: &AskKind, reply: &crate::approvals::Reply) -> Value {
    let allow = reply.decision == crate::approvals::Decision::Allow;
    match kind {
        AskKind::Command { allow_always } | AskKind::FileChange { allow_always } => {
            let decision = match reply.decision {
                crate::approvals::Decision::AllowAlways if *allow_always => "acceptForSession",
                crate::approvals::Decision::Allow => "accept",
                _ => "decline",
            };
            json!({ "decision": decision })
        }
        AskKind::McpTool if allow => json!({ "action": "accept", "content": null, "_meta": null }),
        AskKind::McpTool => json!({
            "action": "cancel",
            "content": null,
            "_meta": { "codex_approval_cancellation_reason": "user" },
        }),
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
        turn: Option<String>,
        error: Option<String>,
    },
    /// `thread/status/changed` to idle or systemError: nothing runs any more.
    /// Follows Orca (stablyai/orca, MIT): src/main/codex/app-server/codex-structured-thread-facts.ts
    Stopped {
        thread: String,
        error: Option<String>,
    },
    /// A final `error` (`willRetry: false`): ends a turn that never opened.
    /// Follows Orca (stablyai/orca, MIT): src/main/codex/structured/turns/codex-structured-turn-end-settlement.ts
    Failed {
        thread: String,
        turn: String,
        error: String,
    },
    /// `thread/closed`: the server let go of the thread.
    /// Follows Orca (stablyai/orca, MIT): src/main/codex/app-server/codex-app-server-relay.ts
    Closed {
        thread: String,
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
            Some(TurnEvent::Completed {
                thread,
                turn: str_at(params, "/turn/id").map(str::to_owned),
                error,
            })
        }
        "thread/status/changed" => match str_at(params, "/status/type")? {
            "idle" => Some(TurnEvent::Stopped {
                thread,
                error: None,
            }),
            "systemError" => Some(TurnEvent::Stopped {
                thread,
                error: Some("Codex stopped the thread with a system error".to_owned()),
            }),
            _ => None,
        },
        "error" if params.get("willRetry").and_then(Value::as_bool) == Some(false) => {
            Some(TurnEvent::Failed {
                thread,
                turn: str_at(params, "/turnId")?.to_owned(),
                error: str_at(params, "/error/message")
                    .unwrap_or("The turn failed")
                    .to_owned(),
            })
        }
        "thread/closed" => Some(TurnEvent::Closed { thread }),
        _ => None,
    }
}

fn input(prompt: &str) -> Value {
    json!([{ "type": "text", "text": prompt, "text_elements": [] }])
}

/// Codex leaves its step list tool out unless asked for it.
const PLAN_TOOL: &str = "tools.update_plan";

/// Open a thread. A Codex that does not know the setting for the step list still opens it.
async fn open_thread(method: &str, mut params: Value) -> Result<Value, CallError> {
    match request(method, params.clone(), None, OPEN_TIMEOUT).await {
        Err(CallError::Rpc(e)) if e.contains("update_plan") => {
            if let Some(config) = params["config"].as_object_mut() {
                config.remove(PLAN_TOOL);
            }
            request(method, params, None, OPEN_TIMEOUT).await
        }
        other => other,
    }
}

/// `thread/resume` / `thread/fork` (with `thread`) or `thread/start` parameters. The
/// model is left to the turn, so a resumed thread keeps its own. Approvals come to
/// SeeAgents (`on-request`) unless another policy was picked; the sandbox is the
/// user's `config.toml` one unless one was picked.
fn open_params(thread: Option<&str>, cwd: Option<&Path>, choice: &Choice) -> Value {
    let mut p = json!({
        "approvalPolicy": choice.approval.as_deref().unwrap_or("on-request"),
        "config": {
            "features.default_mode_request_user_input": true,
            PLAN_TOOL: { "enabled": true },
        },
    });
    let session = thread.map(|id| format!("codex:{id}"));
    if let Some(limit) =
        crate::delegate::agent_limit(&crate::settings::current(), session.as_deref())
    {
        p["config"]["agents.max_threads"] = json!(limit);
    }
    if let Some(r) = &choice.reviewer {
        p["approvalsReviewer"] = json!(r);
    }
    if let Some(s) = &choice.sandbox {
        p["sandbox"] = json!(s);
    }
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
    let route = crate::delegate::routing_instructions(
        &crate::settings::current(),
        Some(&format!("codex:{thread}")),
    );
    let mut p = json!({
        "threadId": thread,
        "input": input(prompt),
        "additionalContext": {
            "seeagents.delegation": {"kind": "application", "value": route},
            "seeagents.steps": {"kind": "application", "value": crate::delegate::plan_instructions("update_plan")},
        }
    });
    if let Some(m) = &choice.model {
        p["model"] = json!(m);
    }
    if let Some(e) = &choice.effort {
        p["effort"] = json!(e);
    }
    if let Some(t) = &choice.service_tier {
        // `null` clears the speed of the turns before.
        p["serviceTier"] = if t.is_empty() { Value::Null } else { json!(t) };
    }
    // Codex keeps these for the turns after this one too.
    if let Some(a) = &choice.approval {
        p["approvalPolicy"] = json!(a);
    }
    if let Some(r) = &choice.reviewer {
        p["approvalsReviewer"] = json!(r);
    }
    if let Some(s) = choice.sandbox.as_deref().and_then(sandbox_policy) {
        p["sandboxPolicy"] = s;
    }
    p
}

const WORKSPACE_WRITE: &str = "workspace-write";

/// `turn/start`'s `sandboxPolicy` for a sandbox mode (`thread/*` take the mode name).
fn sandbox_policy(mode: &str) -> Option<Value> {
    Some(match mode {
        "read-only" => json!({ "type": "readOnly" }),
        WORKSPACE_WRITE => json!({ "type": "workspaceWrite" }),
        "danger-full-access" => json!({ "type": "dangerFullAccess" }),
        _ => return None,
    })
}

fn steer_params(thread: &str, turn: &str, prompt: &str) -> Value {
    json!({ "threadId": thread, "expectedTurnId": turn, "input": input(prompt) })
}

// ---- connection ----

fn confirmed_account<'a>(
    response: &'a Value,
    expected: Option<&str>,
) -> Result<&'a str, CallError> {
    let actual = response
        .pointer("/account/email")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && expected.is_none_or(|e| e.eq_ignore_ascii_case(s)));
    if response.pointer("/account/type").and_then(Value::as_str) == Some("chatgpt")
        && let Some(email) = actual
    {
        return Ok(email);
    }
    Err(CallError::Rpc(
        "Codex did not confirm the selected account. Reconnect it and try again.".into(),
    ))
}

fn initialize_params() -> Value {
    json!({ "capabilities": {"experimentalApi": true}, "clientInfo": {
        "name": "seeagents",
        "title": "SeeAgents",
        "version": env!("CARGO_PKG_VERSION"),
    }})
}

/// Read only the native login's limits. Never attach this process to the
/// session registry, and discard stderr and RPC error bodies.
pub(crate) async fn local_limits(home: &Path) -> Option<Value> {
    use std::process::Stdio;
    let bin = crate::sessions::find_cli_binary("codex")?;
    let mut cmd = crate::platform::cli_command(&bin);
    crate::gpt_accounts::configure_auth(&mut cmd, home, false);
    crate::sessions::prepare_process_tree(&mut cmd);
    cmd.current_dir(home)
        .arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let pid = child.id()?;
    let stdin = child.stdin.take()?;
    let mut out = BufReader::new(child.stdout.take()?);
    // The writer, and with it the child's stdin, goes with this future.
    let read = async {
        let tx = super::writer(stdin);
        let mut buf = Vec::new();
        tx.send(request_line(1, "initialize", &initialize_params()))
            .ok()?;
        let mut id = 1;
        loop {
            buf.clear();
            if super::read_frame(&mut out, &mut buf).await.ok()? == 0 {
                return None;
            }
            let Frame::Response { id: reply, result } = classify(std::str::from_utf8(&buf).ok()?)
            else {
                continue;
            };
            if reply != id {
                continue;
            }
            let result = result.ok()?;
            if id == 2 {
                return result.get("rateLimits").cloned();
            }
            tx.send(notification_line("initialized")).ok()?;
            id = 2;
            tx.send(request_line(id, "account/rateLimits/read", &json!({})))
                .ok()?;
        }
    };
    let limit = if cfg!(test) { 5 } else { 30 };
    let result = tokio::time::timeout(Duration::from_secs(limit), read).await;
    // It may be saving a login it just renewed: let it end by itself first.
    if tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .is_err()
    {
        crate::sessions::kill_process_tree(pid).await;
        let _ = child.kill().await;
    }
    result.ok().flatten()
}

/// Start the shared app-server when it is not running.
async fn ensure(bin: &Path) -> Result<(), String> {
    // Keep the reader handle across handshakes. If its runtime was cancelled,
    // the child is killed on drop but its exit may never have been journalled.
    static READER: tokio::sync::Mutex<Option<tokio::task::AbortHandle>> =
        tokio::sync::Mutex::const_new(None);
    let mut reader = READER.lock().await;
    // Room first, without the connection lock: letting go of a stream session never
    // waits on it.
    let reservation = if CONN.lock().await.is_none() {
        if let Some(pid) = registry::get(CODEX_SERVER).and_then(|r| r.pid) {
            if !reader.as_ref().is_some_and(|r| r.is_finished())
                || !super::wait_gone(vec![pid], Duration::from_secs(1))
                    .await
                    .is_empty()
            {
                return Err("previous codex app-server is still exiting; retry shortly".into());
            }
            forget(None).await;
            registry::exited(CODEX_SERVER, pid, None);
        }
        Some(super::make_room(None).await?)
    } else {
        None
    };
    let mut conn = CONN.lock().await;
    if conn.is_some() {
        return Ok(());
    }
    let mut cmd = crate::platform::cli_command(bin);
    let quota = crate::gpt_accounts::configure(&mut cmd)?;
    let login = match &quota {
        Some(q) => Some(q.tokens(None, false).await?),
        None => None,
    };
    cmd.env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .arg("app-server")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let token = super::own(&mut cmd);
    let home = dirs::home_dir();
    if let Some(home) = &home {
        cmd.current_dir(home);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start codex app-server: {e}"))?;
    let pid = child.id().ok_or("codex app-server exited at once")?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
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

    drop(reservation);
    // One writer, so requests and replies from any task never interleave.
    let tx = super::writer(stdin);
    let (initialized, handshake) = oneshot::channel();
    *reader = Some(
        tokio::spawn(read(
            generation,
            handshake,
            stdout,
            tx.clone(),
            child,
            quota,
        ))
        .abort_handle(),
    );

    // Nothing else is sent before the handshake: the lock is held until it is done.
    let client = initialize_params();
    let init = call(&tx, "initialize", client, None, Duration::from_secs(30)).await;
    // `close` gave up on the handshake meanwhile (the app quits): this server is
    // being ended, never kept.
    let init = match init {
        Ok(_) if state().generation != generation => {
            Err(CallError::Gone("SeeAgents is shutting down".into()))
        }
        Ok(value) => tx
            .tx
            .send((notification_line("initialized"), None))
            .await
            .map(|()| value)
            .map_err(|_| CallError::Gone("codex app-server exited".into())),
        Err(e) => Err(e),
    };
    let mut verified_email = None;
    let init = match (init, login) {
        (Ok(_), Some(login)) => {
            let mut params = login.params;
            params["type"] = json!("chatgptAuthTokens");
            let auth = call(
                &tx,
                "account/login/start",
                params,
                None,
                Duration::from_secs(15),
            )
            .await
            .map_err(|_| CallError::Rpc("Codex could not use the selected account".into()));
            match auth {
                Ok(_) => {
                    let read = call(
                        &tx,
                        "account/read",
                        json!({"refreshToken":false}),
                        None,
                        Duration::from_secs(15),
                    )
                    .await;
                    read.and_then(|v| {
                        verified_email =
                            Some(confirmed_account(&v, login.email.as_deref())?.to_owned());
                        Ok(v)
                    })
                }
                err => err,
            }
        }
        (result, _) => result,
    };
    if let Err(e) = init {
        let e = String::from(e);
        {
            let _frame = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
            state().generation += 1;
        }
        terminate(pid).await;
        // Not `exited`: it may still run; its reader notes the exit once seen.
        registry::evicting(CODEX_SERVER, pid);
        registry::set_error(CODEX_SERVER, &e);
        return Err(format!("codex app-server did not start: {e}"));
    }
    let _ = initialized.send(());
    registry::set_busy(CODEX_SERVER, false);
    *conn = Some(Conn {
        verified_email,
        tx,
        pid,
        generation,
    });
    Ok(())
}

async fn call(
    tx: &super::Wire,
    method: &str,
    params: Value,
    turn_thread: Option<&str>,
    timeout: Duration,
) -> Result<Value, CallError> {
    let (wtx, wrx) = oneshot::channel();
    let id = {
        let mut st = state();
        st.next_id += 1;
        let id = st.next_id;
        let settlements = turn_thread
            .and_then(|t| st.threads.get(t))
            .map_or(0, |t| t.settlements);
        st.pending.insert(
            id,
            Waiter {
                tx: wtx,
                turn_thread: turn_thread.map(str::to_owned),
                starts_turn: method == "turn/start",
                opens_thread: matches!(method, "thread/start" | "thread/fork" | "thread/resume"),
                settlements,
            },
        );
        id
    };
    if let Err(error) = tx.tx.try_send((request_line(id, method, &params), None)) {
        let mut st = state();
        if let Some(w) = st.pending.remove(&id) {
            answered(&mut st, &w);
        }
        return Err(match error {
            tokio::sync::mpsc::error::TrySendError::Full(_) => CallError::Congested,
            tokio::sync::mpsc::error::TrySendError::Closed(_) => {
                CallError::NotSent("codex app-server is not running".into())
            }
        });
    }
    match tokio::time::timeout(timeout, wrx).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => Err(CallError::Gone("codex app-server exited".into())),
        Err(_) => {
            let mut st = state();
            if let Some(w) = st.pending.remove(&id) {
                if w.opens_thread {
                    if st.late_open.len() >= LATE_KEPT {
                        st.late_open.clear();
                    }
                    st.late_open.insert(id);
                }
                if method == "turn/steer"
                    && let Some(thread) = &w.turn_thread
                {
                    if st.late_steer.len() >= LATE_KEPT {
                        st.late_steer.clear();
                    }
                    st.late_steer.insert(id, thread.clone());
                }
                if method == "thread/compact/start"
                    && let Some(thread) = w.turn_thread.as_ref()
                    && st
                        .threads
                        .get(thread)
                        .is_some_and(|t| t.compacting && t.settlements == w.settlements)
                {
                    if st.late.len() >= LATE_KEPT {
                        st.late.clear();
                    }
                    st.late.insert(id, (thread.clone(), w.settlements));
                }
                if let Some(t) = answered(&mut st, &w) {
                    // The turn may be running: its notifications (or the thread going
                    // idle) settle it, unless a turn ended while the request was out.
                    // Noted under the same lock as the timeout, so a late reply read
                    // right after it finds the thread unsure.
                    if t.settlements == w.settlements && t.turn.is_none() {
                        t.unsure = true;
                    }
                    if st.late.len() >= LATE_KEPT {
                        st.late.clear();
                    }
                    if let Some(thread) = w.turn_thread {
                        st.late.insert(id, (thread, w.settlements));
                    }
                }
            }
            Err(CallError::Timeout(format!(
                "codex app-server {method} timed out"
            )))
        }
    }
}

/// A `turn/start` waiter is gone (answered, timed out or never sent).
fn answered<'a>(st: &'a mut State, w: &Waiter) -> Option<&'a mut Thread> {
    let thread = w.turn_thread.as_ref().filter(|_| w.starts_turn)?;
    let t = st.threads.get_mut(thread)?;
    t.starting = t.starting.saturating_sub(1);
    Some(t)
}

/// A request on the running server (none running: an error, nothing is started).
async fn request(
    method: &str,
    params: Value,
    turn_thread: Option<&str>,
    timeout: Duration,
) -> Result<Value, CallError> {
    let tx = CONN
        .lock()
        .await
        .as_ref()
        .map(|c| c.tx.clone())
        .ok_or_else(|| CallError::NotSent("codex app-server is not running".into()))?;
    call(&tx, method, params, turn_thread, timeout).await
}

async fn read(
    generation: u64,
    mut handshake: oneshot::Receiver<()>,
    stdout: tokio::process::ChildStdout,
    tx: super::Wire,
    mut child: tokio::process::Child,
    quota: Option<crate::gpt_accounts::quota::Target>,
) {
    let tail = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let stderr_task = child.stderr.take().map(|err| {
        let tail = tail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                if let Ok(mut t) = tail.lock() {
                    *t = l.chars().take(400).collect();
                }
            }
        })
    });
    let pid = child.id();
    // Bytes, not `lines()`: invalid UTF-8 from the child must not end the reader
    // while the server runs.
    let mut out = BufReader::new(stdout);
    let mut buf = Vec::new();
    let mut status = None;
    let mut drain = None;
    let mut writer_failed = false;
    let mut initializing = true;
    loop {
        let n = tokio::select! {
            result = &mut handshake, if initializing => {
                initializing = false;
                if result.is_err() { break; }
                continue;
            }
            n = super::read_frame(&mut out, &mut buf) => n,
            () = tx.failure(), if status.is_none() && !writer_failed => {
                writer_failed = true;
                if let Some(pid) = pid { terminate(pid).await; }
                continue;
            }
            s = child.wait(), if status.is_none() => {
                status = Some(s);
                drain = Some(tokio::time::Instant::now() + Duration::from_millis(300));
                continue;
            }
            () = tokio::time::sleep_until(drain.unwrap_or_else(tokio::time::Instant::now)), if drain.is_some() => break,
        };
        match n {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let raw = String::from_utf8_lossy(&buf);
        let frame = classify(raw.trim_end());
        buf.clear();
        if let Frame::Request { id, method, params } = &frame
            && method == "account/chatgptAuthTokens/refresh"
            && let Some(target) = quota.clone()
        {
            let id = id.clone();
            let previous = str_at(params, "/previousAccountId").map(str::to_owned);
            let tx = tx.clone();
            tokio::spawn(async move {
                let result = target.tokens(previous.as_deref(), true).await;
                if state().generation == generation {
                    let line = match result {
                        Ok(login) => result_line(&id, login.params),
                        Err(_) => error_line(
                            &id,
                            -32001,
                            "Reconnect the selected Codex account in SeeAgents",
                        ),
                    };
                    let _ = tx.tx.send((line, None)).await;
                }
            });
            continue;
        }
        let response = handle_frame(generation, &tx, frame);
        if let Some(line) = response
            && tx.tx.send((line, None)).await.is_err()
        {
            break;
        }
    }
    tx.close();
    if let Some(task) = stderr_task {
        task.abort();
    }
    if status.is_none()
        && let Some(pid) = pid
    {
        terminate(pid).await;
    }
    // The server is gone: its threads are not ours any more and nothing runs in them.
    let reason = tail.lock().map(|t| t.clone()).unwrap_or_default();
    let (threads, pending, asks) = {
        let mut st = state();
        if st.generation != generation {
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            st.files.clear();
            st.late.clear();
            st.late_open.clear();
            st.late_steer.clear();
            (
                st.threads
                    .drain()
                    .map(|(k, t)| {
                        let lost = exit_notice(&t, &reason);
                        (k, lost)
                    })
                    .collect::<Vec<_>>(),
                st.pending.drain().map(|(_, w)| w).collect::<Vec<_>>(),
                st.asks
                    .drain()
                    .map(|(_, ask)| ask.approval_id)
                    .collect::<Vec<_>>(),
            )
        }
    };
    for a in asks {
        crate::approvals::close_owned(&a);
    }
    for w in pending {
        let _ = w.tx.send(Err(CallError::Gone(if reason.is_empty() {
            "codex app-server exited".into()
        } else {
            format!("codex app-server exited: {reason}")
        })));
    }
    for (t, lost) in threads {
        set_busy(CODEX, &t, false);
        // A turn cut off (or messages never sent) is a failure the user must see.
        let cancelled = run_tracker()
            .lock()
            .map(|mut g| g.cancelled.remove(&key(CODEX, &t)))
            .ok()
            .flatten()
            .unwrap_or(false);
        if let Some(e) = lost
            && !cancelled
        {
            set_error(CODEX, &t, &e);
        }
        registry::remove(&key(CODEX, &t));
        live::ended(CODEX, &t);
    }
    let mut conn = CONN.lock().await;
    if conn.as_ref().is_some_and(|c| c.generation == generation) {
        *conn = None;
    }
    drop(conn);
    let status = match status {
        Some(s) => s,
        None => child.wait().await,
    };
    if let (Some(pid), Ok(status)) = (pid, status) {
        let failed = !status.success() && !reason.is_empty();
        registry::exited(CODEX_SERVER, pid, failed.then_some(reason));
    }
}

fn handle_frame(generation: u64, tx: &super::Wire, frame: Frame) -> Option<String> {
    let mut response = None;
    let _frame = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
    if state().generation != generation {
        return None;
    }
    match frame {
        Frame::Response { id, result } => {
            let mut st = state();
            let Some(w) = st.pending.remove(&id) else {
                if st.late_open.remove(&id) {
                    drop(st);
                    if let Ok(r) = result
                        && let Some(thread) =
                            str_at(&r, "/thread/id").filter(|id| crate::sessions::is_session_id(id))
                    {
                        let cwd = str_at(&r, "/thread/cwd").map(Path::new);
                        hold_with_cwd(thread, cwd);
                    }
                    return None;
                }
                // A `turn/start` answered after its timeout: a turn it names
                // runs (unless it already ended); a refusal means none will,
                // so the thread left unsure settles now.
                if let Some(thread) = st.late_steer.remove(&id) {
                    drop(st);
                    if let Err(e) = &result {
                        set_error(CODEX, &thread, &format!("The follow-up was not sent: {e}"));
                    }
                    return None;
                }
                let (thread, settled) = st.late.remove(&id)?;
                let refused = match (st.threads.get_mut(&thread), &result) {
                    // A turn that settled since the request went out (an idle
                    // naming no turn, say) is not brought back.
                    (Some(t), Ok(r)) => {
                        if t.settlements == settled
                            && let Some(turn) = str_at(r, "/turn/id")
                        {
                            t.running(turn);
                        }
                        None
                    }
                    (Some(t), Err(e))
                        if t.settlements == settled
                            && (t.unsure || t.compacting)
                            && t.turn.is_none()
                            && t.starting == 0 =>
                    {
                        Some(e.clone())
                    }
                    _ => None,
                };
                drop(st);
                if let Some(e) = refused {
                    finish(&thread, None, Some(e), false);
                }
                return None;
            };
            // Noted before anything later on the wire is read, so a quick
            // `turn/completed` still clears it; a reply naming a turn that
            // already ended is settled by that end.
            if let (Some(t), Ok(r)) = (answered(&mut st, &w), &result)
                && let Some(turn) = str_at(r, "/turn/id")
            {
                t.running(turn);
            }
            drop(st);
            let _ = w.tx.send(result.map_err(CallError::Rpc));
        }
        Frame::Request { id, method, params } => {
            let file = str_at(&params, "/itemId").and_then(|i| state().files.remove(i));
            if let Some(ask) = codex_ask(&method, &params, file.as_deref()) {
                list_ask(generation, tx, id, ask, &params);
                return None;
            }
            if method == "item/tool/requestUserInput" {
                tracing::warn!(provider = "codex", "unsupported question request");
            }
            if method == "mcpServer/elicitation/request" {
                tracing::warn!(provider = "codex", "unsupported elicitation request");
            }
            let (reply, note) = answer(&method, &params);
            response = Some(match reply {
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
            if let Some(ask) = asked {
                crate::approvals::close_owned(&ask.approval_id);
            }
        }
        Frame::Notification { method, params } => match turn_event(&method, &params) {
            None => {
                if matches!(
                    method.as_str(),
                    "thread/goal/updated" | "thread/goal/cleared"
                ) && let Some(thread) = thread_of(&params)
                    && let Some(t) = state().threads.get_mut(&thread)
                {
                    t.goal_active = str_at(&params, "/goal/status") == Some("active");
                }
                if let Some(ev @ (live::Ev::Compacting | live::Ev::Compacted { .. })) =
                    live::codex_event(&method, &params)
                    && let Some(thread) = thread_of(&params)
                {
                    summary_event(&thread, &method, str_at(&params, "/turnId"), ev);
                    return None;
                }
                if let Some((item, text)) = file_change_of(&method, &params) {
                    let mut st = state();
                    if st.files.len() > 64 {
                        st.files.clear();
                    }
                    st.files.insert(item, text);
                }
                if (method.starts_with("item/") || method == "turn/plan/updated")
                    && let Some(thread) = thread_of(&params)
                {
                    let current = str_at(&params, "/turnId").is_none_or(|turn| {
                        state()
                            .threads
                            .get(&thread)
                            .is_none_or(|t| t.accepts_live(turn, method == "item/completed"))
                    });
                    if current {
                        if let Some(ev) = live::codex_event(&method, &params) {
                            live::apply(CODEX, &thread, ev);
                        } else {
                            live::progress(CODEX, &thread);
                        }
                    }
                }
            }
            Some(TurnEvent::Started { thread, turn }) => {
                if let Some(t) = state().threads.get_mut(&thread) {
                    t.running(&turn);
                    if t.turn.as_deref() != Some(turn.as_str()) {
                        return None;
                    }
                    t.opened = Some(turn.clone());
                    t.summary = None;
                }
                live::apply(CODEX, &thread, live::Ev::Turn(turn));
                registry::touch(CODEX_SERVER);
                set_busy(CODEX, &thread, true);
            }
            Some(TurnEvent::Completed {
                thread,
                turn,
                error,
            }) => finish(
                &thread,
                turn.as_deref(),
                error,
                str_at(&params, "/turn/status") == Some("interrupted"),
            ),
            Some(TurnEvent::Stopped { thread, error }) => {
                // Not while a new turn is being started (the idle of the turn
                // before it may still be on the way).
                let turn = state()
                    .threads
                    .get(&thread)
                    .filter(|t| t.starting == 0 && stopped_ends(t, error.is_some()))
                    .map(|t| t.turn.clone());
                if let Some(turn) = turn {
                    finish(&thread, turn.as_deref(), error, false);
                } else if state()
                    .threads
                    .get(&thread)
                    .is_some_and(|t| t.starting == 0 && t.opened.is_some())
                {
                    // An idle notification can precede (or outlive) turn/completed.
                    // Reconcile the display without releasing the next queued turn.
                    live::apply(CODEX, &thread, live::Ev::CheckRecord);
                }
            }
            Some(TurnEvent::Failed {
                thread,
                turn,
                error,
            }) => {
                // An opened turn still sends `turn/completed`.
                let ends = state().threads.get(&thread).is_some_and(|t| {
                    t.opened.as_deref() != Some(turn.as_str())
                        && (t.turn.as_deref() == Some(turn.as_str()) || t.starting > 0 || t.unsure)
                });
                if ends {
                    finish(&thread, Some(&turn), Some(error), false);
                }
            }
            Some(TurnEvent::Closed { thread }) => {
                // The next send resumes it.
                let mut st = state();
                // Late replies of the closed thread say nothing of a resumed one.
                st.late.retain(|_, (t, _)| *t != thread);
                st.late_steer.retain(|_, t| *t != thread);
                if let Some(closed) = st.threads.remove(&thread) {
                    let waiters: Vec<_> = st
                        .pending
                        .extract_if(|_, w| w.turn_thread.as_ref() == Some(&thread))
                        .map(|(_, w)| w)
                        .collect();
                    drop(st);
                    clear_asks(&thread, true);
                    set_busy(CODEX, &thread, false);
                    registry::remove(&key(CODEX, &thread));
                    live::ended(CODEX, &thread);
                    if let Ok(mut tracker) = run_tracker().lock() {
                        tracker.cancelled.remove(&key(CODEX, &thread));
                    }
                    if !closed.queued.is_empty() {
                        let lost =
                            format!("Codex closed the session{}", unsent(closed.queued.len()));
                        set_error(CODEX, &thread, &lost);
                    }
                    for w in waiters {
                        let _ = w.tx.send(Err(CallError::ThreadClosed));
                    }
                }
            }
        },
        Frame::Other => {}
    }
    response
}

/// A summary began or is done (`ev`), in turn `turn` when Codex names it. What we asked for
/// is over with its turn (`Thread::settle`); only a notice without any turn ends it here.
fn summary_event(thread: &str, method: &str, turn: Option<&str>, ev: live::Ev) {
    let done = matches!(ev, live::Ev::Compacted { .. });
    let (released, next, active) = {
        let mut st = state();
        match st.threads.get_mut(thread) {
            None => (false, None, false),
            Some(t) => {
                if turn.is_some_and(|turn| !t.accepts_live(turn, done)) {
                    return;
                }
                t.last_used = Instant::now();
                if done {
                    let by = if method == "thread/compacted" {
                        SummaryNotice::Thread
                    } else {
                        SummaryNotice::Item
                    };
                    // The other notice of the same summary.
                    if t.summary.is_some_and(|told| told != by) {
                        t.summary = None;
                        return;
                    }
                    t.summary = Some(by);
                } else {
                    t.summary = None;
                }
                if t.compacting
                    && t.turn.is_none()
                    && let Some(turn) = turn
                {
                    t.running(turn);
                }
                let released = done && t.compacting && t.turn.is_none();
                if released {
                    t.compacting = false;
                    t.settlements += 1;
                }
                let next = (released && t.starting == 0 && !t.unsure)
                    .then(|| t.take_next())
                    .flatten();
                (released, next, t.active())
            }
        }
    };
    live::apply(CODEX, thread, ev);
    if released {
        if next.is_some() || !active {
            live::apply(CODEX, thread, live::Ev::End);
        }
        set_busy(CODEX, thread, active);
        start_queued(thread, next);
    }
}

/// Whether the thread going idle (or into a system error) ends what runs in it.
/// Codex reports idle just before an opened turn's `turn/completed` (seen with codex
/// 0.169): that end, with its error, is left to `turn/completed`, so idle only ends a
/// turn that never opened or one we lost track of. A system error always ends it.
fn stopped_ends(t: &Thread, system_error: bool) -> bool {
    match &t.turn {
        Some(id) => system_error || t.opened.as_deref() != Some(id.as_str()),
        None => t.unsure || t.compacting,
    }
}

fn unsent(queued: usize) -> String {
    match queued {
        0 => String::new(),
        1 => " (1 queued message was not sent)".into(),
        n => format!(" ({n} queued messages were not sent)"),
    }
}

/// What a thread lost when the app-server exited under it: the turn it ran (or was
/// starting) and the messages waiting behind it. `None` when it was idle.
fn exit_notice(t: &Thread, reason: &str) -> Option<String> {
    if !t.active() {
        return None;
    }
    // The lost messages first: the stderr tail after them may be long.
    let mut msg = "codex app-server exited during the turn".to_owned();
    msg.push_str(&unsent(t.queued.len()));
    if !reason.is_empty() {
        msg.push_str(": ");
        msg.push_str(reason);
    }
    Some(msg)
}

/// The end of a turn (or of whatever runs in `thread`): busy off, the live view
/// ended, asks dropped, a failure noted; then the next queued message starts.
fn finish(thread: &str, turn: Option<&str>, error: Option<String>, interrupted: bool) {
    finish_checked(thread, turn, error, interrupted, None);
}

fn finish_checked(
    thread: &str,
    turn: Option<&str>,
    error: Option<String>,
    interrupted: bool,
    generation: Option<u64>,
) {
    let (current, next) = {
        let mut st = state();
        if let Some(generation) = generation
            && (st.generation != generation
                || !st.threads.get(thread).is_some_and(|t| {
                    t.turn.as_deref() == turn
                        && t.starting == 0
                        && (turn.is_some() || (t.unsure && !t.compacting))
                }))
        {
            return;
        }
        match st.threads.get_mut(thread) {
            Some(t) => {
                let current = t.settle(turn);
                (current, current.then(|| t.take_next()).flatten())
            }
            None => (true, None),
        }
    };
    if !current {
        return;
    }
    // A nonblocking question can still be answered until the server withdraws it.
    clear_asks(thread, interrupted || error.is_some());
    // A queued message starts next: the thread stays busy.
    if next.is_none() {
        set_busy(CODEX, thread, false);
    }
    let cancelled = run_tracker()
        .lock()
        .map(|mut g| g.cancelled.remove(&key(CODEX, thread)))
        .ok()
        .flatten()
        .unwrap_or(false);
    live::apply(
        CODEX,
        thread,
        if interrupted || cancelled || error.is_some() {
            live::Ev::Interrupted
        } else {
            live::Ev::End
        },
    );
    if let Some(e) = error
        && !cancelled
    {
        set_error(CODEX, thread, &e);
    }
    start_queued(thread, next);
}

/// Read-only reconciliation after a quiet turn. Idle alone does not identify
/// which turn ended, so only settle a terminal record with the exact turn id. With no
/// turn known (an unanswered `turn/start`) idle means that nothing runs: what waits
/// behind that message goes on, and the user hears that it was not confirmed.
pub(super) async fn check_quiet_turn(thread: &str, observed_turn: Option<&str>) -> bool {
    let (generation, turn) = {
        let st = state();
        let Some(t) = st.threads.get(thread).filter(|t| t.active()) else {
            return false;
        };
        if observed_turn.is_some() && observed_turn != t.turn.as_deref() {
            return false;
        }
        (st.generation, t.turn.clone())
    };
    let timeout = Duration::from_secs(5);
    let Ok(info) = request("thread/read", json!({"threadId":thread}), None, timeout).await else {
        return false;
    };
    match str_at(&info, "/thread/status/type") {
        Some("active") => return true,
        Some("idle" | "systemError") => {}
        _ => return false,
    }
    let Some(turn) = turn else {
        let notice = "Codex did not confirm the last message. Check whether it was answered before you send it again.";
        finish_checked(thread, None, Some(notice.into()), false, Some(generation));
        return false;
    };
    let params =
        json!({"threadId":thread,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"});
    let Ok(history) = request("thread/turns/list", params, None, timeout).await else {
        return false;
    };
    if let Some(last) = history.pointer("/data/0")
        && last["id"].as_str() == Some(turn.as_str())
    {
        let status = last["status"].as_str();
        if matches!(status, Some("completed" | "interrupted" | "failed")) {
            let error = (status == Some("failed")).then(|| {
                str_at(last, "/error/message")
                    .unwrap_or("The turn failed")
                    .to_owned()
            });
            finish_checked(
                thread,
                Some(turn.as_str()),
                error,
                status == Some("interrupted"),
                Some(generation),
            );
        }
    }
    false
}

/// Start a message `Thread::take_next` took off the queue (its start is already
/// counted, so nothing lets go of the thread before the request is out).
fn start_queued(thread: &str, next: Option<Queued>) {
    if let Some((prompt, choice, told)) = next {
        let generation = state().generation;
        let thread = thread.to_owned();
        tokio::spawn(async move {
            let _ops = OPS.read().await;
            if state().generation == generation && holds(&thread) {
                let sent = start_turn(&thread, &prompt, &choice, true, Some(&told)).await;
                if let Some(told) = told {
                    let _ = told.send(sent.and_then(heard));
                }
            }
        });
    }
}

/// Threads held now with no turn and nothing asked, with how long they have idled.
pub(super) fn idle_threads() -> Vec<(String, Duration)> {
    state()
        .threads
        .iter()
        .filter(|(id, t)| !t.active() && !crate::approvals::waiting("codex", id))
        .map(|(id, t)| (id.clone(), t.last_used.elapsed()))
        .collect()
}

async fn request_goal(
    thread: &str,
    command: &crate::sessions::GoalCommand,
) -> Result<Value, StartFailed> {
    use crate::sessions::GoalCommand::*;
    let mut params = json!({ "threadId": thread });
    let method = match command {
        Get => "thread/goal/get",
        Clear => "thread/goal/clear",
        Set { objective } => {
            params["objective"] = json!(objective.trim());
            params["status"] = json!("active");
            "thread/goal/set"
        }
        Pause | Resume => {
            params["status"] = json!(if matches!(command, Pause) {
                "paused"
            } else {
                "active"
            });
            "thread/goal/set"
        }
    };
    if !matches!(command, Get) {
        params["origin"] = json!("user");
    }
    let result = request(method, params, None, REQUEST_TIMEOUT).await?;
    if let Some(t) = state().threads.get_mut(thread) {
        t.last_used = Instant::now();
        t.goal_active = str_at(&result, "/goal/status") == Some("active");
    }
    Ok(result)
}

pub async fn goal(
    bin: &Path,
    thread: &str,
    cwd: Option<&Path>,
    command: &crate::sessions::GoalCommand,
) -> Result<Value, String> {
    let _ops = OPS.read().await;
    ensure(bin).await?;
    if !holds(thread)
        && matches!(
            command,
            crate::sessions::GoalCommand::Set { .. } | crate::sessions::GoalCommand::Resume
        )
    {
        let picks = crate::sessions::perm::get(CODEX, thread);
        let opened = resume(thread, cwd, &queued_choice(&Choice::default(), &picks)).await?;
        hold_opened(thread, &opened, cwd);
    }
    request_goal(thread, command).await.map_err(String::from)
}

/// Release an idle writer before opening this exact conversation in the interactive CLI.
pub(super) async fn release_for_cli(thread: &str) -> Result<(), String> {
    let _ops = OPS.write().await;
    {
        let st = state();
        let Some(t) = st.threads.get(thread) else {
            return Ok(());
        };
        if t.active() || t.goal_active || crate::approvals::waiting("codex", thread) {
            return Err("Finish the current turn or pause its goal before opening the CLI".into());
        }
    }
    request(
        "thread/unsubscribe",
        json!({ "threadId": thread }),
        None,
        REQUEST_TIMEOUT,
    )
    .await?;
    state().threads.remove(thread);
    registry::remove(&key(CODEX, thread));
    Ok(())
}

/// Let go of a thread whose session goes to the trash, once its interrupted turn has
/// ended. `false` when something still runs in it.
pub(super) async fn let_go(thread: &str, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while state().threads.get(thread).is_some_and(Thread::active) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if let Err(e) = release_for_cli(thread).await {
        tracing::warn!(thread, "codex thread not let go: {e}");
        return !holds(thread);
    }
    true
}

/// Whether no answer said yet that Codex took the thread's last message.
pub(crate) fn unconfirmed(thread: &str) -> bool {
    state().threads.get(thread).is_some_and(|t| t.unsure)
}

/// Whether an unanswered `turn/start` is all that keeps the thread active, and Codex did
/// not say since that it works on it (`check_quiet_turn`).
pub(crate) fn given_up(thread: &str) -> bool {
    !live::provider_active(CODEX, thread)
        && state().threads.get(thread).is_some_and(|t| {
            t.unsure && t.turn.is_none() && t.starting == 0 && !t.compacting && t.queued.is_empty()
        })
}

/// Whether something of ours runs in the thread, or may.
pub(crate) fn active(thread: &str) -> bool {
    state().threads.get(thread).is_some_and(Thread::active)
}

/// Ask Codex to summarise a held thread (`thread/compact/start`). It runs as a turn;
/// `summary_event` reads what tells of it.
pub(super) async fn compact(
    thread: &str,
    auto: bool,
    idle_for: Option<Duration>,
) -> Result<(), String> {
    let _ops = OPS.read().await;
    {
        let mut st = state();
        let t = st
            .threads
            .get_mut(thread)
            .ok_or("SeeAgents is not running this thread")?;
        if t.active()
            || idle_for.is_some_and(|d| t.last_used.elapsed() < d)
            || crate::approvals::waiting("codex", thread)
        {
            return Err("the thread is busy".into());
        }
        t.compacting = true;
    }
    set_busy(CODEX, thread, true);
    live::compacting(CODEX, thread, auto);
    if let Err(e) = request(
        "thread/compact/start",
        json!({ "threadId": thread }),
        Some(thread),
        OPEN_TIMEOUT,
    )
    .await
    {
        // On timeout the operation may still be running; only an explicit
        // refusal/connection loss can release the reservation.
        if !matches!(e, CallError::Timeout(_)) {
            finish(thread, None, None, true);
        }
        return Err(e.into());
    }
    Ok(())
}

/// Lets go of threads idle past `limit` (no turn running), and of the server once it
/// has held none for that long. Holds `OPS` alone throughout, so a send never
/// resumes a thread between its removal and its `thread/unsubscribe`, nor starts a
/// turn on a server about to be closed. Skipped (until the next minute) while a send
/// is in progress: a writer queued behind it would hold back every other send.
pub(super) async fn sweep(limit: Duration) {
    let Ok(_ops) = OPS.try_write() else {
        return;
    };
    let idle: Vec<String> = {
        let mut st = state();
        let idle: Vec<String> = st
            .threads
            .iter()
            .filter(|(id, t)| {
                !t.active()
                    && !t.goal_active
                    && t.last_used.elapsed() >= limit
                    && !crate::approvals::waiting("codex", id)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in &idle {
            st.threads.remove(k);
        }
        st.late.retain(|_, (t, _)| !idle.contains(t));
        idle
    };
    use futures_util::StreamExt;
    futures_util::stream::iter(idle)
        .for_each_concurrent(8, |t| async move {
            tracing::info!(thread = %t, "letting go of an idle codex thread");
            registry::remove(&key(CODEX, &t));
            let _ = request(
                "thread/unsubscribe",
                json!({ "threadId": t }),
                None,
                Duration::from_secs(5),
            )
            .await;
        })
        .await;
    // Decided now, after the unsubscribes, from what holds at this moment.
    let stop_server = {
        let mut st = state();
        if !st.threads.is_empty() {
            st.empty_since = None;
        } else if st.empty_since.is_none() {
            st.empty_since = Some(Instant::now());
        }
        st.threads.is_empty()
            && st.asks.is_empty()
            && st.empty_since.is_some_and(|t| t.elapsed() >= limit)
    };
    if stop_server && CONN.lock().await.is_some() {
        tracing::info!("letting go of the idle codex app-server");
        shutdown().await;
    }
}

/// List an ask; the user's answer goes back as the reply to request `id`.
fn list_ask(generation: u64, tx: &super::Wire, id: Value, ask: CodexAsk, params: &Value) {
    let (out, rpc) = (tx.clone(), id.clone());
    let mut st = state();
    if st.generation != generation {
        return;
    }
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
            allow_always: matches!(
                &kind,
                AskKind::Command { allow_always: true }
                    | AskKind::FileChange { allow_always: true }
            ),
            cwd: cwd.as_deref(),
        },
        Box::new(move |reply| {
            Box::pin(async move {
                let Ok(slot) = out.tx.reserve().await else {
                    return false;
                };
                let (receipt_tx, receipt) = oneshot::channel();
                {
                    let mut st = state();
                    if st.generation != generation || st.asks.remove(&rpc.to_string()).is_none() {
                        return false;
                    }
                    slot.send((
                        result_line(&rpc, codex_reply(&kind, &reply)),
                        Some(receipt_tx),
                    ));
                };
                receipt.await.unwrap_or(false)
            })
        }),
    );
    st.asks.insert(
        id.to_string(),
        PendingAsk {
            thread: ask.thread,
            approval_id: approval,
            survives_turn: ask.tool == "request_user_input_async",
        },
    );
}

fn clear_asks(thread: &str, include_async: bool) {
    let closed: Vec<_> = state()
        .asks
        .extract_if(|_, ask| ask.thread == thread && (include_async || !ask.survives_turn))
        .map(|(_, ask)| ask.approval_id)
        .collect();
    for id in closed {
        crate::approvals::close_owned(&id);
    }
}

fn hold_with_cwd(thread: &str, cwd: Option<&Path>) {
    {
        let mut st = state();
        st.threads
            .entry(thread.to_owned())
            .or_insert_with(Thread::new)
            .last_used = Instant::now();
        st.empty_since = None;
    }
    match registry::get(&key(CODEX, thread)) {
        Some(r) if r.state.live() => registry::touch(&r.key),
        _ => {
            let mut rec = Record::new(CODEX, thread, Role::Thread).with_cwd(cwd);
            rec.host = Some(CODEX_SERVER.to_owned());
            rec.state = registry::State::Idle;
            registry::put(rec);
        }
    }
    registry::touch(CODEX_SERVER);
}

/// Hold a thread just opened, as Codex's answer describes it. Only what the answer says
/// counts: a thread the server still had open may keep another policy than was asked for.
fn hold_opened(thread: &str, opened: &Value, cwd: Option<&Path>) {
    hold_with_cwd(thread, str_at(opened, "/thread/cwd").map(Path::new).or(cwd));
    let mut st = state();
    let Some(t) = st.threads.get_mut(thread) else {
        return;
    };
    if str_at(opened, "/sandbox/type") == Some("workspaceWrite") {
        t.workspace = opened.get("sandbox").cloned();
        t.applied.sandbox = Some(WORKSPACE_WRITE.into());
    }
    // `null` is standard speed; an older Codex leaves the field out.
    t.applied.service_tier = match opened.get("serviceTier") {
        Some(Value::Null) => Some(String::new()),
        Some(Value::String(tier)) => Some(tier.clone()),
        _ => None,
    };
}

/// The workspace-write policy of a `config/read` answer: only what the config says.
fn config_workspace(answer: &Value) -> Option<Value> {
    let own = answer
        .pointer("/config/sandbox_workspace_write")?
        .as_object()?;
    let mut policy = json!({ "type": "workspaceWrite" });
    for (name, key) in [
        ("networkAccess", "network_access"),
        ("excludeTmpdirEnvVar", "exclude_tmpdir_env_var"),
        ("excludeSlashTmp", "exclude_slash_tmp"),
    ] {
        if let Some(value) = own.get(key).filter(|v| v.is_boolean()) {
            policy[name] = value.clone();
        }
    }
    if let Some(roots) = own.get("writable_roots").and_then(Value::as_array) {
        // Codex refuses a turn with a folder that is not absolute.
        policy["writableRoots"] = roots
            .iter()
            .filter(|r| r.as_str().is_some_and(|r| Path::new(r).is_absolute()))
            .cloned()
            .collect();
    }
    Some(policy)
}

/// Before a turn switches `thread` to workspace-write: what the user's config adds to it
/// in the thread's folder, unless known. Without an answer the narrow policy goes out.
async fn learn_workspace(thread: &str, sandbox: Option<&str>, cwd: Option<&str>) {
    let Some(cwd) = cwd.filter(|_| sandbox == Some(WORKSPACE_WRITE)) else {
        return;
    };
    let unknown = state()
        .threads
        .get(thread)
        .is_some_and(|t| t.workspace.is_none() && t.applied.sandbox.as_deref() != sandbox);
    if !unknown {
        return;
    }
    let params = json!({ "cwd": cwd, "includeLayers": false, "excludeOrigins": true });
    match request("config/read", params, None, CONFIG_TIMEOUT).await {
        Ok(answer) => {
            if let Some(t) = state().threads.get_mut(thread) {
                t.workspace = config_workspace(&answer);
            }
        }
        Err(e) => tracing::debug!(thread, error = ?e, "codex config not read"),
    }
}

#[cfg(test)]
fn hold(thread: &str) {
    hold_with_cwd(thread, None);
}

fn holds(thread: &str) -> bool {
    state().threads.contains_key(thread)
}

/// `thread/resume`, unarchiving first when Codex says the thread is archived.
async fn resume(thread: &str, cwd: Option<&Path>, choice: &Choice) -> Result<Value, String> {
    let params = open_params(Some(thread), cwd, choice);
    let opened = match open_thread("thread/resume", params.clone()).await {
        Err(CallError::Rpc(e)) if e.contains("is archived") => {
            let _ = request(
                "thread/unarchive",
                json!({ "threadId": thread }),
                None,
                REQUEST_TIMEOUT,
            )
            .await;
            open_thread("thread/resume", params).await?
        }
        other => other?,
    };
    match str_at(&opened, "/thread/id") {
        Some(id) if id == thread => Ok(opened),
        Some(id) => Err(format!("codex app-server resumed {id} instead of {thread}")),
        None => Err("codex app-server did not name the thread it opened".into()),
    }
}

/// How a message reaches a thread.
#[derive(Debug, PartialEq)]
enum Plan {
    /// Join the running turn.
    Steer(String),
    /// Wait for the running turn to end (it runs with another model / effort / tier,
    /// or messages already wait).
    Queue,
    /// A new turn.
    Start,
}

/// Steer only a running turn that was not interrupted and runs with what the
/// message asks for.
/// Follows Orca (stablyai/orca, MIT): src/main/codex/structured/turns/codex-structured-turn-start.ts
fn plan(t: &Thread, choice: &Choice) -> Plan {
    if t.compacting {
        return Plan::Queue;
    }
    let running = t
        .turn
        .clone()
        .filter(|id| t.aborted.as_deref() != Some(id.as_str()));
    let busy = running.is_some() || t.starting > 0 || t.unsure;
    // A `turn/start` on its way (or left unanswered) and no turn known yet: another
    // start would race it, and a late refusal of the first could no longer settle
    // the thread. The message waits for that turn's end.
    // One nobody waits for any more (a deleted schedule) holds nothing up.
    let behind = |q: &Queued| !q.2.as_ref().is_some_and(|told| told.is_closed());
    let queued = t.queued.iter().any(behind);
    if busy && (running.is_none() || queued || choice_differs(choice, &t.applied)) {
        return Plan::Queue;
    }
    match running {
        Some(id) => Plan::Steer(id),
        None => Plan::Start,
    }
}

/// Start a turn, join the running one with `turn/steer`, or queue the message
/// behind it. A failure tells a refused message from one Codex may still have taken.
async fn try_turn(thread: &str, prompt: &str, choice: &Choice) -> Result<(), StartFailed> {
    let plan = {
        let mut st = state();
        match st.threads.get_mut(thread) {
            None => Plan::Start,
            Some(t) => {
                let p = plan(t, choice);
                match &p {
                    Plan::Queue => {
                        t.queued
                            .push_back((prompt.to_owned(), choice.clone(), told()));
                    }
                    // An interrupted turn still ending is not what runs any more.
                    Plan::Start if t.turn.is_some() && t.turn == t.aborted => t.turn = None,
                    _ => {}
                }
                p
            }
        }
    };
    let turn_id = match plan {
        Plan::Queue => {
            set_busy(CODEX, thread, true);
            return Ok(());
        }
        Plan::Start => {
            tell(start_turn(thread, prompt, choice, true, None).await?);
            return Ok(());
        }
        Plan::Steer(id) => id,
    };
    clear_error(CODEX, thread);
    live::sent(CODEX, thread, prompt);
    match request(
        "turn/steer",
        steer_params(thread, &turn_id, prompt),
        Some(thread),
        REQUEST_TIMEOUT,
    )
    .await
    {
        Ok(_) => Ok(()),
        // Refused (that turn just ended): a new turn instead.
        // Follows Orca (stablyai/orca, MIT): src/main/codex/structured/turns/codex-structured-turn-steer.ts
        Err(CallError::Rpc(_)) => {
            tell(start_turn(thread, prompt, choice, false, None).await?);
            Ok(())
        }
        // No answer: Codex may have taken it, so it is not sent again; the turn's
        // own notifications settle the thread.
        Err(CallError::Timeout(e)) => {
            tracing::warn!(thread, "codex turn/steer unanswered: {e}");
            tell(false);
            Ok(())
        }
        // The reader ended the thread's live view.
        Err(
            e @ (CallError::Gone(_)
            | CallError::NotSent(_)
            | CallError::ThreadClosed
            | CallError::Congested),
        ) => Err(e.into()),
    }
}

/// `turn/start` with the message (`show`: not yet in the live view; `queued`: it comes
/// from the queue, where its start was counted, and who waits to hear of it). `false`: nothing says Codex took it.
async fn start_turn(
    thread: &str,
    prompt: &str,
    choice: &Choice,
    show: bool,
    queued: Option<&Told>,
) -> Result<bool, StartFailed> {
    let reserved = queued.is_some();
    if show {
        live::sent(CODEX, thread, prompt);
    } else {
        live::still_sending(CODEX, thread, prompt);
    }
    set_busy(CODEX, thread, true);
    let known = {
        let mut st = state();
        let t = st.threads.get_mut(thread);
        if let Some(t) = t {
            t.starting += u32::from(!reserved);
            [t.turn.clone(), t.aborted.clone(), t.ended.back().cloned()]
        } else {
            Default::default()
        }
    };
    let cwd = registry::get(&key(CODEX, thread)).and_then(|r| r.cwd);
    // A held thread records the actual app-server cwd when it opens. Without
    // it, decline a snapshot instead of guessing or scanning unrelated logs.
    let checkpoint = crate::checkpoint::begin(cwd.as_deref().map(Path::new), prompt).await;
    let sandbox = if reserved {
        queued_choice(choice, &crate::sessions::perm::get(CODEX, thread)).sandbox
    } else {
        choice.sandbox.clone()
    };
    learn_workspace(thread, sandbox.as_deref(), cwd.as_deref()).await;
    // Read again: the permissions may have changed while Codex was asked.
    let refreshed;
    let choice = if reserved {
        refreshed = queued_choice(choice, &crate::sessions::perm::get(CODEX, thread));
        &refreshed
    } else {
        choice
    };
    let forgotten =
        crate::sessions::check_wanted().is_err() || queued.is_some_and(|told| !goes(told));
    let r = if forgotten {
        // Taken back since it left the queue or was asked for; nothing of it went out.
        if let Some(t) = state().threads.get_mut(thread) {
            t.starting = t.starting.saturating_sub(1);
        }
        Err(CallError::Rpc(
            "Not sent: the schedule of this message was deleted, turned off or changed.".into(),
        ))
    } else {
        clear_error(CODEX, thread);
        let mut params = turn_params(thread, prompt, choice);
        if let Some(t) = state().threads.get(thread) {
            t.trim_params(choice, &mut params);
        }
        request("turn/start", params, Some(thread), REQUEST_TIMEOUT).await
    };
    if matches!(r, Ok(_) | Err(CallError::Timeout(_)))
        && let Some(t) = state().threads.get_mut(thread)
    {
        merge_choice(&mut t.applied, choice);
    }
    if matches!(r, Ok(_) | Err(CallError::Timeout(_))) {
        checkpoint.finish(CODEX, thread).await;
    }
    match r {
        Ok(_) => Ok(true),
        // No answer: the turn may be running; its notifications (or the thread
        // going idle) settle it (`call` noted the thread unsure).
        Err(CallError::Timeout(e)) => {
            tracing::warn!(thread, "codex turn/start unanswered: {e}");
            // A turn that began since then is this message's, whatever became of the answer.
            Ok(state().threads.get(thread).is_some_and(|t| {
                [t.turn.as_ref(), t.ended.back()]
                    .into_iter()
                    .flatten()
                    .any(|turn| !known.iter().flatten().any(|k| k == turn))
            }))
        }
        // A later send may have resumed the same thread since the reader closed it.
        Err(e @ CallError::ThreadClosed) => Err(e.into()),
        Err(e) => {
            let refused = matches!(e, CallError::Rpc(_) | CallError::Congested);
            let uncertain = !refused && !matches!(e, CallError::NotSent(_));
            let e = String::from(e);
            // A refused start has no turn/completed to release the next message.
            let next = if refused {
                state()
                    .threads
                    .get_mut(thread)
                    .filter(|t| t.turn.is_none() && t.starting == 0 && !t.unsure)
                    .and_then(Thread::take_next)
            } else {
                None
            };
            // Another turn of the thread may still run: it keeps its busy state.
            let other = state().threads.get(thread).is_some_and(Thread::active);
            if next.is_none() && !other {
                set_busy(CODEX, thread, false);
                live::ended(CODEX, thread);
            }
            if !forgotten || !reserved {
                set_error(CODEX, thread, &e);
            }
            start_queued(thread, next);
            Err(StartFailed {
                message: e,
                uncertain,
                stopped: false,
            })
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
) -> Result<String, StartFailed> {
    let _opening = (fork || !holds(thread)).then(Opening::begin);
    let _ops = OPS.read().await;
    ensure(bin).await?;
    let mut opened = None;
    let target = if fork {
        let r = open_thread("thread/fork", open_params(Some(thread), cwd, choice))
            .await
            .map_err(not_sent)?;
        let id = str_at(&r, "/thread/id")
            .ok_or("codex app-server did not name the fork")?
            .to_owned();
        opened = Some(r);
        id
    } else {
        if !holds(thread) {
            opened = Some(resume(thread, cwd, choice).await?);
        }
        thread.to_owned()
    };
    if fork && target == thread {
        return Err("Codex did not return a new thread for the fork".into());
    }
    match &opened {
        Some(opened) => hold_opened(&target, opened, cwd),
        None => hold_with_cwd(&target, cwd),
    }
    // Resuming took a while: the schedule may have been deleted.
    crate::sessions::check_wanted()?;
    try_turn(&target, prompt, choice).await?;
    Ok(target)
}

/// Branch Codex thread `thread` after turn `last_turn` (a rewind: the turns after it
/// are left out of the branch) and send `prompt` there. Returns the branch's id.
pub async fn send_fork_at(
    bin: &Path,
    cwd: Option<&Path>,
    thread: &str,
    last_turn: &str,
    prompt: &str,
    choice: &Choice,
) -> Result<String, StartFailed> {
    let _opening = Opening::begin();
    let _ops = OPS.read().await;
    ensure(bin).await?;
    let mut params = open_params(Some(thread), cwd, choice);
    params["lastTurnId"] = json!(last_turn);
    let r = open_thread("thread/fork", params).await.map_err(not_sent)?;
    let target = str_at(&r, "/thread/id")
        .ok_or("codex app-server did not name the fork")?
        .to_owned();
    if target == thread {
        return Err("Codex did not return a new thread for the fork".into());
    }
    hold_opened(&target, &r, cwd);
    try_turn(&target, prompt, choice).await?;
    Ok(target)
}

/// Start a new Codex thread in `cwd` and send it `prompt`. Returns its id.
pub async fn start(
    bin: &Path,
    cwd: &Path,
    prompt: &str,
    choice: &Choice,
    picks: &crate::sessions::perm::Picks,
) -> Result<String, StartFailed> {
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
) -> Result<String, StartFailed> {
    let _opening = Opening::begin();
    let _ops = OPS.read().await;
    ensure(bin).await?;
    let mut params = open_params(None, Some(cwd), choice);
    if let Some(m) = &choice.model {
        params["model"] = json!(m);
    }
    let r = open_thread("thread/start", params)
        .await
        .map_err(not_sent)?;
    let id = str_at(&r, "/thread/id")
        .ok_or("codex app-server did not name the thread it started")?
        .to_owned();
    crate::sessions::perm::initialize(CODEX, &id, picks).await?;
    bind(&id)?;
    hold_opened(&id, &r, Some(cwd));
    // Opening the thread took a while: the schedule may have been deleted.
    crate::sessions::check_wanted()?;
    if let Some(command) = crate::sessions::GoalCommand::for_new_session(prompt)? {
        request_goal(&id, &command).await?;
    } else {
        try_turn(&id, prompt, choice).await?;
    }
    Ok(id)
}

/// Interrupt the turn running in an owned thread; the messages queued behind it are
/// cancelled with it (as Claude's interrupt cancels its queue), so none starts once
/// the stopped turn ends. `false` when nothing of ours runs or Codex refused (the
/// error is noted on the thread and the queue kept).
/// Follows Orca (stablyai/orca, MIT): src/main/native-chat/agent-session-journal/queued-messages/queued-message-pause.ts
#[cfg(all(test, unix))]
async fn stop(thread: &str) -> bool {
    stop_result(thread).await == super::StopResult::Stopped
}

pub(super) async fn stop_result(thread: &str) -> super::StopResult {
    use super::StopResult::*;
    // A turn being started, also that of a summary, has no id yet (its `turn/start` reply
    // or `turn/started` names it): wait a little for it rather than refuse the stop.
    let deadline = Instant::now() + STOP_WAIT;
    loop {
        let waiting = state()
            .threads
            .get(thread)
            .is_some_and(|t| t.turn.is_none() && (t.compacting || t.starting > 0));
        if !waiting || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Taken before the interrupt goes out: its turn may end before the reply is read.
    let taken = state().threads.get_mut(thread).map(|t| {
        let queued = std::mem::take(&mut t.queued);
        match t.turn.clone() {
            Some(turn) => Ok((turn, queued)),
            None => Err((t.unsure && t.starting == 0 && !t.compacting, queued)),
        }
    });
    let (turn_id, queued) = match taken {
        None => return NotOwned,
        Some(Ok(running)) => running,
        // A `turn/start` went unanswered and no turn ever showed up: nothing can be
        // interrupted, so settle the thread here instead of leaving it running. A
        // turn that shows up after all reports itself and can be stopped then.
        Some(Err((true, queued))) => {
            stopped(queued);
            if let Ok(mut g) = run_tracker().lock() {
                g.cancelled.insert(key(CODEX, thread), true);
            }
            finish(thread, None, None, true);
            return Stopped;
        }
        Some(Err((false, queued))) => {
            if let Some(t) = state().threads.get_mut(thread) {
                for m in queued.into_iter().rev() {
                    t.queued.push_front(m);
                }
            }
            return Failed;
        }
    };
    if let Ok(mut g) = run_tracker().lock() {
        g.cancelled.insert(key(CODEX, thread), true);
    }
    match request(
        "turn/interrupt",
        json!({ "threadId": thread, "turnId": turn_id }),
        Some(thread),
        REQUEST_TIMEOUT,
    )
    .await
    {
        Ok(_) => {
            stopped(queued);
            // Acknowledged: the turn takes no steer while its end is on the way, so
            // a message sent now starts a new turn.
            // Follows Orca (stablyai/orca, MIT): src/main/codex/structured/turns/codex-structured-turn-cancellation.ts
            if let Some(t) = state().threads.get_mut(thread)
                && t.turn.as_deref() == Some(turn_id.as_str())
            {
                t.aborted = Some(turn_id);
                // A late acknowledgement can arrive after the next turn started.
                set_busy(CODEX, thread, false);
            }
            Stopped
        }
        Err(CallError::ThreadClosed) => {
            stopped(queued);
            Failed
        }
        Err(e) => {
            if let Ok(mut g) = run_tracker().lock() {
                g.cancelled.remove(&key(CODEX, thread));
            }
            // Not stopped: what waited still goes, ahead of anything queued since.
            let next = state().threads.get_mut(thread).and_then(|t| {
                for m in queued.into_iter().rev() {
                    t.queued.push_front(m);
                }
                // The turn ended meanwhile: no end is left to release them.
                (t.turn.is_none() && t.starting == 0 && !t.unsure)
                    .then(|| t.take_next())
                    .flatten()
            });
            start_queued(thread, next);
            let e = String::from(e);
            tracing::warn!(thread, "codex turn/interrupt failed: {e}");
            set_error(CODEX, thread, &format!("Could not stop the turn: {e}"));
            Failed
        }
    }
}

/// End the shared server (cap, or nothing held for a long while).
pub async fn shutdown() {
    if let Some(pid) = close().await {
        wait_for_exit(pid).await;
    }
}

/// Give the reader time to reap the child and release its registry slot.
async fn wait_for_exit(pid: u32) -> bool {
    tokio::time::timeout(Duration::from_secs(1), async {
        while registry::get(CODEX_SERVER).is_some_and(|r| r.pid == Some(pid)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

pub(crate) async fn switch_account(id: Option<uuid::Uuid>) -> Result<(), String> {
    switch_when_idle(|| crate::gpt_accounts::select(id)).await
}

pub(crate) async fn switch_when_idle(
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let _launch = crate::gpt_accounts::NATIVE_LAUNCH.lock().await;
    if crate::terminal::has_native_codex() {
        return Err("quota_account_native_open".into());
    }
    let _ops = OPS.write().await;
    let busy = {
        let st = state();
        !st.asks.is_empty()
            || !st.pending.is_empty()
            || !st.late_open.is_empty()
            || st.threads.iter().any(|(id, t)| {
                t.active() || t.goal_active || crate::approvals::waiting("codex", id)
            })
    };
    if busy {
        return Err("Wait for active Codex work to finish before changing the GPT account.".into());
    }
    save()?;
    if CONN.lock().await.is_some() {
        shutdown().await;
    }
    Ok(())
}

/// Close the shared server only when nothing would be cut off: no send or sweep in
/// progress, the server done with its handshake, no turn running or starting in any
/// thread, no message queued and nothing asked. Returns whether it closed.
/// Goes on by itself between turns.
pub(super) fn has_goal(thread: &str) -> bool {
    state().threads.get(thread).is_some_and(|t| t.goal_active)
}

pub(super) async fn close_if_idle() -> bool {
    let Ok(_ops) = OPS.try_write() else {
        return false;
    };
    // `ensure` holds the connection lock until `initialize` is answered.
    let Ok(mut conn) = CONN.try_lock() else {
        return false;
    };
    if conn.is_none() {
        return false;
    }
    let busy = {
        let st = state();
        !st.asks.is_empty()
            || st.threads.iter().any(|(id, t)| {
                t.active() || t.goal_active || crate::approvals::waiting("codex", id)
            })
    };
    if busy {
        return false;
    }
    let Some(pid) = forget(conn.take()).await else {
        return false;
    };
    drop(conn);
    wait_for_exit(pid).await
}

/// Forget the shared server and its threads and SIGTERM it (the app-server's own
/// way to stop). Returns its pid to wait for.
/// A handshake in progress holds the connection lock (up to its 30-second
/// timeout): after a moment the server it started is ended without it, so a slow
/// `initialize` never holds up the app's shutdown.
pub(super) async fn close() -> Option<u32> {
    match tokio::time::timeout(Duration::from_millis(500), CONN.lock()).await {
        Ok(mut conn) => forget(conn.take()).await,
        Err(_) => {
            let pid = registry::get(CODEX_SERVER).and_then(|r| r.pid);
            // Ends the handshake's wait too (`ensure` then gives up on it).
            forget(None).await;
            let pid = pid?;
            terminate(pid).await;
            registry::evicting(CODEX_SERVER, pid);
            Some(pid)
        }
    }
}

async fn forget(conn: Option<Conn>) -> Option<u32> {
    let threads: Vec<String> = {
        let _frame = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
        let mut st = state();
        st.generation += 1;
        st.pending.clear();
        st.asks.clear();
        st.files.clear();
        st.late.clear();
        st.late_open.clear();
        st.late_steer.clear();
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
    // The reader releases this slot after waiting on the child.
    registry::evicting(CODEX_SERVER, pid);
    terminate(pid).await;
    Some(pid)
}

#[cfg(test)]
mod tests {
    #[test]
    fn runtime_account_must_match_the_selected_login() {
        let mut response =
            serde_json::json!({"account":{"type":"chatgpt","email":"Selected@example.invalid"}});
        assert!(super::confirmed_account(&response, Some("other@example.invalid")).is_err());
        assert!(super::confirmed_account(&response, Some("selected@example.invalid")).is_ok());
        response["account"]["type"] = serde_json::json!("apiKey");
        assert!(super::confirmed_account(&response, None).is_err());
        assert!(super::confirmed_account(&serde_json::Value::Null, None).is_err());
    }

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
        let route = &v["params"]["additionalContext"]["seeagents.delegation"];
        assert_eq!(route["kind"], "application");
        assert!(
            route["value"]
                .as_str()
                .unwrap()
                .contains("seeagents delegate --to claude")
        );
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
            ..Choice::default()
        };
        let p = turn_params("t", "x", &c);
        assert_eq!(p["model"], "gpt-5.5");
        assert_eq!(p["effort"], "high");
        assert_eq!(p["serviceTier"], "priority");
        // Nothing picked: the thread's own policy stays.
        assert!(p.get("approvalPolicy").is_none());
        assert!(p.get("sandboxPolicy").is_none());
        let s = steer_params("t", "turn-1", "y");
        assert_eq!(s["expectedTurnId"], "turn-1");
        assert_eq!(s["input"][0]["text"], "y");
    }

    #[test]
    fn threads_open_asking_for_approval() {
        let r = open_params(Some("t"), Some(Path::new("/w")), &Choice::default());
        assert_eq!(r["approvalPolicy"], "on-request");
        assert_eq!(r["threadId"], "t");
        assert_eq!(r["excludeTurns"], true);
        assert_eq!(r["cwd"], "/w");
        assert!(r.get("model").is_none());
        let s = open_params(None, None, &Choice::default());
        for p in [&r, &s] {
            assert_eq!(
                p["config"]["features.default_mode_request_user_input"],
                true
            );
        }
        assert_eq!(s["approvalPolicy"], "on-request");
        assert_eq!(s["threadSource"], "user");
        assert!(s.get("threadId").is_none());
        assert!(s.get("sandbox").is_none());
        assert!(s.get("approvalsReviewer").is_none());
    }

    #[test]
    fn permission_picks_reach_threads_and_turns() {
        let policy = |picks: &[(&str, &str)]| {
            let picks: crate::sessions::perm::Picks = picks
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect();
            let c = crate::sessions::perm::codex_policy(&picks);
            Choice {
                approval: c.approval,
                reviewer: c.reviewer,
                sandbox: c.sandbox,
                ..Choice::default()
            }
        };
        let full = policy(&[("approval", "never"), ("sandbox", "danger-full-access")]);
        let open = open_params(Some("t"), None, &full);
        assert_eq!(open["approvalPolicy"], "never");
        assert_eq!(open["approvalsReviewer"], "user");
        assert_eq!(open["sandbox"], "danger-full-access");
        let turn = turn_params("t", "x", &full);
        assert_eq!(turn["approvalPolicy"], "never");
        assert_eq!(turn["sandboxPolicy"], json!({ "type": "dangerFullAccess" }));

        let review = policy(&[("approval", "auto-review"), ("sandbox", "workspace-write")]);
        let turn = turn_params("t", "x", &review);
        assert_eq!(turn["approvalPolicy"], "on-request");
        assert_eq!(turn["approvalsReviewer"], "auto_review");
        assert_eq!(turn["sandboxPolicy"], json!({ "type": "workspaceWrite" }));

        let strict = policy(&[("approval", "untrusted"), ("sandbox", "read-only")]);
        assert_eq!(
            turn_params("t", "x", &strict)["approvalPolicy"],
            "untrusted"
        );
        assert_eq!(
            turn_params("t", "x", &strict)["sandboxPolicy"],
            json!({ "type": "readOnly" })
        );
        // A running turn keeps its policy: a new one waits for the next turn.
        assert!(choice_differs(&strict, &review));
        let mut applied = review.clone();
        merge_choice(&mut applied, &strict);
        assert_eq!(applied.sandbox.as_deref(), Some("read-only"));
        assert!(!choice_differs(&Choice::default(), &applied));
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
        assert_eq!(
            file.kind,
            AskKind::FileChange {
                allow_always: false
            }
        );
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
    fn session_approval_requires_provider_support() {
        use crate::approvals::{Decision, Reply};
        let reply = Reply {
            decision: Decision::AllowAlways,
            answers: None,
        };
        let method = "item/commandExecution/requestApproval";
        let mut params = json!({"threadId":"t","turnId":"u","command":"cat notes.txt",
            "availableDecisions":["accept","acceptForSession","decline"]});
        let ask = codex_ask(method, &params, None).unwrap();
        assert_eq!(
            codex_reply(&ask.kind, &reply),
            json!({"decision":"acceptForSession"})
        );
        params["kind"] = json!("humanCommand");
        let ask = codex_ask(method, &params, None).unwrap();
        assert_eq!(
            codex_reply(&ask.kind, &reply),
            json!({"decision":"decline"})
        );
        params.as_object_mut().unwrap().remove("kind");
        params["availableDecisions"] = json!(["accept", "decline"]);
        let ask = codex_ask(method, &params, None).unwrap();
        assert_eq!(
            codex_reply(&ask.kind, &reply),
            json!({"decision":"decline"})
        );

        let method = "item/fileChange/requestApproval";
        let params = json!({"threadId":"t", "turnId":"u", "grantRoot":"/workspace/docs"});
        let ask = codex_ask(method, &params, Some("notes.txt")).unwrap();
        assert!(ask.detail.contains("/workspace/docs"));
        assert_eq!(
            codex_reply(&ask.kind, &reply),
            json!({"decision":"acceptForSession"})
        );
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
                turn: Some("u".into()),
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
                turn: Some("u".into()),
                error: Some("limit".into())
            })
        );
        assert_eq!(
            turn_event("item/started", &json!({ "threadId": "t" })),
            None
        );
    }

    #[test]
    fn mcp_tool_call_elicitations_become_approvals() {
        use crate::approvals::{Decision, Reply};
        let p = json!({ "threadId": "t1", "turnId": "u", "serverName": "github",
            "mode": "form", "message": "Allow the github MCP server to run tool \"create_issue\"?",
            "requestedSchema": { "type": "object", "properties": {} },
            "_meta": { "codex_approval_kind": "mcp_tool_call", "persist": ["session"] } });
        let ask = codex_ask("mcpServer/elicitation/request", &p, None).unwrap();
        assert_eq!(ask.kind, AskKind::McpTool);
        assert_eq!(ask.thread, "t1");
        assert!(ask.detail.contains("create_issue") && ask.detail.contains("github"));
        let allow = Reply {
            decision: Decision::Allow,
            answers: None,
        };
        let deny = Reply {
            decision: Decision::Deny,
            answers: None,
        };
        assert_eq!(
            codex_reply(&ask.kind, &allow),
            json!({ "action": "accept", "content": null, "_meta": null })
        );
        assert_eq!(
            codex_reply(&ask.kind, &deny),
            json!({ "action": "cancel", "content": null,
                "_meta": { "codex_approval_cancellation_reason": "user" } })
        );
        // No schema at all is still an approval.
        let mut bare = p.clone();
        bare.as_object_mut().unwrap().remove("requestedSchema");
        bare.as_object_mut().unwrap().remove("mode");
        assert!(mcp_tool_approval(&bare));
        // No turn, a real form, another mode or another kind: the safe decline.
        let mut no_turn = p.clone();
        no_turn["turnId"] = Value::Null;
        let mut form = p.clone();
        form["requestedSchema"]["properties"] = json!({ "name": { "type": "string" } });
        let mut url = p.clone();
        url["mode"] = json!("url");
        let mut other = p.clone();
        other["_meta"]["codex_approval_kind"] = json!("something");
        for q in [no_turn, form, url, other] {
            assert!(codex_ask("mcpServer/elicitation/request", &q, None).is_none());
            let (r, _) = answer("mcpServer/elicitation/request", &q);
            assert_eq!(r.unwrap()["action"], "decline");
        }
    }

    #[test]
    fn thread_ends_are_recognised() {
        let idle = json!({ "threadId": "t", "status": { "type": "idle" } });
        assert_eq!(
            turn_event("thread/status/changed", &idle),
            Some(TurnEvent::Stopped {
                thread: "t".into(),
                error: None
            })
        );
        let broken = json!({ "threadId": "t", "status": { "type": "systemError" } });
        assert!(matches!(
            turn_event("thread/status/changed", &broken),
            Some(TurnEvent::Stopped { error: Some(_), .. })
        ));
        for status in [
            json!({ "type": "active", "activeFlags": [] }),
            json!({ "type": "notLoaded" }),
        ] {
            let p = json!({ "threadId": "t", "status": status });
            assert_eq!(turn_event("thread/status/changed", &p), None);
        }
        let err = |retry: bool| {
            json!({ "threadId": "t", "turnId": "u", "willRetry": retry,
                "error": { "message": "usage limit reached" } })
        };
        assert_eq!(
            turn_event("error", &err(false)),
            Some(TurnEvent::Failed {
                thread: "t".into(),
                turn: "u".into(),
                error: "usage limit reached".into()
            })
        );
        assert_eq!(turn_event("error", &err(true)), None);
        assert_eq!(
            turn_event("thread/closed", &json!({ "threadId": "t" })),
            Some(TurnEvent::Closed { thread: "t".into() })
        );
        assert_eq!(
            turn_event(
                "turn/completed",
                &json!({ "threadId": "t", "turn": { "id": "u", "status": "interrupted" } })
            ),
            Some(TurnEvent::Completed {
                thread: "t".into(),
                turn: Some("u".into()),
                error: None
            })
        );
    }

    #[test]
    fn idle_ends_only_turns_without_their_own_end() {
        let mut t = Thread::new();
        assert!(!stopped_ends(&t, false), "nothing runs");
        t.compacting = true;
        assert!(stopped_ends(&t, true));
        assert!(stopped_ends(&t, false));
        t.compacting = false;
        t.unsure = true;
        assert!(stopped_ends(&t, false), "a turn/start went unanswered");
        t.unsure = false;
        t.running("u");
        assert!(
            stopped_ends(&t, false),
            "never opened: no turn/completed comes"
        );
        t.opened = Some("u".into());
        assert!(
            !stopped_ends(&t, false),
            "turn/completed follows with its error"
        );
        assert!(stopped_ends(&t, true));
    }

    #[test]
    fn old_turn_notifications_do_not_touch_a_new_turn() {
        let mut t = Thread::new();
        t.running("old");
        assert!(t.settle(Some("old")));
        assert!(
            t.accepts_live("old", true),
            "idle final item may repair its record"
        );
        assert!(!t.accepts_live("old", false));
        t.starting = 1;
        assert!(!t.accepts_live("old", true));
        t.running("new");
        assert!(!t.accepts_live("old", true));
        assert!(!t.accepts_live("old", false));
        assert!(t.accepts_live("new", false));
    }

    #[test]
    fn turn_ends_settle_once_and_late_replies_are_ignored() {
        let mut t = Thread::new();
        t.running("u1");
        assert!(t.settle(Some("u1")));
        assert_eq!(t.turn, None);
        // A second end of the same turn (error, then turn/completed) changes nothing.
        t.running("u2");
        assert!(!t.settle(Some("u1")));
        assert_eq!(t.turn.as_deref(), Some("u2"));
        assert!(t.settle(Some("u2")));
        // A turn/start reply read after its turn ended does not mark it running.
        t.running("u2");
        assert_eq!(t.turn, None);
        // The memory stays bounded.
        for i in 0..40 {
            t.settle(Some(&format!("x{i}")));
        }
        assert_eq!(t.ended.len(), ENDED_KEPT);
    }

    #[test]
    fn interrupted_turns_are_not_steered() {
        let mut t = Thread::new();
        t.running("u1");
        assert_eq!(plan(&t, &Choice::default()), Plan::Steer("u1".into()));
        t.aborted = Some("u1".into());
        assert_eq!(plan(&t, &Choice::default()), Plan::Start);
        // The new turn is being started when the interrupted one ends: that end
        // leaves the new turn alone.
        t.turn = None;
        t.starting = 1;
        assert!(!t.settle(Some("u1")));
        assert_eq!(t.aborted, None);
        t.starting = 0;
        t.running("u2");
        assert!(t.settle(Some("u2")));
        // Or it ends after the new turn's reply.
        let mut t = Thread::new();
        t.running("u1");
        t.aborted = Some("u1".into());
        t.turn = None;
        t.running("u2");
        assert!(!t.settle(Some("u1")));
        assert_eq!(t.turn.as_deref(), Some("u2"));
    }

    #[test]
    fn a_changed_choice_waits_for_a_new_turn() {
        let mut t = Thread::new();
        merge_choice(
            &mut t.applied,
            &Choice {
                model: Some("gpt-5.5".into()),
                effort: Some("high".into()),
                ..Choice::default()
            },
        );
        t.running("u1");
        let same = Choice {
            model: Some("gpt-5.5".into()),
            ..Choice::default()
        };
        assert_eq!(plan(&t, &same), Plan::Steer("u1".into()));
        assert_eq!(plan(&t, &Choice::default()), Plan::Steer("u1".into()));
        let other = Choice {
            effort: Some("low".into()),
            ..Choice::default()
        };
        assert!(choice_differs(&other, &t.applied));
        assert_eq!(plan(&t, &other), Plan::Queue);
        let fast = Choice {
            service_tier: Some("priority".into()),
            ..Choice::default()
        };
        assert_eq!(plan(&t, &fast), Plan::Queue);
        // Once something waits, later messages wait behind it.
        t.queued.push_back(("x".into(), other.clone(), None));
        assert_eq!(plan(&t, &same), Plan::Queue);
        assert!(t.active());
        // Nothing running: a new turn whatever the choice.
        let mut idle = Thread::new();
        idle.applied = t.applied.clone();
        assert_eq!(plan(&idle, &other), Plan::Start);
        merge_choice(&mut idle.applied, &other);
        assert_eq!(idle.applied.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(idle.applied.effort.as_deref(), Some("low"));
    }

    #[test]
    fn a_start_on_its_way_holds_back_the_next_message() {
        let mut t = Thread::new();
        t.starting = 1;
        assert_eq!(plan(&t, &Choice::default()), Plan::Queue);
        t.starting = 0;
        t.unsure = true;
        assert_eq!(plan(&t, &Choice::default()), Plan::Queue);
        t.unsure = false;
        assert_eq!(plan(&t, &Choice::default()), Plan::Start);
    }

    #[test]
    fn a_message_is_either_sent_or_taken_back() {
        let (told, later) = teller();
        let told = Some(told);
        assert!(goes(&told));
        assert!(!later.1.take_back(), "it is on its way");
        let (told, later) = teller();
        assert!(later.1.take_back());
        assert!(!goes(&Some(told)));
        // Never answered: it may have been taken.
        let (told, later) = teller();
        let _ = told.send(heard(false));
        assert!(!later.1.take_back());
        assert!(goes(&None));
    }

    #[test]
    fn a_message_of_a_deleted_schedule_leaves_the_queue_unsent() {
        let mut t = Thread::new();
        let (gone, _) = teller();
        let (taken, later) = teller();
        assert!(later.1.take_back());
        let (told, _waiting) = teller();
        for (text, told) in [
            ("gone", Some(gone)),
            ("taken back", Some(taken)),
            ("kept", Some(told)),
            ("typed", None),
        ] {
            t.queued.push_back((text.into(), Choice::default(), told));
        }
        assert_eq!(t.take_next().unwrap().0, "kept");
        assert_eq!(t.take_next().unwrap().0, "typed");
        assert!(t.take_next().is_none());
        assert_eq!(t.starting, 2);
    }

    #[test]
    fn queued_turn_uses_current_permissions_and_original_model_settings() {
        let choice = Choice {
            approval: Some("never".into()),
            reviewer: Some("auto_review".into()),
            sandbox: Some("danger-full-access".into()),
            model: Some("model-b".into()),
            effort: Some("high".into()),
            service_tier: Some("fast".into()),
        };
        let picks = [
            ("approval".into(), "untrusted".into()),
            ("sandbox".into(), "read-only".into()),
        ]
        .into_iter()
        .collect();
        let params = turn_params("thread", "next", &queued_choice(&choice, &picks));
        assert_eq!(params["sandboxPolicy"]["type"], "readOnly");
        assert_eq!(params["approvalPolicy"], "untrusted");
        assert_eq!(params["approvalsReviewer"], "user");
        assert_eq!(params["model"], "model-b");
        assert_eq!(params["effort"], "high");
        assert_eq!(params["serviceTier"], "fast");
    }

    #[tokio::test]
    async fn full_queue_keeps_the_writer_and_stale_close_keeps_the_thread() {
        let _exclusive = crate::sessions::owned::test_gate::closing().await;
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let (_failure, failed) = tokio::sync::watch::channel(false);
        let worker = tokio::spawn(std::future::pending::<()>());
        let wire = super::super::Wire {
            tx,
            task: worker.abort_handle(),
            failed,
        };
        wire.tx.try_send(("first".into(), None)).unwrap();
        assert_eq!(
            call(&wire, "test", Value::Null, None, REQUEST_TIMEOUT).await,
            Err(CallError::Congested)
        );
        assert_eq!(rx.recv().await.unwrap().0, "first");
        tokio::task::yield_now().await;
        assert!(!worker.is_finished());
        let id = "stale-close-regression";
        hold(id);
        let stale = state().generation.wrapping_sub(1);
        handle_frame(
            stale,
            &wire,
            Frame::Notification {
                method: "thread/closed".into(),
                params: json!({"threadId":id}),
            },
        );
        assert!(holds(id));
        state().threads.remove(id);
        registry::remove(&key(CODEX, id));
        wire.close();
    }

    #[test]
    fn server_exit_reports_the_lost_turn_and_queue() {
        let mut t = Thread::new();
        assert_eq!(exit_notice(&t, "boom"), None, "an idle thread lost nothing");
        t.running("u1");
        assert_eq!(
            exit_notice(&t, "").as_deref(),
            Some("codex app-server exited during the turn")
        );
        t.queued.push_back(("a".into(), Choice::default(), None));
        t.queued.push_back(("b".into(), Choice::default(), None));
        assert_eq!(
            exit_notice(&t, "boom").as_deref(),
            Some("codex app-server exited during the turn (2 queued messages were not sent): boom")
        );
    }

    #[tokio::test]
    async fn stop_settles_a_turn_that_never_got_an_id() {
        let _exclusive = crate::sessions::owned::test_gate::closing().await;
        let id = "stop-unsure-regression";
        hold(id);
        set_busy(CODEX, id, true);
        if let Some(t) = state().threads.get_mut(id) {
            t.unsure = true;
            t.queued.push_back(("next".into(), Choice::default(), None));
        }
        assert_eq!(stop_result(id).await, super::super::StopResult::Stopped);
        {
            let st = state();
            let t = st.threads.get(id).unwrap();
            assert!(!t.active(), "nothing left running or queued");
        }
        assert!(!super::super::is_busy(CODEX, id));
        assert!(
            !run_tracker()
                .lock()
                .unwrap()
                .last_error
                .contains_key(&key(CODEX, id))
        );
        state().threads.remove(id);
        registry::remove(&key(CODEX, id));
    }

    #[tokio::test]
    async fn sweep_does_not_queue_behind_a_send() {
        let _exclusive = crate::sessions::owned::test_gate::closing().await;
        let id = "sweep-busy-regression";
        hold(id);
        let send = OPS.read().await;
        tokio::time::timeout(Duration::from_secs(1), sweep(Duration::ZERO))
            .await
            .expect("the sweep must not wait for a send to finish");
        assert!(holds(id), "a skipped sweep lets go of nothing");
        drop(send);
        state().threads.remove(id);
        registry::remove(&key(CODEX, id));
    }

    #[test]
    fn call_errors_keep_their_message() {
        assert_eq!(String::from(CallError::Rpc("no".into())), "no");
        assert_eq!(
            String::from(CallError::Timeout(
                "codex app-server turn/start timed out".into()
            )),
            "codex app-server turn/start timed out"
        );
        assert_eq!(String::from(CallError::Gone("gone".into())), "gone");
    }
}

#[cfg(all(test, unix))]
#[path = "codex/tests/mod.rs"]
mod fake_server_tests;
