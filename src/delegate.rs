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

use crate::{
    models::{AccountRecord, PersistedStore, ProviderKind},
    platform,
    settings::Settings,
    store::Store,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};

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
    /// Everything the model read, `cached_input_tokens` included.
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// These count the whole session so far, not this run: what Codex reports when it
    /// resumes one.
    pub session_total: bool,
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

/// The MCP client this process serves, from its `initialize` request.
static MCP_CLIENT: std::sync::OnceLock<Option<Target>> = std::sync::OnceLock::new();

/// Record the name an MCP client gave in `initialize` (`clientInfo.name`). Unlike the
/// environment, which an agent may filter before starting an MCP server, it is always sent.
pub fn set_mcp_client(name: &str) {
    let _ = MCP_CLIENT.set(client_target(name));
}

fn client_target(name: &str) -> Option<Target> {
    let name = name.to_ascii_lowercase();
    if name.contains("claude") {
        Some(Target::Claude)
    } else if name.contains("codex") {
        Some(Target::Codex)
    } else if ["antigravity", "gemini", "agy"]
        .iter()
        .any(|n| name.contains(n))
    {
        Some(Target::Agy)
    } else {
        None
    }
}

/// Which agent is calling: the MCP client that named itself, else the environment
/// its CLI sets for tools it runs.
pub fn caller() -> Option<Target> {
    if let Some(&Some(client)) = MCP_CLIENT.get() {
        return Some(client);
    }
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
    let level = std::env::var(DEPTH_ENV)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    if level == 0 && delegated_by_ancestor() {
        return 1;
    }
    level
}

/// The depth variable can be lost on the way down (Codex starts MCP servers with a
/// minimal environment), so also look for a delegating SeeAgents process among this
/// process's ancestors: `seeagents delegate` and `seeagents --mcp` are the only
/// SeeAgents commands that start an agent.
fn delegated_by_ancestor() -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let mut ancestors = Vec::new();
    let mut next = system
        .process(Pid::from_u32(std::process::id()))
        .and_then(|p| p.parent());
    while let Some(pid) = next
        && ancestors.len() < 64
        && !ancestors.contains(&pid)
    {
        ancestors.push(pid);
        next = system.process(pid).and_then(|p| p.parent());
    }
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&ancestors),
        false,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    ancestors
        .iter()
        .filter_map(|pid| system.process(*pid))
        .any(|p| {
            let cmd: Vec<_> = p.cmd().iter().map(|a| a.to_string_lossy()).collect();
            is_delegating_command(&p.name().to_string_lossy(), &cmd)
        })
}

fn is_delegating_command(name: &str, cmd: &[impl AsRef<str>]) -> bool {
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe")
        .unwrap_or(&name)
        .starts_with("seeagents")
        && cmd
            .iter()
            .skip(1)
            .any(|a| matches!(a.as_ref(), "delegate" | "--mcp"))
}

/// A provider switched off in settings (`providers.*`) is never delegated to, the
/// same policy as for new chats and handoffs.
fn target_enabled(settings: &Settings, target: Target) -> Result<(), String> {
    let provider = target.provider();
    if settings.provider_enabled(provider) {
        Ok(())
    } else {
        Err(format!(
            "{} is turned off in Settings; turn it on to delegate to it",
            provider.display_name()
        ))
    }
}

fn binary(target: Target, settings: &Settings) -> Option<PathBuf> {
    settings.find_cli(target.bin())
}

/// Ask this CLI which login its effective settings select. A saved profile entry
/// alone can outlive a logout or be superseded by a project-level key helper.
async fn claude_identity(bin: &Path, cwd: &Path) -> Option<String> {
    const LIMIT: usize = 64 * 1024;
    let mut cmd = platform::cli_command(bin);
    cmd.current_dir(cwd)
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .args(["auth", "status"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    use_claude_subscription(&mut cmd);
    crate::sessions::prepare_process_tree(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let pid = child.id()?;
    let mut out = child.stdout.take()?.take(LIMIT as u64 + 1);
    let collect = async {
        let mut bytes = Vec::new();
        out.read_to_end(&mut bytes).await.ok()?;
        if bytes.len() > LIMIT || !child.wait().await.ok()?.success() {
            return None;
        }
        let status: Value = serde_json::from_slice(&bytes).ok()?;
        if status["authMethod"] != "claude.ai" || status["loggedIn"] != true {
            return None;
        }
        status["email"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    };
    let login = tokio::time::timeout(Duration::from_secs(5), collect)
        .await
        .ok()
        .flatten();
    if child.id().is_some() {
        crate::sessions::kill_process_tree(pid).await;
        let _ = child.kill().await;
    }
    login
}

/// `saved`: the account whose saved login the run would use (`provider_login`).
fn account_quota(
    accounts: &[AccountRecord],
    target: Target,
    identity: &str,
    saved: Option<&str>,
) -> Option<f64> {
    // A separately connected copy of the same login can also have a fresh snapshot, one
    // hidden from the lists included.
    let account = accounts
        .iter()
        .filter(|a| {
            a.provider == target.provider()
                && crate::advisor::quota_eligible(a, chrono::Utc::now())
                && !(a.needs_reconnect && saved == Some(a.id.as_str()))
        })
        .filter(|a| match target {
            Target::Claude => a
                .email
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(identity)),
            Target::Codex => a.id == identity,
            Target::Agy => false,
        })
        .max_by_key(|a| a.last_synced_at)?;
    // Both the session and weekly windows have to allow the run.
    [18_000, 604_800]
        .iter()
        .filter_map(|&seconds| {
            account
                .windows
                .iter()
                .find(|w| {
                    w.window_seconds == Some(seconds)
                        || (w.window_seconds.is_none()
                            && match seconds {
                                18_000 => w.label.to_lowercase().contains("session"),
                                _ => w.label.to_lowercase().contains("weekly"),
                            })
                })
                .filter(|w| w.resets_at.is_none_or(|at| at > chrono::Utc::now()))
                .and_then(|w| w.remaining_percent)
        })
        .reduce(f64::min)
}

/// Identify the calling chat, even when two sessions share a working directory.
fn parent_session() -> Option<String> {
    use crate::sessions::owned::registry;
    // Multiple threads can share one Codex app-server and its spawn token.
    if caller() == Some(Target::Codex)
        && let Ok(id) = std::env::var("CODEX_THREAD_ID")
        && crate::sessions::is_session_id(&id)
    {
        return Some(format!("codex:{id}"));
    }
    if let Ok(token) = std::env::var(registry::TOKEN_ENV) {
        let file = crate::store::default_data_dir().join(registry::FILE);
        if let Some(rec) = std::fs::read(file)
            .ok()
            .and_then(|raw| serde_json::from_slice::<registry::Journal>(&raw).ok())
            .and_then(|j| {
                j.records.into_iter().find(|r| {
                    r.role == registry::Role::Session
                        && r.state.live()
                        && r.spawn_token.as_deref() == Some(&token)
                })
            })
        {
            return Some(rec.key);
        }
    }
    let (provider, var) = match caller()? {
        Target::Codex => ("codex", "CODEX_THREAD_ID"),
        Target::Claude => ("claude", "CLAUDE_CODE_SESSION_ID"),
        Target::Agy => return None,
    };
    let id = std::env::var(var).ok()?;
    crate::sessions::is_session_id(&id).then(|| format!("{provider}:{id}"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DelegateModel<'a> {
    target: Target,
    model: &'a str,
    effort: Option<&'a str>,
    fast: Option<&'a str>,
}

fn preferred_model<'a>(
    settings: &'a crate::settings::Settings,
    session: Option<&str>,
) -> Option<DelegateModel<'a>> {
    let local = session
        .and_then(|key| settings.extra.get("sessionMeta")?.get(key)?.as_object())
        .filter(|prefs| {
            prefs
                .get("delegateModel")
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty())
        });
    let prefs = local.unwrap_or(&settings.extra);
    let value = prefs.get("delegateModel")?.as_str()?;
    let (provider, model) = value.split_once('/').unwrap_or((value, ""));
    Some(DelegateModel {
        // A provider turned off in Settings is not delegated to (as for new chats
        // and handoffs): the choice falls back to automatic.
        target: Target::parse(provider).filter(|t| target_enabled(settings, *t).is_ok())?,
        model,
        effort: prefs.get("delegateEffort").and_then(Value::as_str),
        fast: prefs.get("delegateFast").and_then(Value::as_str),
    })
}

/// App context for the parent agent. The delegate command resolves the live picker
/// preference again at dispatch time, including the model, effort and speed.
pub(crate) fn routing_instructions(settings: &Settings, session: Option<&str>) -> String {
    let mut text = String::from(
        "This session runs in SeeAgents. For an explicit cross-provider subagent request use the seeagents_delegate MCP tool or the seeagents delegate CLI from the current working directory. For example, use seeagents delegate --to claude for a requested Claude worker. If delegation fails, report the error. Only use Orca orchestration when the user explicitly requests Orca.",
    );
    if preferred_model(settings, session).is_some() {
        text.push_str(" This session has a selected subagent provider. For an unspecified subagent use seeagents delegate without --to so the session's selected provider and model are applied.");
    }
    text
}

/// Asks for the step list SeeAgents shows under the conversation (`board::plan`).
pub(crate) fn plan_instructions(tool: &str) -> String {
    format!(
        "SeeAgents shows the user your step list while you work. When a request takes two or more steps, write the list with {tool} before the first step: a few short phrases in the user's language, in order. Keep exactly one step in progress, mark it completed as soon as it is done, and change the list when the plan changes. Do not repeat the list in your messages. Skip it for questions and single-step requests."
    )
}

pub(crate) fn agent_limit(settings: &Settings, session: Option<&str>) -> Option<u64> {
    session
        .and_then(|s| {
            settings
                .extra
                .get("sessionMeta")?
                .get(s)?
                .get("agentLimit")?
                .as_u64()
        })
        .or_else(|| settings.extra.get("agentLimit")?.as_u64())
        .filter(|&n| n > 0 && n <= 32)
}

/// Every live CLI holds one OS file lock. Process termination returns its slot.
/// Serialize admission so independent CLI and MCP processes see the same count.
struct AgentSlot(std::fs::File);

impl Drop for AgentSlot {
    fn drop(&mut self) {
        // A concurrently forked child may briefly hold a duplicate descriptor
        // before exec. Release this run's lease as soon as the run ends.
        let _ = self.0.unlock();
    }
}

fn reserve_agent(dir: &Path, session: &str, limit: Option<u64>) -> io::Result<AgentSlot> {
    use sha2::{Digest, Sha256};
    use std::fs::{File, OpenOptions, TryLockError};
    let dir = dir
        .join("agent-slots")
        .join(format!("{:x}", Sha256::digest(session)));
    std::fs::create_dir_all(&dir)?;
    let open = |path: PathBuf| {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
    };
    let gate = open(dir.join("admission.lock"))?;
    gate.lock()?;
    let mut free: Option<File> = None;
    let mut active = 0;
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().and_then(|s| s.to_str()) != Some("slot") {
            continue;
        }
        let file = open(path)?;
        match file.try_lock() {
            Ok(()) if free.is_none() => free = Some(file),
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => active += 1,
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
    if let Some(max) = limit
        && active >= max
    {
        return Err(io::Error::other(format!(
            "This session already has {active} delegated agents running (limit {max}). Try again when one finishes."
        )));
    }
    if let Some(file) = free {
        return Ok(AgentSlot(file));
    }
    let file = open(dir.join(format!("{}.slot", uuid::Uuid::new_v4())))?;
    file.lock()?;
    Ok(AgentSlot(file))
}

pub async fn route(caller: Option<Target>) -> Result<(Target, String), String> {
    let saved = Store::load().snapshot().await;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let settings = crate::settings::from_stored(&saved.settings);
    if let Some(model) = preferred_model(&settings, parent_session().as_deref()) {
        return Ok((model.target, "default delegation model".into()));
    }
    choose_target(caller, &saved, &settings, &cwd)
        .await
        .map(|(target, why, _)| (target, why))
}

async fn choose_target(
    caller: Option<Target>,
    saved: &PersistedStore,
    settings: &Settings,
    cwd: &Path,
) -> Result<(Target, String, bool), String> {
    let mut candidates = Vec::new();
    for target in automatic_targets(caller, settings) {
        let Some(bin) = binary(target, settings) else {
            continue;
        };
        let has_quota = saved
            .accounts
            .iter()
            .any(|a| a.enabled && a.provider == target.provider() && !a.windows.is_empty());
        let identity = match target {
            Target::Codex if has_quota => {
                // An unreadable selection only loses the quota hint, not the delegation.
                crate::gpt_accounts::delegation_account_id(&saved.accounts)
            }
            Target::Claude if has_quota => claude_identity(&bin, cwd).await,
            _ => None,
        };
        let left = identity.and_then(|id| {
            use crate::provider_login::{Run, saved_login_of};
            let login = saved_login_of(Run::Delegation, target.provider());
            account_quota(&saved.accounts, target, &id, login.as_deref())
        });
        candidates.push((target, left));
    }
    if candidates.is_empty() {
        return Err(match caller {
            Some(c) => format!(
                "no other agent CLI is installed and turned on in Settings (caller is {}; install `codex` or `claude`)",
                c.name()
            ),
            None => "neither `codex` nor `claude` is installed and turned on in Settings".into(),
        });
    }
    // Prefer usable measured quota, then an unmeasured login, then a depleted login.
    let rank = |quota: Option<f64>| match quota {
        Some(left) if left >= MIN_REMAINING => 0,
        None => 1,
        Some(_) => 2,
    };
    candidates.sort_by(|a, b| {
        rank(a.1).cmp(&rank(b.1)).then_with(|| match (a.1, b.1) {
            (Some(x), Some(y)) => y.partial_cmp(&x).unwrap_or(std::cmp::Ordering::Equal),
            _ => std::cmp::Ordering::Equal,
        })
    });
    let (target, left) = candidates[0];
    if let Some(left) = left
        && left < MIN_REMAINING
    {
        return Err(format!(
            "{} has only {left:.0}% of its quota left; not delegating automatically",
            target.name()
        ));
    }
    let why = match left {
        Some(l) => format!("{} has {l:.0}% of its quota left", target.name()),
        None => format!("{} is installed (quota unknown)", target.name()),
    };
    Ok((target, why, left.is_some()))
}

/// Agents an automatic delegation may pick: another one than the caller, turned on
/// in Settings.
fn automatic_targets(caller: Option<Target>, settings: &Settings) -> Vec<Target> {
    [Target::Codex, Target::Claude]
        .into_iter()
        .filter(|t| Some(*t) != caller && target_enabled(settings, *t).is_ok())
        .collect()
}

// ── remembered sub-sessions ──

fn memory_path(dir: &Path) -> PathBuf {
    dir.join("delegate-sessions.json")
}

fn memory_key(cwd: &Path, target: Target) -> String {
    if let Some(path) = cwd.to_str() {
        return format!("{}|{path}", target.name());
    }
    use base64::Engine;
    let path = base64::engine::general_purpose::STANDARD.encode(cwd.as_os_str().as_encoded_bytes());
    format!("{}|encoded:{path}", target.name())
}

fn load_memory(path: &Path) -> io::Result<HashMap<String, (String, i64)>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(e) => Err(e),
    }
}

fn remembered(path: &Path, cwd: &Path, target: Target) -> Option<String> {
    let now = chrono::Utc::now().timestamp();
    load_memory(path)
        .ok()?
        .remove(&memory_key(cwd, target))
        .filter(|(_, at)| now.saturating_sub(*at) < RESUME_WINDOW_SECS)
        .map(|(id, _)| id)
}

fn remember(path: &Path, cwd: &Path, target: Target, id: &str) -> io::Result<()> {
    update_memory(path, cwd, target, Ok(id))
}

/// Drop the remembered session `id`, so the next run does not resume into the same
/// failure. Another session remembered meanwhile stays.
fn forget(path: &Path, cwd: &Path, target: Target, id: &str) -> io::Result<()> {
    update_memory(path, cwd, target, Err(id))
}

/// The right to use the session remembered for a folder and target, held while a run
/// lasts. `None`: another live run holds it. The system frees the lock of a process
/// that died.
fn claim_memory(dir: &Path, cwd: &Path, target: Target) -> io::Result<Option<AgentSlot>> {
    use sha2::{Digest, Sha256};
    use std::fs::TryLockError;
    let dir = dir.join("delegate-runs");
    crate::store::create_private_dir(&dir)?;
    let name = format!("{:x}.lock", Sha256::digest(memory_key(cwd, target)));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(name))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(AgentSlot(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// `Ok(id)` remembers a session, `Err(id)` drops it if it is the remembered one.
fn update_memory(
    path: &Path,
    cwd: &Path,
    target: Target,
    change: Result<&str, &str>,
) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    crate::store::create_private_dir(dir)?;
    // Lock a stable sibling because the JSON file's inode changes on replacement.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    // Only a cache of session ids: a damaged file is started over, not kept forever.
    let mut all = match load_memory(path) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
            ) =>
        {
            HashMap::new()
        }
        other => other?,
    };
    let now = chrono::Utc::now().timestamp();
    all.retain(|_, (_, at)| now.saturating_sub(*at) < 7 * 24 * 3600);
    let key = memory_key(cwd, target);
    match change {
        Ok(id) => {
            all.insert(key, (id.to_owned(), now));
        }
        Err(id) => {
            if all.get(&key).is_none_or(|(kept, _)| kept != id) {
                return Ok(());
            }
            all.remove(&key);
        }
    }
    crate::store::write_private(path, &serde_json::to_vec_pretty(&all)?)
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
        "You are a SeeAgents sub-agent. Do this task yourself and return your report directly. Do not dispatch another worker or report through Orca orchestration. {mode}\n\
         Read the files you need yourself; do not paste whole files into your answer.\n\
         Finish with a short report (at most about {words} words): the answer or what you did, \
         files you changed with one line each, and anything left open.\n\n\
         Task:\n{task}"
    )
}

fn u64_at(v: &Value, path: &str) -> Option<u64> {
    v.pointer(path).and_then(Value::as_u64)
}

#[derive(Debug, Default)]
struct Reply {
    turn_completed: bool,
    /// The run's last event arrived: nothing after it changes the reply.
    finished: bool,
    text: String,
    id: Option<String>,
    usage: Usage,
    error: Option<String>,
}

impl Reply {
    fn event(&mut self, target: Target, v: &Value) {
        if target == Target::Codex {
            match v["type"].as_str() {
                Some("thread.started") => self.id = v["thread_id"].as_str().map(str::to_owned),
                Some("item.completed") if v["item"]["type"] == "agent_message" => {
                    self.text = v["item"]["text"].as_str().unwrap_or_default().to_owned();
                    self.error = None;
                }
                Some("turn.completed") => {
                    self.turn_completed = true;
                    self.finished = true;
                    self.usage = Usage {
                        input_tokens: u64_at(v, "/usage/input_tokens"),
                        cached_input_tokens: u64_at(v, "/usage/cached_input_tokens"),
                        output_tokens: u64_at(v, "/usage/output_tokens"),
                        session_total: false,
                    };
                }
                Some("turn.failed") => {
                    self.finished = true;
                    // Why (signed out, a usage limit, an unknown model): the caller acts on it.
                    let why = v
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .filter(|why| !why.trim().is_empty());
                    self.error = Some(why.map_or_else(
                        || "the delegated turn failed".into(),
                        |why| {
                            format!(
                                "the delegated turn failed: {}",
                                crate::board::redact::summary(why, 200)
                            )
                        },
                    ));
                }
                _ => {}
            }
            return;
        }
        // A new agy conversation may name itself only in its `init` event.
        if target == Target::Agy
            && v["event"] == "init"
            && let Some(id) = v["conversation_id"].as_str()
        {
            self.id = Some(id.to_owned());
            return;
        }
        let (result, text_key, id_key) = match target {
            Target::Claude if v["type"] == "result" => (v, "result", "session_id"),
            Target::Agy if v["event"] == "result" => (&v["result"], "response", "conversation_id"),
            _ => return,
        };
        self.finished = true;
        if result["is_error"] == true || (target == Target::Agy && result["status"] != "SUCCESS") {
            let detail = result["error"]
                .as_str()
                .or_else(|| result.pointer("/error/message").and_then(Value::as_str))
                .or_else(|| result["status"].as_str())
                .or_else(|| result["result"].as_str())
                .unwrap_or("the turn failed");
            self.error = Some(format!(
                "the sub-agent reported an error: {}",
                crate::board::redact::summary(detail, 200)
            ));
            return;
        }
        self.error = None;
        self.text = result[text_key].as_str().unwrap_or_default().to_owned();
        if let Some(id) = result[id_key].as_str() {
            self.id = Some(id.to_owned());
        }
        // Claude counts what it read from and wrote to the cache beside the input,
        // Codex within it. Report both as Codex does.
        let claude_cache = ["cache_read_input_tokens", "cache_creation_input_tokens"]
            .iter()
            .filter_map(|key| result["usage"][*key].as_u64())
            .fold(0, u64::saturating_add);
        self.usage = Usage {
            input_tokens: u64_at(result, "/usage/input_tokens")
                .map(|n| n.saturating_add(claude_cache)),
            cached_input_tokens: u64_at(result, "/usage/cache_read_input_tokens")
                .or_else(|| u64_at(result, "/usage/cache_read_tokens")),
            output_tokens: u64_at(result, "/usage/output_tokens"),
            session_total: false,
        };
    }
}

const MAX_EVENT_BYTES: usize = 8 * 1024 * 1024;

/// Drain each event, including oversized tool output. A later final answer can
/// still complete the run after that output. Never return a stale partial reply.
/// Returns at the run's last event rather than at end of output: a background
/// process the sub-agent started can hold the pipe open long after it answered.
/// `on_id` hears the session id as soon as the stream names it.
async fn read_reply(
    stdout: impl AsyncRead + Unpin,
    target: Target,
    limit: usize,
    mut on_id: impl FnMut(&str),
) -> io::Result<Reply> {
    let mut reader = BufReader::new(stdout);
    let mut reply = Reply::default();
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        let chunk = reader.fill_buf().await?;
        let eof = chunk.is_empty();
        let newline = chunk.iter().position(|&b| b == b'\n');
        let count = newline.unwrap_or(chunk.len());
        oversized |= line.len() + count > limit;
        if !oversized {
            line.extend_from_slice(&chunk[..count]);
        }
        reader.consume(count + usize::from(newline.is_some()));
        if eof || newline.is_some() {
            if oversized {
                reply.error = Some(format!("a sub-agent response event exceeded {limit} bytes"));
            } else if let Ok(value) = serde_json::from_slice(&line) {
                let known = reply.id.clone();
                reply.event(target, &value);
                if let Some(id) = &reply.id
                    && reply.id != known
                {
                    on_id(id);
                }
            }
            line.clear();
            oversized = false;
        }
        if eof || reply.finished {
            return Ok(reply);
        }
    }
}

async fn stderr_tail(mut stderr: impl AsyncRead + Unpin) -> io::Result<String> {
    const LIMIT: usize = 8192;
    let mut tail = std::collections::VecDeque::with_capacity(LIMIT);
    let mut chunk = [0; 4096];
    loop {
        let n = stderr.read(&mut chunk).await?;
        if n == 0 {
            return Ok(String::from_utf8_lossy(tail.make_contiguous()).into_owned());
        }
        tail.drain(..(tail.len() + n).saturating_sub(LIMIT));
        tail.extend(&chunk[..n]);
    }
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

fn save_full(dir: &Path, target: Target, text: &str) -> Option<String> {
    crate::store::create_private_dir(dir).ok()?;
    let path = dir.join(format!(
        "{}-{}-{}.md",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        target.name(),
        uuid::Uuid::new_v4().simple()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path).ok()?;
    if file.write_all(text.as_bytes()).is_err() {
        drop(file);
        let _ = std::fs::remove_file(path);
        return None;
    }
    Some(path.display().to_string())
}

/// `-c` override for `codex exec resume` (which takes no `-s`).
fn resume_sandbox(write: bool) -> String {
    crate::sessions::perm::resume_sandbox(if write {
        "workspace-write"
    } else {
        "read-only"
    })
}

fn delegate_input(
    cmd: &mut tokio::process::Command,
    target: Target,
    resume: Option<&str>,
    write: bool,
    prompt: String,
    preference: Option<DelegateModel<'_>>,
) -> String {
    let pick = preference.filter(|p| p.target == target);
    let fast = pick.and_then(|p| p.fast);
    let readonly_claude = target == Target::Claude && !write;
    let model_args = crate::sessions::model_args(
        target.provider(),
        pick.map(|p| p.model),
        pick.and_then(|p| p.effort),
        if readonly_claude { None } else { fast },
    );
    match target {
        Target::Codex => {
            cmd.arg("exec");
            if let Some(id) = resume {
                cmd.arg("resume").args(model_args);
                cmd.args([
                    "--skip-git-repo-check",
                    "--json",
                    "-c",
                    &resume_sandbox(write),
                    "--",
                    id,
                    "-",
                ]);
            } else {
                cmd.args(model_args);
                cmd.args([
                    "--skip-git-repo-check",
                    "--json",
                    "-s",
                    if write {
                        "workspace-write"
                    } else {
                        "read-only"
                    },
                    "-",
                ]);
            }
        }
        Target::Claude => {
            cmd.args(model_args)
                .args(["-p", "--output-format", "json", "--permission-mode"]);
            if write {
                cmd.arg("acceptEdits");
            } else {
                // Read-only also means no hooks and none of the folder's own settings:
                // a repository under review must not run its commands (`-p` skips
                // the workspace trust prompt that would otherwise stop them).
                cmd.args([
                    "dontAsk",
                    "--tools=Read,Grep,Glob",
                    "--allowedTools=Read,Grep,Glob",
                    "--disallowedTools=mcp__*",
                    "--strict-mcp-config",
                    "--setting-sources=user",
                    if fast == Some("fast") {
                        r#"--settings={"disableAllHooks":true,"fastMode":true}"#
                    } else {
                        r#"--settings={"disableAllHooks":true}"#
                    },
                ]);
            }
            if let Some(id) = resume {
                cmd.arg(format!("--resume={id}"));
            }
        }
        Target::Agy => {
            cmd.args(model_args).args([
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
            ]);
            if let Some(id) = resume {
                cmd.arg(format!("--conversation={id}"));
            }
            return serde_json::json!({"event": "user", "message": {"role": "user", "content": prompt}})
                .to_string()
                + "\n";
        }
    }
    prompt
}

/// Only an automatic choice based on a measured subscription needs to override
/// API credentials. An explicitly requested CLI keeps its configured login.
fn use_claude_subscription(cmd: &mut tokio::process::Command) {
    for key in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "AWS_BEARER_TOKEN_BEDROCK",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ] {
        cmd.env_remove(key);
    }
    if std::env::var("ANTHROPIC_CUSTOM_HEADERS").is_ok_and(|headers| {
        let headers = headers.to_ascii_lowercase();
        ["authorization", "x-api-key", "api-key", "bearer"]
            .iter()
            .any(|key| headers.contains(key))
    }) {
        cmd.env_remove("ANTHROPIC_CUSTOM_HEADERS");
    }
}

/// The sub-agent's whole process tree, ended when this is dropped: when the run is
/// over, and also when the call is cancelled (a dropped MCP request), where
/// `kill_on_drop` alone reaches only the leader. On Windows a kill-on-close Job
/// Object, which the system also closes when this process dies.
struct ProcessTree {
    #[cfg(unix)]
    group: u32,
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
}

impl ProcessTree {
    /// Windows: the child must have been started suspended; this resumes it in the job.
    fn adopt(child: &tokio::process::Child, pid: u32) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let _ = child;
            Ok(Self { group: pid })
        }
        #[cfg(windows)]
        {
            let _ = pid;
            Ok(Self {
                _job: crate::terminal::resume_in_job(child)?,
            })
        }
    }
}

#[cfg(unix)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        crate::sessions::owned::registry::signal(self.group, true, "KILL");
    }
}

/// How long the leader may take to exit after its last event.
const EXIT_GRACE: Duration = Duration::from_secs(5);

async fn execute(
    mut cmd: tokio::process::Command,
    target: Target,
    input: String,
    timeout: Duration,
    keep_awake: bool,
    on_id: impl FnMut(&str),
) -> Result<Reply, String> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::sessions::prepare_process_tree(&mut cmd);
    // Suspended until it is in the job, so no descendant can start outside it.
    #[cfg(windows)]
    cmd.creation_flags(
        windows_sys::Win32::System::Threading::CREATE_SUSPENDED | platform::NO_WINDOW,
    );
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start `{}`: {e}", target.bin()))?;
    let pid = child.id().ok_or("the sub-agent exited before startup")?;
    let tree = ProcessTree::adopt(&child, pid)
        .map_err(|e| format!("could not start `{}`: {e}", target.bin()))?;
    let mut stdin = child.stdin.take().ok_or("missing sub-agent stdin")?;
    let stdout = child.stdout.take().ok_or("missing sub-agent stdout")?;
    let stderr = tokio::spawn(stderr_tail(
        child.stderr.take().ok_or("missing sub-agent stderr")?,
    ));
    let mut answered = None;
    let turn = (
        crate::sessions::UnnamedTurn::start(),
        crate::keep_awake::delegation(keep_awake),
    );
    let wait = async {
        let (sent, reply) = tokio::join!(
            async move { stdin.write_all(input.as_bytes()).await },
            read_reply(stdout, target, MAX_EVENT_BYTES, on_id),
        );
        let finished = reply.as_ref().is_ok_and(|r| r.finished);
        answered = Some((sent, reply));
        drop(turn);
        if finished {
            // The answer is in; a descendant may still keep the leader or a pipe busy.
            tokio::time::timeout(EXIT_GRACE, child.wait()).await.ok()
        } else {
            Some(child.wait().await)
        }
    };
    let status = tokio::time::timeout(timeout, wait).await;
    let finished = answered
        .as_ref()
        .is_some_and(|(_, reply)| reply.as_ref().is_ok_and(|r| r.finished));
    // Whatever is still running belongs to this run only.
    drop(tree);
    let status = match status {
        Ok(status) => status,
        // A finished answer is kept even when the leader did not exit in time.
        Err(_) if finished => None,
        Err(_) => {
            let _ = child.kill().await;
            return Err(format!(
                "{} did not finish within {}s",
                target.name(),
                timeout.as_secs()
            ));
        }
    };
    if status.is_none() {
        let _ = child.kill().await;
    }
    // The tree is gone, so the pipe closes; only a stray handle could hold it longer.
    let stderr = match tokio::time::timeout(Duration::from_secs(2), stderr).await {
        Ok(Ok(tail)) => tail.map_err(|e| e.to_string())?,
        _ => String::new(),
    };
    let (sent, reply) = answered.ok_or("the sub-agent produced no output")?;
    let reply = reply.map_err(|e| e.to_string())?;
    let status = status.transpose().map_err(|e| e.to_string())?;
    let exit = status.map_or_else(|| "still running".to_owned(), |s| s.to_string());
    if std::env::var_os("SEEAGENTS_DELEGATE_DEBUG").is_some() {
        eprintln!(
            "[delegate] status={exit} stderr tail: {}",
            crate::board::redact::summary(&stderr, 500)
        );
    }
    if status.is_some_and(|s| !s.success()) {
        return Err(format!(
            "{} exited ({exit}): {}",
            target.name(),
            reply
                .error
                .unwrap_or_else(|| crate::board::redact::summary(&stderr, 500))
        ));
    }
    sent.map_err(|e| format!("could not send the task: {e}"))?;
    if let Some(error) = reply.error {
        return Err(error);
    }
    if target == Target::Codex && !reply.turn_completed {
        return Err("Codex stream ended before turn.completed".into());
    }
    if reply.text.trim().is_empty() {
        return Err(format!(
            "{} exited ({exit}) without an answer: {}",
            target.name(),
            crate::board::redact::summary(&stderr, 500)
        ));
    }
    Ok(reply)
}

/// Run the prepared CLI on the task, continuing the session remembered in `dir` for this
/// folder. Returns the reply, its session id and whether that session was resumed.
async fn run_agent(
    dir: &Path,
    mut cmd: tokio::process::Command,
    target: Target,
    cwd: &Path,
    req: &DelegateReq,
    preference: Option<DelegateModel<'_>>,
    keep_awake: bool,
) -> Result<(Reply, Option<String>, bool), String> {
    let memory = memory_path(dir);
    // Beside another live run for this folder: a session of its own, and the memory
    // stays that run's. A lock that cannot be taken at all changes nothing.
    let lease = claim_memory(dir, cwd, target);
    let beside = matches!(lease, Ok(None));
    let keep = |id: &str| {
        if !beside {
            let _ = remember(&memory, cwd, target, id);
        }
    };
    let resume = if req.fresh || beside {
        None
    } else {
        remembered(&memory, cwd, target)
    };
    let input = delegate_input(
        &mut cmd,
        target,
        resume.as_deref(),
        req.write,
        brief(&req.task, req.write, req.max_chars),
        preference,
    );
    // Remember the session as soon as it has an id, not only after success: a caller
    // whose tool timed out and killed this run can then resume it instead of paying
    // for the whole context again. Claude only names its session at the end, so a new
    // one gets its id up front.
    let mut own = resume.clone();
    if target == Target::Claude && resume.is_none() {
        let id = uuid::Uuid::new_v4().to_string();
        cmd.arg(format!("--session-id={id}"));
        keep(&id);
        own = Some(id);
    }
    let started = Instant::now();
    let outcome = execute(cmd, target, input, req.timeout, keep_awake, |id| {
        keep(id);
        own = Some(id.to_owned());
    })
    .await;
    let mut reply = match outcome {
        Ok(reply) => reply,
        Err(error) => {
            // A run that failed (rather than ran out of time) leaves nothing worth
            // resuming; a resume that keeps failing would otherwise fail for 12 hours.
            if started.elapsed() < req.timeout
                && let Some(id) = &own
            {
                let _ = forget(&memory, cwd, target, id);
            }
            return Err(error);
        }
    };
    let session_id = if target == Target::Codex {
        reply.id.clone().or_else(|| resume.clone())
    } else {
        reply.id.clone()
    };
    if let Some(id) = &session_id {
        keep(id);
    }
    let resumed = resume.is_some() && session_id == resume;
    // A resumed Codex session starts counting at zero, but its first update carries
    // the whole session.
    reply.usage.session_total = resumed && target == Target::Codex;
    Ok((reply, session_id, resumed))
}

fn canonical_cwd(cwd: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(cwd)
        .ok()
        .filter(|p| p.is_dir())
        .map(crate::sessions::workdirs::without_verbatim_prefix)
        .ok_or_else(|| format!("not a folder: {}", cwd.display()))
}

pub async fn run(req: DelegateReq) -> Result<DelegateResult, String> {
    if req.task.trim().is_empty() {
        return Err("the task is empty".into());
    }
    let level = depth();
    if level >= MAX_DEPTH {
        return Err("already running as a delegated agent; delegating again is not allowed".into());
    }
    let cwd = canonical_cwd(&req.cwd)?;
    let saved = Store::load().snapshot().await;
    let settings = crate::settings::from_stored(&saved.settings);
    let parent = parent_session();
    let _slot = parent
        .as_deref()
        .map(|id| {
            reserve_agent(
                &crate::store::default_data_dir(),
                id,
                agent_limit(&settings, Some(id)),
            )
        })
        .transpose()
        .map_err(|e| e.to_string())?;
    let preference = preferred_model(&settings, parent.as_deref());
    let (target, reason, measured_subscription) = match (req.to, preference) {
        (Some(t), _) => (t, format!("{} was asked for", t.name()), false),
        (None, Some(p)) => (p.target, "default delegation model".into(), false),
        (None, None) => choose_target(caller(), &saved, &settings, &cwd).await?,
    };
    target_enabled(&settings, target)?;
    if !req.write && !target.enforces_read_only() {
        return Err(format!(
            "{} requires write access. Select a read-only capable delegation model or explicitly allow edits.",
            target.name()
        ));
    }
    let bin = binary(target, &settings).ok_or_else(|| {
        let named = match target {
            Target::Agy => "",
            _ => ", or give its path in SeeAgents under Settings → Sessions · agents",
        };
        format!("`{}` was not found. Install it{named}.", target.bin())
    })?;
    let mut cmd = platform::cli_command(&bin);
    cmd.current_dir(&cwd)
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .env(DEPTH_ENV, (level + 1).to_string())
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .env_remove(crate::sessions::owned::registry::OWNED_ENV);
    if target == Target::Claude && settings.privacy.keeps_artifacts() {
        cmd.env("CLAUDE_CODE_DISABLE_ARTIFACT", "1");
    }
    if measured_subscription {
        match target {
            Target::Claude => use_claude_subscription(&mut cmd),
            Target::Codex => {
                cmd.env_remove("CODEX_API_KEY");
            }
            Target::Agy => {}
        }
    }
    if target == Target::Codex {
        crate::gpt_accounts::configure_cli(&mut cmd, &saved.accounts)?;
    }
    let started = Instant::now();
    let (Reply { text, usage, .. }, session_id, resumed) = run_agent(
        &crate::store::default_data_dir(),
        cmd,
        target,
        &cwd,
        &req,
        preference,
        settings.sessions.keep_awake,
    )
    .await?;
    let (reply, truncated) = cap(text.trim(), req.max_chars);
    let full_path = if truncated {
        save_full(
            &crate::store::default_data_dir().join("delegate"),
            target,
            &text,
        )
    } else {
        None
    };
    Ok(DelegateResult {
        target,
        reason,
        resumed,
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
            " · {}tokens in {i}{} out {o}",
            if r.usage.session_total {
                "session total, not this run: "
            } else {
                ""
            },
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

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn standalone_delegate_scopes_sleep_hold_to_the_run() {
        use crate::keep_awake::LAST_HOLD;
        if crate::keep_awake::run_isolated() {
            return;
        }
        drop(crate::keep_awake::delegation(false));
        assert!(LAST_HOLD.get().is_none());
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.args(["-c", "exec /bin/sleep 20"]);
        let mut run = Box::pin(crate::cli::interruptible(execute(
            cmd,
            Target::Codex,
            String::new(),
            Duration::from_secs(10),
            true,
            |_| {},
        )));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut run)
                .await
                .is_err()
        );
        let pid = LAST_HOLD.get().expect("no sleep hold") as libc::pid_t;
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
        // Only this isolated test process receives Ctrl+C.
        assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
        assert!(run.await.is_err_and(|code| code == 130));
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);

        let dir = tempfile::tempdir().unwrap();
        crate::sessions::owned::registry::init(dir.path());
        LAST_HOLD.set(None);
        drop(crate::keep_awake::delegation(true));
        assert!(LAST_HOLD.get().is_none());
    }

    /// Only the isolated test process receives these signals.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_told_to_end_takes_its_agent_along() {
        use crate::cli::interruptible;
        if crate::keep_awake::run_isolated() {
            return;
        }
        let soon = Duration::from_millis(50);
        // Started with `nohup`: closing the terminal does not end the run.
        unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
        let mut run = Box::pin(interruptible(std::future::pending::<()>()));
        assert!(tokio::time::timeout(soon, &mut run).await.is_err());
        unsafe { libc::raise(libc::SIGHUP) };
        assert!(tokio::time::timeout(soon, &mut run).await.is_err());
        drop(run);
        unsafe { libc::signal(libc::SIGHUP, libc::SIG_DFL) };

        let dir = tempfile::tempdir().unwrap();
        for (signal, exit) in [(libc::SIGTERM, 143), (libc::SIGHUP, 129)] {
            let file = dir.path().join(signal.to_string());
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.args(["-c", "/bin/sleep 60 & echo $! > \"$1\"; wait", "sh"])
                .arg(&file);
            let mut run = Box::pin(interruptible(execute(
                cmd,
                Target::Codex,
                String::new(),
                Duration::from_secs(30),
                false,
                |_| {},
            )));
            let child: libc::pid_t = loop {
                assert!(tokio::time::timeout(soon, &mut run).await.is_err());
                if let Ok(text) = std::fs::read_to_string(&file)
                    && let Ok(pid) = text.trim().parse()
                {
                    break pid;
                }
            };
            assert_eq!(unsafe { libc::raise(signal) }, 0);
            assert!(run.await.is_err_and(|code| code == exit));
            let gone = async {
                while unsafe { libc::kill(child, 0) } == 0 {
                    tokio::time::sleep(soon).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(10), gone)
                .await
                .expect("the agent's own child still runs");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_beside_another_leaves_its_session_alone() {
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let tmp = tempfile::tempdir().unwrap();
        let (dir, gate) = (tmp.path(), tmp.path().join("gate"));
        let memory = memory_path(dir);
        // A fake `claude`: answers as the session it was given, once `$1` exists.
        let script = r#"
            cat >/dev/null
            gate=$1 result=$2; shift 2
            for a in "$@"; do case $a in --session-id=*|--resume=*) id=${a#*=};; esac; done
            while [ ! -e "$gate" ]; do sleep 0.05; done
            [ "$result" = ok ] || exit 1
            printf '{"type":"result","is_error":false,"result":"done","session_id":"%s"}\n' "$id"
        "#;
        let req = DelegateReq {
            to: None,
            task: "fixture".into(),
            cwd: dir.into(),
            write: false,
            fresh: false,
            max_chars: 1000,
            timeout: Duration::from_secs(60),
        };
        let agent = |gate: &Path, result: &str| {
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.args(["-c", script, "claude"]).arg(gate).arg(result);
            Box::pin(run_agent(dir, cmd, Target::Claude, dir, &req, None, false))
        };
        let kept = || remembered(&memory, dir, Target::Claude);

        let mut first = agent(&gate, "ok");
        let soon = Duration::from_millis(100);
        assert!(tokio::time::timeout(soon, &mut first).await.is_err());
        let id = kept();
        assert!(id.is_some());
        let (_, other, resumed) = agent(dir, "ok").await.unwrap();
        assert!(!resumed && other.is_some() && other != id);
        assert_eq!(kept(), id);
        assert!(agent(dir, "fail").await.is_err());
        assert_eq!(kept(), id);
        std::fs::write(&gate, "").unwrap();
        assert_eq!(first.await.unwrap().1, id);

        // Nobody uses it any more: the next run continues it, also after a run that
        // was cut off, and drops it when it fails.
        let mut cut_off = agent(&dir.join("never"), "ok");
        assert!(tokio::time::timeout(soon, &mut cut_off).await.is_err());
        drop(cut_off);
        let (_, next, resumed) = agent(dir, "ok").await.unwrap();
        assert!(resumed && next == id);
        assert!(agent(dir, "fail").await.is_err());
        assert_eq!(kept(), None);
    }

    #[test]
    fn agent_capacity_is_session_scoped_and_released_when_a_run_ends() {
        let dir = std::env::temp_dir().join(format!("seeagents-capacity-{}", uuid::Uuid::new_v4()));
        let first = reserve_agent(&dir, "codex:one", None).unwrap();
        let second = reserve_agent(&dir, "codex:one", Some(2)).unwrap();
        assert!(reserve_agent(&dir, "codex:one", Some(2)).is_err());
        drop(reserve_agent(&dir, "codex:two", Some(1)).unwrap());
        drop(first);
        assert!(reserve_agent(&dir, "codex:one", Some(1)).is_err());
        drop(second);
        drop(reserve_agent(&dir, "codex:one", Some(1)).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_default_overrides_global_for_delegation() {
        let settings = crate::settings::apply_patch(
            &Default::default(),
            &serde_json::json!({
                "delegateModel": "codex/test-model",
                "delegateEffort": "high",
                "delegateFast": "priority",
                "sessionMeta": {"codex:one": {"delegateModel": "claude/sonnet", "delegateFast": "fast"},
                                "codex:two": {"delegateModel": "auto"},
                                "codex:three": {"delegateModel": "", "delegateEffort": "low"}}
            }),
        )
        .unwrap();
        assert!(routing_instructions(&settings, Some("codex:one")).contains("without --to"));
        assert!(!routing_instructions(&settings, Some("codex:two")).contains("without --to"));
        let global = preferred_model(&settings, None);
        let session = preferred_model(&settings, Some("codex:one"));
        assert_eq!(preferred_model(&settings, Some("codex:two")), None);
        assert_eq!(preferred_model(&settings, Some("codex:three")), global);
        let args_for = |target, resume, pref| {
            let mut cmd = tokio::process::Command::new("unused");
            delegate_input(&mut cmd, target, resume, false, "prompt".into(), pref);
            cmd.as_std()
                .get_args()
                .map(|a| a.to_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        for resume in [None, Some("test-session")] {
            let args = args_for(Target::Codex, resume, global);
            assert!(args.windows(2).any(|a| a == ["-m", "test-model"]));
            assert!(args.contains(&r#"model_reasoning_effort="high""#.into()));
            assert!(args.contains(&r#"service_tier="priority""#.into()));
            let args = args_for(Target::Claude, resume, session);
            assert!(args.windows(2).any(|a| a == ["--model", "sonnet"]));
            assert!(!args.contains(&"--effort".into()));
            assert_eq!(
                args.iter().filter(|a| a.starts_with("--settings")).count(),
                1
            );
            assert!(
                args.contains(&r#"--settings={"disableAllHooks":true,"fastMode":true}"#.into())
            );
            assert!(!args_for(Target::Codex, resume, session).contains(&"-m".into()));
        }
    }

    #[test]
    fn a_provider_turned_off_is_not_delegated_to() {
        let settings = crate::settings::apply_patch(
            &Default::default(),
            &serde_json::json!({
                "providers": {"claude": false},
                "delegateModel": "claude/sonnet",
                "sessionMeta": {"codex:one": {"delegateModel": "claude/opus"},
                                "codex:two": {"delegateModel": "codex/test-model"}}
            }),
        )
        .unwrap();
        // The default delegate pointing at it falls back to automatic.
        assert_eq!(preferred_model(&settings, None), None);
        assert_eq!(preferred_model(&settings, Some("codex:one")), None);
        assert!(!routing_instructions(&settings, None).contains("without --to"));
        assert_eq!(
            preferred_model(&settings, Some("codex:two")).map(|m| m.target),
            Some(Target::Codex)
        );
        // Automatic delegation from Codex finds no candidate; from elsewhere only Codex.
        assert!(automatic_targets(Some(Target::Codex), &settings).is_empty());
        assert_eq!(automatic_targets(None, &settings), [Target::Codex]);
        // An explicit pick is refused with the reason.
        let err = target_enabled(&settings, Target::Claude).unwrap_err();
        assert!(err.contains("turned off in Settings"), "{err}");
        assert!(target_enabled(&settings, Target::Codex).is_ok());
        assert_eq!(
            automatic_targets(Some(Target::Codex), &Default::default()),
            [Target::Claude]
        );
    }

    #[tokio::test]
    async fn parses_codex_events() {
        let out = r#"{"type":"thread.started","thread_id":"t-1"}
{"type":"item.completed","item":{"type":"agent_message","text":"hi"}}
{"type":"turn.completed","usage":{"input_tokens":1200,"cached_input_tokens":800,"output_tokens":90}}"#;
        let partial = out.rsplit_once('\n').unwrap().0;
        let incomplete = read_reply(partial.as_bytes(), Target::Codex, MAX_EVENT_BYTES, |_| {})
            .await
            .unwrap();
        assert!(!incomplete.turn_completed);
        let Reply {
            text,
            id,
            usage,
            error,
            turn_completed,
            ..
        } = read_reply(out.as_bytes(), Target::Codex, MAX_EVENT_BYTES, |_| {})
            .await
            .unwrap();
        assert!(turn_completed && error.is_none());
        assert_eq!(text, "hi");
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

    #[tokio::test]
    async fn a_failed_codex_turn_says_why() {
        let read = async |event: &str| {
            read_reply(event.as_bytes(), Target::Codex, MAX_EVENT_BYTES, |_| {})
                .await
                .unwrap()
                .error
                .unwrap()
        };
        let said = read(r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit. password=correcthorse99"}}"#).await;
        assert!(said.contains("You've hit your usage limit"), "{said}");
        assert!(!said.contains("correcthorse99"), "{said}");
        for bare in [
            r#"{"type":"turn.failed"}"#,
            r#"{"type":"turn.failed","error":{"message":" "}}"#,
        ] {
            assert_eq!(read(bare).await, "the delegated turn failed");
        }
    }

    /// Codex reports the whole session's tokens at the end of a resumed run.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_tokens_of_a_resumed_codex_session_are_called_its_total() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let said = async |target: Target, answer: &str| {
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.args(["-c", &format!("cat >/dev/null; printf '%s\\n' '{answer}'")]);
            let req = DelegateReq {
                to: Some(target),
                task: "look".into(),
                cwd: cwd.to_owned(),
                write: false,
                fresh: false,
                max_chars: 1000,
                timeout: Duration::from_secs(30),
            };
            let (reply, session_id, resumed) = run_agent(cwd, cmd, target, cwd, &req, None, false)
                .await
                .unwrap();
            let result = DelegateResult {
                target,
                reason: String::new(),
                session_id,
                resumed,
                reply: reply.text,
                truncated: false,
                full_path: None,
                usage: reply.usage,
                elapsed_seconds: 1,
            };
            let json = serde_json::to_value(&result).unwrap();
            (format_result(&result), json["usage"].clone())
        };
        let codex = "{\"type\":\"thread.started\",\"thread_id\":\"t-1\"}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"hi\"}}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1200,\"cached_input_tokens\":800,\"output_tokens\":90}}";
        let (text, usage) = said(Target::Codex, codex).await;
        assert!(
            text.ends_with("tokens in 1200 (cached 800) out 90"),
            "{text}"
        );
        assert_eq!(usage["session_total"], false);
        let (text, usage) = said(Target::Codex, codex).await;
        assert!(text.contains("resumed session t-1"), "{text}");
        assert!(
            text.ends_with("session total, not this run: tokens in 1200 (cached 800) out 90"),
            "{text}"
        );
        assert_eq!(usage["session_total"], true);
        assert_eq!(usage["input_tokens"], 1200);

        // Claude's result counts the run alone, resumed or not.
        let claude = r#"{"type":"result","is_error":false,"result":"Done.","session_id":"s-9","usage":{"input_tokens":10,"output_tokens":20}}"#;
        said(Target::Claude, claude).await;
        let (text, usage) = said(Target::Claude, claude).await;
        assert!(text.contains("resumed session s-9"), "{text}");
        assert!(text.ends_with("s · tokens in 10 out 20"), "{text}");
        assert_eq!(usage["session_total"], false);
    }

    #[tokio::test]
    async fn parses_claude_json() {
        let out = r#"{"type":"result","is_error":false,"result":"Done.","session_id":"s-9","usage":{"input_tokens":10,"cache_creation_input_tokens":3000,"cache_read_input_tokens":500,"output_tokens":20}}"#;
        let Reply {
            text, id, usage, ..
        } = read_reply(out.as_bytes(), Target::Claude, MAX_EVENT_BYTES, |_| {})
            .await
            .unwrap();
        assert_eq!((text.as_str(), id.as_deref()), ("Done.", Some("s-9")));
        // As Codex counts: what the cache took and gave is part of the input.
        assert_eq!(usage.input_tokens, Some(3510));
        assert_eq!(usage.cached_input_tokens, Some(500));
        let err = r#"{"type":"result","is_error":true,"result":"Not logged in"}"#;
        assert!(
            read_reply(err.as_bytes(), Target::Claude, MAX_EVENT_BYTES, |_| {})
                .await
                .unwrap()
                .error
                .is_some()
        );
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
    fn all_targets_keep_the_prompt_in_stdin_on_resume_too() {
        for target in [Target::Agy, Target::Claude, Target::Codex] {
            for resume in [None, Some("test-session")] {
                let mut cmd = tokio::process::Command::new("unused");
                let input = delegate_input(
                    &mut cmd,
                    target,
                    resume,
                    false,
                    "a private task".into(),
                    None,
                );
                let args: Vec<_> = cmd
                    .as_std()
                    .get_args()
                    .map(|arg| arg.to_str().unwrap())
                    .collect();
                assert!(args.iter().all(|arg| !arg.contains("a private task")));
                match target {
                    Target::Claude => {
                        assert!(args.contains(&"--tools=Read,Grep,Glob"));
                        assert!(args.contains(&"--disallowedTools=mcp__*"));
                        assert!(args.contains(&"--setting-sources=user"));
                        assert!(args.contains(&r#"--settings={"disableAllHooks":true}"#));
                        assert_eq!(input, "a private task");
                        use_claude_subscription(&mut cmd);
                        assert!(
                            cmd.as_std()
                                .get_envs()
                                .any(|(k, v)| k == "ANTHROPIC_API_KEY" && v.is_none())
                        );
                    }
                    Target::Codex => {
                        assert_eq!(args.last(), Some(&"-"));
                        assert_eq!(input, "a private task");
                    }
                    Target::Agy => {
                        let line: Value = serde_json::from_str(&input).unwrap();
                        assert_eq!(line["event"], "user");
                        assert_eq!(line["message"]["content"], "a private task");
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn agy_keeps_the_conversation_named_in_init() {
        let stream = concat!(
            r#"{"event":"init","conversation_id":"c-1","init":{}}"#,
            "\n",
            r#"{"event":"result","result":{"response":"ok","status":"SUCCESS"}}"#,
            "\n"
        );
        let reply = read_reply(stream.as_bytes(), Target::Agy, MAX_EVENT_BYTES, |_| {})
            .await
            .unwrap();
        assert_eq!(
            (reply.text.as_str(), reply.id.as_deref()),
            ("ok", Some("c-1"))
        );
    }

    #[tokio::test]
    async fn bounded_output_keeps_result_after_long_tool_log_and_stderr_tail() {
        let result = r#"{"event":"result","result":{"response":"ok","status":"SUCCESS","conversation_id":"s"}}"#;
        let stream = format!("{}\n{result}\n", "x".repeat(50_000));
        let reply = read_reply(stream.as_bytes(), Target::Agy, 100, |_| {})
            .await
            .unwrap();
        assert!(reply.error.is_none());
        assert_eq!(reply.text, "ok");
        assert_eq!(reply.id.as_deref(), Some("s"));
        let log = format!("{}done", "x".repeat(50_000));
        let tail = stderr_tail(log.as_bytes()).await.unwrap();
        assert_eq!(tail.len(), 8192);
        assert!(tail.ends_with("done"));
        let large = read_reply(result.as_bytes(), Target::Agy, 40, |_| {})
            .await
            .unwrap();
        assert!(large.error.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_partial_answers_on_provider_or_process_error() {
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let mut partial = tokio::process::Command::new("/bin/sh");
        partial.env_clear().args(["-c", r#"cat >/dev/null; echo '{"type":"item.completed","item":{"type":"agent_message","text":"partial"}}'"#]);
        assert_eq!(
            execute(
                partial,
                Target::Codex,
                String::new(),
                Duration::from_secs(5),
                false,
                |_| {}
            )
            .await
            .unwrap_err(),
            "Codex stream ended before turn.completed"
        );
        for (status, exit) in [("ERROR", 0), ("SUCCESS", 1)] {
            let result = serde_json::json!({"event":"result","result":{"response":"partial", "status":status, "conversation_id":"s"}});
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.env_clear().args([
                "-c",
                "printf '%s\\n' \"$1\"; exit \"$2\"",
                "sh",
                &result.to_string(),
                &exit.to_string(),
            ]);
            assert!(
                execute(
                    cmd,
                    Target::Agy,
                    String::new(),
                    Duration::from_secs(5),
                    false,
                    |_| {}
                )
                .await
                .is_err()
            );
        }
    }

    /// A finished answer comes back although a background process the sub-agent
    /// started still holds its output pipes, and that process is ended with the run.
    #[tokio::test]
    async fn an_answer_is_not_held_up_by_a_background_descendant() {
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let result = r#"{"type":"result","is_error":false,"result":"done","session_id":"s-1"}"#;
        #[cfg(unix)]
        let cmd = {
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.args(["-c", &format!("sleep 60 & echo '{result}'")]);
            cmd
        };
        #[cfg(windows)]
        let cmd = {
            let mut cmd = tokio::process::Command::new("cmd.exe");
            cmd.raw_arg(format!(
                "/d /c start /b ping -n 60 127.0.0.1 & echo {result}"
            ));
            cmd
        };
        let started = Instant::now();
        let mut ids = Vec::new();
        let reply = execute(
            cmd,
            Target::Claude,
            String::new(),
            Duration::from_secs(40),
            false,
            |id| ids.push(id.to_owned()),
        )
        .await
        .unwrap();
        assert!(started.elapsed() < Duration::from_secs(30));
        assert_eq!(reply.text, "done");
        assert_eq!(ids, ["s-1"]);
    }

    #[tokio::test]
    async fn the_session_id_is_heard_before_the_stream_ends() {
        let (mut write, read) = tokio::io::duplex(4096);
        write
            .write_all(b"{\"type\":\"thread.started\",\"thread_id\":\"t-1\"}\n")
            .await
            .unwrap();
        let (heard, mut ids) = tokio::sync::mpsc::unbounded_channel();
        let reading = tokio::spawn(read_reply(
            read,
            Target::Codex,
            MAX_EVENT_BYTES,
            move |id| heard.send(id.to_owned()).unwrap(),
        ));
        assert_eq!(ids.recv().await.as_deref(), Some("t-1"));
        // The last event ends the read although the writer keeps the stream open.
        write
            .write_all(b"{\"type\":\"turn.completed\",\"usage\":{}}\n")
            .await
            .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(5), reading)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(reply.finished && reply.turn_completed);
        drop(write);
    }

    #[test]
    fn a_failed_session_is_forgotten() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("sessions.json");
        remember(&path, &dir, Target::Codex, "s-1").unwrap();
        remember(&path, &dir, Target::Claude, "s-2").unwrap();
        forget(&path, &dir, Target::Codex, "s-1").unwrap();
        // Not one that another run remembered meanwhile.
        forget(&path, &dir, Target::Claude, "s-1").unwrap();
        let memory = load_memory(&path).unwrap();
        assert!(!memory.contains_key(&memory_key(&dir, Target::Codex)));
        assert_eq!(memory[&memory_key(&dir, Target::Claude)].0, "s-2");
        forget(&path, &dir, Target::Codex, "s-1").unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn callers_and_delegating_ancestors_are_recognized() {
        assert_eq!(client_target("claude-code"), Some(Target::Claude));
        assert_eq!(client_target("codex-mcp-client"), Some(Target::Codex));
        assert_eq!(client_target("Antigravity"), Some(Target::Agy));
        assert_eq!(client_target("cursor"), None);
        assert!(is_delegating_command(
            "seeagents.exe",
            &["seeagents", "--mcp"]
        ));
        assert!(is_delegating_command(
            "seeagents",
            &["/x/seeagents", "delegate", "task"]
        ));
        assert!(!is_delegating_command(
            "SeeAgents",
            &["SeeAgents", "--background"]
        ));
        assert!(!is_delegating_command("codex", &["codex", "delegate"]));
        // This test process is not running under a delegation.
        assert!(!delegated_by_ancestor());
    }

    #[test]
    fn concurrent_memory_updates_and_full_answers_survive() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("sessions.json");
        let files = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|i| {
                    let cwd = dir.join(i.to_string());
                    let id = format!("s-{i}");
                    let path = &path;
                    let dir = &dir;
                    scope.spawn(move || {
                        std::fs::create_dir_all(&cwd).unwrap();
                        let canonical = canonical_cwd(&cwd.join(".")).unwrap();
                        remember(path, &canonical, Target::Claude, &id).unwrap();
                        (canonical, save_full(dir, Target::Claude, &id).unwrap(), id)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        let memory = load_memory(&path).unwrap();
        assert_eq!(memory.len(), files.len());
        for (cwd, answer, expected) in files {
            assert_eq!(&memory[&memory_key(&cwd, Target::Claude)].0, &expected);
            assert_eq!(std::fs::read_to_string(answer).unwrap(), expected);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_memory_file_is_started_over() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("sessions.json");
        std::fs::create_dir_all(&dir).unwrap();
        for damaged in [&b"{\"half"[..], b"not json"] {
            std::fs::write(&path, damaged).unwrap();
            remember(&path, &dir, Target::Codex, "s-1").unwrap();
            assert_eq!(load_memory(&path).unwrap().len(), 1);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn quota_uses_active_login_and_keeps_zero() {
        let account = |login: &str, quota: f64| -> AccountRecord {
            serde_json::from_value(serde_json::json!({
                "id": login, "provider": "claude", "source": "local_auto", "label": "local",
                "email":login, "enabled":true, "windows":[{"id":"five_hour", "label":"session", "window_seconds":18000, "remaining_percent":quota}]
            })).unwrap()
        };
        let quota = |accounts: &[AccountRecord], target, id: &str| {
            account_quota(accounts, target, id, None)
        };
        let mut accounts = [account("local", 0.0), account("other", 98.0)];
        assert_eq!(quota(&accounts, Target::Claude, "LOCAL"), Some(0.0));
        assert_eq!(quota(&accounts, Target::Claude, "unmeasured"), None);

        for a in &mut accounts {
            a.provider = ProviderKind::Codex;
            a.credentials =
                serde_json::from_value(serde_json::json!({"external_account_id":"team"})).unwrap();
        }
        accounts[1].last_synced_at = Some(chrono::Utc::now());
        assert_eq!(quota(&accounts, Target::Codex, "local"), Some(0.0));
        assert_eq!(quota(&accounts, Target::Codex, "team"), None);
        // Unknown, not refused: such a login comes after a measured one.
        accounts[1].last_error = Some("HTTP 401".into());
        assert_eq!(quota(&accounts, Target::Codex, "other"), None);
        accounts[1].last_error = Some("HTTP 429".into());
        assert_eq!(quota(&accounts, Target::Codex, "other"), Some(98.));
    }

    #[test]
    fn a_refused_saved_login_counts_only_when_the_run_would_use_it() {
        let account = |source: &str, left: f64| -> AccountRecord {
            serde_json::from_value(serde_json::json!({
                "id": source, "provider": "claude", "source": source, "label": source,
                "email": "me@example.org", "enabled": true, "needs_reconnect": source == "o_auth",
                "windows": [{"id": "five_hour", "label": "Session", "window_seconds": 18000,
                             "remaining_percent": left}]
            }))
            .unwrap()
        };
        // Claude is delegated to on the CLI's own login, with which this was read. A
        // measured login is also what takes ANTHROPIC_API_KEY out of the environment.
        let claude = |accounts: &[AccountRecord]| {
            let saved = crate::provider_login::saved_login_of(
                crate::provider_login::Run::Delegation,
                ProviderKind::Claude,
            );
            assert_eq!(saved, None);
            account_quota(accounts, Target::Claude, "me@example.org", saved.as_deref())
        };
        let mut oauth = account("o_auth", 90.0);
        assert_eq!(claude(std::slice::from_ref(&oauth)), Some(90.0));

        // Not even read with the CLI's login: that login's own row, hidden, still counts.
        oauth.last_error = Some("Claude API HTTP 401 Unauthorized".into());
        oauth.needs_reconnect = false;
        let accounts = [oauth.clone(), account("local_auto", 70.0)];
        assert!(!crate::models::listed_login(&accounts[1], &accounts));
        assert_eq!(claude(&accounts), Some(70.0));

        // Codex runs on the saved login only of the account chosen in Account limits.
        oauth.last_error = None;
        oauth.needs_reconnect = true;
        oauth.provider = ProviderKind::Codex;
        for (saved, left) in [
            (None, Some(90.0)),
            (Some("x"), Some(90.0)),
            (Some("o_auth"), None),
        ] {
            let accounts = std::slice::from_ref(&oauth);
            assert_eq!(
                account_quota(accounts, Target::Codex, "o_auth", saved),
                left
            );
        }
    }

    #[test]
    fn configured_binary_is_used_without_server_initialization() {
        let executable = std::env::current_exe().unwrap();
        let settings = crate::settings::from_stored(
            &serde_json::json!({"sessions": {"claudePath": executable}}),
        );
        assert_eq!(binary(Target::Claude, &settings), Some(executable));
    }

    #[test]
    fn target_names() {
        assert_eq!(Target::parse("Gemini"), Some(Target::Agy));
        assert_eq!(Target::parse("GPT"), Some(Target::Codex));
        assert_eq!(Target::parse("auto"), None);
    }
}
