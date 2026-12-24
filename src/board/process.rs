//! Cross-platform writer detection.
//!
//! agent-board asked `ps`/`lsof` which process had a transcript open. Neither
//! exists on Windows, so this module answers a weaker question with `sysinfo`:
//! "is the agent process that owns this session still alive?"
//!
//! Signals, strongest first:
//! 1. Claude Code's own registry `~/.claude/sessions/<pid>.json`
//!    (`pid`, `sessionId`, `cwd`, `procStart`, `status`) checked against the live process table.
//! 2. A single-turn Codex exec resume by thread ID.
//! 3. A live `claude` / `codex` CLI process whose working directory equals the session's cwd.
//!
//! When the probe cannot prove absence the snapshot is marked unreliable and
//! callers must fall back to mtime thresholds and never report `stopped`.
//! Command lines are inspected in memory only and are never logged or returned.

use super::status::Writer;
use super::tokens::LogKind;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProcess {
    pub pid: u32,
    pub kind: LogKind,
    pub cwd: Option<PathBuf>,
    /// Seconds since the Unix epoch.
    pub start_time: u64,
    /// Desktop/app-server style host that serves many sessions: its cwd says nothing
    /// about which session it is writing.
    pub multi_session_host: bool,
}

/// One entry of Claude Code's `~/.claude/sessions/<pid>.json` registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeSessionPid {
    pub pid: u32,
    pub session_id: String,
    /// Reported by Claude Code itself (observed values: "busy", "idle"). Passed through unverified.
    pub status: Option<String>,
    pub alive: bool,
    /// How the session was started (observed: "claude-desktop"; a terminal session has
    /// another value or none). Used to decide between focusing a window and a deep link.
    pub entrypoint: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ProcessSnapshot {
    pub processes: Vec<AgentProcess>,
    /// Session id -> registry entry (only for sessions with a registry file).
    pub claude_sessions: HashMap<String, ClaudeSessionPid>,
    /// Codex exec resume thread ID -> CLI pids (including wrappers), processes of others first.
    pub codex_resumes: HashMap<String, Vec<u32>>,
    /// An interactive resume can switch threads. Only a hint for a managed session.
    pub interactive_resumes: HashMap<String, u32>,
    /// Agent processes below SeeAgents: sessions it runs, and what the user runs in its terminals.
    pub descendants: HashSet<u32>,
    /// Claude Code's pid registry directory exists, so a missing entry means "no owner".
    pub claude_registry_present: bool,
    /// The process table could be read, and every single-session agent process exposed its cwd.
    pub reliable_claude: bool,
    pub reliable_codex: bool,
}

impl ProcessSnapshot {
    /// A snapshot that knows nothing: every writer is `Unknown`.
    pub fn unreliable() -> Self {
        Self::default()
    }

    /// A reliable snapshot with no agent processes at all (for tests and offline use).
    pub fn reliable_empty() -> Self {
        Self {
            reliable_claude: true,
            reliable_codex: true,
            ..Self::default()
        }
    }

    pub fn reliable(&self, kind: LogKind) -> bool {
        match kind {
            LogKind::Claude => self.reliable_claude,
            LogKind::Codex => self.reliable_codex,
        }
    }

    /// The process that names this session itself, not one matched by folder.
    pub(super) fn identified_writer(&self, kind: LogKind, id: &str) -> Option<(u32, &'static str)> {
        match kind {
            LogKind::Claude => {
                let entry = self.claude_sessions.get(id).filter(|e| e.alive)?;
                let desktop = entry
                    .entrypoint
                    .as_deref()
                    .is_some_and(|e| e.to_ascii_lowercase().contains("desktop"));
                Some((entry.pid, if desktop { "desktop" } else { "terminal" }))
            }
            LogKind::Codex => self
                .codex_resumes
                .get(id)?
                .first()
                .map(|&pid| (pid, "terminal")),
        }
    }

    /// A second writer on a session SeeAgents runs. Its own processes never count.
    pub(super) fn foreign_writer(&self, kind: LogKind, id: &str) -> Option<(u32, &'static str)> {
        self.identified_writer(kind, id)
            .filter(|(pid, _)| !self.descendants.contains(pid))
            .or_else(|| match kind {
                LogKind::Codex => self
                    .interactive_resumes
                    .get(id)
                    .map(|&pid| (pid, "terminal")),
                _ => None,
            })
    }

    fn record_resume(&mut self, cmd: &[String], pid: u32, ours: bool) {
        let Some((id, exec)) = codex_resume_id(cmd) else {
            return;
        };
        if exec {
            let pids = self.codex_resumes.entry(id).or_default();
            pids.insert(if ours { pids.len() } else { 0 }, pid);
        } else if !ours {
            self.interactive_resumes.insert(id, pid);
        }
    }

    pub(super) fn identified_pids(&self) -> Vec<u32> {
        self.claude_sessions
            .values()
            .filter(|e| e.alive)
            .map(|e| e.pid)
            .chain(self.codex_resumes.values().flatten().copied())
            .collect()
    }
}

fn file_name_lower(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase()
}

fn strip_exe(name: &str) -> &str {
    name.strip_suffix(".exe").unwrap_or(name)
}

/// Which agent CLI (if any) a process is, from its executable name and argv.
/// Only executable positions are inspected, never a shell's embedded prompt.
/// Ported from agent-board `discovery.agent_processes`, plus Windows `.exe` names.
pub fn agent_kind_of(name: &str, cmd: &[String]) -> Option<LogKind> {
    let mut executable = file_name_lower(cmd.first().map(String::as_str).unwrap_or(name));
    if executable.is_empty() {
        executable = file_name_lower(name);
    }
    let mut candidate = cmd
        .first()
        .cloned()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(strip_exe(&executable), "node" | "bun") && cmd.len() > 1 {
        candidate = cmd[1].to_ascii_lowercase();
        executable = file_name_lower(&candidate);
    }
    let candidate = candidate.replace('\\', "/");
    let base = strip_exe(&executable);
    let base = base.strip_suffix(".js").unwrap_or(base);
    // `codex-<target triple>` is the native binary an npm/brew install runs; other
    // `codex-*` tools are not the agent.
    let native_codex = base
        .strip_prefix("codex-")
        .is_some_and(|triple| triple.starts_with("x86_64") || triple.starts_with("aarch64"));
    if base == "codex" || native_codex || candidate.contains("/@openai/codex/") {
        Some(LogKind::Codex)
    } else if base == "claude" || candidate.contains("@anthropic-ai/claude-code/") {
        Some(LogKind::Claude)
    } else {
        None
    }
}

/// Electron helpers (`--type=renderer`), the desktop GUI itself, and `codex app-server`
/// host many sessions at once; their cwd cannot attribute a session.
pub fn is_multi_session_host(cmd: &[String], exe_path: &str) -> bool {
    let exe = exe_path.replace('\\', "/").to_ascii_lowercase();
    cmd.iter()
        .skip(1)
        .any(|a| a.starts_with("--type=") || a == "app-server" || a == "mcp-server" || a == "--mcp")
        || exe.contains("/windowsapps/")
        || exe.contains(".app/contents/macos/")
        || exe.contains("/claude-data/")
}

/// Only the thread argument of a resume command. A UUID in a prompt, a fork
/// or a queue request does not mean the process owns that conversation.
fn codex_resume_id(cmd: &[String]) -> Option<(String, bool)> {
    let exe = file_name_lower(cmd.first()?);
    let skip = if matches!(strip_exe(&exe), "node" | "bun") {
        2
    } else {
        1
    };
    let args = cmd.get(skip..)?;
    let (args, exec) = match args {
        [exec, rest @ ..] if exec == "exec" => (rest, true),
        _ => (args, false),
    };
    let [resume, id, rest @ ..] = args else {
        return None;
    };
    (resume == "resume"
        && uuid::Uuid::parse_str(id).is_ok()
        && !rest
            .iter()
            .any(|arg| matches!(arg.as_str(), "--last" | "--ephemeral")))
    .then(|| (id.clone(), exec))
}

/// Compare paths the way the OS does: separators unified, trailing separator dropped,
/// case-insensitive on Windows.
pub fn normalize_path(path: &str) -> String {
    let mut p = path.trim().replace('\\', "/");
    while p.len() > 1 && p.ends_with('/') {
        p.pop();
    }
    if cfg!(windows) || p.as_bytes().get(1) == Some(&b':') {
        p = p.to_lowercase();
    }
    p
}

/// A session as seen by writer attribution.
#[derive(Debug, Clone)]
pub struct SessionProbe<'a> {
    pub kind: LogKind,
    pub session_id: &'a str,
    pub cwd: &'a str,
}

/// Decide for every session whether a live writer owns it.
///
/// A cwd match is decisive only when both the process and session are unique.
pub fn attribute_writers(sessions: &[SessionProbe], snapshot: &ProcessSnapshot) -> Vec<Writer> {
    let mut writers = vec![Writer::Absent; sessions.len()];
    let registry_pids = snapshot.identified_pids();

    // 1. An explicit session ID.
    let mut attributed = vec![false; sessions.len()];
    for (i, session) in sessions.iter().enumerate() {
        if snapshot
            .identified_writer(session.kind, session.session_id)
            .is_some()
        {
            writers[i] = Writer::Alive;
            attributed[i] = true;
        }
    }

    // 2. Working-directory match for processes not explained by the registry.
    let mut pool: HashMap<(LogKind, String), usize> = HashMap::new();
    for process in &snapshot.processes {
        if process.multi_session_host || registry_pids.contains(&process.pid) {
            continue;
        }
        if let Some(cwd) = process.cwd.as_deref().and_then(Path::to_str) {
            *pool.entry((process.kind, normalize_path(cwd))).or_default() += 1;
        }
    }
    let mut candidates: HashMap<(LogKind, String), Vec<usize>> = HashMap::new();
    for (index, session) in sessions.iter().enumerate() {
        if !attributed[index] && !session.cwd.is_empty() {
            candidates
                .entry((session.kind, normalize_path(session.cwd)))
                .or_default()
                .push(index);
        }
    }
    for (key, indices) in candidates {
        if let Some(count) = pool.get(&key) {
            // A folder can contain old sessions as well as the active one.
            // Only a single candidate and a single process give a unique match.
            let writer = if indices.len() == 1 && *count == 1 {
                Writer::Alive
            } else {
                Writer::Unknown
            };
            for index in indices {
                writers[index] = writer;
                attributed[index] = true;
            }
        }
    }

    // 3. Absence only counts when the snapshot can prove it. A multi-session host
    // hides which sessions it serves, unless Claude's registry already lists them.
    let hidden_by_host = |kind: LogKind| {
        !(kind == LogKind::Claude && snapshot.claude_registry_present)
            && snapshot
                .processes
                .iter()
                .any(|p| p.kind == kind && p.multi_session_host)
    };
    for (i, session) in sessions.iter().enumerate() {
        if !attributed[i] && (!snapshot.reliable(session.kind) || hidden_by_host(session.kind)) {
            writers[i] = Writer::Unknown;
        }
    }
    writers
}

/// Drop agent processes started directly by another agent process of the same kind
/// (the native binary under the npm `codex.js` wrapper): one session, one process.
fn drop_wrapped(found: Vec<(AgentProcess, Option<u32>)>) -> Vec<AgentProcess> {
    let agents: HashMap<u32, LogKind> = found.iter().map(|(p, _)| (p.pid, p.kind)).collect();
    found
        .into_iter()
        .filter(|(p, parent)| parent.and_then(|pid| agents.get(&pid)) != Some(&p.kind))
        .map(|(p, _)| p)
        .collect()
}

/// Windows FILETIME (100ns ticks since 1601) -> Unix seconds.
fn filetime_to_unix(ticks: u64) -> Option<u64> {
    (ticks / 10_000_000).checked_sub(11_644_473_600)
}

/// Parse one registry file. `live` maps pid -> process start time (Unix seconds).
pub fn parse_claude_session_pid(doc: &Value, live: &HashMap<u32, u64>) -> Option<ClaudeSessionPid> {
    let pid = u32::try_from(doc.get("pid")?.as_u64()?).ok()?;
    let session_id = doc.get("sessionId")?.as_str()?.to_owned();
    if session_id.is_empty() {
        return None;
    }
    let status = doc.get("status").and_then(Value::as_str).map(str::to_owned);
    let alive = match live.get(&pid) {
        None => false,
        Some(actual_start) => {
            // Guard against pid reuse where the recorded start time is comparable.
            let domain = doc.get("pidDomain").and_then(Value::as_str).unwrap_or("");
            let recorded = doc
                .get("procStart")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|_| domain.starts_with("win32"))
                .and_then(filetime_to_unix);
            match recorded {
                Some(recorded) => recorded.abs_diff(*actual_start) <= 5,
                None => true,
            }
        }
    };
    let entrypoint = doc
        .get("entrypoint")
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty() && e.len() <= 64)
        .map(str::to_owned);
    Some(ClaudeSessionPid {
        pid,
        session_id,
        status,
        alive,
        entrypoint,
    })
}

/// Which entry speaks for a session listed twice: a live one, then one that is not ours,
/// so our own process never hides a second writer.
fn speaks_over(
    new: &ClaudeSessionPid,
    old: Option<&ClaudeSessionPid>,
    ours: &HashSet<u32>,
) -> bool {
    let rank = |e: &ClaudeSessionPid| (e.alive, !ours.contains(&e.pid));
    old.is_none_or(|old| rank(new) > rank(old))
}

fn read_claude_registry(
    dir: &Path,
    live: &HashMap<u32, u64>,
    ours: &HashSet<u32>,
) -> HashMap<String, ClaudeSessionPid> {
    let mut map = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if entry
            .metadata()
            .map(|m| m.len() > 1024 * 1024)
            .unwrap_or(true)
        {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Some(mut parsed) = parse_claude_session_pid(&doc, live) {
            // A registry left by a previous PID owner predates the current process.
            if let (Some(start), Ok(modified)) = (
                live.get(&parsed.pid),
                entry.metadata().and_then(|m| m.modified()),
            ) && modified
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .is_some_and(|time| time.as_secs().saturating_add(1) < *start)
            {
                parsed.alive = false;
            }
            if speaks_over(&parsed, map.get(&parsed.session_id), ours) {
                map.insert(parsed.session_id.clone(), parsed);
            }
        }
    }
    map
}

/// Walk only the cached table, and give up on an excessively deep or cyclic chain.
fn descends_from(mut pid: u32, own: u32, parent: impl Fn(u32) -> Option<u32>) -> bool {
    for _ in 0..16 {
        match parent(pid) {
            Some(p) if p == own => return true,
            Some(p) => pid = p,
            None => return false,
        }
    }
    false
}

fn probe() -> ProcessSnapshot {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_cwd(UpdateKind::Always)
            .with_exe(UpdateKind::Always),
    );

    let mut snapshot = ProcessSnapshot::default();
    let mut live: HashMap<u32, u64> = HashMap::new();
    let table_readable = !system.processes().is_empty();
    let (mut claude_ok, mut codex_ok) = (table_readable, table_readable);
    let own = std::process::id();
    let parent = |pid| {
        system
            .process(sysinfo::Pid::from_u32(pid))?
            .parent()
            .map(|p| p.as_u32())
    };
    let mut found = Vec::new();

    for (pid, process) in system.processes() {
        let name = process.name().to_string_lossy();
        let cmd: Vec<String> = process
            .cmd()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let Some(kind) = agent_kind_of(&name, &cmd) else {
            continue;
        };
        let ours = descends_from(pid.as_u32(), own, parent);
        if ours {
            snapshot.descendants.insert(pid.as_u32());
        }
        if kind == LogKind::Claude {
            live.insert(pid.as_u32(), process.start_time());
        }
        let exe = process
            .exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let host = is_multi_session_host(&cmd, &exe);
        // Our own app-server serves only sessions SeeAgents runs, which the board knows.
        if host && ours {
            continue;
        }
        if kind == LogKind::Codex && !host {
            snapshot.record_resume(&cmd, pid.as_u32(), ours);
        }
        let cwd = process.cwd().map(Path::to_path_buf);
        if cwd.is_none() && !host {
            // A real agent process we cannot place: absence can no longer be proven.
            match kind {
                LogKind::Claude => claude_ok = false,
                LogKind::Codex => codex_ok = false,
            }
        }
        found.push((
            AgentProcess {
                pid: pid.as_u32(),
                kind,
                cwd,
                start_time: process.start_time(),
                multi_session_host: host,
            },
            process.parent().map(|p| p.as_u32()),
        ));
    }
    snapshot.processes = drop_wrapped(found);

    if let Some(home) = dirs::home_dir() {
        let registry = home.join(".claude").join("sessions");
        snapshot.claude_registry_present = registry.is_dir();
        snapshot.claude_sessions = read_claude_registry(&registry, &live, &snapshot.descendants);
    }
    let configured = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from);
    for home in configured.into_iter().chain(crate::profiles::homes()) {
        let registry = home.join("sessions");
        snapshot.claude_registry_present |= registry.is_dir();
        for (id, entry) in read_claude_registry(&registry, &live, &snapshot.descendants) {
            if speaks_over(
                &entry,
                snapshot.claude_sessions.get(&id),
                &snapshot.descendants,
            ) {
                snapshot.claude_sessions.insert(id, entry);
            }
        }
    }
    // A Claude process missing from Claude's own registry and without a readable cwd
    // was already counted above; a registered one is fully explained.
    let registered: Vec<u32> = snapshot.claude_sessions.values().map(|e| e.pid).collect();
    if !claude_ok {
        claude_ok = table_readable
            && snapshot
                .processes
                .iter()
                .filter(|p| p.kind == LogKind::Claude && !p.multi_session_host && p.cwd.is_none())
                .all(|p| registered.contains(&p.pid));
    }
    snapshot.reliable_claude = claude_ok;
    snapshot.reliable_codex = codex_ok;
    snapshot
}

/// Current process snapshot, cached for a few seconds so polling stays cheap.
pub fn snapshot() -> ProcessSnapshot {
    static CACHE: OnceLock<Mutex<Option<(Instant, ProcessSnapshot)>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = lock.lock()
        && let Some((at, cached)) = guard.as_ref()
        && at.elapsed() < Duration::from_secs(3)
    {
        return cached.clone();
    }
    let fresh = std::panic::catch_unwind(probe).unwrap_or_else(|_| ProcessSnapshot::unreliable());
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((Instant::now(), fresh.clone()));
    }
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    // Ported from agent-board discovery.agent_processes expectations, plus Windows names.
    #[test]
    fn recognises_agent_executables_only_in_executable_positions() {
        assert_eq!(
            agent_kind_of("codex", &args(&["/usr/local/bin/codex", "exec", "hi"])),
            Some(LogKind::Codex)
        );
        assert_eq!(
            agent_kind_of("codex-x86_64", &args(&["codex-x86_64-apple-darwin"])),
            Some(LogKind::Codex)
        );
        assert_eq!(
            agent_kind_of(
                "claude.exe",
                &args(&["C:\\Users\\u\\.local\\bin\\claude.exe"])
            ),
            Some(LogKind::Claude)
        );
        assert_eq!(
            agent_kind_of(
                "Codex.exe",
                &args(&["C:\\Programs\\OpenAI\\Codex\\bin\\codex.exe", "exec"])
            ),
            Some(LogKind::Codex)
        );
        assert_eq!(
            agent_kind_of(
                "node",
                &args(&[
                    "node",
                    "/opt/lib/node_modules/@anthropic-ai/claude-code/cli.js",
                    "-p",
                    "x"
                ])
            ),
            Some(LogKind::Claude)
        );
        assert_eq!(
            agent_kind_of(
                "node.exe",
                &args(&[
                    "C:\\Program Files\\nodejs\\node.exe",
                    "C:\\npm\\node_modules\\@openai\\codex\\bin\\codex.js"
                ])
            ),
            Some(LogKind::Codex)
        );
        assert_eq!(agent_kind_of("claude", &[]), Some(LogKind::Claude));
        // A prompt mentioning an agent is not an agent.
        assert_eq!(
            agent_kind_of("bash", &args(&["bash", "-c", "echo claude codex"])),
            None
        );
        assert_eq!(
            agent_kind_of("node", &args(&["node", "server.js", "codex"])),
            None
        );
        assert_eq!(agent_kind_of("python", &args(&["python", "claude"])), None);
        assert_eq!(
            agent_kind_of(
                "codex-x86_64-pc-windows-msvc.exe",
                &args(&["C:\\npm\\vendor\\codex-x86_64-pc-windows-msvc.exe"])
            ),
            Some(LogKind::Codex)
        );
        // Other `codex-*` tools are not the agent.
        assert_eq!(
            agent_kind_of("codex-acp", &args(&["/usr/local/bin/codex-acp"])),
            None
        );
    }

    #[test]
    fn npm_wrapper_and_its_native_binary_count_once() {
        let wrapper = process(1, LogKind::Codex, Some("/work"));
        let native = process(2, LogKind::Codex, Some("/work"));
        let other = process(3, LogKind::Codex, Some("/work"));
        let claude = process(4, LogKind::Claude, Some("/work"));
        let kept = drop_wrapped(vec![
            (wrapper.clone(), Some(100)),
            (native, Some(1)),
            (other.clone(), Some(100)),
            // A different kind under an agent is its own agent.
            (claude.clone(), Some(1)),
        ]);
        assert_eq!(kept, [wrapper, other, claude]);
    }

    #[test]
    fn desktop_and_app_server_processes_are_hosts() {
        assert!(is_multi_session_host(
            &args(&["Claude.exe", "--type=renderer"]),
            "C:\\x\\Claude.exe"
        ));
        assert!(is_multi_session_host(
            &args(&["codex", "app-server"]),
            "/usr/local/bin/codex"
        ));
        assert!(is_multi_session_host(
            &args(&["Claude"]),
            "/Applications/Claude.app/Contents/MacOS/Claude"
        ));
        assert!(!is_multi_session_host(
            &args(&["codex", "exec", "hello"]),
            "/usr/local/bin/codex"
        ));
    }

    fn process(pid: u32, kind: LogKind, cwd: Option<&str>) -> AgentProcess {
        AgentProcess {
            pid,
            kind,
            cwd: cwd.map(PathBuf::from),
            start_time: 100,
            multi_session_host: false,
        }
    }

    #[test]
    fn our_own_processes_stay_known_but_are_never_the_second_writer() {
        // 11 and 12 run below SeeAgents (12 in its terminal panel), 21 does not.
        let parents = HashMap::from([(11, 10), (12, 11), (21, 20)]);
        let ours: HashSet<u32> = [11, 12, 21]
            .into_iter()
            .filter(|&pid| descends_from(pid, 10, |p| parents.get(&p).copied()))
            .collect();
        assert_eq!(ours, HashSet::from([11, 12]));
        assert!(!descends_from(1, 10, |_| Some(1)), "a cycle ends");
        let live = HashMap::from([(11, 100), (12, 100), (21, 100)]);
        let dir = tempfile::tempdir().unwrap();
        for (pid, id) in [(11, "same"), (21, "same"), (12, "panel")] {
            let entry = json!({"pid":pid,"sessionId":id});
            std::fs::write(dir.path().join(format!("{pid}.json")), entry.to_string()).unwrap();
        }
        let snapshot = ProcessSnapshot {
            claude_sessions: read_claude_registry(dir.path(), &live, &ours),
            descendants: ours,
            ..ProcessSnapshot::reliable_empty()
        };
        let foreign = |id| snapshot.foreign_writer(LogKind::Claude, id);
        assert_eq!(foreign("same"), Some((21, "terminal")));
        assert_eq!(foreign("panel"), None);
        // A session in our terminal panel still has a live writer.
        assert_eq!(
            snapshot.identified_writer(LogKind::Claude, "panel"),
            Some((12, "terminal"))
        );
        let probe = SessionProbe {
            kind: LogKind::Claude,
            session_id: "panel",
            cwd: "/work",
        };
        assert_eq!(attribute_writers(&[probe], &snapshot), [Writer::Alive]);
    }

    #[test]
    fn only_exec_resume_identifies_one_thread_without_reusing_its_directory() {
        let id = "019fcc07-ad86-7b30-bed8-2012d9471d60";
        for cmd in [
            args(&["codex", "exec", id]),
            args(&["codex", "fork", id]),
            args(&["codex", "queue", "--thread", id]),
            args(&["codex", "resume", "--last", id]),
            args(&["codex", "resume", "name", id]),
            args(&["codex", "app-server", id]),
        ] {
            assert_eq!(codex_resume_id(&cmd), None);
        }
        let mut snapshot = ProcessSnapshot::reliable_empty();
        snapshot
            .processes
            .push(process(7, LogKind::Codex, Some("/work")));
        let sessions = [id, "other"].map(|session_id| SessionProbe {
            kind: LogKind::Codex,
            session_id,
            cwd: "/work",
        });
        let interactive = args(&["codex", "resume", id]);
        snapshot.record_resume(&interactive, 7, false);
        assert_eq!(
            snapshot.foreign_writer(LogKind::Codex, id),
            Some((7, "terminal"))
        );
        assert_eq!(
            attribute_writers(&sessions, &snapshot),
            [Writer::Unknown; 2]
        );
        assert_eq!(snapshot.identified_writer(LogKind::Codex, id), None);
        snapshot.record_resume(
            &args(&["node", "codex.js", "exec", "resume", id, "hello"]),
            7,
            false,
        );
        assert_eq!(
            attribute_writers(&sessions, &snapshot),
            [Writer::Alive, Writer::Absent]
        );
    }

    #[test]
    fn registry_entry_wins_and_dead_pid_is_absent() {
        let mut snapshot = ProcessSnapshot::reliable_empty();
        snapshot.claude_registry_present = true;
        snapshot.claude_sessions.insert(
            "live".into(),
            ClaudeSessionPid {
                pid: 10,
                session_id: "live".into(),
                status: Some("busy".into()),
                alive: true,
                entrypoint: None,
            },
        );
        snapshot.claude_sessions.insert(
            "dead".into(),
            ClaudeSessionPid {
                pid: 11,
                session_id: "dead".into(),
                status: Some("idle".into()),
                alive: false,
                entrypoint: None,
            },
        );
        snapshot
            .processes
            .push(process(10, LogKind::Claude, Some("/work/a")));
        let sessions = [
            SessionProbe {
                kind: LogKind::Claude,
                session_id: "live",
                cwd: "/work/a",
            },
            SessionProbe {
                kind: LogKind::Claude,
                session_id: "dead",
                cwd: "/work/a",
            },
            SessionProbe {
                kind: LogKind::Claude,
                session_id: "other",
                cwd: "/work/a",
            },
        ];
        // pid 10 is explained by the registry, so it is not reused for a cwd match.
        assert_eq!(
            attribute_writers(&sessions, &snapshot),
            [Writer::Alive, Writer::Absent, Writer::Absent]
        );
    }

    #[test]
    fn ambiguous_cwd_cannot_identify_the_writer() {
        let mut snapshot = ProcessSnapshot::reliable_empty();
        snapshot
            .processes
            .push(process(1, LogKind::Codex, Some("/work/proj/")));
        snapshot
            .processes
            .push(process(2, LogKind::Claude, Some("/work/proj")));
        let sessions = [
            SessionProbe {
                kind: LogKind::Codex,
                session_id: "old",
                cwd: "/work/proj",
            },
            SessionProbe {
                kind: LogKind::Codex,
                session_id: "new",
                cwd: "/work/proj",
            },
            SessionProbe {
                kind: LogKind::Codex,
                session_id: "elsewhere",
                cwd: "/work/other",
            },
            SessionProbe {
                kind: LogKind::Claude,
                session_id: "c",
                cwd: "/work/proj",
            },
        ];
        assert_eq!(
            attribute_writers(&sessions, &snapshot),
            [
                Writer::Unknown,
                Writer::Unknown,
                Writer::Absent,
                Writer::Alive
            ]
        );
    }

    #[test]
    fn unreliable_snapshot_never_proves_absence_but_keeps_positives() {
        let mut snapshot = ProcessSnapshot::unreliable();
        snapshot
            .processes
            .push(process(1, LogKind::Codex, Some("/work/proj")));
        let sessions = [
            SessionProbe {
                kind: LogKind::Codex,
                session_id: "a",
                cwd: "/work/proj",
            },
            SessionProbe {
                kind: LogKind::Codex,
                session_id: "b",
                cwd: "/work/none",
            },
            SessionProbe {
                kind: LogKind::Claude,
                session_id: "c",
                cwd: "",
            },
        ];
        assert_eq!(
            attribute_writers(&sessions, &snapshot),
            [Writer::Alive, Writer::Unknown, Writer::Unknown]
        );
    }

    #[test]
    fn multi_session_hosts_do_not_attribute_by_cwd() {
        let mut snapshot = ProcessSnapshot::reliable_empty();
        let mut host = process(1, LogKind::Codex, Some("/work/proj"));
        host.multi_session_host = true;
        snapshot.processes.push(host);
        let sessions = [SessionProbe {
            kind: LogKind::Codex,
            session_id: "a",
            cwd: "/work/proj",
        }];
        assert_eq!(attribute_writers(&sessions, &snapshot), [Writer::Unknown]);
    }

    #[test]
    fn claude_registry_explains_sessions_of_a_claude_host() {
        let mut snapshot = ProcessSnapshot::reliable_empty();
        let mut host = process(1, LogKind::Claude, None);
        host.multi_session_host = true;
        snapshot.processes.push(host);
        let sessions = [SessionProbe {
            kind: LogKind::Claude,
            session_id: "dead",
            cwd: "/work/proj",
        }];
        assert_eq!(attribute_writers(&sessions, &snapshot), [Writer::Unknown]);
        snapshot.claude_registry_present = true;
        assert_eq!(attribute_writers(&sessions, &snapshot), [Writer::Absent]);
    }

    #[test]
    fn windows_paths_compare_case_and_separator_insensitively() {
        assert_eq!(
            normalize_path("C:\\Users\\Me\\Proj\\"),
            normalize_path("c:/users/me/proj")
        );
        assert_eq!(normalize_path("/work/a/"), "/work/a");
        assert_eq!(normalize_path("/"), "/");
    }

    #[test]
    fn registry_file_checks_pid_and_windows_start_time() {
        // 2033-05-18T03:33:20Z = 2_000_000_000 Unix seconds, as a Windows FILETIME string.
        let filetime = ((2_000_000_000u64 + 11_644_473_600) * 10_000_000).to_string();
        let doc = json!({"pid": 4242, "sessionId": "sid-1", "status": "busy",
                         "pidDomain": "win32:hb", "procStart": filetime, "cwd": "C:\\work"});
        let alive = HashMap::from([(4242u32, 2_000_000_002u64)]);
        let reused = HashMap::from([(4242u32, 2_000_009_999u64)]);
        let parsed = parse_claude_session_pid(&doc, &alive).unwrap();
        assert!(parsed.alive);
        assert_eq!(parsed.entrypoint, None);
        let mut desktop = doc.clone();
        desktop["entrypoint"] = json!("claude-desktop");
        assert_eq!(
            parse_claude_session_pid(&desktop, &alive)
                .unwrap()
                .entrypoint
                .as_deref(),
            Some("claude-desktop")
        );
        assert_eq!(
            (parsed.session_id.as_str(), parsed.status.as_deref()),
            ("sid-1", Some("busy"))
        );
        assert!(!parse_claude_session_pid(&doc, &reused).unwrap().alive);
        assert!(
            !parse_claude_session_pid(&doc, &HashMap::new())
                .unwrap()
                .alive
        );

        // Unknown start-time format: an existing pid is trusted.
        let posix =
            json!({"pid": 7, "sessionId": "sid-2", "procStart": "Mon May 18 03:33:20 2033"});
        assert!(
            parse_claude_session_pid(&posix, &HashMap::from([(7u32, 1u64)]))
                .unwrap()
                .alive
        );
        assert!(parse_claude_session_pid(&json!({"pid": 7}), &alive).is_none());
    }
}
