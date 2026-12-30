//! Claude Code and Antigravity sessions SeeAgents keeps running itself: one
//! long-lived stream-json process per session, and every message goes straight to
//! its stdin. A follow-up starts in a moment instead of a new process each time, and
//! messages sent while a turn is running wait their turn in the CLI itself.
//!
//! - Claude: `claude -p --input-format stream-json --output-format stream-json
//!   --verbose --permission-prompt-tool stdio --resume=<id>`, with
//!   `CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS=1`: `system/session_state_changed`
//!   says when a turn runs and when Claude is idle again (a message sent mid-turn is
//!   folded into the running turn, so there is not one `result` per message). Without
//!   those events the `result` lines settle the messages they name (`uuid` on every
//!   line we write). Permission checks and `AskUserQuestion` arrive on stdout as
//!   `can_use_tool` control requests, are listed in `approvals` and answered with a
//!   `control_response` on stdin (the approval hook steps aside for owned processes);
//!   they stay until Claude withdraws them, the turn is stopped or the process ends
//!   (a background subagent asks after its parent's `result`).
//!   Antigravity's stream-json has no approval channel.
//! - Antigravity (only when ACP cannot be used, see `acp`): `agy --input-format
//!   stream-json --output-format stream-json [--conversation <id>]`; a
//!   `{"event":"result"}` line ends a turn, and a new conversation names itself in its
//!   `init` / `result` events.
//!
//! Protocol flow follows Orca (stablyai/orca, MIT): src/main/claude/

#[cfg(test)]
use super::is_busy;
use super::registry::{self, Record, Role};
use super::{clear_error, key, live, set_busy, set_error, terminate};
use crate::models::ProviderKind;
use crate::sessions::perm;
use crate::sessions::{StartFailed, run_tracker};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;

/// How long a Claude interrupt may take before the process is ended instead.
const INTERRUPT_GRACE: Duration = Duration::from_secs(5);

/// How long one line may take to reach a process's stdin. A CLI that stops reading
/// its input is let go instead of holding the caller (a half-written line would
/// garble everything after it anyway).
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);

/// The same for a stop's interrupt: a stuck process is ended at once instead.
const STOP_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a message SeeAgents wrote counts as on its way until a `result` names
/// it: an `idle` of the turn before can be read after it was written, and must not
/// make a stop skip it.
const UNCONFIRMED_FOR: Duration = Duration::from_secs(30);

/// How long a background task counts as running when Claude only says that it started
/// (before 2.1.203 there is no full list): its end may have been missed, and must not
/// keep the process for good.
const TASKS_FOR: Duration = Duration::from_secs(4 * 60 * 60);

/// How long output is still read after the process exited: a descendant holding the
/// pipe open must not keep the session waiting for an end of file.
/// Follows Orca (stablyai/orca, MIT): src/main/claude/claude-stream-json-connection.ts (CLAUDE_READER_DRAIN_AFTER_EXIT_MS)
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);

/// Makes Claude report `system/session_state_changed` (running / requires_action / idle).
/// Follows Orca (stablyai/orca, MIT): src/main/claude/structured/launch/claude-structured-launch-resolution.ts
const SESSION_STATE_EVENTS_ENV: &str = "CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS";

/// The `init` capability that lets one interrupt also drop the queued messages.
/// Follows Orca (stablyai/orca, MIT): src/main/claude/structured/turns/claude-structured-control-actions.ts
const INTERRUPT_CANCEL_QUEUED: &str = "interrupt_cancel_queued_v1";

/// A launching Claude or Codex task's identity, messaging access and runtime selection
/// do not belong to the processes SeeAgents starts (SeeAgents itself may run under one).
/// Follows Orca (stablyai/orca, MIT): src/shared/agent-launch/startup/parent-agent-session-env.ts
const PARENT_SESSION_ENV: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_CODE_HOST_SESSION_ID",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_DESKTOP_APP_VERSION",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
    "CLAUDE_AGENT_SDK_VERSION",
    "CODEX_THREAD_ID",
    "CODEX_SESSION_ID",
    "CODEX_TOOL_CALL_ID",
    "CODEX_VERSION",
    "CODEX_CI",
    "CODEX_PERMISSION_PROFILE",
    "CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS",
    "CODEX_PLUGIN_METRICS_OUTPUT",
    "CODEX_WINDOWS_REGISTERED_CORE",
];

/// Credentials in the environment override the login Claude keeps itself.
/// Follows Orca (stablyai/orca, MIT): src/main/claude-accounts/runtime-auth/environment.ts (CLAUDE_AUTH_ENV_VARS),
/// src/main/claude/child-process/claude-child-process-environment.ts
const CLAUDE_AUTH_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
];

/// What a Claude session shows when its login is rejected.
const SIGN_IN_FAILED: &str =
    "Claude sign-in failed — run `claude auth login` in a terminal, then send the message again";

/// The environment variables a CLI must not inherit (`env`: the app's own).
fn stripped_env(cli: Cli, env: impl IntoIterator<Item = (String, String)>) -> Vec<String> {
    let norm = |k: &str| {
        if cfg!(windows) {
            k.to_ascii_uppercase()
        } else {
            k.to_owned()
        }
    };
    env.into_iter()
        .filter(|(k, v)| {
            let k = norm(k);
            PARENT_SESSION_ENV.contains(&k.as_str())
                || (cli == Cli::Claude
                    && (CLAUDE_AUTH_ENV.contains(&k.as_str())
                        || (k == "ANTHROPIC_CUSTOM_HEADERS" && auth_like_headers(v))))
        })
        .map(|(k, _)| k)
        .collect()
}

/// Custom headers that carry a credential.
/// Follows Orca (stablyai/orca, MIT): src/main/claude-accounts/runtime-auth/environment.ts (isAuthLikeCustomHeaders)
fn auth_like_headers(v: &str) -> bool {
    let v = v.to_ascii_lowercase();
    ["authorization", "x-api-key", "api-key", "bearer"]
        .iter()
        .any(|w| v.contains(w))
}

/// Which stream-json CLI a process runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cli {
    Claude,
    Agy,
}

impl Cli {
    fn provider(self) -> ProviderKind {
        match self {
            Cli::Claude => ProviderKind::Claude,
            Cli::Agy => ProviderKind::Antigravity,
        }
    }

    pub fn of(provider: ProviderKind) -> Option<Cli> {
        match provider {
            ProviderKind::Claude => Some(Cli::Claude),
            ProviderKind::Antigravity => Some(Cli::Agy),
            ProviderKind::Codex => None,
        }
    }

    /// One user message as the CLI's stream-json input expects it. Claude's carries
    /// `uuid`, which its `result` lists once the message is answered.
    /// Follows Orca (stablyai/orca, MIT): src/main/claude/structured/dispatch/claude-structured-dispatch.ts
    fn user_line(self, prompt: &str, uuid: &str) -> String {
        let v = match self {
            Cli::Claude => json!({
                "type": "user",
                "uuid": uuid,
                "parent_tool_use_id": null,
                "message": { "role": "user", "content": [{ "type": "text", "text": prompt }] }
            }),
            Cli::Agy => json!({
                "event": "user",
                "message": { "role": "user", "content": prompt }
            }),
        };
        let mut line = v.to_string();
        line.push('\n');
        line
    }
}

fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// What one stdout line tells us.
#[derive(Debug, Default, PartialEq)]
struct Seen {
    /// The conversation id it names (Antigravity init, step update or result).
    id: Option<String>,
    /// A turn ended: `Some(None)` fine, `Some(Some(msg))` failed.
    end: Option<Option<String>>,
    /// The messages that `result` answered (Claude `user_message_uuids`).
    answered: Vec<String>,
    /// Claude's own turn state (`session_state_changed`).
    state: Option<String>,
    /// Claude wrote model output of the main conversation.
    output: bool,
    progress: bool,
    tools: Vec<live::Ev>,
}

fn parse_line(cli: Cli, line: &str) -> Seen {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Seen::default();
    };
    let short = |s: &str| s.chars().take(400).collect::<String>();
    match cli {
        Cli::Claude => {
            // A subagent's frames never start or end the conversation's turn.
            // Follows Orca (stablyai/orca, MIT): src/main/claude/structured/turns/claude-turn-opening.ts
            let progress = match v["type"].as_str() {
                Some("assistant" | "tool_progress") => true,
                Some("user") => v
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result")),
                Some("stream_event") => matches!(
                    v.pointer("/event/type").and_then(Value::as_str),
                    Some("content_block_start" | "content_block_delta" | "content_block_stop")
                ),
                _ => false,
            };
            if !live::claude_root(&v) {
                return Seen {
                    progress,
                    ..Seen::default()
                };
            }
            match v.get("type").and_then(Value::as_str) {
                Some("result") => {
                    let failed = v.get("is_error").and_then(Value::as_bool) == Some(true);
                    let msg = v
                        .get("result")
                        .and_then(Value::as_str)
                        .unwrap_or("The turn failed");
                    Seen {
                        end: Some(failed.then(|| short(msg))),
                        answered: answered_uuids(&v),
                        ..Seen::default()
                    }
                }
                Some("system")
                    if v.get("subtype").and_then(Value::as_str)
                        == Some("session_state_changed") =>
                {
                    Seen {
                        state: v.get("state").and_then(Value::as_str).map(str::to_owned),
                        ..Seen::default()
                    }
                }
                Some(kind @ ("assistant" | "user" | "stream_event")) => Seen {
                    progress,
                    output: kind != "user",
                    tools: v["message"]["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(live::claude_tool)
                        .collect(),
                    ..Seen::default()
                },
                _ => Seen {
                    progress,
                    ..Seen::default()
                },
            }
        }
        Cli::Agy => {
            let event = v.get("event").and_then(Value::as_str).unwrap_or("");
            let result = v.get("result");
            let id = v
                .get("conversation_id")
                .or_else(|| (event == "step_update").then(|| &v["step_update"]["conversation_id"]))
                .or_else(|| result.and_then(|r| r.get("conversation_id")))
                .and_then(Value::as_str)
                .filter(|s| crate::sessions::is_session_id(s))
                .map(str::to_owned);
            let end = (event == "result").then(|| {
                let r = result.cloned().unwrap_or(Value::Null);
                if r.get("status").and_then(Value::as_str) == Some("ERROR") {
                    let msg = match r.get("error") {
                        Some(Value::String(s)) if !s.is_empty() => s.clone(),
                        Some(e @ Value::Object(_)) => e
                            .get("message")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| e.to_string()),
                        _ => "The turn failed".to_owned(),
                    };
                    Some(short(&msg))
                } else {
                    None
                }
            });
            Seen {
                id,
                end,
                ..Seen::default()
            }
        }
    }
}

/// The user messages a Claude `result` answered (several when one was folded in).
/// Follows Orca (stablyai/orca, MIT): src/main/claude/structured/journal/claude-result-journaling.ts
fn answered_uuids(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v
        .get("user_message_uuids")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if let Some(one) = v.get("user_message_uuid").and_then(Value::as_str)
        && !one.is_empty()
        && !out.iter().any(|u| u == one)
    {
        out.push(one.to_owned());
    }
    out
}

/// A root `api_retry` for a credential no retry will fix: a 403, or a 401 still
/// retried at the third attempt (Claude refreshes a rejected login before its second,
/// so this is its blind retry loop, which never clears).
/// Follows Orca (stablyai/orca, MIT): src/main/claude/structured/journal/claude-assistant-failures.ts
fn auth_retry_status(v: &Value) -> Option<u16> {
    if v.get("type").and_then(Value::as_str) != Some("system")
        || v.get("subtype").and_then(Value::as_str) != Some("api_retry")
        || !live::claude_root(v)
    {
        return None;
    }
    let status = v.get("error_status").and_then(Value::as_u64);
    let attempt = v.get("attempt").and_then(Value::as_u64).unwrap_or(0);
    match status {
        Some(403) => Some(403),
        Some(401) if attempt >= 3 => Some(401),
        _ => None,
    }
}

/// A root assistant message that is Claude's answer to a rejected login (a revoked or
/// invalid token): no retry comes first, and the process keeps the token it was
/// started with, so every later message would fail the same way.
fn auth_error_status(v: &Value) -> Option<u16> {
    if v.get("type").and_then(Value::as_str) != Some("assistant") || !live::claude_root(v) {
        return None;
    }
    let status = v
        .get("apiErrorStatus")
        .or_else(|| v.get("error_status"))
        .and_then(Value::as_u64);
    if v.get("error").and_then(Value::as_str) == Some("authentication_failed") {
        return Some(status.and_then(|s| u16::try_from(s).ok()).unwrap_or(401));
    }
    let api_error = v.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true);
    match status {
        Some(401) if api_error => Some(401),
        Some(403) if api_error => Some(403),
        _ => None,
    }
}

/// What a stdout line adds to the session's live view.
fn live_event(cli: Cli, line: &str) -> Option<live::Ev> {
    let v = serde_json::from_str::<Value>(line).ok()?;
    match cli {
        Cli::Claude => live::claude_event(&v),
        Cli::Agy => live::agy_event(&v),
    }
}

/// A process's stdin. Lines are written outside the `OWNED` lock, so a CLI that stops
/// reading only holds up its own session.
type Stdin = Arc<tokio::sync::Mutex<ChildStdin>>;

pub(super) struct Owned {
    stdin: Stdin,
    dispatch: Arc<tokio::sync::Mutex<()>>,
    shutdown: Arc<tokio::sync::Notify>,
    finished: tokio::sync::watch::Receiver<()>,
    pid: u32,
    /// Spawn token in its environment (registry identity).
    token: String,
    cwd: Option<std::path::PathBuf>,
    /// `--model` / `--effort` / fast it was started with: a different choice restarts it.
    args: Vec<String>,
    /// Claude's permission mode as last set (`--permission-mode`, `set_permission_mode`).
    mode: Option<String>,
    /// Started in `bypassPermissions`: only such a process can switch back to it.
    bypass_ok: bool,
    /// Whether a turn runs in this process.
    in_turn: Arc<Turns>,
    /// When the access token in its environment expires (a selected execution login):
    /// the process cannot renew it, so `send` starts a new one on a newer token first.
    login_expires: Option<i64>,
    /// It runs on Claude Code's own login, which was of this chosen account.
    cli_login: Option<String>,
    /// Started with `--prompt-suggestions`.
    suggests: bool,
}

impl Owned {
    /// The last time this process was written to or wrote anything.
    fn last_active(&self) -> Instant {
        self.in_turn.last_active()
    }
}

impl Drop for Owned {
    /// Out of the session map (replaced, stopped or let go): what the process still
    /// writes says nothing about the session any more.
    fn drop(&mut self) {
        self.in_turn.retire();
    }
}

/// Whether a turn runs in a process, shared by the session entry and its reader.
/// `sent` numbers every message, so a timer can tell whether a newer turn began meanwhile.
pub(super) struct Turns {
    state: std::sync::Mutex<TurnState>,
    sent: AtomicU64,
    /// The process no longer holds its session (see `Owned::drop`).
    retired: std::sync::atomic::AtomicBool,
    /// A newer process took over the session (another model, a restart): what this
    /// one says at its exit is not the session's any more.
    replaced: std::sync::atomic::AtomicBool,
    /// Counts the stops asked of this process, so a send whose write failed can tell
    /// that the user stopped it meanwhile (and not start the message again).
    stops: AtomicU64,
    /// Claude rejected the login this process was started with (a revoked or expired
    /// token): it is let go at once, and its exit says to sign in again.
    login_rejected: std::sync::atomic::AtomicBool,
}

/// What we know of a process's turns. The pure part of `Turns`.
#[derive(Debug)]
struct TurnState {
    /// Claude's own word (`session_state_changed`), once it sent one: `true` while it
    /// runs or waits on an answer, `false` when idle. It then decides alone.
    reported: Option<bool>,
    /// Messages written and not answered by a `result` yet, oldest first (the Claude
    /// `uuid`; empty for Antigravity, whose results name none).
    pending: VecDeque<String>,
    /// Claude runs a turn it started on its own (a background task woke it).
    own: bool,
    /// Claude's `init` offers `interrupt_cancel_queued_v1`.
    cancel_queued: bool,
    /// Headless commands reported in this Claude process's init frame.
    slash_names: Vec<String>,
    /// Our interrupt requests waiting for their receipt.
    interrupts: HashSet<String>,
    /// `cancel_async_message` request id → the message it withdraws.
    withdrawals: HashMap<String, String>,
    /// Our `set_permission_mode` requests waiting for their answer → the mode.
    modes: HashMap<String, tokio::sync::oneshot::Sender<Result<(), String>>>,
    /// Messages written lately that no `result` named yet, with when they were
    /// written (see `UNCONFIRMED_FOR`).
    unconfirmed: Vec<(String, Instant)>,
    /// Counts the times the process went idle, so a stop's timer can tell that the
    /// turn it stopped ended even if another one began since.
    settled: u64,
    /// Claude's background tasks (a build, a dev server) that go on after a turn, with
    /// when we heard of them. They end with the process.
    tasks: HashMap<String, Instant>,
    /// Claude sends the full set of them (`background_tasks_changed`).
    tasks_listed: bool,
    /// The last line the process wrote.
    output_at: Instant,
    /// The last message or answer SeeAgents wrote.
    used_at: Instant,
}

impl TurnState {
    fn new(first: String) -> Self {
        Self {
            reported: None,
            pending: VecDeque::from([first]),
            own: false,
            cancel_queued: false,
            slash_names: Vec::new(),
            interrupts: HashSet::new(),
            withdrawals: HashMap::new(),
            modes: HashMap::new(),
            unconfirmed: Vec::new(),
            settled: 0,
            tasks: HashMap::new(),
            tasks_listed: false,
            output_at: Instant::now(),
            used_at: Instant::now(),
        }
    }

    /// Keeps up with Claude's background tasks; `true` when `v` was about them. An
    /// `ambient` one does not count: nothing says that anybody waits for it.
    fn task_frame(&mut self, v: &Value) -> bool {
        let counts = |task: &Value| task["ambient"] != true && task["is_backgrounded"] != false;
        let id = |task: &Value| task["task_id"].as_str().map(str::to_owned);
        match v["subtype"].as_str().filter(|_| v["type"] == "system") {
            Some("background_tasks_changed") => {
                let Some(tasks) = v["tasks"].as_array() else {
                    return false;
                };
                self.tasks_listed = true;
                let live = tasks.iter().filter(|task| counts(task)).filter_map(id);
                self.tasks = live.map(|id| (id, Instant::now())).collect();
            }
            // Only from versions that never send the full set.
            Some("task_started") if !self.tasks_listed && counts(v) => {
                if let Some(id) = id(v) {
                    self.tasks.entry(id).or_insert_with(Instant::now);
                }
            }
            Some("task_notification") if !self.tasks_listed => {
                if let Some(id) = id(v) {
                    self.tasks.remove(&id);
                }
            }
            _ => return false,
        }
        true
    }

    /// How many background tasks run in the process.
    fn background(&self) -> usize {
        self.tasks
            .values()
            .filter(|at| self.tasks_listed || at.elapsed() < TASKS_FOR)
            .count()
    }

    /// A message written lately that Claude has not confirmed yet: an `idle` read
    /// after it may still be the previous turn's.
    fn unconfirmed(&self) -> bool {
        self.unconfirmed
            .iter()
            .any(|(_, at)| at.elapsed() < UNCONFIRMED_FOR)
    }

    /// Busy, or a message on its way (what stop and the idle checks go by).
    fn active(&self) -> bool {
        self.busy() || self.unconfirmed()
    }

    /// The write of message `uuid` failed: it never reached the process.
    fn unsend(&mut self, uuid: &str) {
        if uuid.is_empty() {
            // Antigravity's messages carry no uuid: take back only the latest one.
            if let Some(at) = self.pending.iter().rposition(String::is_empty) {
                self.pending.remove(at);
            }
            return;
        }
        self.pending.retain(|u| u != uuid);
        self.unconfirmed.retain(|(u, _)| u != uuid);
    }

    fn busy(&self) -> bool {
        match self.reported {
            Some(busy) => busy,
            None => !self.pending.is_empty() || self.own,
        }
    }

    fn sent(&mut self, uuid: String) {
        // Claude says `running` in a moment; until then the message counts.
        if self.reported.is_some() {
            self.reported = Some(true);
        }
        if !uuid.is_empty() {
            self.unconfirmed
                .retain(|(_, at)| at.elapsed() < UNCONFIRMED_FOR);
            self.unconfirmed.push((uuid.clone(), Instant::now()));
        }
        self.pending.push_back(uuid);
    }

    /// `session_state_changed`: idle means nothing runs and nothing waits in its queue.
    fn state(&mut self, state: &str) {
        let busy = state != "idle";
        self.reported = Some(busy);
        if !busy {
            self.pending.clear();
            self.own = false;
            self.settled += 1;
        }
    }

    /// A root `result`: it settles the messages it names. One naming none answers the
    /// turn Claude started itself, or (an older CLI, Antigravity) the oldest message.
    fn result(&mut self, answered: &[String]) {
        let own = std::mem::take(&mut self.own);
        if answered.is_empty() {
            // The message it answered is confirmed too, or the turn would count as
            // on its way for `UNCONFIRMED_FOR` after it ended.
            if !own && let Some(u) = self.pending.pop_front() {
                self.unconfirmed.retain(|(x, _)| *x != u);
            }
        } else {
            self.pending.retain(|u| !answered.contains(u));
            self.unconfirmed.retain(|(u, _)| !answered.contains(u));
        }
        if !self.busy() {
            self.settled += 1;
        }
    }

    /// Model output of the main conversation: with nothing of ours pending (and no
    /// state reported), Claude started this turn itself. `true` when that is news.
    fn output(&mut self) -> bool {
        if self.reported.is_none() && self.pending.is_empty() && !self.own {
            self.own = true;
            return true;
        }
        false
    }

    /// The messages an interrupt may leave queued are withdrawn through its receipt.
    fn interrupted(&mut self, request_id: &str) {
        self.interrupts.insert(request_id.to_owned());
    }

    /// A `control_response` to one of our requests. Returns the `cancel_async_message`
    /// lines to write for messages the interrupt left queued.
    /// Follows Orca (stablyai/orca, MIT): src/main/claude/structured/turns/claude-structured-control-actions.ts
    fn answer(&mut self, request_id: &str, ok: bool, response: &Value) -> Vec<String> {
        let strings = |k: &str| -> Vec<String> {
            response
                .get(k)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        if self.interrupts.remove(request_id) {
            if !ok {
                return Vec::new();
            }
            let cancelled = strings("cancelled");
            self.pending.retain(|u| !cancelled.contains(u));
            self.unconfirmed.retain(|(u, _)| !cancelled.contains(u));
            if response.get("still_queued").is_none() && response.get("cancelled").is_none() {
                // An older CLI without a receipt drops its queue with the interrupt;
                // the interrupted turn's own `result` still comes.
                self.pending.clear();
                self.unconfirmed.clear();
                self.own = true;
                return Vec::new();
            }
            return strings("still_queued")
                .into_iter()
                .map(|uuid| {
                    let (id, line) = control_line(json!({
                        "subtype": "cancel_async_message",
                        "message_uuid": uuid,
                    }));
                    self.withdrawals.insert(id, uuid);
                    line
                })
                .collect();
        }
        if let Some(uuid) = self.withdrawals.remove(request_id)
            && ok
            && response.get("cancelled").and_then(Value::as_bool) != Some(false)
        {
            self.pending.retain(|u| *u != uuid);
            self.unconfirmed.retain(|(u, _)| *u != uuid);
        }
        Vec::new()
    }
}

impl Turns {
    fn started(first: String) -> Self {
        Self {
            state: std::sync::Mutex::new(TurnState::new(first)),
            sent: AtomicU64::new(1),
            retired: std::sync::atomic::AtomicBool::new(false),
            replaced: std::sync::atomic::AtomicBool::new(false),
            stops: AtomicU64::new(0),
            login_rejected: std::sync::atomic::AtomicBool::new(false),
        }
    }
    /// Marks the login rejected; `true` the first time.
    fn reject_login(&self) -> bool {
        !self.login_rejected.swap(true, Ordering::SeqCst)
    }
    fn login_rejected(&self) -> bool {
        self.login_rejected.load(Ordering::SeqCst)
    }
    fn replace(&self) {
        self.replaced.store(true, Ordering::SeqCst);
    }
    fn replaced(&self) -> bool {
        self.replaced.load(Ordering::SeqCst)
    }
    fn stops(&self) -> u64 {
        self.stops.load(Ordering::SeqCst)
    }
    fn retire(&self) {
        self.retired.store(true, Ordering::SeqCst);
    }
    fn retired(&self) -> bool {
        self.retired.load(Ordering::SeqCst)
    }
    fn with<T>(&self, f: impl FnOnce(&mut TurnState) -> T) -> T {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g)
    }
    fn start(&self, uuid: String) {
        self.with(|t| t.sent(uuid));
        self.sent.fetch_add(1, Ordering::SeqCst);
    }
    fn busy(&self) -> bool {
        self.with(|t| t.busy())
    }
    fn reported(&self) -> bool {
        self.with(|t| t.reported.is_some())
    }
    fn epoch(&self) -> u64 {
        self.sent.load(Ordering::SeqCst)
    }
    fn touch(&self) {
        self.with(|t| t.output_at = Instant::now());
    }
    /// SeeAgents wrote a message or an answer.
    fn used(&self) {
        self.with(|t| t.used_at = Instant::now());
    }
    fn last_active(&self) -> Instant {
        self.with(|t| t.used_at.max(t.output_at))
    }
    fn active(&self) -> bool {
        self.with(|t| t.active())
    }
    fn settled(&self) -> u64 {
        self.with(|t| t.settled)
    }
    fn background(&self) -> usize {
        self.with(|t| t.background())
    }
}

/// `tasks` background tasks run in the session's process: told to its view and to the cap.
fn publish_tasks(provider: ProviderKind, id: &str, tasks: usize) {
    registry::set_held(&key(provider, id), tasks > 0);
    live::background(provider, id, tasks);
}

pub(super) static OWNED: LazyLock<tokio::sync::Mutex<HashMap<String, Owned>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));

pub struct Sent {
    /// The session the message went to: the same id, or the new one of a fork.
    pub session_id: String,
}

async fn write_line(stdin: &mut ChildStdin, line: &str) -> std::io::Result<()> {
    stdin.write_all(line.as_bytes()).await?;
    stdin.flush().await
}

/// Write one line to a held process within `within` (waiting for its earlier lines
/// included). Called without the `OWNED` lock; an error means the process must go.
async fn write_held(stdin: &Stdin, line: &str, within: Duration) -> std::io::Result<()> {
    tokio::time::timeout(within, async {
        let mut stdin = stdin.lock().await;
        write_line(&mut stdin, line).await
    })
    .await
    .unwrap_or_else(|_| {
        Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "the process stopped reading its input",
        ))
    })
}

/// Take process `pid` of session `k` out of the map and end it, unless another
/// process holds the session by now.
async fn let_go(k: &str, pid: u32) {
    let owned = OWNED.lock().await;
    if let Some(run) = owned.get(k).filter(|r| r.pid == pid) {
        end_process(run);
    }
}

// The reader owns the Child and reaps it before releasing the session and slot.
fn end_process(run: &Owned) {
    run.in_turn.retire();
    run.shutdown.notify_one();
}

/// Whether this `claude` knows `--prompt-suggestions`: an older one refuses to start with
/// it. The answer is looked up in the background, so a message never waits for it, and
/// again when the file changes (an update).
pub(crate) fn can_suggest(bin: &Path) -> bool {
    type Known = HashMap<std::path::PathBuf, (Option<std::time::SystemTime>, bool)>;
    static KNOWN: LazyLock<std::sync::Mutex<Known>> = LazyLock::new(Default::default);
    // Test programs stand in for `claude` and know nothing of `--help`: a file says so.
    if cfg!(test) {
        return bin.with_file_name("suggests").exists();
    }
    let changed = std::fs::metadata(bin).and_then(|m| m.modified()).ok();
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, can)) = known.get(bin)
        && *at == changed
    {
        return *can;
    }
    known.insert(bin.to_path_buf(), (changed, false));
    let bin = bin.to_path_buf();
    tokio::spawn(async move {
        let can = knows_suggestions(&bin).await;
        let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
        known.insert(bin, (changed, can));
    });
    false
}

async fn knows_suggestions(bin: &Path) -> bool {
    let mut cmd = crate::platform::cli_command(bin);
    cmd.arg("--help")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let help = tokio::time::timeout(std::time::Duration::from_secs(20), cmd.output()).await;
    matches!(help, Ok(Ok(out))
        if String::from_utf8_lossy(&out.stdout).contains("--prompt-suggestions"))
}

/// Whether an idle process has to start again to suggest next messages, or to stop doing
/// so. One that suggests is kept while an updated `claude` is being asked again.
fn suggestions_changed(suggests: bool, wanted: bool, can: impl FnOnce() -> bool) -> bool {
    if suggests { !wanted } else { wanted && can() }
}

const TASK_LIST_ENV: &str = "CLAUDE_CODE_ENABLE_TODO_TOOLS";
const LOCAL_ARTIFACT_DENY: &str = "--disallowedTools=Artifact";

fn restrict_claude_session(cli: Cli, args: &mut Vec<String>) {
    if cli == Cli::Claude && crate::settings::current().privacy.keeps_artifacts() {
        args.push(LOCAL_ARTIFACT_DENY.to_owned());
    }
}

/// The user stopped the session before it took the message: nobody sends it again.
fn stopped_first(why: &str) -> StartFailed {
    StartFailed {
        message: format!("the session was stopped before it took the message{why}"),
        uncertain: false,
        stopped: true,
    }
}

/// The refusal of a message for a running turn with other settings (see `fits_turn`).
pub const TURN_SETTINGS: &str = "turn_settings_differ";

/// The refusal of a message that needs a new process while background tasks run in the
/// session's own, which would end with it (see `How::end_tasks`).
pub const BACKGROUND: &str = "background_tasks_running";

/// How a message goes out.
#[derive(Clone, Copy, Default)]
pub struct How {
    /// Into a new branch of the conversation (Claude).
    pub fork: bool,
    /// With the settings the process has, rather than wait for what runs in it.
    pub join: bool,
    /// Into a new process if it needs one, though that ends the background tasks.
    pub end_tasks: bool,
}

impl From<bool> for How {
    fn from(fork: bool) -> How {
        How {
            fork,
            ..How::default()
        }
    }
}

fn denies_artifact(args: &[String]) -> bool {
    args.iter().any(|arg| arg == LOCAL_ARTIFACT_DENY)
}

/// `args` without the flag that is no choice of the message's.
fn chosen(args: &[String]) -> Vec<String> {
    let own = args.iter().filter(|arg| *arg != LOCAL_ARTIFACT_DENY);
    own.cloned().collect()
}

/// Whether a message with these `args` may join what Claude session `id` does now: it
/// is idle (its process is then replaced if need be), or its turn runs with the model,
/// effort, speed and permissions asked for. A permission mode Claude can switch to in
/// place is no difference.
pub async fn fits_turn(id: &str, args: &[String]) -> bool {
    let mut args = args.to_vec();
    restrict_claude_session(Cli::Claude, &mut args);
    let k = key(ProviderKind::Claude, id);
    let owned = OWNED.lock().await;
    let Some(run) = owned.get(&k).filter(|run| !run.in_turn.retired()) else {
        return true;
    };
    idle(&k, run)
        || same_choice(&chosen(&run.args), &chosen(&args))
            && mode_switch(Cli::Claude, run, &args) != Switch::Restart
            // A turn that may do less than is allowed now takes the message.
            && (denies_artifact(&run.args) || !denies_artifact(&args))
}

/// Completes the `model_args` of a message for session `id`: a model, effort or speed the
/// request does not name (`named`, in that order) stays as the session's process has it.
pub async fn keep_choice(cli: Cli, id: &str, args: &mut Vec<String>, named: [bool; 3]) {
    // Antigravity's model can hold the effort: one named decides both.
    if cli == Cli::Agy && named.contains(&true) {
        return;
    }
    let owned = OWNED.lock().await;
    let Some(run) = owned.get(&key(cli.provider(), id)) else {
        return;
    };
    let mut kept = Vec::new();
    // In the order of `model_args`, which `same_choice` compares.
    for (flag, named) in ["--model", "--effort", "--settings"].iter().zip(named) {
        let from = if named { &*args } else { &run.args };
        if let Some(at) = from.iter().position(|arg| arg == flag) {
            kept.extend(from[at..].iter().take(2).cloned());
        }
    }
    *args = kept;
}

/// Send `prompt` to session `id`, starting (or, with `fork`, branching into a new id;
/// Claude only) the long-lived process when it is not running yet. `args`: the
/// model, effort and fast flags (`model_args`); a different set restarts the process, or
/// is refused (`BACKGROUND`) while that would end background tasks. `how`: a `How`, or
/// just whether to fork.
pub async fn send(
    cli: Cli,
    bin: &Path,
    cwd: Option<&Path>,
    id: &str,
    prompt: &str,
    mut args: Vec<String>,
    how: impl Into<How>,
) -> Result<Sent, StartFailed> {
    restrict_claude_session(cli, &mut args);
    let provider = cli.provider();
    let how = how.into();
    let fork = how.fork && cli == Cli::Claude;
    let k = key(provider, id);
    let target = if fork { new_uuid() } else { id.to_owned() };
    let mut profile = None;
    let mut retry: Option<(Arc<Turns>, u64)> = None;
    let mut dispatch = None;
    // The process whose login was checked for a newer token, and whether it has one.
    let mut renew: Option<(u32, bool)> = None;
    // The process found to be on the chosen account still.
    let mut cli_checked: Option<u32> = None;
    let mut owned = loop {
        let mut owned = OWNED.lock().await;
        if retry
            .as_ref()
            .is_some_and(|(turns, stops)| turns.stops() != *stops)
        {
            return Err(stopped_first(""));
        }
        if registry::eviction_pending(&k) {
            return Err(
                "The previous session process is still exiting; try again in a moment".into(),
            );
        }
        let Some(run) = owned.get_mut(&k).filter(|_| !fork) else {
            if cli == Cli::Claude && profile.is_none() {
                drop(owned);
                profile = Some(
                    resolve_profile(provider, Some(id), fork.then_some(target.as_str())).await?,
                );
                // Another sender may have opened the session while we resolved the
                // login. Recheck under the map lock before creating any process.
                continue;
            }
            break owned;
        };
        if run.in_turn.retired() {
            let mut finished = run.finished.clone();
            drop(owned);
            let _ = finished.changed().await;
            continue;
        }
        if !dispatch.as_ref().is_some_and(|guard| {
            Arc::ptr_eq(tokio::sync::OwnedMutexGuard::mutex(guard), &run.dispatch)
        }) {
            let gate = run.dispatch.clone();
            let turns = run.in_turn.clone();
            let stops = turns.stops();
            drop(owned);
            dispatch = Some(gate.lock_owned().await);
            if turns.stops() != stops {
                return Err(stopped_first(""));
            }
            continue;
        }
        // Background tasks this message must not end.
        let tasks = if how.end_tasks {
            0
        } else {
            run.in_turn.background()
        };
        // Its token cannot be renewed in the process, and ends early when the login is
        // renewed elsewhere (Claude Code in a terminal): an idle one is replaced by one
        // on the newer login, when there is one by now. A busy one keeps the message (a
        // rejected login lets it go anyway), and so does one with background tasks
        // until its token expires.
        if let Some(expires) = run
            .login_expires
            .filter(|e| tasks == 0 || *e < chrono::Utc::now().timestamp())
            && idle(&k, run)
        {
            match renew {
                Some((pid, true)) if pid == run.pid => {
                    if tasks > 0 && !how.join {
                        publish_tasks(provider, id, tasks);
                        return Err(BACKGROUND.into());
                    }
                    tracing::info!(key = %k, "renewing a process on a newer login");
                    end_process(run);
                    continue;
                }
                Some((pid, _)) if pid == run.pid => {}
                _ => {
                    let pid = run.pid;
                    drop(owned);
                    let newer = crate::provider_login::newer_login_soon(provider, expires).await;
                    renew = Some((pid, newer));
                    continue;
                }
            }
        }
        // Claude Code was signed in to another account since, which the process would
        // follow: the next one gets the login of the chosen account.
        if tasks == 0
            && let Some(account) = run.cli_login.clone()
            && cli_checked != Some(run.pid)
            && idle(&k, run)
        {
            let pid = run.pid;
            drop(owned);
            if crate::provider_login::still_cli_login(&account).await {
                cli_checked = Some(pid);
            } else if let Some(run) = OWNED.lock().await.get(&k).filter(|r| r.pid == pid)
                && idle(&k, run)
            {
                end_process(run);
            }
            continue;
        }
        // A different model or effort needs a new process; a turn in flight keeps
        // the old one (a message told to join it runs with the settings it already
        // has; others were refused before, see `fits_turn`).
        let switch = mode_switch(cli, run, &args);
        if tasks > 0 && idle(&k, run) {
            // Nothing else is worth ending them: found folders, suggestions.
            let must =
                switch == Switch::Restart || denies_artifact(&args) && !denies_artifact(&run.args);
            if must || !how.join && !same_choice(&chosen(&run.args), &chosen(&args)) {
                publish_tasks(provider, id, tasks);
                return Err(BACKGROUND.into());
            }
        }
        // Folders found later (`--add-dir`) never restart a running process.
        else if (!same_choice(&run.args, &args)
            || dirs_differ(&run.args, &args)
            || switch == Switch::Restart
            || cli == Cli::Claude
                && suggestions_changed(
                    run.suggests,
                    crate::settings::current().sessions.prompt_suggestions,
                    || can_suggest(bin),
                ))
            && idle(&k, run)
        {
            if cli == Cli::Claude && profile.is_none() {
                drop(owned);
                profile = Some(resolve_profile(provider, Some(id), None).await?);
                continue;
            }
            end_process(run);
            continue;
        }
        if denies_artifact(&args) && !denies_artifact(&run.args) {
            return Err(
                "Keeping artifacts on this computer takes effect after the current turn finishes."
                    .into(),
            );
        }
        if switch == Switch::Restart {
            return Err("the session must be idle to change permission mode".into());
        }
        let (stdin, in_turn, pid) = (run.stdin.clone(), run.in_turn.clone(), run.pid);
        let stops = in_turn.stops();
        if let Switch::Live(mode) = switch {
            drop(owned);
            let changed = change_mode(&k, pid, &mode).await;
            owned = OWNED.lock().await;
            // A stop also ends the change: whatever that then says, nothing is tried again.
            if in_turn.stops() != stops {
                return Err(stopped_first(""));
            }
            changed?;
            if in_turn.retired() {
                return Err(stopped_first(""));
            }
        }
        // The schedule of this message may have been deleted meanwhile.
        crate::sessions::check_wanted()?;
        // Antigravity's results name no message (`spawn` writes its first one so too).
        let uuid = match cli {
            Cli::Claude => new_uuid(),
            Cli::Agy => String::new(),
        };
        // Counted before the map is let go: the sweep, the cap or another model's
        // send never takes the process away between here and the write. Also before
        // it is written: its `result` and `idle` can come back at once and must not
        // be undone by this side afterwards.
        in_turn.start(uuid.clone());
        live::sent(provider, id, prompt);
        clear_error(provider, id);
        set_busy(provider, id, true);
        drop(owned);
        match write_held(&stdin, &cli.user_line(prompt, &uuid), WRITE_TIMEOUT).await {
            Ok(()) => {
                in_turn.used();
                registry::touch(&k);
                return Ok(Sent {
                    session_id: id.to_owned(),
                });
            }
            // The process is gone, or only a descendant still holds its output:
            // let it go and resume the session in a new one (below), once.
            // Follows Orca (stablyai/orca, MIT): src/main/claude/claude-stream-json-connection.ts
            Err(e) => {
                in_turn.with(|t| t.unsend(&uuid));
                // Stopped while the write waited: the message is not started again
                // in a new process.
                if in_turn.stops() != stops {
                    return Err(stopped_first(&format!(": {e}")));
                }
                tracing::warn!(key = %k, "owned session stdin failed ({e}); restarting it");
                let_go(&k, pid).await;
                if retry.is_some() {
                    return Err(format!("could not reach the session: {e}").into());
                }
                retry = Some((in_turn, stops));
            }
        }
    };
    let reservation = super::make_room(Some(&mut owned)).await?;
    crate::sessions::check_wanted()?;

    live::sent(provider, &target, prompt);
    spawn(
        Some(owned),
        reservation,
        cli,
        bin,
        cwd,
        Some(id),
        fork.then_some(&target),
        prompt,
        args,
        profile.flatten(),
        perm::Picks::new(),
        None,
    )
    .await
    .inspect_err(|_| live::ended(provider, &target))?;
    Ok(Sent { session_id: target })
}

fn dirs_differ(a: &[String], b: &[String]) -> bool {
    let dirs = |args: &[String]| {
        args.iter()
            .filter(|s| s.starts_with("--add-dir="))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
    };
    dirs(a) != dirs(b)
}

/// Same model, effort and fast flags; `--add-dir` folders do not count, nor Claude's
/// permission mode (switched in place, see `mode_switch`).
fn same_choice(a: &[String], b: &[String]) -> bool {
    let core = |v: &[String]| {
        v.iter()
            .filter(|x| !x.starts_with("--add-dir=") && !x.starts_with(perm::CLAUDE_MODE_ARG))
            // Where a rewind branched only matters to the first start.
            .filter(|x| !x.starts_with("--resume-session-at="))
            .cloned()
            .collect::<Vec<_>>()
    };
    core(a) == core(b)
}

/// What a new Claude permission mode needs from a running process.
#[derive(Debug, PartialEq)]
enum Switch {
    None,
    /// `set_permission_mode` now.
    Live(String),
    /// Claude refuses `bypassPermissions` to a process not started in it.
    Restart,
}

fn switch_for(want: Option<&str>, current: Option<&str>, bypass_ok: bool) -> Switch {
    match want {
        Some(m) if Some(m) != current => {
            if m == perm::CLAUDE_BYPASS && !bypass_ok {
                Switch::Restart
            } else {
                Switch::Live(m.to_owned())
            }
        }
        _ => Switch::None,
    }
}

fn mode_switch(cli: Cli, run: &Owned, args: &[String]) -> Switch {
    if cli != Cli::Claude {
        return Switch::None;
    }
    switch_for(
        perm::claude_mode_in(args),
        run.mode.as_deref(),
        run.bypass_ok,
    )
}

/// `set_permission_mode` for a running Claude process.
/// Follows Orca (stablyai/orca, MIT): src/main/claude/relay/claude-kept-agent-query.ts
fn mode_line(mode: &str) -> (String, String) {
    control_line(json!({
        "subtype": "set_permission_mode",
        "mode": perm::claude_control_mode(mode),
    }))
}

/// Switch a running Claude session's permission mode now. `false` when no process
/// holds it or it must restart for the mode (the next message does that).
pub async fn set_claude_mode(id: &str, mode: &str) -> bool {
    let k = key(ProviderKind::Claude, id);
    let Some((gate, pid)) = OWNED
        .lock()
        .await
        .get(&k)
        .map(|r| (r.dispatch.clone(), r.pid))
    else {
        return false;
    };
    let _dispatch = gate.lock().await;
    change_mode(&k, pid, mode).await.is_ok()
}

// A cancelled caller may have written part or all of a control request. Retire
// that process before releasing the dispatch lock if its mode is uncertain.
struct PendingMode {
    turns: Arc<Turns>,
    shutdown: Arc<tokio::sync::Notify>,
    settled: bool,
}

impl Drop for PendingMode {
    fn drop(&mut self) {
        if !self.settled {
            self.turns.retire();
            self.shutdown.notify_one();
        }
    }
}

async fn change_mode(k: &str, pid: u32, mode: &str) -> Result<(), String> {
    let (stdin, mut pending, line, receipt) = {
        let owned = OWNED.lock().await;
        let run = owned
            .get(k)
            .filter(|r| r.pid == pid && !r.in_turn.retired())
            .ok_or("the session process ended")?;
        match switch_for(Some(mode), run.mode.as_deref(), run.bypass_ok) {
            Switch::None => return Ok(()),
            Switch::Restart => {
                return Err("the session must restart to change permission mode".into());
            }
            Switch::Live(_) => {}
        }
        let (req, line) = mode_line(mode);
        let (tx, rx) = tokio::sync::oneshot::channel();
        run.in_turn.with(|t| t.modes.insert(req, tx));
        let pending = PendingMode {
            turns: run.in_turn.clone(),
            shutdown: run.shutdown.clone(),
            settled: false,
        };
        (run.stdin.clone(), pending, line, rx)
    };
    write_held(&stdin, &line, WRITE_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    let verdict = tokio::time::timeout(WRITE_TIMEOUT, receipt)
        .await
        .map_err(|_| "timed out waiting for the permission mode change")?
        .map_err(|_| "the session process ended")?;
    let mut owned = OWNED.lock().await;
    let run = owned
        .get_mut(k)
        .filter(|r| Arc::ptr_eq(&r.in_turn, &pending.turns) && !r.in_turn.retired())
        .ok_or("the session process ended")?;
    pending.settled = true;
    match verdict {
        Ok(()) => {
            run.mode = Some(mode.to_owned());
            Ok(())
        }
        Err(reason) => {
            let error = format!("Claude did not switch to permission mode {mode}: {reason}");
            if let Some(id) = k.strip_prefix("claude:") {
                set_error(ProviderKind::Claude, id, &error);
            }
            Err(error)
        }
    }
}

/// Start a new Antigravity conversation held by SeeAgents. Returns once the first
/// message is written; the process is registered under its id when `agy` names it.
pub async fn start(
    cli: Cli,
    bin: &Path,
    cwd: &Path,
    prompt: &str,
    mut args: Vec<String>,
    picks: perm::Picks,
) -> Result<(), String> {
    if cli != Cli::Agy {
        return Err("only Antigravity starts an owned conversation here".into());
    }
    let reservation = super::make_room(None).await?;
    args.extend(perm::cli_args(cli.provider(), &picks));
    let (named, naming) = tokio::sync::oneshot::channel();
    spawn(
        None,
        reservation,
        cli,
        bin,
        Some(cwd),
        None,
        None,
        prompt,
        args,
        None,
        picks,
        Some(named),
    )
    .await?;
    // Until it names the conversation nothing on the board stands for it: a process
    // that ends first fails the start (one still unnamed after a while is let be).
    match tokio::time::timeout(NAMING_WAIT, naming).await {
        Ok(Ok(Err(e))) => Err(e),
        _ => Ok(()),
    }
}

/// How long a new Antigravity conversation's start waits for `agy` to name it.
const NAMING_WAIT: Duration = Duration::from_secs(15);

/// Start a new Claude conversation held by SeeAgents under id `id` (so the caller
/// can open it at once): streaming, approvals and stop work from the first message.
pub async fn start_claude(
    bin: &Path,
    cwd: &Path,
    id: &str,
    prompt: &str,
    mut args: Vec<String>,
    picks: &perm::Picks,
) -> Result<(), String> {
    restrict_claude_session(Cli::Claude, &mut args);
    let provider = ProviderKind::Claude;
    let profile = resolve_profile(provider, None, Some(id)).await?;
    let mut owned = OWNED.lock().await;
    let reservation = super::make_room(Some(&mut owned)).await?;
    let target = id.to_owned();
    perm::initialize(provider, id, picks).await?;
    args.extend(perm::cli_args(provider, picks));
    live::sent(provider, &target, prompt);
    spawn(
        Some(owned),
        reservation,
        Cli::Claude,
        bin,
        Some(cwd),
        None,
        Some(&target),
        prompt,
        args,
        profile,
        perm::Picks::new(),
        None,
    )
    .await
    .inspect_err(|_| live::ended(provider, &target))?;
    Ok(())
}

fn register(owned: &mut HashMap<String, Owned>, cli: Cli, id: &str, run: Owned) {
    let provider = cli.provider();
    if let Ok(mut g) = run_tracker().lock() {
        g.pids.insert(key(provider, id), run.pid);
    }
    registry::register_pending(
        &pending_key(&run.token),
        Record::new(provider, id, Role::Session)
            .with_process(run.pid, &run.token)
            .with_cwd(run.cwd.as_deref()),
    );
    clear_error(provider, id);
    set_busy(provider, id, run.in_turn.busy());
    // The tasks of the process before it ended with it.
    live::background(provider, id, 0);
    if let Some(old) = owned.insert(key(provider, id), run) {
        old.in_turn.replace();
    }
}

/// Registry key of a new Antigravity conversation until `agy` names it.
fn pending_key(token: &str) -> String {
    format!("antigravity:pending-{token}")
}

type ProfileEnv = Option<(&'static str, std::path::PathBuf)>;

/// Resolve the original account before acquiring the global process map. Only
/// process creation needs it; a healthy existing process sends without I/O.
async fn resolve_profile(
    provider: ProviderKind,
    parent: Option<&str>,
    child: Option<&str>,
) -> Result<ProfileEnv, String> {
    let parent = parent.map(str::to_owned);
    let child = child.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        if let (Some(parent), Some(child)) = (&parent, &child) {
            crate::profiles::inherit(provider, parent, child)?;
        }
        crate::profiles::launch_env(provider, child.as_deref().or(parent.as_deref()))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Spawn the CLI, write the first message, and watch its output. `resume`: the
/// session to continue (none: a new Antigravity conversation, registered by the
/// reader when it is named, so `None` comes back). `fork_to`: the id of a Claude branch.
#[allow(clippy::too_many_arguments)]
async fn spawn(
    mut owned: Option<tokio::sync::MutexGuard<'static, HashMap<String, Owned>>>,
    reservation: registry::Reservation,
    cli: Cli,
    bin: &Path,
    cwd: Option<&Path>,
    resume: Option<&str>,
    fork_to: Option<&String>,
    prompt: &str,
    args: Vec<String>,
    profile: ProfileEnv,
    pending_picks: perm::Picks,
    named: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
) -> Result<(), String> {
    let checkpoint = if cli == Cli::Agy && resume.is_none() {
        Some(crate::checkpoint::begin(cwd, prompt).await)
    } else {
        None
    };
    let provider = cli.provider();
    let mut cmd = crate::platform::cli_command(bin);
    // `vars_os`: one variable that is not UTF-8 must not stop the start.
    let env = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.to_string_lossy().into_owned())));
    for k in stripped_env(cli, env) {
        cmd.env_remove(k);
    }
    cmd.env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(false);
    let token = super::own(&mut cmd);
    // A session started on an account profile keeps running on it (`profiles`).
    if cli == Cli::Claude
        && let Some((var, dir)) = profile
    {
        // The selected profile uses the provider's own login, not an inherited
        // gateway or cloud-provider override.
        for key in [
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_CUSTOM_HEADERS",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
        ] {
            cmd.env_remove(key);
        }
        cmd.env(var, dir);
    }
    let login = crate::provider_login::configure_login(&mut cmd, provider).await?;
    let mut suggests = false;
    match cli {
        Cli::Claude => {
            let session = fork_to
                .map(String::as_str)
                .or(resume)
                .map(|id| format!("claude:{id}"));
            cmd.arg("--append-system-prompt").arg(format!(
                // One line: a Windows shim cuts an argument at a line break.
                "{} {}",
                crate::delegate::routing_instructions(
                    &crate::settings::current(),
                    session.as_deref(),
                ),
                crate::delegate::plan_instructions("TaskCreate and TaskUpdate"),
            ));
            // Without it `claude -p` leaves its task list tools out.
            if std::env::var_os(TASK_LIST_ENV).is_none() {
                cmd.env(TASK_LIST_ENV, "1");
            }
            // Claude says itself when a turn runs and when it is idle again.
            if args.iter().any(|arg| arg == LOCAL_ARTIFACT_DENY) {
                cmd.env("CLAUDE_CODE_DISABLE_ARTIFACT", "1");
            }
            cmd.env(SESSION_STATE_EVENTS_ENV, "1");
            cmd.args([
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                // Reply text as it is written, for the pane's live view (`live`).
                "--include-partial-messages",
                // Permission checks come to us as control requests (`can_use_tool`).
                "--permission-prompt-tool",
                "stdio",
            ]);
            suggests = crate::settings::current().sessions.prompt_suggestions && can_suggest(bin);
            if suggests {
                cmd.args(["--prompt-suggestions", "true"]);
            }
            if let Some(id) = resume {
                cmd.arg(format!("--resume={id}"));
            }
            match (resume, fork_to) {
                // The branch gets an id we choose, so the pane can switch to it right away.
                (Some(_), Some(target)) => {
                    cmd.args(["--fork-session", "--session-id", target]);
                }
                // A new conversation under an id we choose (`start_claude`).
                (None, Some(target)) => {
                    cmd.args(["--session-id", target]);
                }
                _ => {}
            }
        }
        // No `-p` here: `agy -p` takes the prompt as its value.
        Cli::Agy => {
            cmd.args([
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
            ]);
            if let Some(id) = resume {
                cmd.arg(format!("--conversation={id}"));
            }
        }
    }
    cmd.args(&args);
    // Never the app's own folder (`/` when opened from Finder).
    if let Some(dir) = cwd.map(Path::to_path_buf).or_else(dirs::home_dir) {
        cmd.current_dir(dir);
    }
    let name = cli_name(cli);
    // Signing in took a while: the schedule may have been deleted.
    crate::sessions::check_wanted()?;
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start {name}: {e}"))?;
    let pid = child.id().ok_or_else(|| format!("{name} exited at once"))?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let first = match cli {
        Cli::Claude => new_uuid(),
        Cli::Agy => String::new(),
    };
    let first_line = cli.user_line(prompt, &first);
    let stdin = Arc::new(tokio::sync::Mutex::new(stdin));
    // Reserve the first write before publishing the process. Other senders can
    // find it immediately, but cannot overtake the first prompt.
    let mut first_write = stdin.clone().lock_owned().await;
    let in_turn = Arc::new(Turns::started(first));
    let mode = (cli == Cli::Claude)
        .then(|| perm::claude_mode_in(&args).map(str::to_owned))
        .flatten();
    let shutdown = Arc::new(tokio::sync::Notify::new());
    let (finished, finished_rx) = tokio::sync::watch::channel(());
    let run = Owned {
        dispatch: Arc::new(tokio::sync::Mutex::new(())),
        shutdown: shutdown.clone(),
        finished: finished_rx,
        stdin: stdin.clone(),
        pid,
        token: token.clone(),
        cwd: cwd.map(Path::to_path_buf),
        bypass_ok: mode.as_deref() == Some(perm::CLAUDE_BYPASS),
        mode,
        args,
        in_turn: in_turn.clone(),
        login_expires: login.expires,
        cli_login: login.cli,
        suggests,
    };
    // Known now (resume / fork), or learned from the output (a new conversation):
    // then the reader holds the process until the id arrives and registers it.
    let known = fork_to.cloned().or_else(|| resume.map(str::to_owned));
    let unnamed = match &known {
        Some(id) => {
            register(
                owned.as_deref_mut().expect("known process has map"),
                cli,
                id,
                run,
            );
            None
        }
        None => {
            // Counted against the cap (and cleaned after a crash) before it has a name.
            let mut rec = Record::new(provider, "pending", Role::Session)
                .with_process(pid, &token)
                .with_cwd(cwd);
            rec.key = pending_key(&token);
            registry::put(rec);
            Some(run)
        }
    };

    drop(reservation);
    drop(owned);
    let stdout = child.stdout.take();
    // Drained while the process runs: a full stderr pipe would block the CLI.
    // The last 16 KiB are kept for the exit message.
    let stderr_tail = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let stderr = child.stderr.take().map(|mut e| {
        let tail = stderr_tail.clone();
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = [0u8; 4096];
            while let Ok(n) = e.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if let Ok(mut t) = tail.lock() {
                    t.extend_from_slice(&buf[..n]);
                    let over = t.len().saturating_sub(16 * 1024);
                    t.drain(..over);
                }
            }
        })
    });
    let mut reader = Reader {
        cli,
        provider,
        pid,
        cwd: cwd.map(|d| d.display().to_string()),
        watched: known.clone(),
        first_message: unnamed.as_ref().map(|_| live::UserMsg {
            text: prompt.to_owned(),
            at: chrono::Utc::now().timestamp_millis(),
        }),
        unnamed_turn: unnamed
            .as_ref()
            .map(|_| crate::sessions::UnnamedTurn::start()),
        unnamed,
        pending_picks,
        checkpoint,
        asks: HashMap::new(),
        in_turn,
        turn_failed: false,
        named,
    };
    tokio::spawn(async move {
        // The process's exit is watched apart from its output: once it exited, what is
        // left is read for a moment, not until a descendant lets go of the pipe.
        // Follows Orca (stablyai/orca, MIT): src/main/claude/claude-stream-json-connection.ts
        let _finished = finished;
        let mut status = None;
        if let Some(out) = stdout {
            let mut out = BufReader::new(out);
            // Bytes, not `lines()`: a line that is not UTF-8 must not end the reading
            // (it would leave the turn running and every later approval unread).
            let mut buf = Vec::new();
            let mut drain_until: Option<tokio::time::Instant> = None;
            loop {
                let next = tokio::select! {
                    () = shutdown.notified(), if status.is_none() => {
                        terminate(pid).await;
                        break;
                    }
                    // Each output frame restarts the idle wait, independently of start().
                    () = tokio::time::sleep(NAMING_WAIT), if reader.unnamed_turn.is_some() => {
                        reader.unnamed_turn = None;
                        continue;
                    }
                    // Cancel safe: what was read stays in `buf` for the next call.
                    n = super::read_frame(&mut out, &mut buf) => n,
                    s = child.wait(), if status.is_none() => {
                        status = Some(s);
                        drain_until = Some(tokio::time::Instant::now() + DRAIN_AFTER_EXIT);
                        continue;
                    }
                    () = tokio::time::sleep_until(
                        drain_until.unwrap_or_else(tokio::time::Instant::now),
                    ), if drain_until.is_some() => break,
                };
                match next {
                    Ok(0) => {
                        // A last line without its newline (read in part before the
                        // exit was seen) still counts.
                        if !buf.is_empty() {
                            let line = String::from_utf8_lossy(&buf);
                            let line = line.trim_end_matches(['\n', '\r']);
                            reader.line(line).await;
                        }
                        break;
                    }
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf);
                        let line = line.trim_end_matches(['\n', '\r']);
                        reader.line(line).await;
                        buf.clear();
                    }
                    Err(e) => {
                        // Its output cannot be read any more: nothing it says would
                        // reach the session, so the process goes too.
                        tracing::warn!(pid, "owned session stdout failed ({e}); ending it");
                        if status.is_none() {
                            terminate(pid).await;
                        }
                        break;
                    }
                }
            }
        }
        // A conversation that never named itself is let go with its stdin.
        reader.in_turn.retire();
        drop(reader.unnamed.take());
        reader.unnamed_turn = None;
        let status = match status {
            Some(s) => s,
            None => match tokio::time::timeout(DRAIN_AFTER_EXIT, child.wait()).await {
                Ok(status) => status,
                Err(_) => {
                    // The unreaped Child handle still identifies this exact process.
                    let _ = child.start_kill();
                    child.wait().await
                }
            },
        };
        if let Some(mut drain) = stderr
            && tokio::time::timeout(DRAIN_AFTER_EXIT, &mut drain)
                .await
                .is_err()
        {
            // A descendant still holds stderr: stop reading it rather than leak the task.
            drain.abort();
        }
        let err = stderr_tail
            .lock()
            .map(|t| String::from_utf8_lossy(&t).trim().to_owned())
            .unwrap_or_default();
        let Some(id) = reader.watched else {
            registry::remove(&pending_key(&token));
            // Nothing names the conversation, so its failure can reach only the start.
            if let Some(named) = reader.named.take() {
                let _ = named.send(Err(match (&status, err.is_empty()) {
                    (_, false) => format!(
                        "{} exited: {}",
                        cli_name(cli),
                        err.chars().take(400).collect::<String>()
                    ),
                    (Ok(s), true) => format!(
                        "{} exited before naming the conversation ({s})",
                        cli_name(cli)
                    ),
                    (Err(e), true) => format!("{} exited: {e}", cli_name(cli)),
                }));
            }
            return;
        };
        // A process replaced by a newer one (another model, a restart) says nothing
        // about the session any more: leave its live state and errors alone, and take
        // back only the approvals it asked itself.
        let mut owned = OWNED.lock().await;
        for approval in reader.asks.values() {
            crate::approvals::close_owned(approval);
        }
        reader.in_turn.with(|t| t.modes.clear());
        if reader.in_turn.replaced()
            || owned
                .get(&key(provider, &id))
                .is_some_and(|r| !Arc::ptr_eq(&r.in_turn, &reader.in_turn))
        {
            registry::exited(&key(provider, &id), pid, None);
            return;
        }
        // Ended in the middle of a turn: say so even when it printed nothing.
        let in_turn = reader.in_turn.busy();
        live::ended(provider, &id);
        live::background(provider, &id, 0);
        owned.remove(&key(provider, &id));
        let failed = status.as_ref().is_ok_and(|s| !s.success());
        let err = match &status {
            Ok(s) if failed && err.is_empty() && in_turn => {
                format!("{} exited unexpectedly ({s})", cli_name(cli))
            }
            _ => err,
        };
        // Let go for a rejected login: what the session shows is the sign-in error,
        // not the exit it was ended with.
        let (failed, err) = if reader.in_turn.login_rejected() {
            (true, SIGN_IN_FAILED.to_owned())
        } else {
            (failed, err)
        };
        // Ended by the user's stop: not a failure of the session.
        let cancelled = run_tracker()
            .lock()
            .map(|g| {
                g.cancelled
                    .get(&key(provider, &id))
                    .copied()
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        registry::exited(
            &key(provider, &id),
            pid,
            (failed && !cancelled && !err.is_empty()).then(|| err.chars().take(400).collect()),
        );
        if let Ok(mut g) = run_tracker().lock() {
            g.running.insert(key(provider, &id), false);
            if g.pids.get(&key(provider, &id)) == Some(&pid) {
                g.pids.remove(&key(provider, &id));
            }
            let cancelled = g.cancelled.remove(&key(provider, &id)).unwrap_or(false);
            if !cancelled && failed && !err.is_empty() {
                g.last_error
                    .insert(key(provider, &id), err.chars().take(400).collect());
            }
        }
    });

    tokio::spawn(async move {
        let wrote =
            tokio::time::timeout(WRITE_TIMEOUT, write_line(&mut first_write, &first_line)).await;
        drop(first_write);
        match wrote {
            Ok(Ok(())) => Ok(()),
            result => {
                if let Some(id) = known {
                    let_go(&key(provider, &id), pid).await;
                } else {
                    terminate(pid).await;
                }
                let reason = match result {
                    Ok(Err(e)) => e.to_string(),
                    _ => "it did not read its input".to_owned(),
                };
                Err(format!("could not reach {name}: {reason}"))
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Reads one process's output.
struct Reader {
    cli: Cli,
    provider: ProviderKind,
    pid: u32,
    cwd: Option<String>,
    /// The session the process holds, once known.
    watched: Option<String>,
    /// A new Antigravity conversation, held until it names itself.
    unnamed: Option<Owned>,
    /// Counts its first turn as work until then.
    unnamed_turn: Option<crate::sessions::UnnamedTurn>,
    /// Initial permission picks, waiting for the CLI to name the session.
    pending_picks: perm::Picks,
    first_message: Option<live::UserMsg>,
    checkpoint: Option<crate::checkpoint::Pending>,
    /// Claude control request id → approval id, while it waits.
    asks: HashMap<String, String>,
    in_turn: Arc<Turns>,
    /// Claude's last `result` failed (or followed a stop) while it still ran: its
    /// coming idle ends the turn as interrupted.
    turn_failed: bool,
    /// Told when a new conversation names itself, or why it never did.
    named: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
}

impl Reader {
    async fn line(&mut self, line: &str) {
        let (cli, provider) = (self.cli, self.provider);
        // A process replaced by a newer one (or let go) must not move the session's
        // state, open approvals in it or stop it.
        if self.in_turn.retired() {
            return;
        }
        // Output counts as use: the idle sweep never lets go of a process at work.
        self.in_turn.touch();
        if cli == Cli::Claude
            && let Some(id) = self.watched.clone()
            && let Ok(v) = serde_json::from_str::<Value>(line)
            && self.claude_control(&id, &v).await
        {
            return;
        }
        let seen = parse_line(cli, line);
        if self.watched.is_none()
            && let Some(id) = seen.id
            && let Some(run) = self.unnamed.take()
        {
            // Before publishing the newly named conversation, keep the picks
            // that were used to start its process.
            perm::remember(provider, &id, std::mem::take(&mut self.pending_picks)).await;
            {
                let mut owned = OWNED.lock().await;
                register(&mut owned, cli, &id, run);
                if let Some(msg) = self.first_message.take() {
                    live::sent_at(provider, &id, &msg.text, msg.at);
                }
            }
            if let Some(checkpoint) = self.checkpoint.take() {
                checkpoint.finish(provider, &id).await;
            }
            self.watched = Some(id);
            self.unnamed_turn = None;
            if let Some(named) = self.named.take() {
                let _ = named.send(Ok(()));
            }
        }
        let Some(id) = self.watched.clone() else {
            if let Some(end) = seen.end
                && let Some(run) = self.unnamed.take()
            {
                // Older agy can finish without naming a conversation and wait for more input.
                end_process(&run);
                self.unnamed_turn = None;
                if let Some(named) = self.named.take() {
                    let _ = named.send(end.map_or(Ok(()), Err));
                }
            }
            return;
        };
        if let Some(mut ev) = live_event(cli, line) {
            // Claude's idle after a failed or stopped turn's `result` ends it as such,
            // not as completed.
            if ev == live::Ev::End && std::mem::take(&mut self.turn_failed) {
                ev = live::Ev::Interrupted;
            }
            live::apply(provider, &id, ev);
        } else if seen.progress {
            live::progress(provider, &id);
        }
        if let Some(state) = &seen.state {
            self.in_turn.with(|t| t.state(state));
            let busy = self.in_turn.busy();
            set_busy(provider, &id, busy);
        }
        if seen.output && self.in_turn.with(TurnState::output) {
            // Claude resumed on its own (no state events to say so).
            set_busy(provider, &id, true);
            live::apply(provider, &id, live::Ev::Running);
        }
        for tool in seen.tools {
            live::apply(provider, &id, tool);
        }
        if let Some(end) = seen.end {
            self.in_turn.with(|t| t.result(&seen.answered));
            // A queued message's turn may already be running.
            let busy = self.in_turn.busy();
            set_busy(provider, &id, busy);
            if !busy {
                // Claude's idle state ends the live turn when it reports one.
                if cli == Cli::Claude && !self.in_turn.reported() {
                    live::apply(provider, &id, live::Ev::End);
                }
            }
            let cancelled = run_tracker()
                .lock()
                .map(|g| g.cancelled.contains_key(&key(provider, &id)))
                .unwrap_or(false);
            if busy && cli == Cli::Claude {
                live::apply(provider, &id, live::Ev::CheckRecord);
            }
            if (cancelled || end.is_some()) && !busy {
                live::apply(provider, &id, live::Ev::Interrupted);
            }
            // Still busy: Claude's idle ends the turn in a moment (a later result
            // that succeeded, a message folded into the turn, says otherwise).
            self.turn_failed = cli == Cli::Claude && busy && (cancelled || end.is_some());
            if let Some(msg) = end
                && !cancelled
            {
                set_error(provider, &id, &msg);
            }
        }
    }

    /// Claude's control traffic and the frames that need an action, not a view.
    /// `true` when the line is handled.
    async fn claude_control(&mut self, id: &str, v: &Value) -> bool {
        let provider = self.provider;
        match control_of(v) {
            Some(Control::Ask(ask)) => {
                // Asks answered in SeeAgents are gone from the list; forget them here too.
                let open: HashSet<String> =
                    crate::approvals::owned_for(provider_name(provider), id)
                        .into_iter()
                        .map(|a| a.id)
                        .collect();
                self.asks.retain(|_, a| open.contains(a));
                let approval = list_ask(
                    id,
                    self.pid,
                    &ask,
                    self.cwd.as_deref(),
                    self.in_turn.clone(),
                );
                self.asks.insert(ask.request_id, approval);
                return true;
            }
            Some(Control::Silent) => return true,
            Some(Control::Reply(line)) => {
                write_to(key(provider, id), self.pid, line).await;
                return true;
            }
            None => {}
        }
        if let Some(req) = cancel_of(v) {
            if let Some(a) = self.asks.remove(&req) {
                crate::approvals::close_owned(&a);
            }
            return true;
        }
        if v.get("type").and_then(Value::as_str) == Some("control_response") {
            let r = v.get("response").cloned().unwrap_or(Value::Null);
            let request_id = r.get("request_id").and_then(Value::as_str).unwrap_or("");
            let ok = r.get("subtype").and_then(Value::as_str) == Some("success");
            let body = r.get("response").cloned().unwrap_or(Value::Null);
            if let Some(receipt) = self.in_turn.with(|t| t.modes.remove(request_id)) {
                let _ = receipt.send(if ok {
                    Ok(())
                } else {
                    Err(r
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("refused")
                        .to_owned())
                });
                return true;
            }
            let lines = self.in_turn.with(|t| t.answer(request_id, ok, &body));
            for line in lines {
                write_to(key(provider, id), self.pid, line).await;
            }
            let busy = self.in_turn.busy();
            set_busy(provider, id, busy);
            return true;
        }
        if v.get("type").and_then(Value::as_str) == Some("system")
            && v.get("subtype").and_then(Value::as_str) == Some("init")
        {
            let can = v
                .get("capabilities")
                .and_then(Value::as_array)
                .is_some_and(|c| {
                    c.iter()
                        .any(|x| x.as_str() == Some(INTERRUPT_CANCEL_QUEUED))
                });
            self.in_turn.with(|t| {
                t.cancel_queued = can;
                if let Some(names) = v.get("slash_commands").and_then(Value::as_array) {
                    t.slash_names = names
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|name| {
                            !name.is_empty()
                                && name.len() <= 128
                                && !name.starts_with('_')
                                && name
                                    .chars()
                                    .all(|c| c.is_alphanumeric() || "-_:.".contains(c))
                        })
                        .map(str::to_owned)
                        .collect();
                }
            });
        }
        if self.in_turn.with(|t| t.task_frame(v)) {
            publish_tasks(provider, id, self.in_turn.background());
        }
        if let Some(mode) = reported_mode(v) {
            self.claude_mode_changed(id, mode).await;
        }
        // A rejected login (one that retries forever, or Claude's answer to a revoked
        // or invalid token): the process keeps the token from its environment, so every
        // later call fails the same way, its background tasks' included, and nothing it
        // still runs can finish. It is let go at once, not when it goes idle (background
        // work may keep it busy for long), so the next message starts a new one with
        // the current login.
        // Follows Orca (stablyai/orca, MIT): src/main/claude/structured/lifecycle/claude-structured-event-delivery.ts
        if let Some(status) = auth_retry_status(v).or_else(|| auth_error_status(v))
            && self.in_turn.reject_login()
        {
            crate::provider_login::login_rejected(provider);
            tracing::warn!(session = %id, status, "Claude rejected its login; letting go of the process");
            set_error(provider, id, SIGN_IN_FAILED);
            let owned = OWNED.lock().await;
            if let Some(run) = owned.get(&key(provider, id)).filter(|r| r.pid == self.pid) {
                end_process(run);
            }
            return true;
        }
        false
    }

    /// Claude switched its permission mode itself (an approved plan leaves `plan`):
    /// the process and the session's pick follow, so a restart keeps the new mode.
    async fn claude_mode_changed(&self, id: &str, mode: String) {
        let provider = self.provider;
        let picks: perm::Picks = [("mode".to_owned(), mode.clone())].into();
        if perm::clean(provider, &picks).is_err() {
            return;
        }
        {
            let mut owned = OWNED.lock().await;
            match owned
                .get_mut(&key(provider, id))
                .filter(|r| Arc::ptr_eq(&r.in_turn, &self.in_turn))
            {
                Some(run) => run.mode = Some(mode.clone()),
                None => return,
            }
        }
        let stored = perm::get(provider, id);
        if perm::claude_mode(&stored).unwrap_or("manual") != mode {
            perm::remember(provider, id, picks).await;
        }
    }
}

/// The permission mode a root Claude `status` frame reports after a change, in the
/// names SeeAgents picks (`default` is `manual`). `init` only repeats the launch mode.
fn reported_mode(v: &Value) -> Option<String> {
    if v.get("type").and_then(Value::as_str) != Some("system")
        || v.get("subtype").and_then(Value::as_str) != Some("status")
        || !live::claude_root(v)
    {
        return None;
    }
    let mode = v.get("permissionMode").and_then(Value::as_str)?;
    Some(if mode == "default" { "manual" } else { mode }.to_owned())
}

fn cli_name(cli: Cli) -> &'static str {
    match cli {
        Cli::Claude => "claude",
        Cli::Agy => "agy",
    }
}

fn provider_name(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Claude => "claude",
        ProviderKind::Codex => "codex",
        ProviderKind::Antigravity => "antigravity",
    }
}

/// A `can_use_tool` control request: Claude asks whether a tool may run (or, for
/// `AskUserQuestion`, for the user's answers).
#[derive(Debug, PartialEq)]
struct ToolAsk {
    request_id: String,
    tool: String,
    input: Value,
    /// Echoed in the answer, as the SDK does.
    tool_use_id: Option<String>,
    session_rules: Vec<Value>,
}

/// Only echo scoped, provider-supplied session rules, not mode changes, global
/// rules, directory grants or suggestions for a different tool.
fn session_rules(req: &Value, tool: &str) -> Vec<Value> {
    if matches!(tool, crate::approvals::ASK_TOOL | "ExitPlanMode")
        || req.get("suppressAlwaysAllowRule").and_then(Value::as_bool) == Some(true)
        || req
            .get("suppress_always_allow_rule")
            .and_then(Value::as_bool)
            == Some(true)
    {
        return vec![];
    }
    req.get("permission_suggestions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|s| {
            s["type"] == "addRules"
                && s["destination"] == "session"
                && s["behavior"] == "allow"
                && s["rules"].as_array().is_some_and(|rules| {
                    !rules.is_empty()
                        && rules.iter().all(|r| {
                            r["toolName"] == tool
                                && r["ruleContent"]
                                    .as_str()
                                    .is_some_and(|c| !c.trim().is_empty() && c != "*")
                        })
                })
        })
        .cloned()
        .collect()
}

/// What to do with a Claude `control_request`.
#[derive(Debug, PartialEq)]
enum Control {
    /// A tool check or question for the user.
    Ask(ToolAsk),
    /// Nothing to answer (the SDK stays silent on these too).
    Silent,
    /// Answer at once with this line.
    Reply(String),
}

/// Requests the SDK leaves unanswered when nobody handles them.
/// Follows Orca (stablyai/orca, MIT): src/main/claude/relay/claude-kept-agent-responder.ts (SILENT_SUBTYPES)
const SILENT_CONTROLS: &[&str] = &[
    "remote_tool_call",
    "remote_plumbing_call",
    "remote_tools_probe",
    "remote_tools_reannounce",
    "request_user_dialog",
];

/// Classify a control request. Every one gets an answer, or Claude waits forever:
/// an MCP elicitation is declined, a malformed tool check denied, anything else
/// refused with an error.
/// Follows Orca (stablyai/orca, MIT): src/main/claude/relay/claude-kept-agent-responder.ts,
/// src/main/claude/structured/permissions/claude-structured-inbound-control.ts
fn control_of(v: &Value) -> Option<Control> {
    if v.get("type").and_then(Value::as_str) != Some("control_request") {
        return None;
    }
    let Some(request_id) = v.get("request_id").and_then(Value::as_str) else {
        return Some(Control::Silent);
    };
    let req = v.get("request").cloned().unwrap_or(Value::Null);
    let tool_use_id = req
        .get("tool_use_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    match req.get("subtype").and_then(Value::as_str) {
        Some("can_use_tool") => Some(
            match req
                .get("tool_name")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
            {
                Some(tool) => Control::Ask(ToolAsk {
                    request_id: request_id.to_owned(),
                    tool: tool.to_owned(),
                    input: req
                        .get("input")
                        .filter(|i| i.is_object())
                        .cloned()
                        .unwrap_or_else(|| json!({})),
                    tool_use_id,
                    session_rules: session_rules(&req, tool),
                }),
                None => Control::Reply(success_line(
                    request_id,
                    with_tool_use_id(
                        json!({
                            "behavior": "deny",
                            "message": "SeeAgents could not decode this permission request.",
                        }),
                        tool_use_id.as_deref(),
                    ),
                )),
            },
        ),
        Some(s) if SILENT_CONTROLS.contains(&s) => Some(Control::Silent),
        Some("elicitation") => {
            tracing::warn!(provider = "claude", "unsupported elicitation request");
            Some(Control::Reply(success_line(
                request_id,
                json!({ "action": "decline" }),
            )))
        }
        other => Some(Control::Reply(error_line(
            request_id,
            &format!(
                "Unsupported control request subtype: {}",
                other.unwrap_or("undefined")
            ),
        ))),
    }
}

/// The request id Claude withdraws (`control_cancel_request`).
fn cancel_of(v: &Value) -> Option<String> {
    (v.get("type").and_then(Value::as_str) == Some("control_cancel_request"))
        .then(|| v.get("request_id")?.as_str().map(str::to_owned))
        .flatten()
}

fn with_tool_use_id(mut result: Value, tool_use_id: Option<&str>) -> Value {
    if let Some(t) = tool_use_id {
        result["toolUseID"] = json!(t);
    }
    result
}

/// A `control_response` line answering request `request_id` with `response`.
fn success_line(request_id: &str, response: Value) -> String {
    let mut line = json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request_id, "response": response }
    })
    .to_string();
    line.push('\n');
    line
}

/// A `control_response` line refusing request `request_id`.
fn error_line(request_id: &str, error: &str) -> String {
    let mut line = json!({
        "type": "control_response",
        "response": { "subtype": "error", "request_id": request_id, "error": error }
    })
    .to_string();
    line.push('\n');
    line
}

/// The `control_response` line answering a `can_use_tool` request. Allow hands the
/// input back (with `answers` for a question); anything else denies. Both echo the
/// tool use id. A skipped question or plan tells Claude to end its turn and wait.
/// Protocol flow follows Orca (stablyai/orca, MIT): src/main/claude/relay/claude-kept-agent-responder.ts,
/// src/main/claude/structured/journal/claude-structured-prompt-replies.ts
fn permission_reply_line(
    request_id: &str,
    ask: &ToolAsk,
    reply: &crate::approvals::Reply,
) -> String {
    use crate::approvals::Decision;
    let result = match reply.decision {
        Decision::Allow | Decision::AllowAlways
            if reply.decision == Decision::Allow || !ask.session_rules.is_empty() =>
        {
            let mut updated = ask.input.clone();
            if let Some(answers) = &reply.answers
                && updated.is_object()
            {
                updated["answers"] = json!(answers);
            }
            let mut result = json!({ "behavior": "allow", "updatedInput": updated });
            if reply.decision == Decision::AllowAlways {
                result["updatedPermissions"] = json!(ask.session_rules);
            }
            result
        }
        _ => json!({
            "behavior": "deny",
            "message": match ask.tool.as_str() {
                crate::approvals::ASK_TOOL => {
                    "The user dismissed these questions without answering. End your turn and wait for them."
                }
                "ExitPlanMode" => {
                    "The user dismissed this plan without approving it. End your turn and wait for them to say what to change."
                }
                _ => "The user denied this in SeeAgents",
            },
        }),
    };
    success_line(
        request_id,
        with_tool_use_id(result, ask.tool_use_id.as_deref()),
    )
}

/// List a Claude ask; its answer goes back to process `pid` of session `id`.
fn list_ask(id: &str, pid: u32, ask: &ToolAsk, cwd: Option<&str>, turns: Arc<Turns>) -> String {
    let k = key(ProviderKind::Claude, id);
    let held = ToolAsk {
        request_id: ask.request_id.clone(),
        tool: ask.tool.clone(),
        input: ask.input.clone(),
        tool_use_id: ask.tool_use_id.clone(),
        session_rules: ask.session_rules.clone(),
    };
    let detail = (!ask.session_rules.is_empty()).then(|| {
        let rules = ask
            .session_rules
            .iter()
            .flat_map(|s| s["rules"].as_array().into_iter().flatten())
            .filter_map(|r| {
                Some(format!(
                    "{}({})",
                    r["toolName"].as_str()?,
                    r["ruleContent"].as_str()?
                ))
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "{}\n\nSession rules:\n{}",
            crate::approvals::detail_of(&ask.tool, &ask.input),
            rules
        )
    });
    crate::approvals::open_owned(
        crate::approvals::Ask {
            provider: "claude",
            session_id: id,
            tool: &ask.tool,
            detail,
            input: &ask.input,
            questions: None,
            allow_always: !ask.session_rules.is_empty(),
            cwd,
        },
        Box::new(move |reply| {
            Box::pin(async move {
                // The process that asked is no longer the session's: the answer cannot reach it.
                if turns.retired() {
                    return false;
                }
                let line = permission_reply_line(&held.request_id, &held, &reply);
                write_to(k, pid, line).await
            })
        }),
    )
}

/// Write a line to the stdin of process `pid` holding session `k` (if it still does).
/// A process that cannot take it any more is let go: the next message starts another.
async fn write_to(k: String, pid: u32, line: String) -> bool {
    let Some((stdin, in_turn)) = OWNED
        .lock()
        .await
        .get(&k)
        .filter(|r| r.pid == pid)
        .map(|r| (r.stdin.clone(), r.in_turn.clone()))
    else {
        return false;
    };
    if let Err(e) = write_held(&stdin, &line, WRITE_TIMEOUT).await {
        tracing::warn!(key = %k, "owned session stdin failed ({e}); letting it go");
        let_go(&k, pid).await;
        return false;
    }
    in_turn.used();
    true
}

/// Whether a stream-json process holds this session now.
pub async fn claude_commands(id: &str) -> Vec<crate::sessions::SlashCommand> {
    OWNED
        .lock()
        .await
        .get(&key(ProviderKind::Claude, id))
        .map(|proc| {
            proc.in_turn.with(|t| {
                t.slash_names
                    .iter()
                    .map(|name| crate::sessions::SlashCommand {
                        name: name.clone(),
                        insert: format!("/{name} "),
                        description: String::new(),
                        kind: "command",
                        scope: "session",
                    })
                    .collect()
            })
        })
        .unwrap_or_default()
}

pub async fn holds(provider: ProviderKind, id: &str) -> bool {
    OWNED.lock().await.contains_key(&key(provider, id))
}

/// Whether the process may be let go now: no turn runs in it, including one Claude
/// started on its own, and nothing waits on an answer.
fn idle(k: &str, run: &Owned) -> bool {
    let busy = run_tracker()
        .lock()
        .map(|g| *g.running.get(k).unwrap_or(&false))
        .unwrap_or(false);
    let asking = k
        .split_once(':')
        .is_some_and(|(p, id)| crate::approvals::waiting(p, id));
    !run.in_turn.retired()
        && !run.in_turn.active()
        && !busy
        && !asking
        && run.in_turn.with(|t| t.modes.is_empty())
}

/// Claude sessions held now and idle (no turn, nothing asked), with how long.
pub(super) async fn idle_sessions() -> Vec<(String, Duration)> {
    OWNED
        .lock()
        .await
        .iter()
        .filter(|(k, run)| k.starts_with("claude:") && idle(k, run))
        .map(|(k, run)| (k.clone(), run.last_active().elapsed()))
        .collect()
}

/// Ask a held Claude session to summarise itself (`/compact`). It runs as a turn;
/// the time of the last message is left alone so the idle clock keeps counting.
/// `idle_for`: only when nothing was written or read for that long (the idle sweep,
/// which looked at the session a moment ago).
pub(super) async fn compact(
    id: &str,
    auto: bool,
    idle_for: Option<Duration>,
) -> Result<(), String> {
    let provider = ProviderKind::Claude;
    let k = key(provider, id);
    let uuid = new_uuid();
    let (stdin, in_turn, pid) = {
        let owned = OWNED.lock().await;
        let run = owned
            .get(&k)
            .ok_or("SeeAgents is not running this session")?;
        if !idle(&k, run) || idle_for.is_some_and(|d| run.last_active().elapsed() < d) {
            return Err("the session is busy".into());
        }
        // Counted before it is written, under the lock: a send meanwhile sees it.
        run.in_turn.start(uuid.clone());
        set_busy(provider, id, true);
        live::compacting(provider, id, auto);
        (run.stdin.clone(), run.in_turn.clone(), run.pid)
    };
    if let Err(e) = write_held(
        &stdin,
        &Cli::Claude.user_line("/compact", &uuid),
        WRITE_TIMEOUT,
    )
    .await
    {
        in_turn.with(|t| t.unsend(&uuid));
        let_go(&k, pid).await;
        return Err(format!("could not reach the session: {e}"));
    }
    Ok(())
}

/// Remove an idle process from the map; admission waits for its actual exit.
/// `end_tasks`: also one in which background tasks run.
pub(super) fn release(owned: &mut HashMap<String, Owned>, k: &str, end_tasks: bool) -> Option<u32> {
    if owned
        .get(k)
        .is_some_and(|run| idle(k, run) && (end_tasks || run.in_turn.background() == 0))
        && let Some(run) = owned.remove(k)
    {
        registry::evicting(k, run.pid);
        return Some(run.pid);
    }
    None
}

/// Let go of sessions idle past `limit`, not in a turn and with no background task.
/// Output counts as use.
pub(super) async fn sweep(limit: Duration) {
    let owned = OWNED.lock().await;
    for (k, run) in owned.iter() {
        let tasks = run.in_turn.background();
        if let Some(id) = k.strip_prefix("claude:") {
            // Some may only have expired (`TASKS_FOR`).
            publish_tasks(ProviderKind::Claude, id, tasks);
        }
        if tasks == 0 && run.last_active().elapsed() >= limit && idle(k, run) {
            tracing::info!(key = %k, "letting go of an idle owned session");
            end_process(run);
        }
    }
}

/// A control request line of ours, with its request id.
fn control_line(request: Value) -> (String, String) {
    let id = format!("seeagents-{}", uuid::Uuid::new_v4());
    let mut line = json!({
        "type": "control_request",
        "request_id": id,
        "request": request,
    })
    .to_string();
    line.push('\n');
    (id, line)
}

/// Claude's stream-json control message that stops the running turn but keeps the
/// session open. `cancel_queued`: also drop the messages waiting behind it (when
/// `init` offers it; otherwise its receipt names them, see `TurnState::answer`).
/// Protocol flow follows Orca (stablyai/orca, MIT): src/main/claude/structured/turns/claude-structured-control-actions.ts,
/// src/main/claude/relay/claude-kept-agent-query.ts
fn interrupt_line(cancel_queued: bool) -> (String, String) {
    let mut request = json!({ "subtype": "interrupt" });
    if cancel_queued {
        request["cancel_queued"] = json!(true);
    }
    control_line(request)
}

/// Stop the current turn of an owned session. Claude is asked to interrupt (the
/// process stays for the next message, and the messages queued behind the turn are
/// cancelled) and ended if it does not within a few seconds; nothing is sent when
/// no turn runs. Antigravity has no interrupt, so its process ends (the next message
/// starts it again). `false` when it is not ours.
pub async fn stop(provider: ProviderKind, id: &str) -> bool {
    stop_of(provider, id, None).await
}

/// `stop`, of process `only` when given (a process stopping its own turn must not
/// stop one that replaced it).
async fn stop_of(provider: ProviderKind, id: &str, only: Option<u32>) -> bool {
    let Some(cli) = Cli::of(provider) else {
        return false;
    };
    let k = key(provider, id);
    let owned = OWNED.lock().await;
    let Some((stdin, in_turn, pid)) = owned
        .get(&k)
        .filter(|r| only.is_none_or(|p| p == r.pid))
        .map(|r| (r.stdin.clone(), r.in_turn.clone(), r.pid))
    else {
        return false;
    };
    // Seen by a send whose write this stop cuts off (see `send`).
    in_turn.stops.fetch_add(1, Ordering::SeqCst);
    let cancelled = || {
        if let Ok(mut g) = run_tracker().lock() {
            g.cancelled.insert(k.clone(), true);
            g.running.insert(k.clone(), false);
        }
    };
    if cli == Cli::Claude {
        let asking = crate::approvals::waiting(provider_name(provider), id);
        if !in_turn.active() && !asking {
            // Nothing runs: an interrupt would do nothing.
            set_busy(provider, id, false);
            live::ended(provider, id);
            return true;
        }
        let (req, line) = interrupt_line(in_turn.with(|t| t.cancel_queued));
        // Known before it is written: its receipt can come back at once, and the
        // interrupted turn's error result must find the stop already recorded.
        in_turn.with(|t| t.interrupted(&req));
        cancelled();
        let (epoch, settled) = (in_turn.epoch(), in_turn.settled());
        drop(owned);
        if write_held(&stdin, &line, STOP_WRITE_TIMEOUT).await.is_ok() {
            let owned = OWNED.lock().await;
            if !owned
                .get(&k)
                .is_some_and(|run| Arc::ptr_eq(&run.in_turn, &in_turn))
            {
                return true;
            }
            registry::set_busy(&k, false);
            // Nothing asked in the turn can be answered after it.
            crate::approvals::clear_owned(provider_name(provider), Some(id));
            // The process ends only if the stopped turn is still running: it did not
            // go idle since, and no message was sent after the stop.
            tokio::spawn(async move {
                tokio::time::sleep(INTERRUPT_GRACE).await;
                let owned = OWNED.lock().await;
                let Some(run) = owned
                    .get(&k)
                    .filter(|run| Arc::ptr_eq(&run.in_turn, &in_turn))
                else {
                    return;
                };
                if in_turn.busy() && in_turn.epoch() == epoch && in_turn.settled() == settled {
                    end_process(run);
                } else if let Ok(mut g) = run_tracker().lock() {
                    // The turn ended by the interrupt: the next turn's errors count again.
                    g.cancelled.remove(&k);
                }
            });
            return true;
        }
        in_turn.with(|t| t.interrupts.remove(&req));
    } else {
        cancelled();
        drop(owned);
    }
    // Only the process stopped: one that took over the session meanwhile stays.
    let_go(&k, pid).await;
    true
}

/// End the process holding session `id`, in a turn or not (its transcript is going
/// to the trash). The reader ends the process tree and lets go of the session.
/// Returns the pid to wait for, `None` when it is not ours.
pub(super) async fn close(provider: ProviderKind, id: &str) -> Option<u32> {
    let k = key(provider, id);
    let owned = OWNED.lock().await;
    let run = owned.get(&k)?;
    crate::approvals::clear_owned(provider_name(provider), Some(id));
    end_process(run);
    Some(run.pid)
}

/// App shutdown: interrupt running Claude turns and close every stdin, so each CLI
/// ends on its own. Returns the pids to wait for.
pub(super) async fn close_all() -> Vec<u32> {
    let runs: Vec<(String, Owned)> = OWNED.lock().await.drain().collect();
    let mut pids = Vec::new();
    for (k, run) in runs {
        if k.starts_with("claude:") && run.in_turn.busy() {
            let (_, line) = interrupt_line(run.in_turn.with(|t| t.cancel_queued));
            let _ = write_held(&run.stdin, &line, Duration::from_millis(500)).await;
        }
        pids.push(run.pid);
    }
    // Unnamed agy conversations are held by their readers; they are in the registry.
    for rec in registry::list() {
        if rec.provider == ProviderKind::Antigravity
            && rec.key.starts_with("antigravity:pending-")
            && let Some(pid) = rec.pid
        {
            pids.push(pid);
        }
    }
    pids
}

#[cfg(all(test, unix))]
mod process_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn only_a_claude_that_lists_suggestions_is_started_with_them() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("seeagents-help-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, help, can) in [
            ("new", "--print --prompt-suggestions", true),
            ("old", "--print", false),
        ] {
            let bin = dir.join(name);
            std::fs::write(&bin, format!("#!/bin/sh\necho '{help}'\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(knows_suggestions(&bin).await, can, "{name}");
        }
        assert!(!knows_suggestions(&dir.join("missing")).await);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_process_restarts_when_suggestions_are_turned_on_or_off() {
        assert!(suggestions_changed(true, false, || true));
        assert!(suggestions_changed(false, true, || true));
        assert!(!suggestions_changed(false, true, || false), "too old");
        assert!(!suggestions_changed(true, true, || false), "just updated");
        assert!(!suggestions_changed(false, false, || true));
    }

    #[test]
    fn claude_user_message_is_one_stream_json_line() {
        let line = Cli::Claude.user_line("hi \"there\"\nnext", "u-1");
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["type"], "user");
        assert_eq!(v["uuid"], "u-1");
        assert_eq!(v["parent_tool_use_id"], Value::Null);
        assert_eq!(v["message"]["role"], "user");
        assert_eq!(v["message"]["content"][0]["text"], "hi \"there\"\nnext");
    }

    #[test]
    fn agy_user_message_is_one_event_line() {
        let line = Cli::Agy.user_line("two\nlines", "");
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["event"], "user");
        assert_eq!(v["message"]["role"], "user");
        assert_eq!(v["message"]["content"], "two\nlines");
    }

    #[test]
    fn claude_result_ends_the_turn() {
        let ok = parse_line(
            Cli::Claude,
            r#"{"type":"result","is_error":false,"result":"hi"}"#,
        );
        assert_eq!(ok.end, Some(None));
        let bad = parse_line(
            Cli::Claude,
            r#"{"type":"result","is_error":true,"result":"boom"}"#,
        );
        assert_eq!(bad.end, Some(Some("boom".into())));
        assert_eq!(parse_line(Cli::Claude, "not json"), Seen::default());
        assert!(
            parse_line(
                Cli::Claude,
                r#"{"type":"assistant","parent_tool_use_id":null}"#
            )
            .output
        );
    }

    #[test]
    fn subagent_frames_never_settle_the_turn() {
        // From a background subagent's run (Orca's claude-subagent-permission-frames.json).
        let sub = parse_line(
            Cli::Claude,
            r#"{"type":"result","is_error":true,"result":"x","parent_tool_use_id":"toolu_1"}"#,
        );
        assert_eq!(sub, Seen::default());
        let sub = parse_line(
            Cli::Claude,
            r#"{"type":"assistant","parent_tool_use_id":"toolu_0113"}"#,
        );
        assert!(!sub.output);
    }

    #[test]
    fn a_result_names_the_messages_it_answered() {
        // A message sent mid-turn was folded in: one result for both (Orca's fold capture).
        let fold = parse_line(
            Cli::Claude,
            r#"{"type":"result","subtype":"success","is_error":false,"num_turns":3,"user_message_uuid":"A","user_message_uuids":["A","B"]}"#,
        );
        assert_eq!(fold.answered, vec!["A".to_owned(), "B".to_owned()]);
        let one = parse_line(
            Cli::Claude,
            r#"{"type":"result","is_error":false,"user_message_uuid":"C"}"#,
        );
        assert_eq!(one.answered, vec!["C".to_owned()]);
        let state = parse_line(
            Cli::Claude,
            r#"{"type":"system","subtype":"session_state_changed","state":"requires_action"}"#,
        );
        assert_eq!(state.state.as_deref(), Some("requires_action"));
    }

    #[test]
    fn agy_events_name_the_conversation_and_end_turns() {
        let init = parse_line(
            Cli::Agy,
            r#"{"event":"init","conversation_id":"4c1eb175-98eb-4c9e-8be6-772032667d98","init":{}}"#,
        );
        assert_eq!(
            init.id.as_deref(),
            Some("4c1eb175-98eb-4c9e-8be6-772032667d98")
        );
        assert_eq!(init.end, None);
        let step = parse_line(
            Cli::Agy,
            r#"{"event":"step_update","step_update":{"conversation_id":"abc-1","step_index":30,"step_type":"agent_response","text_delta":"hello"}}"#,
        );
        assert_eq!(step.id.as_deref(), Some("abc-1"));
        let done = parse_line(
            Cli::Agy,
            r#"{"event":"result","result":{"conversation_id":"abc-1","status":"SUCCESS","response":"X"}}"#,
        );
        assert_eq!(done.id.as_deref(), Some("abc-1"));
        assert_eq!(done.end, Some(None));
        let failed = parse_line(
            Cli::Agy,
            r#"{"event":"result","result":{"status":"ERROR","error":{"message":"quota"}}}"#,
        );
        assert_eq!(failed.end, Some(Some("quota".into())));
        let failed = parse_line(
            Cli::Agy,
            r#"{"event":"result","result":{"status":"ERROR","error":"nope"}}"#,
        );
        assert_eq!(failed.end, Some(Some("nope".into())));
        // An id that could pass for a flag is never taken.
        let odd = parse_line(Cli::Agy, r#"{"event":"init","conversation_id":"--x"}"#);
        assert_eq!(odd.id, None);
    }

    #[test]
    fn tool_checks_arrive_as_control_requests() {
        // Shape seen from `claude -p --permission-prompt-tool stdio` (2.1.x).
        let v: Value = serde_json::from_str(
            r#"{"type":"control_request","request_id":"8c38","request":{"subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash","input":{"command":"touch b.txt"},"permission_suggestions":[],"tool_use_id":"toolu_1"}}"#,
        )
        .unwrap();
        let Some(Control::Ask(ask)) = control_of(&v) else {
            panic!("an ask")
        };
        assert_eq!(ask.request_id, "8c38");
        assert_eq!(ask.tool, "Bash");
        assert_eq!(ask.tool_use_id.as_deref(), Some("toolu_1"));
        assert_eq!(ask.input["command"], "touch b.txt");
        assert_eq!(control_of(&json!({"type":"assistant"})), None);
        assert_eq!(
            cancel_of(&json!({"type":"control_cancel_request","request_id":"8c38"})).as_deref(),
            Some("8c38")
        );
        assert_eq!(cancel_of(&json!({"type":"result"})), None);
    }

    #[test]
    fn session_permission_reply_echoes_only_offered_session_rules() {
        use crate::approvals::{Decision, Reply};
        let session = json!({"type":"addRules", "destination":"session", "behavior":"allow",
            "rules":[{"toolName":"Read", "ruleContent":"notes.txt"}]});
        let mut req = json!({"type":"control_request", "request_id":"r", "request":{
            "subtype":"can_use_tool","tool_name":"Read","input":{"file_path":"notes.txt"},
            "permission_suggestions":[session, {"type":"setMode","destination":"session","mode":"default"},
                {"type":"addRules","destination":"localSettings","behavior":"allow","rules":[{"toolName":"Read","ruleContent":"notes.txt"}]},
                {"type":"addRules","destination":"session","behavior":"allow","rules":[{"toolName":"Read","ruleContent":"*"}]}]
        }});
        let Some(Control::Ask(ask)) = control_of(&req) else {
            panic!("an ask")
        };
        assert_eq!(ask.session_rules, vec![session.clone()]);
        for (decision, expected) in [
            (Decision::Allow, Value::Null),
            (Decision::AllowAlways, json!([session])),
        ] {
            let response: Value = serde_json::from_str(&permission_reply_line(
                "r",
                &ask,
                &Reply {
                    decision,
                    answers: None,
                },
            ))
            .unwrap();
            assert_eq!(response["response"]["response"]["behavior"], "allow");
            assert_eq!(
                response["response"]["response"]["updatedPermissions"],
                expected
            );
        }
        req["request"]["suppress_always_allow_rule"] = json!(true);
        let Some(Control::Ask(ask)) = control_of(&req) else {
            panic!("an ask")
        };
        assert!(ask.session_rules.is_empty());
        req["request"]["suppress_always_allow_rule"] = json!(false);
        req["request"]["tool_name"] = json!(crate::approvals::ASK_TOOL);
        assert!(session_rules(&req["request"], crate::approvals::ASK_TOOL).is_empty());
    }

    #[test]
    fn every_other_control_request_gets_an_answer() {
        let reply = |v: Value| -> Value {
            let Some(Control::Reply(line)) = control_of(&v) else {
                panic!("a reply for {v}")
            };
            assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
            serde_json::from_str(line.trim()).unwrap()
        };
        let e = reply(
            json!({"type":"control_request","request_id":"e1","request":{"subtype":"elicitation","message":"?"}}),
        );
        assert_eq!(e["response"]["subtype"], "success");
        assert_eq!(e["response"]["request_id"], "e1");
        assert_eq!(e["response"]["response"]["action"], "decline");
        let u = reply(
            json!({"type":"control_request","request_id":"u1","request":{"subtype":"hook_callback","callback_id":"x"}}),
        );
        assert_eq!(u["response"]["subtype"], "error");
        assert_eq!(u["response"]["request_id"], "u1");
        assert!(
            u["response"]["error"]
                .as_str()
                .unwrap()
                .contains("hook_callback")
        );
        // A tool check without a tool is denied, not dropped.
        let bad = reply(
            json!({"type":"control_request","request_id":"b1","request":{"subtype":"can_use_tool","tool_use_id":"toolu_9","input":{}}}),
        );
        assert_eq!(bad["response"]["subtype"], "success");
        assert_eq!(bad["response"]["response"]["behavior"], "deny");
        assert_eq!(bad["response"]["response"]["toolUseID"], "toolu_9");
        assert_eq!(
            control_of(
                &json!({"type":"control_request","request_id":"s1","request":{"subtype":"remote_tools_probe"}})
            ),
            Some(Control::Silent)
        );
    }

    #[test]
    fn answers_go_back_as_control_responses() {
        use crate::approvals::{Decision, Reply};
        let input = json!({ "command": "touch b.txt" });
        let ask = |tool: &str, input: &Value| ToolAsk {
            request_id: "r".into(),
            tool: tool.into(),
            input: input.clone(),
            tool_use_id: Some("toolu_1".into()),
            session_rules: vec![],
        };
        let parse = |l: String| -> Value {
            assert!(l.ends_with('\n') && l.matches('\n').count() == 1);
            serde_json::from_str(l.trim()).unwrap()
        };
        let allow = parse(permission_reply_line(
            "r1",
            &ask("Bash", &input),
            &Reply {
                decision: Decision::Allow,
                answers: None,
            },
        ));
        assert_eq!(allow["type"], "control_response");
        assert_eq!(allow["response"]["subtype"], "success");
        assert_eq!(allow["response"]["request_id"], "r1");
        assert_eq!(allow["response"]["response"]["behavior"], "allow");
        assert_eq!(allow["response"]["response"]["updatedInput"], input);
        assert_eq!(allow["response"]["response"]["toolUseID"], "toolu_1");
        let deny = parse(permission_reply_line(
            "r2",
            &ask("Bash", &input),
            &Reply::NONE,
        ));
        assert_eq!(deny["response"]["response"]["behavior"], "deny");
        assert_eq!(deny["response"]["response"]["toolUseID"], "toolu_1");
        assert!(
            deny["response"]["response"]["message"]
                .as_str()
                .unwrap()
                .contains("denied")
        );
        let q = json!({ "questions": [{ "question": "Color?", "options": [] }] });
        let skipped = parse(permission_reply_line(
            "r4",
            &ask(crate::approvals::ASK_TOOL, &q),
            &Reply::NONE,
        ));
        assert!(
            skipped["response"]["response"]["message"]
                .as_str()
                .unwrap()
                .contains("End your turn and wait")
        );
        let answered = parse(permission_reply_line(
            "r3",
            &ask(crate::approvals::ASK_TOOL, &q),
            &Reply {
                decision: Decision::Allow,
                answers: Some([("Color?".to_owned(), "Blue".to_owned())].into()),
            },
        ));
        let updated = &answered["response"]["response"]["updatedInput"];
        assert_eq!(updated["answers"]["Color?"], "Blue");
        assert_eq!(updated["questions"], q["questions"]);
    }

    #[test]
    fn permission_modes_switch_in_place_or_restart() {
        let a = |m: &str| {
            vec![
                "--model".to_owned(),
                "opus".to_owned(),
                format!("--permission-mode={m}"),
            ]
        };
        // The mode never counts as a new model choice.
        assert!(same_choice(&a("plan"), &a("acceptEdits")));
        assert!(!same_choice(
            &a("plan"),
            &["--model".to_owned(), "haiku".to_owned()]
        ));
        assert_eq!(switch_for(None, Some("plan"), false), Switch::None);
        assert_eq!(switch_for(Some("plan"), Some("plan"), false), Switch::None);
        assert_eq!(
            switch_for(Some("acceptEdits"), None, false),
            Switch::Live("acceptEdits".into())
        );
        // Bypass only in a process that started in it.
        assert_eq!(
            switch_for(Some("bypassPermissions"), Some("plan"), false),
            Switch::Restart
        );
        assert_eq!(
            switch_for(Some("bypassPermissions"), Some("plan"), true),
            Switch::Live("bypassPermissions".into())
        );
        let (id, line) = mode_line("manual");
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["type"], "control_request");
        assert_eq!(v["request_id"], id);
        assert_eq!(
            v["request"],
            json!({ "subtype": "set_permission_mode", "mode": "default" })
        );
        let (_, line) = mode_line("dontAsk");
        assert!(line.contains(r#""mode":"dontAsk""#));
    }

    #[test]
    fn a_refused_mode_is_not_taken_for_a_turn_receipt() {
        let mut t = TurnState::new("u1".into());
        let (tx, _rx) = tokio::sync::oneshot::channel();
        t.modes.insert("m1".into(), tx);
        // Our own bookkeeping keeps them apart from interrupt receipts.
        assert!(t.answer("m1", false, &json!({})).is_empty());
        assert!(t.modes.contains_key("m1"));
    }

    #[test]
    fn interrupt_is_a_control_request() {
        let (id, line) = interrupt_line(false);
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["type"], "control_request");
        assert_eq!(v["request"]["subtype"], "interrupt");
        assert_eq!(v["request_id"], id.as_str());
        assert!(id.starts_with("seeagents-"));
        assert!(v["request"].get("cancel_queued").is_none());
        let (_, line) = interrupt_line(true);
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["request"]["cancel_queued"], true);
    }

    #[test]
    fn folders_never_count_as_a_new_choice() {
        let a = vec!["--model=opus".to_owned(), "--add-dir=/a".to_owned()];
        let b = vec!["--model=opus".to_owned()];
        assert!(same_choice(&a, &b));
        assert!(!same_choice(&a, &["--model=haiku".to_owned()]));
    }

    #[test]
    fn a_folded_message_settles_with_the_turn() {
        // Without state events: A runs, B is sent mid-turn and folded in.
        let mut t = TurnState::new("A".into());
        t.sent("B".into());
        assert!(t.busy());
        t.result(&["A".into(), "B".into()]);
        assert!(!t.busy(), "one result answered both");
        // B queued behind A as its own turn.
        let mut t = TurnState::new("A".into());
        t.sent("B".into());
        t.result(&["A".into()]);
        assert!(t.busy(), "the queued turn is running now");
        t.result(&["B".into()]);
        assert!(!t.busy());
        // An older CLI (or Antigravity) names nothing: one result, one message.
        let mut t = TurnState::new(String::new());
        t.sent(String::new());
        t.result(&[]);
        assert!(t.busy());
        t.result(&[]);
        t.result(&[]); // a stray result never goes below zero
        assert!(!t.busy());
    }

    #[test]
    fn claude_state_decides_when_it_reports_one() {
        let mut t = TurnState::new("A".into());
        t.state("running");
        t.sent("B".into());
        t.result(&["A".into(), "B".into()]);
        assert!(t.busy(), "busy until Claude says idle");
        t.state("idle");
        assert!(!t.busy() && t.pending.is_empty());
        // A background subagent asks after the parent's result.
        t.state("requires_action");
        assert!(t.busy());
        t.result(&[]);
        assert!(t.busy());
        t.state("idle");
        // A message written while idle counts until Claude says `running`.
        t.sent("C".into());
        assert!(t.busy());
    }

    #[test]
    fn a_turn_claude_starts_itself_is_busy() {
        let mut t = TurnState::new("A".into());
        t.result(&["A".into()]);
        assert!(!t.busy());
        assert!(t.output(), "a background task woke Claude");
        assert!(t.busy());
        assert!(!t.output());
        t.result(&[]);
        assert!(!t.busy());
        // Output of a turn we started is not news.
        t.sent("B".into());
        assert!(!t.output());
    }

    #[test]
    fn a_stop_cancels_the_queued_messages() {
        // `interrupt_cancel_queued_v1`: the receipt lists what it cancelled.
        let mut t = TurnState::new("A".into());
        t.sent("B".into());
        t.interrupted("i1");
        let more = t.answer("i1", true, &json!({"still_queued":[],"cancelled":["B"]}));
        assert!(more.is_empty());
        assert_eq!(t.pending, VecDeque::from(["A".to_owned()]));
        t.result(&["A".into()]);
        assert!(!t.busy());
        // Otherwise each message still queued is withdrawn on its own.
        let mut t = TurnState::new("A".into());
        t.sent("B".into());
        t.interrupted("i2");
        let more = t.answer("i2", true, &json!({"still_queued":["B"]}));
        assert_eq!(more.len(), 1);
        let v: Value = serde_json::from_str(more[0].trim()).unwrap();
        assert_eq!(v["request"]["subtype"], "cancel_async_message");
        assert_eq!(v["request"]["message_uuid"], "B");
        let req = v["request_id"].as_str().unwrap().to_owned();
        t.answer(&req, true, &json!({"cancelled": true}));
        t.result(&["A".into()]);
        assert!(!t.busy());
        // An older CLI with no receipt drops its queue; the turn's result ends it.
        let mut t = TurnState::new("A".into());
        t.sent("B".into());
        t.interrupted("i3");
        t.answer("i3", true, &json!({}));
        assert!(t.busy());
        t.result(&[]);
        assert!(!t.busy());
        // Answers to requests we never sent change nothing.
        let mut t = TurnState::new("A".into());
        assert!(t.answer("x", true, &json!({"cancelled":["A"]})).is_empty());
        assert!(t.busy());
    }

    #[test]
    fn a_late_idle_leaves_a_new_message_to_stop() {
        let mut t = TurnState::new("A".into());
        t.state("running");
        t.sent("B".into());
        // A's idle, read after B was written.
        t.state("idle");
        assert!(!t.busy());
        assert!(t.active(), "a stop must still interrupt B");
        t.state("running");
        t.result(&["B".into()]);
        t.state("idle");
        assert!(!t.active());
        // A failed write takes its message back.
        t.sent("C".into());
        t.unsend("C");
        assert!(!t.unconfirmed() && t.pending.is_empty());
    }

    #[test]
    fn a_result_naming_no_message_confirms_the_one_it_answered() {
        // An older Claude: its results name no message.
        let mut t = TurnState::new("A".into());
        t.result(&[]);
        t.sent("B".into());
        assert!(t.active());
        t.result(&[]);
        assert!(
            !t.active(),
            "an answered message still counted as on its way"
        );
        // Antigravity: its messages carry no uuid, and a failed write takes back one.
        let mut t = TurnState::new(String::new());
        t.sent(String::new());
        t.unsend("");
        assert_eq!(t.pending.len(), 1);
        t.result(&[]);
        assert!(!t.active());
    }

    #[test]
    fn every_return_to_idle_is_counted() {
        let mut t = TurnState::new("A".into());
        t.result(&[]);
        assert_eq!(t.settled, 1);
        t.state("running");
        t.state("idle");
        assert_eq!(t.settled, 2);
        // Still busy after a result: nothing settled.
        t.state("running");
        t.sent("B".into());
        t.result(&["B".into()]);
        assert_eq!(t.settled, 2);
    }

    #[test]
    fn a_rejected_login_stops_retrying() {
        let retry = |status: u64, attempt: u64| {
            json!({"type":"system","subtype":"api_retry","attempt":attempt,"max_retries":10,
                "error_status":status,"error":"authentication_failed"})
        };
        assert_eq!(auth_retry_status(&retry(403, 1)), Some(403));
        assert_eq!(
            auth_retry_status(&retry(401, 2)),
            None,
            "Claude refreshes first"
        );
        assert_eq!(auth_retry_status(&retry(401, 3)), Some(401));
        assert_eq!(auth_retry_status(&retry(529, 5)), None);
        let mut sub = retry(403, 1);
        sub["parent_tool_use_id"] = json!("toolu_1");
        assert_eq!(auth_retry_status(&sub), None);
    }

    #[test]
    fn a_revoked_login_is_seen_without_retries() {
        // The line Claude Code 2.1 writes for a revoked token.
        let revoked = json!({"type":"assistant","error":"authentication_failed",
            "isApiErrorMessage":true,"apiErrorStatus":401,"apiError":"token_revoked",
            "message":{"role":"assistant","model":"<synthetic>","content":[{"type":"text",
            "text":"Failed to authenticate: OAuth token revoked. Please log in again or contact your administrator."}]}});
        assert_eq!(auth_error_status(&revoked), Some(401));
        let sdk = json!({"type":"assistant","error":"authentication_failed","parent_tool_use_id":null,
            "message":{"role":"assistant","content":[]}});
        assert_eq!(auth_error_status(&sdk), Some(401));
        let forbidden = json!({"type":"assistant","isApiErrorMessage":true,"apiErrorStatus":403});
        assert_eq!(auth_error_status(&forbidden), Some(403));
        let overloaded = json!({"type":"assistant","isApiErrorMessage":true,"apiErrorStatus":529});
        assert_eq!(auth_error_status(&overloaded), None);
        let mut sub = revoked.clone();
        sub["parent_tool_use_id"] = json!("toolu_1");
        assert_eq!(
            auth_error_status(&sub),
            None,
            "a subagent's error is not the session's"
        );
        let plain = json!({"type":"assistant","message":{"role":"assistant","content":[]}});
        assert_eq!(auth_error_status(&plain), None);
        let retry = json!({"type":"system","subtype":"api_retry","error":"authentication_failed"});
        assert_eq!(auth_error_status(&retry), None);
    }

    #[test]
    fn inherited_agent_identity_is_not_passed_on() {
        let env = [
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_SESSION_ID", "x"),
            ("CLAUDE_CODE_ENTRYPOINT", "sdk-ts"),
            ("CLAUDE_CODE_MESSAGING_SOCKET", "/s"),
            ("CODEX_THREAD_ID", "t"),
            ("ANTHROPIC_API_KEY", "k"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "o"),
            ("ANTHROPIC_CUSTOM_HEADERS", "Authorization: Bearer z"),
            ("PATH", "/bin"),
            ("HOME", "/h"),
            ("CLAUDE_CONFIG_DIR", "/c"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        let claude = stripped_env(Cli::Claude, env.clone());
        for k in [
            "CLAUDECODE",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CODE_ENTRYPOINT",
            "CLAUDE_CODE_MESSAGING_SOCKET",
            "CODEX_THREAD_ID",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "ANTHROPIC_CUSTOM_HEADERS",
        ] {
            assert!(claude.iter().any(|x| x == k), "{k}");
        }
        for k in ["PATH", "HOME", "CLAUDE_CONFIG_DIR"] {
            assert!(!claude.iter().any(|x| x == k), "{k}");
        }
        // Antigravity keeps Anthropic credentials (they are not its own).
        let agy = stripped_env(Cli::Agy, env);
        assert!(agy.iter().any(|x| x == "CLAUDECODE"));
        assert!(!agy.iter().any(|x| x == "ANTHROPIC_API_KEY"));
        assert!(!auth_like_headers("X-Trace: 1"));
    }

    /// Drives a real `claude --model haiku` in a temp folder: a message sent mid-turn,
    /// a stop with a message queued, and a denied tool. Run with
    /// `SEEAGENTS_LIVE_CLAUDE=$(which claude) cargo test --lib live_claude -- --ignored --nocapture`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real Claude Code process"]
    async fn live_claude() {
        let Some(bin) = std::env::var_os("SEEAGENTS_LIVE_CLAUDE") else {
            return;
        };
        let bin = std::path::PathBuf::from(bin);
        // No journal here (no data folder): nothing from a last run to decide.
        registry::mark_reconciled();
        let dir = std::path::PathBuf::from(format!("/private/tmp/seeagents-live-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let args = || vec!["--model=haiku".to_owned()];
        let p = ProviderKind::Claude;
        let turns = |id: &str| {
            let id = id.to_owned();
            async move {
                OWNED
                    .lock()
                    .await
                    .get(&key(ProviderKind::Claude, &id))
                    .map(|r| r.in_turn.clone())
            }
        };
        let wait_idle = |id: &str, secs: u64| {
            let id = id.to_owned();
            async move {
                for _ in 0..secs * 10 {
                    let t = OWNED
                        .lock()
                        .await
                        .get(&key(ProviderKind::Claude, &id))
                        .map(|r| r.in_turn.busy());
                    if t == Some(false) && !is_busy(ProviderKind::Claude, &id) {
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                false
            }
        };
        let long = "Reply with text only, no tools. Write the numbers from one to one hundred \
                    in English words, one per line.";

        // 1. A message sent mid-turn: busy clears once Claude is idle.
        let id = new_uuid();
        start_claude(&bin, &dir, &id, long, args(), &perm::Picks::new())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        send(
            Cli::Claude,
            &bin,
            Some(&dir),
            &id,
            "Also end your reply with the word banana.",
            args(),
            false,
        )
        .await
        .unwrap();
        assert!(
            wait_idle(&id, 120).await,
            "busy never cleared after a mid-turn message"
        );
        let t = turns(&id).await.unwrap();
        eprintln!(
            "1: idle; state events: {}; pending {:?}",
            t.reported(),
            t.with(|t| t.pending.clone())
        );
        assert!(t.reported(), "Claude reports its session state");
        assert!(!live::subscribe(p, &id).borrow().running);

        // 2. Stop with a message queued: the process stays, nothing runs after it.
        send(Cli::Claude, &bin, Some(&dir), &id, long, args(), false)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(2500)).await;
        send(
            Cli::Claude,
            &bin,
            Some(&dir),
            &id,
            "Reply with exactly: B-DONE",
            args(),
            false,
        )
        .await
        .unwrap();
        assert!(stop(p, &id).await);
        assert!(wait_idle(&id, 10).await, "the stop did not end the turn");
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert!(
            holds(p, &id).await,
            "the process was ended instead of interrupted"
        );
        let t = turns(&id).await.unwrap();
        eprintln!(
            "2: stopped; cancel_queued {}; busy {}",
            t.with(|t| t.cancel_queued),
            t.busy()
        );
        assert!(!t.busy(), "the queued message ran after the stop");
        // Stop while idle sends nothing and keeps the process.
        assert!(stop(p, &id).await);
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert!(holds(p, &id).await);

        // 3. A tool the user denies.
        send(
            Cli::Claude,
            &bin,
            Some(&dir),
            &id,
            "Use the Bash tool to run exactly: touch probe.txt",
            args(),
            false,
        )
        .await
        .unwrap();
        let mut asked = None;
        for _ in 0..600 {
            if let Some(a) = crate::approvals::owned_for("claude", &id)
                .into_iter()
                .next()
            {
                asked = Some(a);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let asked = asked.expect("Claude asked to run Bash");
        eprintln!("3: asked {} {}", asked.tool, asked.detail);
        assert!(
            crate::approvals::answer(
                &asked.id,
                crate::approvals::Reply {
                    decision: crate::approvals::Decision::Deny,
                    answers: None,
                },
            )
            .await
        );
        assert!(
            wait_idle(&id, 120).await,
            "busy never cleared after the denial"
        );
        assert!(!dir.join("probe.txt").exists(), "the denied command ran");
        eprintln!(
            "3: denied; error {:?}",
            run_tracker().lock().unwrap().last_error.get(&key(p, &id))
        );

        for pid in close_all().await {
            terminate(pid).await;
        }
    }

    fn claude_reader(id: &str) -> Reader {
        Reader {
            cli: Cli::Claude,
            provider: ProviderKind::Claude,
            pid: 0,
            cwd: None,
            watched: Some(id.to_owned()),
            unnamed: None,
            unnamed_turn: None,
            pending_picks: perm::Picks::new(),
            first_message: None,
            checkpoint: None,
            asks: HashMap::new(),
            in_turn: Arc::new(Turns::started(new_uuid())),
            turn_failed: false,
            named: None,
        }
    }

    #[test]
    fn claude_reports_its_own_permission_mode_changes() {
        let status = |mode: &str| json!({"type":"system","subtype":"status","status":null,"permissionMode":mode});
        assert_eq!(reported_mode(&status("default")).as_deref(), Some("manual"));
        assert_eq!(
            reported_mode(&status("acceptEdits")).as_deref(),
            Some("acceptEdits")
        );
        // The launch mode in `init` and a subagent's frames say nothing new.
        assert_eq!(
            reported_mode(&json!({"type":"system","subtype":"init","permissionMode":"plan"})),
            None
        );
        let mut sub = status("default");
        sub["parent_tool_use_id"] = json!("toolu_1");
        assert_eq!(reported_mode(&sub), None);
        assert_eq!(
            reported_mode(&json!({"type":"system","subtype":"status","status":"compacting"})),
            None
        );
    }

    #[tokio::test]
    async fn claude_tool_progress_tracks_root_calls_until_result_or_idle() {
        let id = new_uuid();
        let mut reader = claude_reader(&id);
        let p = ProviderKind::Claude;
        live::sent(p, &id, "hi");
        let view = live::subscribe(p, &id);
        reader.line(r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","name":"lookup","id":"a"}}}"#).await;
        let progress = r#"{"type":"tool_progress","tool_use_id":"a","tool_name":"lookup","elapsed_time_seconds":12.5}"#;
        reader.line(progress).await;
        reader.line(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Checking"},{"type":"tool_use","name":"lookup","id":"a"},{"type":"tool_use","name":"lookup","id":"b"}]}}"#).await;
        reader.line(r#"{"type":"tool_progress","tool_use_id":"a","tool_name":"lookup","parent_tool_use_id":"child","elapsed_time_seconds":99}"#).await;
        {
            let snap = view.borrow();
            assert_eq!(snap.text, "Checking");
            assert_eq!(snap.running_tools.len(), 2);
            assert_eq!(snap.running_tools[0].elapsed_seconds, Some(12));
            assert_eq!(snap.running_tools[1].elapsed_seconds, None);
        }
        reader.line(r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a"}]}}"#).await;
        reader.line(progress).await;
        assert_eq!(view.borrow().running_tools.len(), 1);
        assert_eq!(view.borrow().running_tools[0].item_id, "b");
        reader
            .line(r#"{"type":"system","subtype":"session_state_changed","state":"idle"}"#)
            .await;
        reader.line(progress).await;
        assert!(view.borrow().running_tools.is_empty());
        assert!(view.borrow().done);
        run_tracker().lock().unwrap().running.remove(&key(p, &id));
    }

    #[tokio::test]
    async fn a_failed_claude_turn_ends_interrupted_not_completed() {
        let state = |s: &str| {
            json!({"type":"system","subtype":"session_state_changed","state":s}).to_string()
        };
        let p = ProviderKind::Claude;
        for (result, reason) in [
            (
                r#"{"type":"result","is_error":true,"result":"boom"}"#,
                "interrupted",
            ),
            (
                r#"{"type":"result","is_error":false,"result":"ok"}"#,
                "completed",
            ),
        ] {
            let id = new_uuid();
            let mut reader = claude_reader(&id);
            live::sent(p, &id, "hi");
            reader.line(&state("running")).await;
            reader.line(result).await;
            reader.line(&state("idle")).await;
            let view = live::subscribe(p, &id).borrow().clone();
            assert!(view.done && !view.running);
            assert_eq!(view.end_reason, Some(reason), "{result}");
            if let Ok(mut g) = run_tracker().lock() {
                g.last_error.remove(&key(p, &id));
                g.error_at.remove(&key(p, &id));
                g.running.remove(&key(p, &id));
            }
        }
    }
}
