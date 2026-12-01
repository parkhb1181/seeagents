//! Claude Code and Antigravity sessions SeeAgents keeps running itself: one
//! long-lived stream-json process per session, and every message goes straight to
//! its stdin. A follow-up starts in a moment instead of a new process each time, and
//! messages sent while a turn is running wait their turn in the CLI itself.
//!
//! - Claude: `claude -p --input-format stream-json --output-format stream-json
//!   --verbose --permission-prompt-tool stdio --resume=<id>`; a `{"type":"result"}`
//!   line ends a turn. Permission checks and `AskUserQuestion` arrive on stdout as
//!   `can_use_tool` control requests, are listed in `approvals` and answered with a
//!   `control_response` on stdin (the approval hook steps aside for owned processes).
//!   Antigravity's stream-json has no approval channel.
//! - Antigravity (only when ACP cannot be used, see `acp`): `agy --input-format
//!   stream-json --output-format stream-json [--conversation <id>]`; a
//!   `{"event":"result"}` line ends a turn, and a new conversation names itself in its
//!   `init` / `result` events.

use super::registry::{self, Record, Role};
use super::{clear_error, is_busy, key, live, set_busy, set_error, terminate};
use crate::models::ProviderKind;
use crate::sessions::{enriched_path, run_tracker};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;

/// How long a Claude interrupt may take before the process is ended instead.
const INTERRUPT_GRACE: Duration = Duration::from_secs(5);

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

    /// One user message as the CLI's stream-json input expects it.
    fn user_line(self, prompt: &str) -> String {
        let v = match self {
            Cli::Claude => json!({
                "type": "user",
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

/// What one stdout line tells us.
#[derive(Debug, Default, PartialEq)]
struct Seen {
    /// The conversation id it names (Antigravity `init` / `result`).
    id: Option<String>,
    /// The turn ended: `Some(None)` fine, `Some(Some(msg))` failed.
    end: Option<Option<String>>,
}

fn parse_line(cli: Cli, line: &str) -> Seen {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Seen::default();
    };
    let short = |s: &str| s.chars().take(400).collect::<String>();
    match cli {
        Cli::Claude => {
            if v.get("type").and_then(Value::as_str) != Some("result") {
                return Seen::default();
            }
            let failed = v.get("is_error").and_then(Value::as_bool) == Some(true);
            let msg = v
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or("The turn failed");
            Seen {
                id: None,
                end: Some(failed.then(|| short(msg))),
            }
        }
        Cli::Agy => {
            let event = v.get("event").and_then(Value::as_str).unwrap_or("");
            let result = v.get("result");
            let id = v
                .get("conversation_id")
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
            Seen { id, end }
        }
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

pub(super) struct Owned {
    stdin: ChildStdin,
    pid: u32,
    /// Spawn token in its environment (registry identity).
    token: String,
    cwd: Option<std::path::PathBuf>,
    /// `--model` / `--effort` / fast it was started with: a different choice restarts it.
    args: Vec<String>,
    last_used: Instant,
    /// A turn is running in this process (cleared by its end line).
    in_turn: Arc<Turns>,
}

/// Turns written to a process and not finished yet. A message sent while a turn
/// runs is queued by the CLI, so this counts (a flag would read "idle" after the
/// first `result` although the queued turn is running). `sent` numbers every
/// message, so a timer can tell whether a newer turn began meanwhile.
#[derive(Default)]
pub(super) struct Turns {
    pending: AtomicU64,
    sent: AtomicU64,
}

impl Turns {
    fn started() -> Self {
        Self {
            pending: AtomicU64::new(1),
            sent: AtomicU64::new(1),
        }
    }
    fn start(&self) {
        self.pending.fetch_add(1, Ordering::SeqCst);
        self.sent.fetch_add(1, Ordering::SeqCst);
    }
    fn end(&self) {
        let _ = self
            .pending
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                Some(n.saturating_sub(1))
            });
    }
    /// An interrupt ends the running turn and drops the ones queued behind it.
    fn clear(&self) {
        self.pending.store(0, Ordering::SeqCst);
    }
    fn busy(&self) -> bool {
        self.pending.load(Ordering::SeqCst) > 0
    }
    fn epoch(&self) -> u64 {
        self.sent.load(Ordering::SeqCst)
    }
}

pub(super) static OWNED: LazyLock<tokio::sync::Mutex<HashMap<String, Owned>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));

pub struct Sent {
    /// The session the message went to: the same id, or the new one of a fork.
    pub session_id: String,
}

/// Send `prompt` to session `id`, starting (or, with `fork`, branching into a new id;
/// Claude only) the long-lived process when it is not running yet. `args`: the
/// model, effort and fast flags (`model_args`); a different set restarts the process.
pub async fn send(
    cli: Cli,
    bin: &Path,
    cwd: Option<&Path>,
    id: &str,
    prompt: &str,
    args: Vec<String>,
    fork: bool,
) -> Result<Sent, String> {
    let provider = cli.provider();
    let fork = fork && cli == Cli::Claude;
    let mut owned = OWNED.lock().await;

    if !fork && let Some(run) = owned.get_mut(&key(provider, id)) {
        // A different model or effort needs a new process; a turn in flight keeps
        // the old one (the message then runs with the settings it already has).
        let busy = run.in_turn.busy() || is_busy(provider, id);
        // Folders found later (`--add-dir`) never restart a running process.
        if same_choice(&run.args, &args) || busy {
            run.stdin
                .write_all(cli.user_line(prompt).as_bytes())
                .await
                .map_err(|e| format!("could not reach the session: {e}"))?;
            run.stdin.flush().await.map_err(|e| e.to_string())?;
            run.last_used = Instant::now();
            run.in_turn.start();
            registry::touch(&key(provider, id));
            live::sent(provider, id, prompt);
            clear_error(provider, id);
            set_busy(provider, id, true);
            return Ok(Sent {
                session_id: id.to_owned(),
            });
        }
        if let Some(old) = owned.remove(&key(provider, id)) {
            terminate(old.pid).await;
        }
    }
    super::make_room(Some(&mut owned)).await?;

    let target = if fork {
        uuid::Uuid::new_v4().to_string()
    } else {
        id.to_owned()
    };
    live::sent(provider, &target, prompt);
    let run = spawn(
        cli,
        bin,
        cwd,
        Some(id),
        fork.then_some(&target),
        prompt,
        args,
    )
    .await
    .and_then(|r| r.ok_or_else(|| "the session did not start".to_owned()))
    .inspect_err(|_| live::ended(provider, &target))?;
    register(&mut owned, cli, &target, run);
    Ok(Sent { session_id: target })
}

/// Same model, effort and fast flags; `--add-dir` folders do not count.
fn same_choice(a: &[String], b: &[String]) -> bool {
    let core = |v: &[String]| {
        v.iter()
            .filter(|x| !x.starts_with("--add-dir="))
            .cloned()
            .collect::<Vec<_>>()
    };
    core(a) == core(b)
}

/// Start a new Antigravity conversation held by SeeAgents. Returns once the first
/// message is written; the process is registered under its id when `agy` names it.
pub async fn start(
    cli: Cli,
    bin: &Path,
    cwd: &Path,
    prompt: &str,
    args: Vec<String>,
) -> Result<(), String> {
    if cli != Cli::Agy {
        return Err("only Antigravity starts an owned conversation here".into());
    }
    super::make_room(None).await?;
    spawn(cli, bin, Some(cwd), None, None, prompt, args).await?;
    Ok(())
}

/// Start a new Claude conversation held by SeeAgents under id `id` (so the caller
/// can open it at once): streaming, approvals and stop work from the first message.
pub async fn start_claude(
    bin: &Path,
    cwd: &Path,
    id: &str,
    prompt: &str,
    args: Vec<String>,
) -> Result<(), String> {
    let provider = ProviderKind::Claude;
    let mut owned = OWNED.lock().await;
    super::make_room(Some(&mut owned)).await?;
    let target = id.to_owned();
    live::sent(provider, &target, prompt);
    let run = spawn(
        Cli::Claude,
        bin,
        Some(cwd),
        None,
        Some(&target),
        prompt,
        args,
    )
    .await
    .and_then(|r| r.ok_or_else(|| "the session did not start".to_owned()))
    .inspect_err(|_| live::ended(provider, &target))?;
    register(&mut owned, Cli::Claude, &target, run);
    Ok(())
}

fn register(owned: &mut HashMap<String, Owned>, cli: Cli, id: &str, run: Owned) {
    let provider = cli.provider();
    if let Ok(mut g) = run_tracker().lock() {
        g.pids.insert(key(provider, id), run.pid);
    }
    registry::remove(&pending_key(&run.token));
    registry::put(
        Record::new(provider, id, Role::Session)
            .with_process(run.pid, &run.token)
            .with_cwd(run.cwd.as_deref()),
    );
    clear_error(provider, id);
    set_busy(provider, id, run.in_turn.busy());
    owned.insert(key(provider, id), run);
}

/// Registry key of a new Antigravity conversation until `agy` names it.
fn pending_key(token: &str) -> String {
    format!("antigravity:pending-{token}")
}

/// Spawn the CLI, write the first message, and watch its output. `resume`: the
/// session to continue (none: a new Antigravity conversation, registered by the
/// reader when it is named, so `None` comes back). `fork_to`: the id of a Claude branch.
async fn spawn(
    cli: Cli,
    bin: &Path,
    cwd: Option<&Path>,
    resume: Option<&str>,
    fork_to: Option<&String>,
    prompt: &str,
    args: Vec<String>,
) -> Result<Option<Owned>, String> {
    let provider = cli.provider();
    let mut cmd = crate::platform::cli_command(bin);
    cmd.env("PATH", enriched_path())
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(false);
    let token = super::own(&mut cmd);
    match cli {
        Cli::Claude => {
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
    let name = match cli {
        Cli::Claude => "claude",
        Cli::Agy => "agy",
    };
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start {name}: {e}"))?;
    let pid = child.id().ok_or_else(|| format!("{name} exited at once"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    stdin
        .write_all(cli.user_line(prompt).as_bytes())
        .await
        .map_err(|e| format!("could not reach {name}: {e}"))?;
    stdin.flush().await.map_err(|e| e.to_string())?;

    let in_turn = Arc::new(Turns::started());
    let run = Owned {
        stdin,
        pid,
        token: token.clone(),
        cwd: cwd.map(Path::to_path_buf),
        args,
        last_used: Instant::now(),
        in_turn: in_turn.clone(),
    };
    // Known now (resume / fork), or learned from the output (a new conversation):
    // then the reader holds the process until the id arrives and registers it.
    let known = fork_to.cloned().or_else(|| resume.map(str::to_owned));
    let (run, mut unnamed) = match known {
        Some(_) => (Some(run), None),
        None => {
            // Counted against the cap (and cleaned after a crash) before it has a name.
            let mut rec = Record::new(provider, "pending", Role::Session)
                .with_process(pid, &token)
                .with_cwd(cwd);
            rec.key = pending_key(&token);
            registry::put(rec);
            (None, Some(run))
        }
    };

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
    let mut watched = known;
    let cwd_text = cwd.map(|d| d.display().to_string());
    tokio::spawn(async move {
        // Claude control request id → approval id, while it waits.
        let mut asks: HashMap<String, String> = HashMap::new();
        if let Some(out) = stdout {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if cli == Cli::Claude
                    && let Some(id) = watched.as_deref()
                    && let Ok(v) = serde_json::from_str::<Value>(&line)
                {
                    if let Some(ask) = can_use_tool(&v) {
                        let approval = list_ask(id, pid, &ask, cwd_text.as_deref());
                        asks.insert(ask.request_id, approval);
                        continue;
                    }
                    if let Some(req) = cancel_of(&v) {
                        if let Some(a) = asks.remove(&req) {
                            crate::approvals::close_owned(&a);
                        }
                        continue;
                    }
                }
                let seen = parse_line(cli, &line);
                if watched.is_none()
                    && let Some(id) = seen.id
                    && let Some(run) = unnamed.take()
                {
                    register(&mut *OWNED.lock().await, cli, &id, run);
                    watched = Some(id);
                }
                if let Some(id) = watched.as_deref()
                    && let Some(ev) = live_event(cli, &line)
                {
                    live::apply(provider, id, ev);
                }
                if let Some(end) = seen.end {
                    in_turn.end();
                    if let Some(id) = watched.as_deref() {
                        // Nothing asked in the turn can be answered after it.
                        asks.clear();
                        crate::approvals::clear_owned(provider_name(provider), Some(id));
                        // A queued message's turn may already be running.
                        set_busy(provider, id, in_turn.busy());
                        let cancelled = run_tracker()
                            .lock()
                            .map(|g| g.cancelled.contains_key(&key(provider, id)))
                            .unwrap_or(false);
                        if let Some(msg) = end
                            && !cancelled
                        {
                            set_error(provider, id, &msg);
                        }
                    }
                }
            }
        }
        // A conversation that never named itself is let go with its stdin.
        drop(unnamed);
        let status = child.wait().await;
        if let Some(drain) = stderr {
            let _ = tokio::time::timeout(Duration::from_secs(2), drain).await;
        }
        let err = stderr_tail
            .lock()
            .map(|t| String::from_utf8_lossy(&t).trim().to_owned())
            .unwrap_or_default();
        let Some(id) = watched else {
            registry::remove(&pending_key(&token));
            return;
        };
        // A process replaced by a newer one (another model, a restart) says nothing
        // about the session any more: leave its live state, approvals and errors alone.
        let superseded = OWNED
            .lock()
            .await
            .get(&key(provider, &id))
            .is_some_and(|r| r.pid != pid);
        if superseded {
            registry::exited(&key(provider, &id), pid, None);
            return;
        }
        live::ended(provider, &id);
        crate::approvals::clear_owned(provider_name(provider), Some(&id));
        forget(provider, &id, pid).await;
        let failed = status.as_ref().is_ok_and(|s| !s.success());
        registry::exited(
            &key(provider, &id),
            pid,
            (failed && !err.is_empty()).then(|| err.chars().take(400).collect()),
        );
        if let Ok(mut g) = run_tracker().lock() {
            g.running.insert(key(provider, &id), false);
            if g.pids.get(&key(provider, &id)) == Some(&pid) {
                g.pids.remove(&key(provider, &id));
            }
            let cancelled = g.cancelled.remove(&key(provider, &id)).unwrap_or(false);
            if !cancelled && status.is_ok_and(|s| !s.success()) && !err.is_empty() {
                g.last_error
                    .insert(key(provider, &id), err.chars().take(400).collect());
            }
        }
    });

    Ok(run)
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
}

fn can_use_tool(v: &Value) -> Option<ToolAsk> {
    if v.get("type").and_then(Value::as_str) != Some("control_request") {
        return None;
    }
    let req = v.get("request")?;
    if req.get("subtype").and_then(Value::as_str) != Some("can_use_tool") {
        return None;
    }
    Some(ToolAsk {
        request_id: v.get("request_id")?.as_str()?.to_owned(),
        tool: req.get("tool_name")?.as_str()?.to_owned(),
        input: req.get("input").cloned().unwrap_or_else(|| json!({})),
    })
}

/// The request id Claude withdraws (`control_cancel_request`).
fn cancel_of(v: &Value) -> Option<String> {
    (v.get("type").and_then(Value::as_str) == Some("control_cancel_request"))
        .then(|| v.get("request_id")?.as_str().map(str::to_owned))
        .flatten()
}

/// The `control_response` line answering a `can_use_tool` request. Allow hands the
/// input back (with `answers` for a question); anything else denies.
/// Protocol flow follows Orca (stablyai/orca, MIT): src/main/claude/claude-stream-json-connection.ts
fn permission_reply_line(
    request_id: &str,
    tool: &str,
    input: &Value,
    reply: &crate::approvals::Reply,
) -> String {
    use crate::approvals::Decision;
    let result = match reply.decision {
        Decision::Allow => {
            let mut updated = input.clone();
            if let Some(answers) = &reply.answers
                && updated.is_object()
            {
                updated["answers"] = json!(answers);
            }
            json!({ "behavior": "allow", "updatedInput": updated })
        }
        _ => json!({
            "behavior": "deny",
            "message": if tool == crate::approvals::ASK_TOOL {
                "The user skipped this question in SeeAgents"
            } else {
                "The user denied this in SeeAgents"
            },
        }),
    };
    let mut line = json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request_id, "response": result }
    })
    .to_string();
    line.push('\n');
    line
}

/// List a Claude ask; its answer goes back to process `pid` of session `id`.
fn list_ask(id: &str, pid: u32, ask: &ToolAsk, cwd: Option<&str>) -> String {
    let (request_id, tool, input) = (ask.request_id.clone(), ask.tool.clone(), ask.input.clone());
    let k = key(ProviderKind::Claude, id);
    crate::approvals::open_owned(
        crate::approvals::Ask {
            provider: "claude",
            session_id: id,
            tool: &ask.tool,
            detail: None,
            input: &ask.input,
            questions: None,
            cwd,
        },
        Box::new(move |reply| {
            let line = permission_reply_line(&request_id, &tool, &input, &reply);
            tokio::spawn(write_to(k, pid, line));
            true
        }),
    )
}

/// Write a line to the stdin of process `pid` holding session `k` (if it still does).
async fn write_to(k: String, pid: u32, line: String) {
    let mut owned = OWNED.lock().await;
    if let Some(run) = owned.get_mut(&k).filter(|r| r.pid == pid) {
        let _ = run.stdin.write_all(line.as_bytes()).await;
        let _ = run.stdin.flush().await;
        run.last_used = Instant::now();
    }
}

/// Whether a stream-json process holds this session now.
pub async fn holds(provider: ProviderKind, id: &str) -> bool {
    OWNED.lock().await.contains_key(&key(provider, id))
}

/// Drop the session's entry unless a newer process (`pid` differs) took its place.
async fn forget(provider: ProviderKind, id: &str, pid: u32) {
    let mut owned = OWNED.lock().await;
    if owned.get(&key(provider, id)).is_some_and(|r| r.pid == pid) {
        owned.remove(&key(provider, id));
    }
}

/// Whether the process may be let go now: no turn runs in it.
fn idle(k: &str, run: &Owned) -> bool {
    let busy = run_tracker()
        .lock()
        .map(|g| *g.running.get(k).unwrap_or(&false))
        .unwrap_or(false);
    let asking = k
        .split_once(':')
        .is_some_and(|(p, id)| crate::approvals::waiting(p, id));
    !run.in_turn.busy() && !busy && !asking
}

/// Claude sessions held now and idle (no turn, nothing asked), with how long.
pub(super) async fn idle_sessions() -> Vec<(String, Duration)> {
    OWNED
        .lock()
        .await
        .iter()
        .filter(|(k, run)| k.starts_with("claude:") && idle(k, run))
        .map(|(k, run)| (k.clone(), run.last_used.elapsed()))
        .collect()
}

/// Ask a held Claude session to summarise itself (`/compact`). It runs as a turn;
/// `last_used` is left alone so the idle clock keeps counting.
pub(super) async fn compact(id: &str, auto: bool) -> Result<(), String> {
    let provider = ProviderKind::Claude;
    let k = key(provider, id);
    let mut owned = OWNED.lock().await;
    let run = owned
        .get_mut(&k)
        .ok_or("SeeAgents is not running this session")?;
    if !idle(&k, run) {
        return Err("the session is busy".into());
    }
    run.stdin
        .write_all(Cli::Claude.user_line("/compact").as_bytes())
        .await
        .map_err(|e| format!("could not reach the session: {e}"))?;
    run.stdin.flush().await.map_err(|e| e.to_string())?;
    run.in_turn.start();
    set_busy(provider, id, true);
    live::compacting(provider, id, auto);
    Ok(())
}

/// Let go of one session: closing its stdin ends the process (its reader then
/// records the exit).
pub(super) fn release(owned: &mut HashMap<String, Owned>, k: &str) {
    if owned.get(k).is_some_and(|run| idle(k, run)) {
        owned.remove(k);
    }
}

/// Let go of sessions idle past `limit` and not in a turn.
pub(super) async fn sweep(limit: Duration) {
    let mut owned = OWNED.lock().await;
    let stale: Vec<String> = owned
        .iter()
        .filter(|(k, run)| run.last_used.elapsed() >= limit && idle(k, run))
        .map(|(k, _)| k.clone())
        .collect();
    for k in stale {
        tracing::info!(key = %k, "letting go of an idle owned session");
        owned.remove(&k);
    }
}

/// Claude's stream-json control message that stops the running turn but keeps the
/// session open.
/// Protocol flow follows Orca (stablyai/orca, MIT): src/main/claude/claude-stream-json-connection.ts
fn interrupt_line() -> String {
    let mut line = json!({
        "type": "control_request",
        "request_id": format!("seeagents-{}", uuid::Uuid::new_v4()),
        "request": { "subtype": "interrupt" }
    })
    .to_string();
    line.push('\n');
    line
}

/// Stop the current turn of an owned session. Claude is asked to interrupt (the
/// process stays for the next message) and ended if it does not within a few
/// seconds; Antigravity has no interrupt, so its process ends (the next message
/// starts it again). `false` when it is not ours.
pub async fn stop(provider: ProviderKind, id: &str) -> bool {
    let Some(cli) = Cli::of(provider) else {
        return false;
    };
    let mut owned = OWNED.lock().await;
    let Some(run) = owned.get_mut(&key(provider, id)) else {
        return false;
    };
    if let Ok(mut g) = run_tracker().lock() {
        g.cancelled.insert(key(provider, id), true);
        g.running.insert(key(provider, id), false);
    }
    if cli == Cli::Claude
        && run
            .stdin
            .write_all(interrupt_line().as_bytes())
            .await
            .is_ok()
        && run.stdin.flush().await.is_ok()
    {
        let (pid, in_turn) = (run.pid, run.in_turn.clone());
        // Queued messages are dropped with the interrupt; the timer below only
        // ends the process if no message was sent after the stop.
        in_turn.clear();
        in_turn.start();
        let epoch = in_turn.epoch();
        let id = id.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(INTERRUPT_GRACE).await;
            if in_turn.busy() && in_turn.epoch() == epoch {
                terminate(pid).await;
            } else if let Ok(mut g) = run_tracker().lock() {
                // The turn ended by the interrupt: the next turn's errors count again.
                g.cancelled.remove(&key(ProviderKind::Claude, &id));
            }
        });
        return true;
    }
    if let Some(run) = owned.remove(&key(provider, id)) {
        terminate(run.pid).await;
    }
    true
}

/// App shutdown: interrupt running Claude turns and close every stdin, so each CLI
/// ends on its own. Returns the pids to wait for.
pub(super) async fn close_all() -> Vec<u32> {
    let runs: Vec<(String, Owned)> = OWNED.lock().await.drain().collect();
    let mut pids = Vec::new();
    for (k, mut run) in runs {
        if k.starts_with("claude:") && run.in_turn.busy() {
            let _ = run.stdin.write_all(interrupt_line().as_bytes()).await;
            let _ = run.stdin.flush().await;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_user_message_is_one_stream_json_line() {
        let line = Cli::Claude.user_line("hi \"there\"\nnext");
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["type"], "user");
        assert_eq!(v["message"]["role"], "user");
        assert_eq!(v["message"]["content"][0]["text"], "hi \"there\"\nnext");
    }

    #[test]
    fn agy_user_message_is_one_event_line() {
        let line = Cli::Agy.user_line("two\nlines");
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
        assert_eq!(
            parse_line(Cli::Claude, r#"{"type":"assistant"}"#),
            Seen::default()
        );
        assert_eq!(parse_line(Cli::Claude, "not json"), Seen::default());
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
        let ask = can_use_tool(&v).unwrap();
        assert_eq!(ask.request_id, "8c38");
        assert_eq!(ask.tool, "Bash");
        assert_eq!(ask.input["command"], "touch b.txt");
        assert!(can_use_tool(&json!({"type":"control_request","request_id":"x","request":{"subtype":"interrupt"}})).is_none());
        assert!(can_use_tool(&json!({"type":"assistant"})).is_none());
        assert_eq!(
            cancel_of(&json!({"type":"control_cancel_request","request_id":"8c38"})).as_deref(),
            Some("8c38")
        );
        assert_eq!(cancel_of(&json!({"type":"result"})), None);
    }

    #[test]
    fn answers_go_back_as_control_responses() {
        use crate::approvals::{Decision, Reply};
        let input = json!({ "command": "touch b.txt" });
        let parse = |l: String| -> Value {
            assert!(l.ends_with('\n') && l.matches('\n').count() == 1);
            serde_json::from_str(l.trim()).unwrap()
        };
        let allow = parse(permission_reply_line(
            "r1",
            "Bash",
            &input,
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
        let deny = parse(permission_reply_line("r2", "Bash", &input, &Reply::NONE));
        assert_eq!(deny["response"]["response"]["behavior"], "deny");
        assert!(
            deny["response"]["response"]["message"]
                .as_str()
                .unwrap()
                .contains("denied")
        );
        let q = json!({ "questions": [{ "question": "Color?", "options": [] }] });
        let answered = parse(permission_reply_line(
            "r3",
            crate::approvals::ASK_TOOL,
            &q,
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
    fn interrupt_is_a_control_request() {
        let v: Value = serde_json::from_str(interrupt_line().trim()).unwrap();
        assert_eq!(v["type"], "control_request");
        assert_eq!(v["request"]["subtype"], "interrupt");
        assert!(v["request_id"].as_str().unwrap().starts_with("seeagents-"));
    }

    #[test]
    fn folders_never_count_as_a_new_choice() {
        let a = vec!["--model=opus".to_owned(), "--add-dir=/a".to_owned()];
        let b = vec!["--model=opus".to_owned()];
        assert!(same_choice(&a, &b));
        assert!(!same_choice(&a, &["--model=haiku".to_owned()]));
    }

    #[test]
    fn queued_turns_keep_the_process_busy() {
        let t = Turns::started();
        t.start(); // a message queued behind the first turn
        t.end(); // the first turn's result
        assert!(t.busy(), "the queued turn is running now");
        t.end();
        assert!(!t.busy());
        t.end(); // a stray result never goes below zero
        assert!(!t.busy());
        // A stop's timer only acts when no message came after it.
        t.clear();
        t.start();
        let at_stop = t.epoch();
        t.start();
        assert_ne!(t.epoch(), at_stop);
    }
}
