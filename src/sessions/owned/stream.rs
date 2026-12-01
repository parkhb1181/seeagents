//! Claude Code and Antigravity sessions SeeAgents keeps running itself: one
//! long-lived stream-json process per session, and every message goes straight to
//! its stdin. A follow-up starts in a moment instead of a new process each time, and
//! messages sent while a turn is running wait their turn in the CLI itself.
//!
//! - Claude: `claude -p --input-format stream-json --output-format stream-json
//!   --verbose --resume=<id>`; a `{"type":"result"}` line ends a turn. Permission
//!   prompts go through the approval hook as for every `claude -p` run.
//! - Antigravity: `agy --input-format stream-json --output-format stream-json
//!   [--conversation <id>]`; a `{"event":"result"}` line ends a turn, and a new
//!   conversation names itself in its `init` / `result` events.

use super::registry::{self, Record, Role};
use super::{clear_error, is_busy, key, live, set_busy, set_error, terminate};
use crate::models::ProviderKind;
use crate::sessions::{enriched_path, run_tracker};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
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
    in_turn: Arc<AtomicBool>,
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
        let busy = run.in_turn.load(Ordering::SeqCst) || is_busy(provider, id);
        if run.args == args || busy {
            run.stdin
                .write_all(cli.user_line(prompt).as_bytes())
                .await
                .map_err(|e| format!("could not reach the session: {e}"))?;
            run.stdin.flush().await.map_err(|e| e.to_string())?;
            run.last_used = Instant::now();
            run.in_turn.store(true, Ordering::SeqCst);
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
    set_busy(provider, id, run.in_turn.load(Ordering::SeqCst));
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
            ]);
            if let Some(id) = resume {
                cmd.arg(format!("--resume={id}"));
            }
            if let Some(target) = fork_to {
                // The branch gets an id we choose, so the pane can switch to it right away.
                cmd.args(["--fork-session", "--session-id", target]);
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
    if let Some(dir) = cwd {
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

    let in_turn = Arc::new(AtomicBool::new(true));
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
    let stderr = child.stderr.take();
    let mut watched = known;
    tokio::spawn(async move {
        if let Some(out) = stdout {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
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
                    in_turn.store(false, Ordering::SeqCst);
                    if let Some(id) = watched.as_deref() {
                        set_busy(provider, id, false);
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
        let err = match stderr {
            Some(mut e) => {
                use tokio::io::AsyncReadExt;
                let mut buf = Vec::new();
                let _ = (&mut e).take(16 * 1024).read_to_end(&mut buf).await;
                String::from_utf8_lossy(&buf).trim().to_owned()
            }
            None => String::new(),
        };
        let status = child.wait().await;
        let Some(id) = watched else {
            registry::remove(&pending_key(&token));
            return;
        };
        live::ended(provider, &id);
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
    !run.in_turn.load(Ordering::SeqCst) && !busy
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
        let id = id.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(INTERRUPT_GRACE).await;
            if in_turn.load(Ordering::SeqCst) {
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
        if k.starts_with("claude:") && run.in_turn.load(Ordering::SeqCst) {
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
    fn interrupt_is_a_control_request() {
        let v: Value = serde_json::from_str(interrupt_line().trim()).unwrap();
        assert_eq!(v["type"], "control_request");
        assert_eq!(v["request"]["subtype"], "interrupt");
        assert!(v["request_id"].as_str().unwrap().starts_with("seeagents-"));
    }
}
