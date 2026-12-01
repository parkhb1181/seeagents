//! Claude Code sessions SeeAgents keeps running itself, like Orca does with its own
//! terminals: one long-lived `claude -p --input-format stream-json` per session, and
//! every message goes straight to its stdin. No window comes forward, a follow-up
//! starts in a moment instead of a new process each time, and messages sent while a
//! turn is running wait their turn in Claude Code itself.
//!
//! The conversation is still the ordinary transcript under `~/.claude/projects`, so
//! the board shows it like any other session; `owns` tells it the session is ours.
//! Permission prompts go through the approval hook as for every `claude -p` run.

use super::{enriched_path, run_tracker};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;

/// A session nobody wrote to for this long is let go (its process ends; the next
/// message starts it again).
const IDLE: Duration = Duration::from_secs(30 * 60);

struct Owned {
    stdin: ChildStdin,
    pid: u32,
    /// `--model` / `--effort` / fast it was started with: a different choice restarts it.
    args: Vec<String>,
    last_used: Instant,
}

static OWNED: LazyLock<tokio::sync::Mutex<HashMap<String, Owned>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));
/// Keys of `OWNED`, readable without awaiting (the board asks while it is built).
static KEYS: LazyLock<Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

fn key(id: &str) -> String {
    format!("claude:{id}")
}

/// Whether SeeAgents is running this Claude session itself.
pub fn owns(id: &str) -> bool {
    KEYS.lock().map(|k| k.contains(&key(id))).unwrap_or(false)
}

fn set_busy(id: &str, busy: bool) {
    if let Ok(mut g) = run_tracker().lock() {
        g.running.insert(key(id), busy);
    }
}

/// One user message as Claude Code's stream-json input expects it.
fn user_line(prompt: &str) -> String {
    let mut line = json!({
        "type": "user",
        "message": { "role": "user", "content": [{ "type": "text", "text": prompt }] }
    })
    .to_string();
    line.push('\n');
    line
}

pub struct Sent {
    /// The session the message went to: the same id, or the new one of a fork.
    pub session_id: String,
}

/// Send `prompt` to Claude session `id`, starting (or, with `fork`, branching into a
/// new id) the long-lived process when it is not running yet. `args`: the model,
/// effort and fast flags (`model_args`); a different set restarts the process.
pub async fn send(
    bin: &Path,
    cwd: Option<&Path>,
    id: &str,
    prompt: &str,
    args: Vec<String>,
    fork: bool,
) -> Result<Sent, String> {
    let mut owned = OWNED.lock().await;
    reap(&mut owned);

    if !fork && let Some(run) = owned.get_mut(&key(id)) {
        // A different model or effort needs a new process; a turn in flight keeps
        // the old one (the message then runs with the settings it already has).
        let busy = run_tracker()
            .lock()
            .map(|g| *g.running.get(&key(id)).unwrap_or(&false))
            .unwrap_or(false);
        if run.args == args || busy {
            run.stdin
                .write_all(user_line(prompt).as_bytes())
                .await
                .map_err(|e| format!("could not reach the session: {e}"))?;
            run.stdin.flush().await.map_err(|e| e.to_string())?;
            run.last_used = Instant::now();
            set_busy(id, true);
            return Ok(Sent {
                session_id: id.to_owned(),
            });
        }
        let old = owned.remove(&key(id));
        if let Some(old) = old {
            let _ = crate::platform::terminate_pid(old.pid).await;
        }
    }

    let target = if fork {
        uuid::Uuid::new_v4().to_string()
    } else {
        id.to_owned()
    };
    let mut cmd = crate::platform::cli_command(bin);
    cmd.env("PATH", enriched_path())
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
        ])
        .arg(format!("--resume={id}"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(false);
    if fork {
        // The branch gets an id we choose, so the pane can switch to it right away.
        cmd.args(["--fork-session", "--session-id", &target]);
    }
    cmd.args(&args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start claude: {e}"))?;
    let pid = child.id().ok_or("claude exited at once")?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    stdin
        .write_all(user_line(prompt).as_bytes())
        .await
        .map_err(|e| format!("could not reach claude: {e}"))?;
    stdin.flush().await.map_err(|e| e.to_string())?;

    if let Ok(mut g) = run_tracker().lock() {
        g.pids.insert(key(&target), pid);
        g.cancelled.remove(&key(&target));
        g.last_error.remove(&key(&target));
    }
    set_busy(&target, true);
    if let Ok(mut k) = KEYS.lock() {
        k.insert(key(&target));
    }
    owned.insert(
        key(&target),
        Owned {
            stdin,
            pid,
            args,
            last_used: Instant::now(),
        },
    );

    // Turn ends (`result`) clear the busy flag; the process ending lets the session go.
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let watched = target.clone();
    tokio::spawn(async move {
        if let Some(out) = stdout {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if v.get("type").and_then(Value::as_str) == Some("result") {
                    set_busy(&watched, false);
                    if v.get("is_error").and_then(Value::as_bool) == Some(true)
                        && let Ok(mut g) = run_tracker().lock()
                    {
                        let msg = v
                            .get("result")
                            .and_then(Value::as_str)
                            .unwrap_or("The turn failed")
                            .chars()
                            .take(400)
                            .collect::<String>();
                        g.last_error.insert(key(&watched), msg);
                    }
                }
            }
        }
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
        forget(&watched).await;
        if let Ok(mut g) = run_tracker().lock() {
            g.running.insert(key(&watched), false);
            g.pids.remove(&key(&watched));
            let cancelled = g.cancelled.remove(&key(&watched)).unwrap_or(false);
            if !cancelled && status.is_ok_and(|s| !s.success()) && !err.is_empty() {
                g.last_error
                    .insert(key(&watched), err.chars().take(400).collect());
            }
        }
    });

    Ok(Sent { session_id: target })
}

async fn forget(id: &str) {
    OWNED.lock().await.remove(&key(id));
    if let Ok(mut k) = KEYS.lock() {
        k.remove(&key(id));
    }
}

/// Let go of sessions idle past `IDLE` and not in a turn: closing stdin ends the process.
fn reap(owned: &mut HashMap<String, Owned>) {
    let busy = |k: &String| {
        run_tracker()
            .lock()
            .map(|g| *g.running.get(k).unwrap_or(&false))
            .unwrap_or(false)
    };
    owned.retain(|k, run| run.last_used.elapsed() < IDLE || busy(k));
}

/// Stop the current turn of an owned session by ending its process (the next
/// message starts it again from the transcript). `false` when it is not ours.
pub async fn stop(id: &str) -> bool {
    let run = OWNED.lock().await.remove(&key(id));
    if let Ok(mut k) = KEYS.lock() {
        k.remove(&key(id));
    }
    match run {
        Some(run) => {
            if let Ok(mut g) = run_tracker().lock() {
                g.cancelled.insert(key(id), true);
                g.running.insert(key(id), false);
            }
            let _ = crate::platform::terminate_pid(run.pid).await;
            true
        }
        None => false,
    }
}

/// Ends every owned process (app shutdown).
#[allow(dead_code)]
pub async fn stop_all() {
    let ids: Vec<String> = OWNED.lock().await.keys().cloned().collect();
    for k in ids {
        if let Some(id) = k.strip_prefix("claude:") {
            stop(id).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_message_is_one_stream_json_line() {
        let line = user_line("hi \"there\"\nnext");
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["type"], "user");
        assert_eq!(v["message"]["role"], "user");
        assert_eq!(v["message"]["content"][0]["text"], "hi \"there\"\nnext");
    }

    #[test]
    fn nothing_is_owned_until_started() {
        assert!(!owns("00000000-0000-0000-0000-000000000000"));
    }
}
