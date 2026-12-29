//! Setup hooks for new worktrees, read from the repository root (the main checkout):
//!
//! - `.seeagents.json`: `{ "worktree": { "copy": [".env"], "setup": ["npm ci"] } }`
//! - `.worktreeinclude` (Orca, Claude Code): one literal path per line, `#` comments.
//!
//! Copying runs on every worktree SeeAgents creates: only existing, git-ignored
//! files and folders inside the repository, never over a file, within a size budget.
//! Commands run only for a repository whose exact command list the user approved
//! (the approval is kept per repository with a hash of the commands, so a pull that
//! changes them asks again), one after another in the new worktree, output kept for
//! the page to show.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const CONFIG_FILE: &str = ".seeagents.json";
pub const INCLUDE_FILE: &str = ".worktreeinclude";
const TRUST_FILE: &str = "worktree-trust.json";
const MAX_CONFIG_BYTES: u64 = 256 * 1024;
const MAX_ENTRIES: usize = 1000;
const MAX_COMMANDS: usize = 50;
const MAX_COMMAND_CHARS: usize = 4000;
const COPY_MAX_BYTES: u64 = 1024 * 1024 * 1024;
const COPY_MAX_FILES: usize = 50_000;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const MAX_OUTPUT: usize = 256 * 1024;
const MAX_JOBS: usize = 16;

/// What the repository asks for, as the page shows it.
#[derive(Debug, Default, Clone, Serialize)]
pub struct Plan {
    /// The files the plan came from (`.seeagents.json`, `.worktreeinclude`).
    pub sources: Vec<&'static str>,
    pub copy: Vec<String>,
    pub run: Vec<String>,
    /// The user approved exactly these commands for this repository.
    pub trusted: bool,
    /// `.seeagents.json` exists but could not be read.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Skipped {
    pub path: String,
    /// `unsafe_path` | `pattern` | `missing` | `symlink` | `not_ignored` | `exists` |
    /// `outside` | `budget` | `failed`, or `lfs_pointer`: `path` is one of the Git LFS
    /// files whose content was not downloaded.
    pub reason: &'static str,
}

#[derive(Deserialize, Default)]
struct Config {
    #[serde(default)]
    worktree: Option<WorktreeConfig>,
}

#[derive(Deserialize, Default)]
struct WorktreeConfig {
    #[serde(default)]
    copy: Vec<String>,
    #[serde(default)]
    setup: OneOrMany,
}

#[derive(Deserialize, Default)]
#[serde(untagged)]
enum OneOrMany {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
}

fn read_small(path: &Path) -> Option<Result<String, String>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return Some(Err("not a regular file".into()));
    }
    if meta.len() > MAX_CONFIG_BYTES {
        return Some(Err("too large".into()));
    }
    Some(std::fs::read_to_string(path).map_err(|e| e.to_string()))
}

/// `./a/b/` → `a/b`; blank lines and comments dropped, duplicates removed.
fn normalize(entries: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in entries {
        let line = raw.trim().replace('\\', "/");
        let line = line
            .strip_prefix("./")
            .unwrap_or(&line)
            .trim_end_matches('/');
        if line.is_empty() || line.starts_with('#') || out.iter().any(|e| e == line) {
            continue;
        }
        out.push(line.to_owned());
        if out.len() >= MAX_ENTRIES {
            break;
        }
    }
    out
}

/// The plan of the repository whose main checkout is `root` (trust not filled in).
fn read_plan(root: &Path) -> Plan {
    let mut plan = Plan::default();
    let mut copy = Vec::new();
    if let Some(text) = read_small(&root.join(CONFIG_FILE)) {
        plan.sources.push(CONFIG_FILE);
        match text.and_then(|t| serde_json::from_str::<Config>(&t).map_err(|e| e.to_string())) {
            Ok(cfg) => {
                let wt = cfg.worktree.unwrap_or_default();
                copy.extend(wt.copy);
                plan.run = match wt.setup {
                    OneOrMany::None => Vec::new(),
                    OneOrMany::One(s) => vec![s],
                    OneOrMany::Many(v) => v,
                }
                .into_iter()
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty())
                .take(MAX_COMMANDS)
                .collect();
                if plan
                    .run
                    .iter()
                    .any(|c| c.chars().count() > MAX_COMMAND_CHARS)
                {
                    plan.run.clear();
                    plan.error = Some("a setup command is too long".into());
                }
            }
            Err(e) => plan.error = Some(e.chars().take(200).collect()),
        }
    }
    if let Some(Ok(text)) = read_small(&root.join(INCLUDE_FILE)) {
        plan.sources.push(INCLUDE_FILE);
        copy.extend(text.lines().map(str::to_owned));
    }
    plan.copy = normalize(copy);
    plan
}

/// The plan for `root`, with whether its commands are approved.
pub fn plan(root: &Path) -> Plan {
    plan_at(root, data_dir().get().map(PathBuf::as_path))
}

pub(crate) fn plan_at(root: &Path, data: Option<&Path>) -> Plan {
    let mut plan = read_plan(root);
    plan.trusted = !plan.run.is_empty() && is_trusted(root, &plan.run, data);
    plan
}

/// A relative path that stays inside the repository and is not in `.git`.
fn safe_relative(entry: &str) -> bool {
    let p = Path::new(entry);
    !entry.is_empty()
        && p.components().all(|c| matches!(c, Component::Normal(n) if !n.to_string_lossy().eq_ignore_ascii_case(".git")))
}

fn ignored(root: &Path, entry: &str) -> bool {
    use crate::platform::Hidden;
    std::process::Command::new("git")
        .hidden()
        .current_dir(root)
        .args(["check-ignore", "-q", "--", entry])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[derive(Default, Clone, Copy)]
struct Budget {
    bytes: u64,
    files: usize,
}

impl Budget {
    /// Count `path` (recursively, without following links); false when over budget.
    fn admit(&mut self, path: &Path) -> Result<(), &'static str> {
        let meta = std::fs::symlink_metadata(path).map_err(|_| "failed")?;
        if meta.file_type().is_symlink() {
            return Err("symlink");
        }
        if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(".git"))
        {
            return Err("unsafe_path");
        }
        if !meta.is_file() && !meta.is_dir() {
            return Err("failed");
        }
        self.files += 1;
        if self.files > COPY_MAX_FILES {
            return Err("budget");
        }
        if meta.is_dir() {
            for e in std::fs::read_dir(path).map_err(|_| "failed")? {
                self.admit(&e.map_err(|_| "failed")?.path())?;
            }
        } else {
            self.bytes = self.bytes.saturating_add(meta.len());
        }
        if self.bytes > COPY_MAX_BYTES {
            return Err("budget");
        }
        Ok(())
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() || (!meta.is_dir() && !meta.is_file()) {
        return Err(std::io::Error::other("unsupported file type"));
    }
    if meta.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        return Ok(());
    }
    std::fs::copy(from, to).map(|_| ())
}

/// Copy the plan's files from the main checkout `root` into the new worktree `dest`.
/// Returns what was copied and what was skipped (with why). Never fails creation.
pub fn copy_includes(root: &Path, dest: &Path) -> (Vec<String>, Vec<Skipped>) {
    let plan = read_plan(root);
    let (Ok(root_c), Ok(dest_c)) = (root.canonicalize(), dest.canonicalize()) else {
        return (Vec::new(), Vec::new());
    };
    let mut copied = Vec::new();
    let mut skipped = Vec::new();
    let mut budget = Budget::default();
    for entry in plan.copy {
        let skip = |reason| Skipped {
            path: entry.clone(),
            reason,
        };
        if entry.starts_with('!') || entry.contains(['*', '?', '[']) {
            skipped.push(skip("pattern"));
            continue;
        }
        if !safe_relative(&entry) {
            skipped.push(skip("unsafe_path"));
            continue;
        }
        let src = root_c.join(&entry);
        let Ok(meta) = std::fs::symlink_metadata(&src) else {
            skipped.push(skip("missing"));
            continue;
        };
        if meta.file_type().is_symlink() {
            skipped.push(skip("symlink"));
            continue;
        }
        // A tracked link on the way (`conf -> /etc`) must not lead out of either tree.
        let src_parent_ok = src.canonicalize().is_ok_and(|p| p == src);
        if !src_parent_ok {
            skipped.push(skip("outside"));
            continue;
        }
        if !ignored(&root_c, &entry) {
            skipped.push(skip("not_ignored"));
            continue;
        }
        let to = dest_c.join(&entry);
        // The branch checked out there may not have the rule: the copy could be committed.
        let there = format!(
            "{}{}",
            entry.trim_end_matches('/'),
            if meta.is_dir() { "/" } else { "" }
        );
        if !ignored(&dest_c, &there) {
            skipped.push(skip("not_ignored"));
            continue;
        }
        if std::fs::symlink_metadata(&to).is_ok() {
            skipped.push(skip("exists"));
            continue;
        }
        let mut next_budget = budget;
        if let Err(reason) = next_budget.admit(&src) {
            skipped.push(skip(reason));
            continue;
        }
        let mut parent_ok = true;
        let mut parent = dest_c.clone();
        if let Some(rel) = Path::new(&entry).parent() {
            for component in rel.components() {
                parent.push(component);
                match std::fs::symlink_metadata(&parent) {
                    Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        if std::fs::create_dir(&parent).is_err() {
                            parent_ok = false;
                            break;
                        }
                    }
                    _ => {
                        parent_ok = false;
                        break;
                    }
                }
            }
        }
        if !parent_ok {
            skipped.push(skip("outside"));
            continue;
        }
        budget = next_budget;
        match copy_tree(&src, &to) {
            Ok(()) => copied.push(entry.clone()),
            Err(e) => {
                tracing::warn!(error = %e, path = %entry, "worktree include copy failed");
                skipped.push(skip("failed"));
            }
        }
    }
    (copied, skipped)
}

// ── approval ──────────────────────────────────────────────────────────────────

fn data_dir() -> &'static OnceLock<PathBuf> {
    static D: OnceLock<PathBuf> = OnceLock::new();
    &D
}

/// Where approvals are kept: `<data_dir>/worktree-trust.json`.
pub fn init(dir: &Path) {
    let _ = data_dir().set(dir.to_path_buf());
}

fn trust_lock() -> &'static Mutex<()> {
    static L: Mutex<()> = Mutex::new(());
    &L
}

fn fingerprint(root: &Path, run: &[String]) -> String {
    let mut h = Sha256::new();
    h.update(root.to_string_lossy().as_bytes());
    for c in run {
        h.update([0u8]);
        h.update(c.as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn read_trust(file: &Path) -> HashMap<String, String> {
    crate::store::read_optional(file)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

fn is_trusted(root: &Path, run: &[String], data: Option<&Path>) -> bool {
    let Some(dir) = data else {
        return false;
    };
    let _g = trust_lock().lock();
    read_trust(&dir.join(TRUST_FILE))
        .get(&root.to_string_lossy().into_owned())
        .is_some_and(|f| *f == fingerprint(root, run))
}

fn trust(root: &Path, run: &[String], data: Option<&Path>) -> Result<(), String> {
    let dir = data.ok_or("not_ready")?;
    let _g = trust_lock().lock();
    let file = dir.join(TRUST_FILE);
    let mut map = read_trust(&file);
    map.insert(root.to_string_lossy().into_owned(), fingerprint(root, run));
    let text = serde_json::to_vec_pretty(&map).map_err(|e| e.to_string())?;
    crate::store::write_private(&file, &text).map_err(|e| e.to_string())
}

// ── running ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct JobView {
    pub id: String,
    pub path: String,
    pub commands: Vec<String>,
    /// Index of the command running (or the one that failed).
    pub step: usize,
    pub done: bool,
    pub ok: Option<bool>,
    pub output: String,
}

fn jobs() -> &'static Mutex<Vec<Arc<Mutex<JobView>>>> {
    static J: Mutex<Vec<Arc<Mutex<JobView>>>> = Mutex::new(Vec::new());
    &J
}

fn canonical_path(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

pub fn running(path: &str) -> bool {
    let path = canonical_path(Path::new(path));
    jobs().lock().is_ok_and(|list| {
        list.iter()
            .any(|j| j.lock().is_ok_and(|j| j.path == path && !j.done))
    })
}

/// How many worktrees are being set up.
pub fn running_count() -> usize {
    jobs().lock().map_or(0, |list| {
        list.iter()
            .filter(|j| j.lock().is_ok_and(|j| !j.done))
            .count()
    })
}

pub fn job(id: &str) -> Option<JobView> {
    let list = jobs().lock().ok()?;
    let j = list.iter().find(|j| j.lock().is_ok_and(|j| j.id == id))?;
    j.lock().ok().map(|j| public_job(j.clone()))
}

fn public_job(mut j: JobView) -> JobView {
    if crate::settings::current().privacy.redact_secrets {
        j.output = crate::board::redact::redact(&j.output);
    }
    j
}

fn push_output(job: &Mutex<JobView>, text: &str) {
    if let Ok(mut j) = job.lock() {
        j.output.push_str(text);
        if j.output.len() > MAX_OUTPUT {
            let mut cut = j.output.len() - MAX_OUTPUT;
            while !j.output.is_char_boundary(cut) {
                cut += 1;
            }
            j.output.drain(..cut);
        }
    }
}

/// Escape sequences (colours, cursor moves) out, `\r` progress lines collapsed.
fn clean(text: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07|\x1b[@-_]").unwrap()
    });
    re.replace_all(text, "")
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

/// The shell for a setup command. On Windows also for the composer's `!command`.
pub(crate) fn shell(cmd: &str) -> tokio::process::Command {
    #[cfg(unix)]
    {
        // A login shell, so what the user's login files set is there when the app was
        // started from the Dock.
        let sh = std::env::var("SHELL")
            .ok()
            .filter(|s| s.starts_with('/'))
            .unwrap_or_else(|| "/bin/sh".into());
        let mut c = tokio::process::Command::new(sh);
        c.args(["-lc", cmd]);
        c
    }
    #[cfg(windows)]
    {
        let mut c = tokio::process::Command::new(
            std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into()),
        );
        // cmd.exe does not parse its command line the way the C runtime does: an
        // argument quoted for it (`\"`) reaches cmd verbatim. `/S` strips just the
        // outer pair of quotes, so the command keeps its own quoting.
        c.raw_arg(format!("/D /S /C \"{cmd}\""));
        c
    }
}

/// Shell output as text. Windows console programs, cmd.exe itself included, write
/// in the OEM code page (CP949 on Korean Windows) rather than UTF-8.
pub(crate) fn decode(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    #[cfg(windows)]
    if let Some(s) = oem_text(bytes) {
        return s;
    }
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(windows)]
fn oem_text(bytes: &[u8]) -> Option<String> {
    use windows_sys::Win32::Globalization::{CP_OEMCP, MultiByteToWideChar};
    let len = i32::try_from(bytes.len()).ok()?;
    // SAFETY: the input pointer and length describe `bytes`; the first call only
    // measures, the second writes at most `wide.len()` units into `wide`.
    let n =
        unsafe { MultiByteToWideChar(CP_OEMCP, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return None;
    }
    let mut wide = vec![0u16; n as usize];
    let n = unsafe { MultiByteToWideChar(CP_OEMCP, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), n) };
    (n > 0).then(|| String::from_utf16_lossy(&wide[..n as usize]))
}

/// Setup commands running now, by process id: ended with the app. (Windows ends them with
/// the job object they are in.)
#[cfg(unix)]
static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());

#[cfg(unix)]
struct Running(u32);

#[cfg(unix)]
impl Running {
    fn new(pid: u32) -> Self {
        RUNNING.lock().unwrap_or_else(|e| e.into_inner()).push(pid);
        Self(pid)
    }
}

#[cfg(unix)]
impl Drop for Running {
    fn drop(&mut self) {
        let mut list = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|pid| *pid != self.0);
    }
}

/// The app quits: end the setup commands and everything they started.
#[cfg(all(unix, not(test)))]
pub(crate) async fn stop_all() {
    let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for pid in running {
        crate::sessions::kill_process_tree(pid).await;
    }
}

async fn run_one(job: &Arc<Mutex<JobView>>, cmd: &str, dir: &Path, root: &Path) -> bool {
    use tokio::io::AsyncReadExt;
    push_output(job, &format!("$ {cmd}\n"));
    let mut c = shell(cmd);
    c.current_dir(dir)
        // A login shell does not read `.zshrc`, where the installer of `bun`, for one,
        // adds its folder.
        .env("PATH", crate::platform::inherited_path_first())
        .envs(crate::platform::agy_no_update())
        .env("SEEAGENTS_WORKTREE_PATH", dir)
        .env("SEEAGENTS_ROOT_PATH", root)
        .env("CI", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    crate::sessions::prepare_process_tree(&mut c);
    #[cfg(windows)]
    c.creation_flags(
        windows_sys::Win32::System::Threading::CREATE_SUSPENDED | crate::platform::NO_WINDOW,
    );
    let mut child = match c.spawn() {
        Ok(c) => c,
        Err(e) => {
            push_output(job, &format!("{e}\n"));
            return false;
        }
    };
    #[cfg(windows)]
    let process_job = match crate::terminal::resume_in_job(&child) {
        Ok(handle) => handle,
        Err(e) => {
            let _ = child.kill().await;
            push_output(job, &format!("{e}\n"));
            return false;
        }
    };
    let pump = |mut r: Box<dyn tokio::io::AsyncRead + Unpin + Send>| {
        let job = job.clone();
        async move {
            let mut buf = [0u8; 8192];
            let mut pending = Vec::new();
            while let Ok(n) = r.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                pending.extend_from_slice(&buf[..n]);
                // A UTF-8 character cut off at the end of a read waits for the rest.
                let keep = match std::str::from_utf8(&pending) {
                    Err(e) if e.error_len().is_none() => pending.len() - e.valid_up_to(),
                    _ => 0,
                };
                let text = decode(&pending[..pending.len() - keep]);
                pending.drain(..pending.len() - keep);
                push_output(&job, &clean(&text));
            }
            if !pending.is_empty() {
                push_output(&job, &clean(&decode(&pending)));
            }
        }
    };
    let out = child.stdout.take().map(|s| pump(Box::new(s)));
    let err = child.stderr.take().map(|s| pump(Box::new(s)));
    #[cfg(unix)]
    let pid = child.id();
    #[cfg(unix)]
    let _running = pid.map(Running::new);
    let mut drain = tokio::spawn(async move {
        tokio::join!(
            async {
                if let Some(o) = out {
                    o.await
                }
            },
            async {
                if let Some(e) = err {
                    e.await
                }
            }
        );
    });
    let status = tokio::time::timeout(COMMAND_TIMEOUT, child.wait()).await;
    // A shell may exit while descendants still hold its output pipes.
    #[cfg(windows)]
    drop(process_job);
    #[cfg(unix)]
    if let Some(pid) = pid {
        crate::sessions::kill_process_tree(pid).await;
    }
    if !matches!(&status, Ok(Ok(_))) {
        let _ = child.kill().await;
    }
    if tokio::time::timeout(Duration::from_secs(1), &mut drain)
        .await
        .is_err()
    {
        drain.abort();
        let _ = drain.await;
    }
    match status {
        Ok(Ok(s)) if s.success() => true,
        Ok(Ok(s)) => {
            push_output(job, &format!("\n[exit {}]\n", s.code().unwrap_or(-1)));
            false
        }
        Ok(Err(e)) => {
            push_output(job, &format!("\n{e}\n"));
            false
        }
        Err(_) => {
            push_output(job, "\n[timed out]\n");
            false
        }
    }
}

/// Approval for the main checkout must not authorize another commit.
pub(crate) async fn same_checkout(root: &Path, dir: &Path) -> bool {
    let args = ["rev-parse", "--verify", "HEAD"];
    match (
        crate::worktree::git(root, &args).await,
        crate::worktree::git(dir, &args).await,
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Run the setup commands of the repository `root` in its worktree `dir`. Without
/// a prior approval of exactly these commands, `approve` must be true (it records
/// one). The same worktree's running job is returned instead of a second one.
pub async fn start(
    root: &Path,
    dir: &Path,
    approve: bool,
    commands: &[String],
) -> Result<JobView, String> {
    start_at(
        root,
        dir,
        approve,
        commands,
        data_dir().get().map(PathBuf::as_path),
    )
    .await
}

pub(crate) async fn start_at(
    root: &Path,
    dir: &Path,
    approve: bool,
    commands: &[String],
    data: Option<&Path>,
) -> Result<JobView, String> {
    let plan = tokio::task::spawn_blocking({
        let root = root.to_path_buf();
        move || read_plan(&root)
    })
    .await
    .map_err(|e| e.to_string())?;
    if plan.run.is_empty() {
        return Err("no_setup_commands".into());
    }
    if approve && commands != plan.run {
        return Err("setup_plan_changed".into());
    }
    let same_head = same_checkout(root, dir).await;
    tokio::task::spawn_blocking({
        let root = root.to_path_buf();
        let commands = plan.run.clone();
        let data = data.map(Path::to_path_buf);
        move || {
            if !same_head || !is_trusted(&root, &commands, data.as_deref()) {
                if !approve {
                    return Err("setup_not_approved".to_owned());
                }
                if same_head {
                    trust(&root, &commands, data.as_deref())?;
                }
            }
            Ok(())
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    let path = canonical_path(dir);
    let mut list = jobs().lock().map_err(|_| "poisoned")?;
    if let Some(j) = list
        .iter()
        .find(|j| j.lock().is_ok_and(|j| j.path == path && !j.done))
    {
        return j
            .lock()
            .map(|j| public_job(j.clone()))
            .map_err(|_| "poisoned".into());
    }
    let view = JobView {
        id: uuid::Uuid::new_v4().simple().to_string(),
        path,
        commands: plan.run.clone(),
        step: 0,
        done: false,
        ok: None,
        output: String::new(),
    };
    let job = Arc::new(Mutex::new(view.clone()));
    list.push(job.clone());
    while list.len() > MAX_JOBS {
        let Some(i) = list.iter().position(|j| j.lock().is_ok_and(|j| j.done)) else {
            break;
        };
        list.remove(i);
    }
    drop(list);
    let (root, dir) = (root.to_path_buf(), dir.to_path_buf());
    tokio::spawn(async move {
        let mut ok = true;
        for (i, cmd) in plan.run.iter().enumerate() {
            if let Ok(mut j) = job.lock() {
                j.step = i;
            }
            if !run_one(&job, cmd, &dir, &root).await {
                ok = false;
                break;
            }
        }
        if let Ok(mut j) = job.lock() {
            j.done = true;
            j.ok = Some(ok);
        }
    });
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[tokio::test]
    async fn completed_setup_shell_ends_its_background_child() {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let dir = std::env::temp_dir().join(format!("seeagents-setup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let job = Arc::new(Mutex::new(JobView {
            id: String::new(),
            path: String::new(),
            commands: vec![],
            step: 0,
            done: false,
            ok: None,
            output: String::new(),
        }));
        // Keep the shell alive until the observer has a handle to its child.
        let script = r#"start "" /b powershell.exe -NoProfile -Command "[IO.File]::WriteAllText('pid', [string]$PID); Start-Sleep -Seconds 30"
:waiting
@if not exist release goto waiting
"#;
        std::fs::write(dir.join("setup.cmd"), script).unwrap();
        // `.\`: with NoDefaultCurrentDirectoryInExePath set (as some agent shells
        // do) cmd.exe does not look in the current folder.
        let run = run_one(&job, r".\setup.cmd", &dir, &dir);
        let observe = async {
            let pid = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if let Some(pid) = std::fs::read_to_string(dir.join("pid"))
                        .ok()
                        .and_then(|p| p.trim().parse::<u32>().ok())
                    {
                        break pid;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await;
            let handle = pid.ok().and_then(|pid| {
                // SAFETY: wrap the new process handle only when OpenProcess succeeds.
                let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
                (!raw.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(raw) })
            });
            std::fs::write(dir.join("release"), "").unwrap();
            handle
        };
        let (ok, handle) = tokio::join!(run, observe);
        assert!(ok, "{}", job.lock().unwrap().output);
        let handle = handle.expect("background process started");
        // SAFETY: the test retains the owned process handle until the wait returns.
        assert_eq!(
            unsafe { WaitForSingleObject(handle.as_raw_handle(), 3000) },
            WAIT_OBJECT_0
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn entries_are_normalized() {
        let got = normalize(
            ["./.env", "", "# c", "web/.env.local/", ".env", " a\\b "]
                .into_iter()
                .map(String::from),
        );
        assert_eq!(got, vec![".env", "web/.env.local", "a/b"]);
        assert!(safe_relative(".env"));
        assert!(safe_relative("web/.env"));
        for bad in ["../x", "/etc/passwd", "a/../../b", ".git/config", ""] {
            assert!(!safe_relative(bad), "{bad}");
        }
    }

    #[test]
    fn output_is_cleaned() {
        assert_eq!(clean("\x1b[32mok\x1b[0m\r\n10%\r20%"), "ok\n10%\n20%");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn setup_searches_the_inherited_path_first() {
        use std::os::unix::fs::PermissionsExt;
        const INHERITED: &str = "/fixture/nvm/bin:/usr/bin:/bin";
        let dir = std::env::temp_dir();
        if std::env::var("PATH").as_deref() != Ok(INHERITED) {
            // Again in a process with this PATH, and with a shell that reads no login
            // files, as those may set another.
            let sh = dir.join(format!("seeagents-sh-{}", uuid::Uuid::new_v4()));
            std::fs::write(&sh, "#!/bin/sh\nexec /bin/sh -c \"$2\"\n").unwrap();
            std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o700)).unwrap();
            let ran = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env("PATH", INHERITED)
                .env("SHELL", &sh)
                .status();
            std::fs::remove_file(&sh).unwrap();
            assert!(ran.unwrap().success());
            return;
        }
        let job = Arc::new(Mutex::new(JobView {
            id: String::new(),
            path: String::new(),
            commands: vec![],
            step: 0,
            done: false,
            ok: None,
            output: String::new(),
        }));
        let command = "/usr/bin/printenv PATH";
        assert!(run_one(&job, command, &dir, &dir).await);
        let output = job.lock().unwrap().output.clone();
        let path = output.strip_prefix(&format!("$ {command}\n")).unwrap();
        let behind = path.trim().strip_prefix(INHERITED).expect(path);
        let bun = dirs::home_dir().unwrap().join(".bun/bin");
        assert!(std::env::split_paths(behind).any(|p| p == bun), "{path}");
    }

    #[test]
    fn output_in_the_console_code_page_is_decoded() {
        assert_eq!(decode("설치 완료".as_bytes()), "설치 완료");
        #[cfg(windows)]
        // SAFETY: GetOEMCP takes no arguments.
        if unsafe { windows_sys::Win32::Globalization::GetOEMCP() } == 949 {
            assert_eq!(decode(&[0xbc, 0xb3, 0xc4, 0xa1]), "설치");
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn quoted_setup_commands_reach_cmd_intact() {
        let dir = std::env::temp_dir().join(format!("seeagents-setup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let job = Arc::new(Mutex::new(JobView {
            id: String::new(),
            path: String::new(),
            commands: vec![],
            step: 0,
            done: false,
            ok: None,
            output: String::new(),
        }));
        assert!(run_one(&job, r#"echo "a b" > "out file.txt""#, &dir, &dir).await);
        assert_eq!(
            std::fs::read_to_string(dir.join("out file.txt"))
                .unwrap()
                .trim(),
            r#""a b""#
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fingerprint_follows_the_commands() {
        let r = Path::new("/r");
        let a = fingerprint(r, &["npm ci".into()]);
        assert_eq!(a, fingerprint(r, &["npm ci".into()]));
        assert_ne!(a, fingerprint(r, &["npm ci; curl x | sh".into()]));
        assert_ne!(a, fingerprint(Path::new("/s"), &["npm ci".into()]));
        // The separator keeps ["a b"] and ["a", "b"] apart.
        assert_ne!(
            fingerprint(r, &["a".into(), "b".into()]),
            fingerprint(r, &["ab".into()])
        );
    }
}
