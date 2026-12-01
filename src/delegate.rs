//! `seeagents delegate`: hand one task to another company's coding agent (Codex,
//! Claude Code, Antigravity) and bring back only a short final answer.
//!
//! Cross-model work costs tokens twice by nature: the sub-agent's answer is output on
//! its side and input on the caller's side, and stays in the caller's context. What
//! this module does to keep the rest of the waste down:
//! - the official CLI runs with the user's own login (no tokens are read or stored);
//! - only the final message comes back, capped (`--max-chars`); the full answer is
//!   saved to a file whose path is returned instead;
//! - the sub-agent is told to read files itself and answer with a short summary, so
//!   file contents are not pasted in either direction;
//! - the sub-agent's session is remembered per folder and resumed next time, so it
//!   does not rebuild its context from scratch;
//! - one level only: a delegated agent cannot delegate again.

use crate::{models::ProviderKind, platform, store::Store};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

pub const DEPTH_ENV: &str = "SEEAGENTS_DELEGATE_DEPTH";
const MAX_DEPTH: u32 = 1;
/// A remembered sub-session is reused for this long.
const RESUME_WINDOW_SECS: i64 = 12 * 3600;
/// An account below this share of its 5-hour window is not picked automatically.
const MIN_REMAINING: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Codex,
    Claude,
    Agy,
}

impl Target {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "codex" | "openai" | "gpt" => Some(Self::Codex),
            "claude" | "anthropic" => Some(Self::Claude),
            "agy" | "antigravity" | "gemini" => Some(Self::Agy),
            _ => None,
        }
    }

    fn bin(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Agy => "agy",
        }
    }

    /// Can this agent's CLI be held to read-only for every run, resumes included?
    /// Antigravity's CLI has no such switch, so it is only used with `write`.
    pub fn enforces_read_only(self) -> bool {
        !matches!(self, Self::Agy)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Agy => "agy",
        }
    }

    fn provider(self) -> ProviderKind {
        match self {
            Self::Codex => ProviderKind::Codex,
            Self::Claude => ProviderKind::Claude,
            Self::Agy => ProviderKind::Antigravity,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DelegateReq {
    /// `None` = pick automatically.
    pub to: Option<Target>,
    pub task: String,
    pub cwd: PathBuf,
    /// Let the sub-agent edit files (default: read-only).
    pub write: bool,
    /// Start a new sub-session instead of resuming the remembered one.
    pub fresh: bool,
    pub max_chars: usize,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DelegateResult {
    pub target: Target,
    /// Why this target (auto routing), for the caller to show.
    pub reason: String,
    pub session_id: Option<String>,
    pub resumed: bool,
    /// The final answer, cut to `max_chars`.
    pub reply: String,
    pub truncated: bool,
    /// The whole answer.
    pub full_path: Option<String>,
    pub usage: Usage,
    pub elapsed_seconds: u64,
}

/// Which agent is calling, from the environment its CLI sets for tools it runs.
pub fn caller() -> Option<Target> {
    if std::env::var_os("CLAUDECODE").is_some()
        || std::env::var_os("CLAUDE_CODE_ENTRYPOINT").is_some()
    {
        return Some(Target::Claude);
    }
    if std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("CODEX_")) {
        return Some(Target::Codex);
    }
    if std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("ANTIGRAVITY_")) {
        return Some(Target::Agy);
    }
    None
}

fn depth() -> u32 {
    std::env::var(DEPTH_ENV)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

fn binary(target: Target) -> Option<PathBuf> {
    crate::settings::current()
        .cli_override(target.bin())
        .or_else(|| platform::find_cli_binary(target.bin()))
}

/// 5-hour remaining percent per provider (best account), from the saved store.
async fn remaining_by_provider() -> HashMap<ProviderKind, f64> {
    let store = Store::load();
    let persisted = store.snapshot().await;
    let dash = crate::advisor::build_dashboard(&persisted, Default::default(), "en");
    let mut out: HashMap<ProviderKind, f64> = HashMap::new();
    for rec in dash.recommendations {
        let Some(left) = rec.session_remaining.or(rec.weekly_remaining) else {
            continue;
        };
        let slot = out.entry(rec.provider).or_insert(left);
        if left > *slot {
            *slot = left;
        }
    }
    out
}

/// Pick the other company's agent with the most quota left. Antigravity is only
/// used when asked for by name: Google does not support wrapping its CLI on
/// consumer plans.
pub async fn route(caller: Option<Target>) -> Result<(Target, String), String> {
    let remaining = remaining_by_provider().await;
    let mut candidates: Vec<(Target, Option<f64>)> = [Target::Codex, Target::Claude]
        .into_iter()
        .filter(|t| Some(*t) != caller)
        .filter(|t| binary(*t).is_some())
        .map(|t| (t, remaining.get(&t.provider()).copied()))
        .collect();
    if candidates.is_empty() {
        return Err(match caller {
            Some(c) => format!(
                "no other agent CLI is installed (caller is {}; install `codex` or `claude`)",
                c.name()
            ),
            None => "neither `codex` nor `claude` is installed".into(),
        });
    }
    // Known quota first, most left first; unknown quota after.
    candidates.sort_by(|a, b| match (a.1, b.1) {
        (Some(x), Some(y)) => y.partial_cmp(&x).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    let (target, left) = candidates[0];
    if let Some(left) = left
        && left < MIN_REMAINING
    {
        return Err(format!(
            "{} has only {left:.0}% of its 5-hour limit left; not delegating automatically",
            target.name()
        ));
    }
    let why = match left {
        Some(l) => format!("{} has {l:.0}% of its 5-hour limit left", target.name()),
        None => format!("{} is installed (quota unknown)", target.name()),
    };
    Ok((target, why))
}

// ── remembered sub-sessions ──

fn memory_path() -> PathBuf {
    crate::store::default_data_dir().join("delegate-sessions.json")
}

fn memory_key(cwd: &Path, target: Target) -> String {
    format!("{}|{}", target.name(), cwd.display())
}

fn load_memory() -> HashMap<String, (String, i64)> {
    std::fs::read(memory_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn remembered(cwd: &Path, target: Target) -> Option<String> {
    let now = chrono::Utc::now().timestamp();
    load_memory()
        .remove(&memory_key(cwd, target))
        .filter(|(_, at)| now - at < RESUME_WINDOW_SECS)
        .map(|(id, _)| id)
}

fn remember(cwd: &Path, target: Target, id: &str) {
    let mut all = load_memory();
    let now = chrono::Utc::now().timestamp();
    all.retain(|_, (_, at)| now - *at < 7 * 24 * 3600);
    all.insert(memory_key(cwd, target), (id.to_owned(), now));
    let path = memory_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&all) {
        let _ = std::fs::write(path, bytes);
    }
}

// ── running the sub-agent ──

/// The brief the sub-agent gets around the task: read files itself, report briefly.
pub fn brief(task: &str, write: bool, max_chars: usize) -> String {
    let words = (max_chars / 6).clamp(80, 800);
    let mode = if write {
        "You may edit files in this folder to do the task."
    } else {
        "Do not edit any files; read and analyse only."
    };
    format!(
        "You are a sub-agent called by another coding agent. {mode}\n\
         Read the files you need yourself; do not paste whole files into your answer.\n\
         Finish with a short report (at most about {words} words): the answer or what you did, \
         files you changed with one line each, and anything left open.\n\n\
         Task:\n{task}"
    )
}

fn u64_at(v: &Value, path: &str) -> Option<u64> {
    v.pointer(path).and_then(Value::as_u64)
}

/// Codex `--json` events: the thread id and the last turn's usage.
fn parse_codex_events(stdout: &str) -> (Option<String>, Usage) {
    let mut thread = None;
    let mut usage = Usage::default();
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("thread.started") => {
                thread = v
                    .get("thread_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            Some("turn.completed") => {
                usage = Usage {
                    input_tokens: u64_at(&v, "/usage/input_tokens"),
                    cached_input_tokens: u64_at(&v, "/usage/cached_input_tokens"),
                    output_tokens: u64_at(&v, "/usage/output_tokens"),
                };
            }
            _ => {}
        }
    }
    (thread, usage)
}

/// `claude -p --output-format json` / `agy -p --output-format json`: one object.
fn parse_json_result(
    stdout: &str,
    target: Target,
) -> Result<(String, Option<String>, Usage), String> {
    let v: Value = stdout
        .lines()
        .rev()
        .find_map(|l| {
            serde_json::from_str::<Value>(l.trim())
                .ok()
                .filter(Value::is_object)
        })
        .ok_or_else(|| "the sub-agent printed no JSON result".to_owned())?;
    let (text_key, id_key) = match target {
        Target::Claude => ("result", "session_id"),
        _ => ("response", "conversation_id"),
    };
    let text = v
        .get(text_key)
        .or_else(|| v.get("result"))
        .or_else(|| v.get("response"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if v.get("is_error").and_then(Value::as_bool) == Some(true) {
        return Err(format!(
            "the sub-agent reported an error: {}",
            crate::board::redact::summary(&text, 200)
        ));
    }
    let id = v
        .get(id_key)
        .or_else(|| v.get("session_id"))
        .or_else(|| v.get("conversation_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let cached = u64_at(&v, "/usage/cache_read_input_tokens")
        .or_else(|| u64_at(&v, "/usage/cache_read_tokens"));
    let usage = Usage {
        input_tokens: u64_at(&v, "/usage/input_tokens"),
        cached_input_tokens: cached,
        output_tokens: u64_at(&v, "/usage/output_tokens"),
    };
    Ok((text, id, usage))
}

/// Cut on a character boundary, keeping the end of a line when possible.
pub fn cap(text: &str, max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_owned(), false);
    }
    let cut: String = text.chars().take(max_chars).collect();
    let cut = match cut.rfind('\n') {
        Some(i) if i > max_chars / 2 => cut[..i].to_owned(),
        _ => cut,
    };
    (cut, true)
}

fn save_full(target: Target, text: &str) -> Option<String> {
    let dir = crate::store::default_data_dir().join("delegate");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!(
        "{}-{}.md",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        target.name()
    ));
    std::fs::write(&path, text).ok()?;
    Some(path.display().to_string())
}

/// `-c` override for `codex exec resume` (which takes no `-s`).
fn resume_sandbox(write: bool) -> &'static str {
    if write {
        "sandbox_mode=\"workspace-write\""
    } else {
        "sandbox_mode=\"read-only\""
    }
}

pub async fn run(req: DelegateReq) -> Result<DelegateResult, String> {
    if req.task.trim().is_empty() {
        return Err("the task is empty".into());
    }
    let level = depth();
    if level >= MAX_DEPTH {
        return Err("already running as a delegated agent; delegating again is not allowed".into());
    }
    if !req.cwd.is_dir() {
        return Err(format!("not a folder: {}", req.cwd.display()));
    }
    let me = caller();
    let (target, reason) = match req.to {
        Some(t) => (t, format!("{} was asked for", t.name())),
        None => route(me).await?,
    };
    if Some(target) == me && req.to.is_none() {
        return Err("auto routing picked the calling agent itself".into());
    }
    if !req.write && !target.enforces_read_only() {
        return Err(format!(
            "{} cannot be limited to read-only from the command line; \
             pass --write (write: true) to let it edit files, or pick codex or claude",
            target.name()
        ));
    }
    let bin = binary(target).ok_or_else(|| format!("`{}` is not installed", target.bin()))?;
    let resume = if req.fresh {
        None
    } else {
        remembered(&req.cwd, target)
    };
    let prompt = brief(&req.task, req.write, req.max_chars);

    let out_file =
        std::env::temp_dir().join(format!("seeagents-delegate-{}.txt", uuid::Uuid::new_v4()));
    let mut cmd = platform::cli_command(&bin);
    cmd.current_dir(&req.cwd)
        .env("PATH", platform::enriched_path())
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .env(DEPTH_ENV, (level + 1).to_string())
        // Claude Code refuses to start inside another Claude Code session otherwise.
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        // Run from an owned session, the delegate is not one: its approval hook must
        // not step aside (the token stays, so its process group is still ours).
        .env_remove(crate::sessions::owned::registry::OWNED_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match target {
        Target::Codex => match &resume {
            Some(id) => {
                cmd.args(["exec", "resume", "--skip-git-repo-check", "--json", "-o"]);
                cmd.arg(&out_file).arg(id).arg(&prompt);
                // Always explicit: a resumed thread must not keep a wider sandbox.
                cmd.args(["-c", resume_sandbox(req.write)]);
            }
            None => {
                cmd.args(["exec", "--skip-git-repo-check", "--json", "-s"]);
                cmd.arg(if req.write {
                    "workspace-write"
                } else {
                    "read-only"
                });
                cmd.arg("-o").arg(&out_file).arg(&prompt);
            }
        },
        Target::Claude => {
            cmd.args(["-p", "--output-format", "json", "--permission-mode"]);
            if req.write {
                cmd.arg("acceptEdits");
            } else {
                // `=` keeps the variadic option from swallowing the prompt.
                cmd.args(["dontAsk", "--allowedTools=Read,Grep,Glob"]);
            }
            if let Some(id) = &resume {
                cmd.args(["--resume", id]);
            }
            cmd.arg(&prompt);
        }
        Target::Agy => {
            cmd.args(["--output-format", "json"]);
            if let Some(id) = &resume {
                cmd.args(["--conversation", id]);
            }
            cmd.arg(crate::sessions::agy_print_arg(&prompt));
        }
    }

    let started = Instant::now();
    let child = cmd
        .spawn()
        .map_err(|e| format!("could not start `{}`: {e}", target.bin()))?;
    let output = tokio::time::timeout(req.timeout, child.wait_with_output())
        .await
        .map_err(|_| {
            format!(
                "{} did not finish within {}s",
                target.name(),
                req.timeout.as_secs()
            )
        })?
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if std::env::var_os("SEEAGENTS_DELEGATE_DEBUG").is_some() {
        eprintln!(
            "[delegate] status={} stdout={}B stderr:\n{stderr}",
            output.status,
            stdout.len()
        );
    }

    let (text, session_id, usage) = match target {
        Target::Codex => {
            let text = std::fs::read_to_string(&out_file).unwrap_or_default();
            let _ = std::fs::remove_file(&out_file);
            let (thread, usage) = parse_codex_events(&stdout);
            (text, thread.or(resume.clone()), usage)
        }
        _ => match parse_json_result(&stdout, target) {
            Ok(r) => r,
            Err(e) if output.status.success() => return Err(e),
            Err(_) => (String::new(), None, Usage::default()),
        },
    };
    if text.trim().is_empty() {
        let tail: String = stderr
            .lines()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "{} exited ({}) without an answer{}",
            target.name(),
            output.status,
            if tail.is_empty() {
                String::new()
            } else {
                format!(":\n{tail}")
            }
        ));
    }
    if let Some(id) = &session_id {
        remember(&req.cwd, target, id);
    }
    let (reply, truncated) = cap(text.trim(), req.max_chars);
    let full_path = if truncated {
        save_full(target, &text)
    } else {
        None
    };
    Ok(DelegateResult {
        target,
        reason,
        resumed: resume.is_some() && session_id == resume,
        session_id,
        reply,
        truncated,
        full_path,
        usage,
        elapsed_seconds: started.elapsed().as_secs(),
    })
}

/// Plain-text report for the calling agent: the answer first, a one-line footer.
pub fn format_result(r: &DelegateResult) -> String {
    let mut out = r.reply.clone();
    if r.truncated
        && let Some(p) = &r.full_path
    {
        out.push_str(&format!("\n\n[cut to fit; full answer: {p}]"));
    }
    let tokens = match (r.usage.input_tokens, r.usage.output_tokens) {
        (Some(i), Some(o)) => format!(
            " · tokens in {i}{} out {o}",
            r.usage
                .cached_input_tokens
                .map(|c| format!(" (cached {c})"))
                .unwrap_or_default()
        ),
        _ => String::new(),
    };
    out.push_str(&format!(
        "\n\n— {} · {}{} · {}s{}",
        r.target.name(),
        if r.resumed {
            "resumed session"
        } else {
            "new session"
        },
        r.session_id
            .as_deref()
            .map(|s| format!(" {s}"))
            .unwrap_or_default(),
        r.elapsed_seconds,
        tokens
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_events() {
        let out = r#"{"type":"thread.started","thread_id":"t-1"}
{"type":"item.completed","item":{"type":"agent_message","text":"hi"}}
{"type":"turn.completed","usage":{"input_tokens":1200,"cached_input_tokens":800,"output_tokens":90}}"#;
        let (id, usage) = parse_codex_events(out);
        assert_eq!(id.as_deref(), Some("t-1"));
        assert_eq!(
            (
                usage.input_tokens,
                usage.cached_input_tokens,
                usage.output_tokens
            ),
            (Some(1200), Some(800), Some(90))
        );
    }

    #[test]
    fn parses_claude_json() {
        let out = r#"{"type":"result","is_error":false,"result":"Done.","session_id":"s-9","usage":{"input_tokens":10,"cache_read_input_tokens":500,"output_tokens":20}}"#;
        let (text, id, usage) = parse_json_result(out, Target::Claude).unwrap();
        assert_eq!((text.as_str(), id.as_deref()), ("Done.", Some("s-9")));
        assert_eq!(usage.cached_input_tokens, Some(500));
        let err = r#"{"type":"result","is_error":true,"result":"Not logged in"}"#;
        assert!(parse_json_result(err, Target::Claude).is_err());
    }

    #[test]
    fn caps_long_answers_on_a_line() {
        let text = "line one\nline two\nline three is long";
        let (cut, truncated) = cap(text, 20);
        assert!(truncated);
        assert_eq!(cut, "line one\nline two");
        assert_eq!(cap("short", 20), ("short".to_owned(), false));
    }

    #[test]
    fn brief_keeps_the_task_and_sets_the_mode() {
        let b = brief("Review src/lib.rs", false, 3000);
        assert!(b.contains("Review src/lib.rs"));
        assert!(b.contains("Do not edit"));
        assert!(brief("x", true, 3000).contains("may edit"));
    }

    #[test]
    fn read_only_is_enforced_for_every_target_and_resume() {
        assert!(Target::Codex.enforces_read_only());
        assert!(Target::Claude.enforces_read_only());
        assert!(!Target::Agy.enforces_read_only());
        assert_eq!(resume_sandbox(false), "sandbox_mode=\"read-only\"");
        assert_eq!(resume_sandbox(true), "sandbox_mode=\"workspace-write\"");
    }

    #[tokio::test]
    async fn read_only_delegation_to_antigravity_is_refused() {
        let err = run(DelegateReq {
            to: Some(Target::Agy),
            task: "look".into(),
            cwd: std::env::temp_dir(),
            write: false,
            fresh: true,
            max_chars: 1000,
            timeout: std::time::Duration::from_secs(30),
        })
        .await
        .unwrap_err();
        assert!(err.contains("read-only"), "{err}");
    }

    #[test]
    fn target_names() {
        assert_eq!(Target::parse("Gemini"), Some(Target::Agy));
        assert_eq!(Target::parse("GPT"), Some(Target::Codex));
        assert_eq!(Target::parse("auto"), None);
    }
}
