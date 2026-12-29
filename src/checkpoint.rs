//! Turn checkpoints and rewind.
//!
//! Before SeeAgents sends a message to a session it runs, the session's folder (when
//! it is inside a git repository) is saved as a commit object kept under
//! `refs/seeagents/checkpoints/<provider>/<session>/<n>`. The user's branch, index,
//! stash and working tree are never touched: the snapshot is built in a temporary
//! index (`git add -A` → `write-tree` → `commit-tree`). Git's own ignore rules apply,
//! so ignored files (`node_modules`, build output) are neither saved nor restored.
//!
//! A rewind puts the folder back the way a checkpoint saw it: files changed since are
//! written back, files created since are removed, files removed since come back. The
//! present state is saved first as another checkpoint, so the rewind can be undone.
//!
//! Follows the idea of Orca (stablyai/orca, MIT): src/main/native-chat/agent-session-wire/rewind/,
//! with git objects instead of a file store.

use crate::models::ProviderKind;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{BufRead, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// Checkpoints kept per session; the oldest go first.
pub const MAX_PER_SESSION: usize = 50;
/// A snapshot that takes longer is given up (a huge untracked tree, a slow disk).
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(30);
const BEFORE_SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// Refuse a snapshot with very large untracked files rather than silently omit data.
const MAX_UNTRACKED_FILE: u64 = 20 * 1024 * 1024;
/// Git's empty tree: `GIT_ATTR_SOURCE` pointing at it switches off the repository's
/// `.gitattributes` (end-of-line conversion), so files come back byte for byte.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const REF_ROOT: &str = "refs/seeagents/checkpoints";
/// Turn checkpoint (before a message) or the state saved by a rewind (its undo).
const KIND_TURN: &str = "turn";
const KIND_REWIND: &str = "rewind";

fn slug(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Claude => "claude",
        ProviderKind::Codex => "codex",
        ProviderKind::Antigravity => "antigravity",
    }
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with(['-', '.'])
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn prefix_ref(provider: ProviderKind, session: &str) -> String {
    format!("{REF_ROOT}/{}/{session}/", slug(provider))
}

// ── git ─────────────────────────────────────────────────────────────────────

/// Git as SeeAgents needs it here: no content filters, no fsmonitor command, no
/// end-of-line conversion, no hooks (none of these commands runs any), no pager or
/// prompt, and killed when it runs past `timeout`.
pub(crate) async fn git(
    dir: &Path,
    args: &[&str],
    index: Option<&Path>,
    input: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let (ok, out, err) = git_status(dir, args, index, input, timeout).await?;
    if !ok {
        return Err(first_line(&err));
    }
    Ok(out)
}

async fn git_status(
    dir: &Path,
    args: &[&str],
    index: Option<&Path>,
    input: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<(bool, Vec<u8>, String), String> {
    let off = filters_off(dir).await?;
    let mut cmd = tokio::process::Command::new("git");
    crate::platform::Hidden::hidden(&mut cmd)
        .current_dir(dir)
        .args(&off)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "core.safecrlf=false",
            "-c",
            "core.quotepath=false",
            "-c",
            "gc.auto=0",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.splitIndex=false",
            "--no-pager",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_ATTR_SOURCE", EMPTY_TREE)
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "SeeAgents")
        .env("GIT_AUTHOR_EMAIL", "checkpoint@seeagents.local")
        .env("GIT_COMMITTER_NAME", "SeeAgents")
        .env("GIT_COMMITTER_EMAIL", "checkpoint@seeagents.local")
        .stdin(if input.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    let mut child = cmd.spawn().map_err(|e| format!("git: {e}"))?;
    if let (Some(data), Some(mut stdin)) = (input, child.stdin.take()) {
        tokio::spawn(async move {
            let _ = stdin.write_all(&data).await;
        });
    }
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| "git_timeout".to_owned())?
        .map_err(|e| format!("git: {e}"))?;
    Ok((
        out.status.success(),
        out.stdout,
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// `filters_off_async` for `dir`, reused for a moment: a snapshot before each message
/// runs a dozen git commands in one repository, and reading its config before every
/// one of them doubled the processes started (and the delay) on Windows.
async fn filters_off(dir: &Path) -> Result<Vec<String>, String> {
    const FRESH: Duration = Duration::from_secs(2);
    type Cache = HashMap<PathBuf, (std::time::Instant, Vec<String>)>;
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
    if let Some((at, off)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(dir)
        && at.elapsed() < FRESH
    {
        return Ok(off.clone());
    }
    let off = crate::review::filters_off_async(dir).await?;
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|_, (at, _)| at.elapsed() < FRESH);
    cache.insert(dir.to_path_buf(), (std::time::Instant::now(), off.clone()));
    Ok(off)
}

fn first_line(s: &str) -> String {
    s.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("git failed")
        .trim()
        .chars()
        .take(300)
        .collect()
}

fn text(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim().to_owned()
}

const QUICK: Duration = Duration::from_secs(10);

/// The repository a folder is in.
#[derive(Debug, Clone)]
pub struct Repo {
    /// Top of the working tree.
    pub top: PathBuf,
    /// The session folder, relative to `top`, with a trailing `/` (empty at the top).
    pub prefix: String,
    /// The session folder itself.
    pub dir: PathBuf,
}

async fn repo_of(dir: &Path) -> Option<Repo> {
    if !dir.is_dir() {
        return None;
    }
    let out = git(
        dir,
        &[
            "rev-parse",
            "--is-inside-work-tree",
            "--show-toplevel",
            "--show-prefix",
        ],
        None,
        None,
        QUICK,
    )
    .await
    .ok()?;
    let out = String::from_utf8_lossy(&out).into_owned();
    let mut lines = out.lines();
    if lines.next()? != "true" {
        return None;
    }
    let top = PathBuf::from(lines.next()?);
    if !top.is_absolute() || !top.is_dir() {
        return None;
    }
    let prefix = lines.next().unwrap_or("").to_owned();
    if dir.canonicalize().ok()? != top.join(&prefix).canonicalize().ok()? {
        return None;
    }
    Some(Repo {
        top,
        prefix,
        dir: dir.to_path_buf(),
    })
}

/// One lock per repository: snapshots and rewinds of the same tree never overlap.
pub(crate) fn lock_for(top: &Path) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(Default::default);
    let mut m = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    m.entry(top.to_path_buf()).or_default().clone()
}

pub fn session_lock(provider: ProviderKind, session: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(Default::default);
    LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(format!("{}:{session}", slug(provider)))
        .or_default()
        .clone()
}

/// A temporary index file, removed (with its lock) when dropped.
pub(crate) struct TempIndex(pub(crate) PathBuf);

impl TempIndex {
    pub(crate) fn new() -> TempIndex {
        TempIndex(std::env::temp_dir().join(format!(
            "seeagents-checkpoint-{}.index",
            uuid::Uuid::new_v4().simple()
        )))
    }

    /// One that starts as this index, for its owner only. The folder it is in belongs to
    /// everybody and stays as it is.
    pub(crate) fn holding(bytes: &[u8]) -> std::io::Result<TempIndex> {
        use std::io::Write;
        let index = TempIndex::new();
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&index.0)?.write_all(bytes)?;
        Ok(index)
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("index.lock"));
    }
}

async fn head(repo: &Repo) -> Option<String> {
    git(
        &repo.top,
        &["rev-parse", "-q", "--verify", "HEAD^{commit}"],
        None,
        None,
        QUICK,
    )
    .await
    .ok()
    .map(|o| text(&o))
    .filter(|s| !s.is_empty())
}

/// The session folder's files as a tree object (the rest of the repository as the
/// user's index has it). `partial`: some file could not be read.
struct Tree {
    id: String,
    partial: bool,
    skipped: usize,
}

async fn write_tree(repo: &Repo) -> Result<Tree, String> {
    let index = TempIndex::new();
    let paths = git(
        &repo.dir,
        &[
            "rev-parse",
            "--git-path",
            "info/attributes",
            "--git-path",
            "index",
        ],
        None,
        None,
        QUICK,
    )
    .await?;
    let paths = String::from_utf8_lossy(&paths).into_owned();
    let mut paths = paths.lines();
    let (Some(info), Some(real)) = (paths.next(), paths.next()) else {
        return Err("git rev-parse: no paths".into());
    };
    if std::fs::metadata(repo.dir.join(info)).is_ok_and(|m| m.len() > 0) {
        return Err("unsupported_info_attributes".into());
    }
    // Start from the user's index: its stat data lets `add` skip unchanged files.
    let real = repo.dir.join(real);
    if real.is_file() {
        std::fs::copy(&real, &index.0).map_err(|e| e.to_string())?;
    }
    if !index.0.exists()
        && let Some(h) = head(repo).await
    {
        git(&repo.top, &["read-tree", &h], Some(&index.0), None, QUICK).await?;
    }
    let flags = git(
        &repo.dir,
        &["ls-files", "-v", "-z", "--", "."],
        Some(&index.0),
        None,
        QUICK,
    )
    .await?;
    if flags.split(|b| *b == 0).any(|p| {
        p.first()
            .is_some_and(|c| *c == b'S' || c.is_ascii_lowercase())
    }) {
        return Err("unsupported_index_flags".into());
    }
    // Refuse large untracked files: an incomplete undo snapshot is unsafe.
    let untracked = git(
        &repo.dir,
        &["ls-files", "-z", "-o", "--exclude-standard", "--", "."],
        Some(&index.0),
        None,
        SNAPSHOT_TIMEOUT,
    )
    .await?;
    let spec: Vec<u8> = b".\0".to_vec();
    for rel in untracked.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let rel = std::str::from_utf8(rel).map_err(|_| "unsupported_path")?;
        let big = std::fs::symlink_metadata(repo.dir.join(rel))
            .is_ok_and(|m| m.is_file() && m.len() > MAX_UNTRACKED_FILE);
        if big {
            return Err(format!("large_untracked_file; file: {rel}"));
        }
    }
    let (ok, _, err) = git_status(
        &repo.dir,
        &[
            "add",
            "-A",
            "--ignore-errors",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ],
        Some(&index.0),
        Some(spec),
        SNAPSHOT_TIMEOUT,
    )
    .await?;
    if !ok {
        return Err(first_line(&err));
    }
    // The copied index may contain a normalized blob (CRLF or LFS pointer) with
    // an unchanged stat entry. Re-read tracked content with conversions disabled.
    // The outer pre-send deadline keeps large repositories from delaying a turn.
    git(
        &repo.dir,
        &["add", "--renormalize", "--", "."],
        Some(&index.0),
        None,
        SNAPSHOT_TIMEOUT,
    )
    .await?;
    let id = text(&git(&repo.top, &["write-tree"], Some(&index.0), None, QUICK).await?);
    Ok(Tree {
        id,
        partial: false,
        skipped: 0,
    })
}

fn prompt_hash(prompt: &str) -> String {
    format!("{:x}", Sha256::digest(prompt.trim().as_bytes()))
}

/// Save the session folder as a commit object (not yet named by any ref).
async fn snapshot(repo: &Repo, kind: &str, prompt: &str) -> Result<String, String> {
    let tree = write_tree(repo).await?;
    let msg = format!(
        "SeeAgents checkpoint\n\nkind: {kind}\nat: {}\nscope: {}\nworktree: {}\npartial: {}\nskipped: {}\nprompt_hash: {}\n",
        chrono::Utc::now().timestamp_millis(),
        repo.prefix,
        repo.top.display(),
        tree.partial,
        tree.skipped,
        prompt_hash(prompt),
    );
    let mut args = vec!["commit-tree", "--no-gpg-sign", tree.id.as_str()];
    let parent = head(repo).await;
    if let Some(p) = &parent {
        args.extend(["-p", p.as_str()]);
    }
    args.extend(["-F", "-"]);
    let out = git(&repo.top, &args, None, Some(msg.into_bytes()), QUICK).await?;
    Ok(text(&out))
}

/// Name a snapshot as the session's next checkpoint and drop the oldest past the cap.
async fn record(
    repo: &Repo,
    provider: ProviderKind,
    session: &str,
    commit: &str,
) -> Result<u32, String> {
    let prefix = prefix_ref(provider, session);
    let mut have = numbers(repo, &prefix).await?;
    let n = have
        .last()
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or("checkpoint_limit")?;
    // Created only when absent; a failure is not necessarily a collision.
    let name = format!("{prefix}{n}");
    git(
        &repo.top,
        &["update-ref", &name, commit, ""],
        None,
        None,
        QUICK,
    )
    .await?;
    have.push(n);
    have.sort_unstable();
    have.dedup();
    if have.len() > MAX_PER_SESSION {
        let drop: String = have[..have.len() - MAX_PER_SESSION]
            .iter()
            .map(|old| format!("delete {prefix}{old}\n"))
            .collect();
        let _ = git(
            &repo.top,
            &["update-ref", "--stdin"],
            None,
            Some(drop.into_bytes()),
            QUICK,
        )
        .await;
    }
    Ok(n)
}

async fn numbers(repo: &Repo, prefix: &str) -> Result<Vec<u32>, String> {
    let out = git(
        &repo.top,
        &["for-each-ref", "--format=%(refname)", prefix],
        None,
        None,
        QUICK,
    )
    .await?;
    let mut v: Vec<u32> = String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| l.strip_prefix(prefix)?.parse().ok())
        .collect();
    v.sort_unstable();
    Ok(v)
}

// ── before a message ───────────────────────────────────────────────────────

/// A completed pre-send snapshot, named only after the message was accepted.
pub struct Pending(Option<(Repo, String)>);

/// Why the last pre-send snapshot of a repository was not saved, until one is: the
/// rewind dialog says so instead of only showing no checkpoints.
fn failures() -> &'static Mutex<HashMap<PathBuf, String>> {
    static F: LazyLock<Mutex<HashMap<PathBuf, String>>> = LazyLock::new(Default::default);
    &F
}

fn note_failure(top: &Path, reason: Option<String>) {
    let mut m = failures().lock().unwrap_or_else(|e| e.into_inner());
    match reason {
        Some(r) => m.insert(top.to_path_buf(), r),
        None => m.remove(top),
    };
}

pub async fn begin(cwd: Option<&Path>, prompt: &str) -> Pending {
    let Some(dir) = cwd else { return Pending(None) };
    let mut top = None;
    // The timeout covers the lock as well. Never keep capturing after the turn starts.
    let taken = tokio::time::timeout(BEFORE_SEND_TIMEOUT, async {
        let repo = repo_of(dir).await?;
        top = Some(repo.top.clone());
        let lock = lock_for(&repo.top);
        let _held = lock.lock().await;
        match snapshot(&repo, KIND_TURN, prompt).await {
            Ok(commit) => {
                note_failure(&repo.top, None);
                Some((repo, commit))
            }
            Err(e) => {
                tracing::warn!(error = %e, "checkpoint not saved");
                note_failure(&repo.top, Some(e));
                None
            }
        }
    })
    .await;
    if taken.is_err() {
        tracing::warn!("checkpoint skipped: pre-send deadline exceeded");
        if let Some(top) = &top {
            note_failure(top, Some("checkpoint_timeout".into()));
        }
    }
    Pending(taken.ok().flatten())
}

impl Pending {
    pub async fn finish(self, provider: ProviderKind, session: &str) {
        if !safe_id(session) {
            return;
        }
        let Some((repo, commit)) = self.0 else { return };
        let lock = lock_for(&repo.top);
        let _held = lock.lock().await;
        if let Err(e) = record(&repo, provider, session, &commit).await {
            tracing::warn!(error = %e, "checkpoint not recorded");
        }
    }
}

/// `sessions::try_send_prompt`'s hook: a snapshot before a message that goes to a
/// process SeeAgents runs (not one handed to another app).
pub async fn before_send(req: &crate::sessions::SendSessionPromptReq) -> Pending {
    if req.provider == ProviderKind::Codex
        || req.prompt.trim().is_empty()
        || !req.auto_send
        || req.route.as_deref() == Some("live")
        || !safe_id(&req.session_id)
        || (crate::sessions::owned::owns(req.provider, &req.session_id)
            && !crate::sessions::owned::owned_idle(req.provider, &req.session_id)
            && !req.fork)
    {
        return Pending(None);
    }
    let registered = crate::sessions::owned::registry::get(&format!(
        "{}:{}",
        slug(req.provider),
        req.session_id
    ))
    .and_then(|r| r.cwd);
    let supplied = req
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty() && !c.contains(crate::board::redact::MASK));
    let cwd = match registered
        .as_deref()
        .filter(|_| !req.fork)
        .or(supplied)
        .filter(|c| Path::new(&crate::sessions::expand_dir(c)).is_dir())
    {
        Some(c) => Some(PathBuf::from(crate::sessions::expand_dir(c))),
        None => crate::remote::board_cwd(slug(req.provider), &req.session_id)
            .await
            .map(PathBuf::from),
    };
    begin(cwd.as_deref(), &req.prompt).await
}

/// After `sessions::try_send_prompt`: name the snapshot when the message went to an
/// owned process (the fork's id when it made one).
pub async fn after_send<E>(
    pending: Pending,
    req_provider: ProviderKind,
    req_session: &str,
    resp: &Result<crate::sessions::SendSessionPromptResp, E>,
) {
    if let Ok(r) = resp
        && r.mode == "owned"
    {
        let id = r.session_id.as_deref().unwrap_or(req_session);
        pending.finish(req_provider, id).await;
    }
}

// ── listing ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Checkpoint {
    pub n: u32,
    /// `turn` (before a message) or `rewind` (the state a rewind replaced).
    pub kind: String,
    /// Unix milliseconds.
    pub at: i64,
    /// A digest of the exact prompt, without storing conversation text in Git.
    pub prompt_hash: String,
    /// Some file could not be read when it was taken.
    pub partial: bool,
    /// Untracked files left out for their size.
    pub skipped: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Listing {
    /// The session folder is in a git repository (checkpoints are possible).
    pub repo: bool,
    /// The conversation can be rewound too (Claude, Codex).
    pub conversation: bool,
    /// Oldest first.
    pub checkpoints: Vec<Checkpoint>,
    /// Why the last checkpoint of this repository could not be saved (an error code
    /// such as `large_untracked_file; file: <path>`), while that is still so.
    pub unavailable: Option<String>,
}

fn parse_message(n: u32, msg: &str) -> Checkpoint {
    let field = |k: &str| {
        msg.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix(": "))
            .unwrap_or("")
            .to_owned()
    };
    Checkpoint {
        n,
        kind: match field("kind").as_str() {
            KIND_REWIND => KIND_REWIND.into(),
            _ => KIND_TURN.into(),
        },
        at: field("at").parse().unwrap_or(0),
        prompt_hash: field("prompt_hash"),
        partial: field("partial") == "true",
        skipped: field("skipped").parse().unwrap_or(0),
    }
}

fn valid_scope(repo: &Repo, msg: &str) -> bool {
    msg.lines().any(|l| l == format!("scope: {}", repo.prefix))
        && msg
            .lines()
            .any(|l| l == format!("worktree: {}", repo.top.display()))
        && msg.lines().any(|l| l == "partial: false")
        && msg.lines().any(|l| l == "skipped: 0")
}

async fn checkpoints(repo: &Repo, provider: ProviderKind, session: &str) -> Vec<Checkpoint> {
    let prefix = prefix_ref(provider, session);
    let Ok(out) = git(
        &repo.top,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(contents)%1e",
            &prefix,
        ],
        None,
        None,
        QUICK,
    )
    .await
    else {
        return Vec::new();
    };
    let out = String::from_utf8_lossy(&out).into_owned();
    let mut v: Vec<Checkpoint> = out
        .split('\u{1e}')
        .filter_map(|rec| {
            let (name, msg) = rec.trim_start_matches('\n').split_once('\0')?;
            let n: u32 = name.strip_prefix(&prefix)?.parse().ok()?;
            valid_scope(repo, msg).then(|| parse_message(n, msg))
        })
        .collect();
    v.sort_by_key(|c| c.n);
    v
}

/// The folder a session works in, as the app or the board knows it.
async fn folder_of(provider: ProviderKind, session: &str) -> Option<String> {
    let registered =
        crate::sessions::owned::registry::get(&format!("{}:{session}", slug(provider)))
            .and_then(|r| r.cwd);
    match registered.or(crate::remote::board_cwd(slug(provider), session).await) {
        Some(dir) => Some(dir),
        None => {
            let id = session.to_owned();
            tokio::task::spawn_blocking(move || {
                crate::board::session_owner(slug(provider), &id).cwd
            })
            .await
            .ok()
            .flatten()
        }
    }
}

/// The repository of a session: the board's folder for it, else the one the page
/// passed, but the latter only when it already holds this session's checkpoints.
async fn locate(provider: ProviderKind, session: &str, cwd: Option<&str>) -> Option<Repo> {
    let board = folder_of(provider, session).await;
    for (dir, trusted) in [(board, true), (cwd.map(str::to_owned), false)] {
        let Some(dir) = dir.filter(|d| !d.trim().is_empty()) else {
            continue;
        };
        let Some(repo) = repo_of(Path::new(&crate::sessions::expand_dir(&dir))).await else {
            continue;
        };
        let has = !numbers(&repo, &prefix_ref(provider, session))
            .await
            .unwrap_or_default()
            .is_empty();
        if has || trusted {
            return Some(repo);
        }
    }
    None
}

pub async fn list(provider: ProviderKind, session: &str, cwd: Option<&str>) -> Listing {
    let conversation = matches!(provider, ProviderKind::Claude | ProviderKind::Codex);
    if !safe_id(session) {
        return Listing {
            repo: false,
            conversation,
            checkpoints: Vec::new(),
            unavailable: None,
        };
    }
    match locate(provider, session, cwd).await {
        Some(repo) => Listing {
            repo: true,
            conversation,
            checkpoints: checkpoints(&repo, provider, session).await,
            unavailable: failures()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&repo.top)
                .cloned(),
        },
        None => Listing {
            repo: false,
            conversation,
            checkpoints: Vec::new(),
            unavailable: None,
        },
    }
}

// ── rewind ──────────────────────────────────────────────────────────────────

/// What a rewind does to one file, as the user sees it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// Its contents go back to the saved ones.
    Modify,
    /// It did not exist then: it is removed.
    Remove,
    /// It existed then and is gone now: it comes back.
    Restore,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FileChange {
    /// Relative to the session folder.
    pub path: String,
    pub change: Change,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Preview {
    pub tree: String,
    pub files: Vec<FileChange>,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Restored {
    /// The checkpoint holding the state before this rewind (rewind to it to undo).
    pub undo: u32,
    pub written: usize,
    pub removed: usize,
    /// Files that could not be put back (with git's reason).
    pub failed: Vec<String>,
}

const GITLINK: &str = "160000";

struct Entry {
    old_blob: String,
    old_mode: String,
    new_mode: String,
    path: String,
}

/// `git diff-tree -r -z --raw` between two trees, inside the session folder.
async fn diff(repo: &Repo, from: &str, to: &str) -> Result<Vec<Entry>, String> {
    let scope = format!(":(literal){}", repo.prefix);
    let mut args = vec![
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        from,
        to,
    ];
    if !repo.prefix.is_empty() {
        args.extend(["--", scope.as_str()]);
    }
    let out = git(&repo.top, &args, None, None, SNAPSHOT_TIMEOUT).await?;
    let mut entries = Vec::new();
    let mut parts = out.split(|b| *b == 0);
    while let (Some(meta), Some(path)) = (parts.next(), parts.next()) {
        let meta = String::from_utf8_lossy(meta);
        let mut f = meta.trim_start_matches(':').split(' ');
        let (Some(old_mode), Some(new_mode), Some(old_blob)) = (f.next(), f.next(), f.next())
        else {
            continue;
        };
        entries.push(Entry {
            old_blob: old_blob.to_owned(),
            old_mode: old_mode.to_owned(),
            new_mode: new_mode.to_owned(),
            path: std::str::from_utf8(path)
                .map_err(|_| "unsupported_path")?
                .to_owned(),
        });
    }
    Ok(entries)
}

fn absent(mode: &str) -> bool {
    mode.bytes().all(|b| b == b'0')
}

fn user_change(e: &Entry) -> Option<Change> {
    if e.old_mode == GITLINK || e.new_mode == GITLINK {
        return None;
    }
    Some(if absent(&e.new_mode) {
        Change::Remove
    } else if absent(&e.old_mode) {
        Change::Restore
    } else {
        Change::Modify
    })
}

async fn commit_of(
    repo: &Repo,
    provider: ProviderKind,
    session: &str,
    n: u32,
) -> Result<String, String> {
    let name = format!("{}{n}^{{commit}}", prefix_ref(provider, session));
    let commit = text(
        &git(
            &repo.top,
            &["rev-parse", "-q", "--verify", &name],
            None,
            None,
            QUICK,
        )
        .await
        .map_err(|_| "no_checkpoint")?,
    );
    let msg = text(
        &git(
            &repo.top,
            &["show", "-s", "--format=%B", &commit],
            None,
            None,
            QUICK,
        )
        .await?,
    );
    if !valid_scope(repo, &msg) {
        return Err("checkpoint_scope".into());
    }
    Ok(commit)
}

/// What rewinding to checkpoint `n` would change, without changing anything.
pub async fn preview(
    provider: ProviderKind,
    session: &str,
    n: u32,
    cwd: Option<&str>,
) -> Result<Preview, String> {
    if !safe_id(session) {
        return Err("bad_id".into());
    }
    let repo = locate(provider, session, cwd).await.ok_or("no_repo")?;
    preview_at(&repo, provider, session, n).await
}

async fn preview_at(
    repo: &Repo,
    provider: ProviderKind,
    session: &str,
    n: u32,
) -> Result<Preview, String> {
    let target = commit_of(repo, provider, session, n).await?;
    let lock = lock_for(&repo.top);
    let _held = lock.lock().await;
    let now = tokio::time::timeout(SNAPSHOT_TIMEOUT, write_tree(repo))
        .await
        .map_err(|_| "git_timeout".to_owned())??;
    let entries = diff(repo, &now.id, &format!("{target}^{{tree}}")).await?;
    let mut files: Vec<FileChange> = entries
        .iter()
        .filter_map(|e| {
            Some(FileChange {
                path: e
                    .path
                    .strip_prefix(&repo.prefix)
                    .unwrap_or(&e.path)
                    .to_owned(),
                change: user_change(e)?,
            })
        })
        .collect();
    let total = files.len();
    files.truncate(500);
    Ok(Preview {
        files,
        total,
        tree: now.id,
    })
}

/// Put the session folder back as checkpoint `n` saw it, after saving the present
/// state as a checkpoint of its own (returned as `undo`).
pub async fn restore(
    provider: ProviderKind,
    session: &str,
    n: u32,
    cwd: Option<&str>,
    expected_tree: &str,
) -> Result<Restored, String> {
    if !safe_id(session) {
        return Err("bad_id".into());
    }
    let repo = locate(provider, session, cwd).await.ok_or("no_repo")?;
    restore_at(&repo, provider, session, n, expected_tree).await
}

async fn restore_at(
    repo: &Repo,
    provider: ProviderKind,
    session: &str,
    n: u32,
    expected_tree: &str,
) -> Result<Restored, String> {
    let target = commit_of(repo, provider, session, n).await?;
    let lock = lock_for(&repo.top);
    let _held = lock.lock().await;
    let now = tokio::time::timeout(
        SNAPSHOT_TIMEOUT,
        snapshot(repo, KIND_REWIND, &format!("#{n}")),
    )
    .await
    .map_err(|_| "git_timeout".to_owned())??;
    let tree = text(
        &git(
            &repo.top,
            &["rev-parse", &format!("{now}^{{tree}}")],
            None,
            None,
            QUICK,
        )
        .await?,
    );
    if tree != expected_tree {
        return Err("preview_changed".into());
    }
    let entries = diff(repo, &now, &target).await?;
    // Don't overwrite an ignored/untracked file that was not in the undo snapshot.
    for e in &entries {
        if user_change(e) == Some(Change::Restore)
            && let Ok(m) = std::fs::symlink_metadata(repo.top.join(&e.path))
            && !m.is_dir()
            && !entries.iter().any(|other| {
                user_change(other) == Some(Change::Remove)
                    && same_existing_path(&repo.top.join(&e.path), &repo.top.join(&other.path))
            })
        {
            return Err("restore_conflict".into());
        }
    }
    let undo = record(repo, provider, session, &now).await?;
    let (written, removed, failed) = restore_entries(repo, &target, &entries)
        .await
        .unwrap_or_else(|e| (0, 0, vec![e]));
    Ok(Restored {
        undo,
        written,
        removed,
        failed,
    })
}

// Only waive a conflict if both names resolve to the same directory entry.
fn same_existing_path(a: &Path, b: &Path) -> bool {
    if !a
        .to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
    {
        return false;
    }
    // A distinct case-sensitive entry (including a hardlink or symlink) is
    // still a conflict. realpath resolves the actual spelling on macOS.
    if !std::fs::symlink_metadata(a).is_ok_and(|m| m.is_file())
        || !std::fs::symlink_metadata(b).is_ok_and(|m| m.is_file())
    {
        return false;
    }
    if let (Some(ap), Some(bp), Some(an), Some(bn)) =
        (a.parent(), b.parent(), a.file_name(), b.file_name())
        && an != bn
        && ap.canonicalize().ok() == bp.canonicalize().ok()
        && let Ok(entries) = std::fs::read_dir(ap)
    {
        let names: Vec<_> = entries
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect();
        if names.iter().any(|n| n == bn) && !names.iter().any(|n| n == an) {
            return true;
        }
    }
    let (Ok(a), Ok(b)) = (a.canonicalize(), b.canonicalize()) else {
        return false;
    };
    a == b
}

/// Rewinds writing files now, and whether the app is ending (then none begins).
static RESTORING: AtomicUsize = AtomicUsize::new(0);
static ENDING: AtomicBool = AtomicBool::new(false);

struct Restoring;

impl Restoring {
    fn begin() -> Result<Self, String> {
        RESTORING.fetch_add(1, Ordering::SeqCst);
        let this = Self;
        if ENDING.load(Ordering::SeqCst) {
            return Err("SeeAgents is shutting down".into());
        }
        Ok(this)
    }
}

impl Drop for Restoring {
    fn drop(&mut self) {
        RESTORING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Is a rewind writing files? The app must not end in the middle of one.
pub fn restoring() -> bool {
    RESTORING.load(Ordering::SeqCst) > 0
}

/// A server starts, maybe after another one in this process.
pub(crate) fn open() {
    ENDING.store(false, Ordering::SeqCst);
}

/// The app ends: no rewind begins any more, and one under way is finished first.
#[cfg_attr(test, allow(dead_code))]
pub(crate) async fn finish_restoring() {
    ENDING.store(true, Ordering::SeqCst);
    while restoring() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn restore_entries(
    repo: &Repo,
    target: &str,
    entries: &[Entry],
) -> Result<(usize, usize, Vec<String>), String> {
    let _restoring = Restoring::begin()?;
    let index = TempIndex::new();
    git(
        &repo.top,
        &["read-tree", target],
        Some(&index.0),
        None,
        QUICK,
    )
    .await?;
    let mut failed = Vec::new();
    let mut removed = 0;
    let recovery = repo
        .top
        .join(format!(".seeagents-rewind-{}", uuid::Uuid::new_v4()));
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder.create(&recovery).map_err(|e| e.to_string())?;
    let mut write = Vec::new();
    // Changed files moved aside until their earlier version is written.
    let mut kept: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (n, e) in entries.iter().enumerate() {
        let change = user_change(e);
        if !matches!(change, Some(Change::Remove | Change::Modify)) {
            continue;
        }
        let file = repo.top.join(&e.path);
        let backup = recovery.join(n.to_string());
        let result = async {
            check_ancestors(&repo.top, &e.path)?;
            let m = std::fs::symlink_metadata(&file).map_err(|e| e.to_string())?;
            if !(m.is_file() || m.is_symlink()) {
                return Err("restore_conflict".into());
            }
            std::fs::rename(&file, &backup).map_err(|e| e.to_string())?;
            if !matches!(matches_undo(repo, &backup, e).await, Ok(true)) {
                // Link back only if the original name is still free.
                if std::fs::hard_link(&backup, &file).is_ok() {
                    std::fs::remove_file(&backup).map_err(|e| e.to_string())?;
                    return Err("restore_conflict".into());
                }
                return Err(format!("restore_conflict; backup: {}", backup.display()));
            }
            if change == Some(Change::Remove) {
                std::fs::remove_file(&backup)
                    .map_err(|err| format!("{err}; backup: {}", backup.display()))?;
            }
            Ok(())
        }
        .await;
        match result {
            Err(err) => failed.push(format!("{}: {err}", e.path)),
            Ok(()) if change == Some(Change::Remove) => {
                removed += 1;
                prune_empty_parents(&file, &repo.top.join(&repo.prefix), &repo.top);
            }
            Ok(()) => {
                write.push(e.path.as_str());
                kept.push((backup, file));
            }
        }
    }
    for e in entries
        .iter()
        .filter(|e| user_change(e) == Some(Change::Restore))
    {
        match safe_destination(&repo.top, &e.path) {
            Ok(()) => write.push(e.path.as_str()),
            Err(err) => failed.push(format!("{}: {err}", e.path)),
        }
    }
    if write.is_empty() {
        let _ = std::fs::remove_dir(&recovery); // A conflict may have left a recovery file.
        return Ok((0, removed, failed));
    }
    let mut input = Vec::new();
    for p in &write {
        input.extend_from_slice(p.as_bytes());
        input.push(0);
    }
    let (ok, err) = match git_status(
        &repo.top,
        &["checkout-index", "-z", "--stdin"],
        Some(&index.0),
        Some(input),
        SNAPSHOT_TIMEOUT,
    )
    .await
    {
        Ok((ok, _, err)) => (ok, err),
        Err(e) => (false, e),
    };
    for (backup, file) in &kept {
        // Not written: the changed file goes back to its place, also over the earlier
        // version, but not over what someone saved there meanwhile.
        let done = if ok {
            std::fs::remove_file(backup)
        } else {
            let seen = saved_at(file);
            let ours = seen.is_some() && is_checked_out(repo, &index, file).await;
            put_back(backup, file, seen.filter(|_| ours))
        };
        if let Err(e) = done {
            failed.push(format!("{e}; backup: {}", backup.display()));
        }
    }
    let _ = std::fs::remove_dir(&recovery); // Stays while it holds a file.
    if !ok {
        failed.extend(
            err.lines()
                .filter(|l| !l.trim().is_empty())
                .take(20)
                .map(str::to_owned),
        );
    }
    Ok((if ok { write.len() } else { 0 }, removed, failed))
}

/// Never let checkout remove unrelated directories or follow symlink ancestors.
fn safe_destination(top: &Path, rel: &str) -> Result<(), String> {
    check_ancestors(top, rel)?;
    if std::fs::symlink_metadata(top.join(rel)).is_ok_and(|m| m.is_dir()) {
        std::fs::remove_dir(top.join(rel)).map_err(|_| "a nonempty folder stands there")?;
    }
    Ok(())
}

fn check_ancestors(top: &Path, rel: &str) -> Result<(), String> {
    let parts: Vec<_> = rel.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == ".." || p.eq_ignore_ascii_case(".git"))
    {
        return Err("unsafe path".into());
    }
    let mut at = top.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err("a link or file stands in the path".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

type Saved = (u64, Option<std::time::SystemTime>);

/// Size and time of `file` itself: a move keeps both.
fn saved_at(file: &Path) -> Option<Saved> {
    let m = std::fs::symlink_metadata(file).ok()?;
    Some((m.len(), m.modified().ok()))
}

/// Move `backup` to `file` unless something else is there. `ours`: what may be replaced.
/// That is moved aside first, so a save in between is seen and stays.
fn put_back(backup: &Path, file: &Path, ours: Option<Saved>) -> std::io::Result<()> {
    if ours.is_some() {
        let aside = backup.with_extension("aside");
        std::fs::rename(file, &aside)?;
        if saved_at(&aside) != ours {
            let what = match move_to_free(&aside, file) {
                Ok(()) => "restore_conflict".into(),
                Err(_) => format!("restore_conflict; newer save: {}", aside.display()),
            };
            return Err(std::io::Error::other(what));
        }
        std::fs::remove_file(&aside)?;
    }
    move_to_free(backup, file).map_err(|_| std::io::Error::other("restore_conflict"))
}

/// Move `from` to `to`, where nothing may be.
fn move_to_free(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => std::fs::remove_file(from),
        // No hard links on this disk, or not for this kind of file.
        Err(_) if std::fs::symlink_metadata(to).is_err() => std::fs::rename(from, to),
        Err(e) => Err(e),
    }
}

/// Whether `file` is what `index` holds for it.
async fn is_checked_out(repo: &Repo, index: &TempIndex, file: &Path) -> bool {
    let Some(path) = file.strip_prefix(&repo.top).ok().and_then(Path::to_str) else {
        return false;
    };
    let args = [
        "--literal-pathspecs",
        "diff",
        "--quiet",
        "--no-ext-diff",
        "--",
        path,
    ];
    matches!(
        git_status(&repo.top, &args, Some(&index.0), None, SNAPSHOT_TIMEOUT).await,
        Ok((true, ..))
    )
}

async fn matches_undo(repo: &Repo, backup: &Path, entry: &Entry) -> Result<bool, String> {
    let m = std::fs::symlink_metadata(backup).map_err(|e| e.to_string())?;
    let blob = if m.is_symlink() && entry.old_mode == "120000" {
        let target = std::fs::read_link(backup).map_err(|e| e.to_string())?;
        git(
            &repo.top,
            &["hash-object", "--stdin"],
            None,
            Some(target.as_os_str().as_encoded_bytes().to_vec()),
            QUICK,
        )
        .await?
    } else if m.is_file() && matches!(entry.old_mode.as_str(), "100644" | "100755") {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if (m.permissions().mode() & 0o100 != 0) != (entry.old_mode == "100755") {
                return Ok(false);
            }
        }
        git(
            &repo.top,
            &[
                "hash-object",
                "--no-filters",
                "--",
                backup.to_str().ok_or("unsupported_path")?,
            ],
            None,
            None,
            SNAPSHOT_TIMEOUT,
        )
        .await?
    } else {
        return Ok(false);
    };
    Ok(text(&blob) == entry.old_blob)
}

fn prune_empty_parents(file: &Path, scope: &Path, top: &Path) {
    let mut dir = file.parent().map(Path::to_path_buf);
    while let Some(d) = dir {
        if d == scope || d == top || !d.starts_with(scope) || std::fs::remove_dir(&d).is_err() {
            break;
        }
        dir = d.parent().map(Path::to_path_buf);
    }
}

/// Where the checkpoints of a session about to be deleted are.
pub enum Cleanup {
    /// It has none.
    Nothing,
    At(Repo),
    /// Its folder is gone, and nothing leads to the repository they may still be in.
    Lost,
}

/// How long a session waits for that search before it goes to the trash without it.
const SEARCH_LIMIT: Duration = Duration::from_secs(5);

/// Resolve the checkpoint repository while the transcript still exists.
pub async fn cleanup_location(provider: ProviderKind, session: &str) -> Cleanup {
    if !safe_id(session) {
        return Cleanup::Nothing;
    }
    tokio::time::timeout(SEARCH_LIMIT, search(provider, session))
        .await
        .unwrap_or(Cleanup::Lost)
}

/// The git folder all worktrees of a repository share, for a folder in one of them.
/// Without starting Git; `None` where there is no repository to look at.
fn common_git_dir(dir: &Path) -> Option<PathBuf> {
    let dir = dir.canonicalize().ok().filter(|dir| dir.is_dir())?;
    let own = dir.ancestors().find_map(crate::worktree_manage::gitdir)?;
    let common = std::fs::read_to_string(own.join("commondir"));
    let common = common.map_or_else(|_| own.clone(), |to| own.join(to.trim()));
    common.canonicalize().ok()
}

/// A disk that does not answer must not hold up the limit of the search.
async fn on_disk<T: Send + 'static>(look: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(look).await.ok()
}

async fn search(provider: ProviderKind, session: &str) -> Cleanup {
    let folder = folder_of(provider, session).await;
    let Some(folder) = folder.filter(|dir| !dir.trim().is_empty()) else {
        return Cleanup::Nothing;
    };
    let folder = PathBuf::from(crate::sessions::expand_dir(&folder));
    // The closest folder that is left: the session's own, or one it was in.
    let start = folder.clone();
    let around = on_disk(move || {
        let left = start.ancestors().find(|dir| dir.is_dir());
        left.map(Path::to_path_buf)
    });
    let around = around.await.flatten();
    if around.as_ref() == Some(&folder) {
        return repo_of(&folder).await.map_or(Cleanup::Nothing, Cleanup::At);
    }
    // All worktrees of a repository share its checkpoints: any that is left will do.
    // First the repository this one was made beside (`worktree::create`), then the one
    // the folder was in, then those of the other sessions.
    let made_beside = folder.ancestors().find_map(|dir| {
        let repo = dir.file_name()?.to_str()?.strip_suffix(".worktrees")?;
        Some(dir.with_file_name(repo))
    });
    let mut others: Vec<_> = crate::server::cached_board_access()
        .iter()
        .flat_map(|board| board.sessions.values().flat_map(|s| s.values()))
        .flatten()
        .map(PathBuf::from)
        .collect();
    others.sort();
    others.dedup();
    let prefix = prefix_ref(provider, session);
    let known = made_beside.iter().cloned();
    let mut seen = std::collections::HashSet::new();
    for dir in known.chain(around).chain(others) {
        let at = dir.clone();
        let Some(shared) = on_disk(move || common_git_dir(&at)).await.flatten() else {
            continue;
        };
        if !seen.contains(&shared)
            && let Some(repo) = repo_of(&dir).await
            && let Ok(have) = numbers(&repo, &prefix).await
        {
            if !have.is_empty() || made_beside.as_ref() == Some(&dir) {
                return Cleanup::At(repo);
            }
            seen.insert(shared);
        }
    }
    Cleanup::Lost
}

/// Drop every checkpoint of a successfully deleted session. False: some are left.
pub async fn forget(repo: &Repo, provider: ProviderKind, session: &str) -> bool {
    if !safe_id(session) {
        return true;
    }
    let lock = lock_for(&repo.top);
    let _held = lock.lock().await;
    let prefix = prefix_ref(provider, session);
    let Ok(have) = numbers(repo, &prefix).await else {
        return false;
    };
    if have.is_empty() {
        return true;
    }
    let lines: String = have
        .iter()
        .map(|n| format!("delete {prefix}{n}\n"))
        .collect();
    if let Err(e) = git(
        &repo.top,
        &["update-ref", "--stdin"],
        None,
        Some(lines.into_bytes()),
        QUICK,
    )
    .await
    {
        tracing::warn!(error = %e, "could not clean up session checkpoints");
        return false;
    }
    true
}

// ── rewind: files, conversation or both ────────────────────────────────────

#[derive(Debug, serde::Deserialize)]
pub struct RewindConversation {
    /// Byte offset of the user or assistant message in the transcript (the board event's offset).
    pub offset: u64,
    /// Branch after an assistant reply rather than before a user prompt.
    #[serde(default)]
    pub after: bool,
    /// First prompt on the branch (or the original/edited user message for a rewind).
    pub prompt: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub fast: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
pub struct RewindReq {
    #[serde(default)]
    pub cwd: Option<String>,
    /// Put the files back as this checkpoint saw them.
    #[serde(default)]
    pub checkpoint: Option<u32>,
    #[serde(default)]
    pub expected_tree: Option<String>,
    /// Branch the conversation before that message and send `prompt` there.
    #[serde(default)]
    pub conversation: Option<RewindConversation>,
}

#[derive(Debug, Serialize)]
pub struct RewindResp {
    pub restored: Option<Restored>,
    /// The new branch of the conversation.
    pub session_id: Option<String>,
    /// The files were put back but the conversation could not be branched.
    pub error: Option<String>,
}

/// `POST /api/sessions/{provider}/{id}/rewind`.
pub async fn rewind(
    provider: ProviderKind,
    session_id: &str,
    req: RewindReq,
) -> Result<RewindResp, String> {
    if !safe_id(session_id) {
        return Err("bad_id".into());
    }
    if req.checkpoint.is_none() && req.conversation.is_none() {
        return Err("nothing_to_do".into());
    }
    if req.checkpoint.is_some() && req.conversation.as_ref().is_some_and(|c| c.after) {
        return Err("fork_conversation_only".into());
    }
    let lock = session_lock(provider, session_id);
    let _held = lock.lock().await;
    // Never under a running turn: the agent would keep writing over the result.
    let owned = crate::sessions::owned::owns(provider, session_id);
    if owned && !crate::sessions::owned::owned_idle(provider, session_id) {
        return Err("session_busy".into());
    }
    if !owned {
        let id = session_id.to_owned();
        if tokio::task::spawn_blocking(move || {
            crate::board::session_owner(slug(provider), &id)
                .pid
                .is_some()
        })
        .await
        .unwrap_or(true)
        {
            return Err("session_busy".into());
        }
    }
    // Where the conversation branches is settled before any file changes.
    let point = match &req.conversation {
        Some(c) => {
            if c.prompt.trim().is_empty() {
                return Err("empty_prompt".into());
            }
            let (provider, id, offset, after) =
                (provider, session_id.to_owned(), c.offset, c.after);
            Some(
                tokio::task::spawn_blocking(move || {
                    if after {
                        assistant_point(provider, &id, offset)
                    } else {
                        conversation_point(provider, &id, offset)
                    }
                })
                .await
                .map_err(|e| e.to_string())??,
            )
        }
        None => None,
    };
    let account = if point.as_deref() == Some("") {
        tokio::task::spawn_blocking({
            let session_id = session_id.to_owned();
            move || crate::profiles::account_of(provider, &session_id)
        })
        .await
        .map_err(|e| e.to_string())??
    } else {
        None
    };
    let restored = match req.checkpoint {
        Some(n) => Some(
            restore(
                provider,
                session_id,
                n,
                req.cwd.as_deref(),
                req.expected_tree.as_deref().ok_or("preview_required")?,
            )
            .await?,
        ),
        None => None,
    };
    if restored.as_ref().is_some_and(|r| !r.failed.is_empty()) {
        return Ok(RewindResp {
            restored,
            session_id: None,
            error: Some("restore_incomplete".into()),
        });
    }
    let (Some(c), Some(point)) = (req.conversation, point) else {
        return Ok(RewindResp {
            restored,
            session_id: None,
            error: None,
        });
    };
    if point.is_empty() {
        let cwd = match crate::remote::board_cwd(slug(provider), session_id).await {
            Some(cwd) => Some(cwd),
            None => req.cwd.filter(|d| !d.contains(crate::board::redact::MASK)),
        };
        let result = crate::sessions::start_new_session(crate::sessions::StartNewSessionReq {
            provider,
            cwd,
            prompt: c.prompt,
            model: c.model,
            effort: c.effort,
            fast: c.fast,
            worktree: None,
            worktree_base: None,
            account,
            permission: Some(crate::sessions::session_picks(
                provider, session_id, session_id,
            )),
        })
        .await;
        return match result {
            Ok(r) if r.session_id.is_some() => Ok(RewindResp {
                restored,
                session_id: r.session_id,
                error: None,
            }),
            Ok(_) => Ok(RewindResp {
                restored,
                session_id: None,
                error: Some("no_branch".into()),
            }),
            Err(e) if restored.is_some() => Ok(RewindResp {
                restored,
                session_id: None,
                error: Some(e),
            }),
            Err(e) => Err(e),
        };
    }
    let send = serde_json::from_value::<crate::sessions::SendSessionPromptReq>(serde_json::json!({
        "provider": provider,
        "session_id": session_id,
        "resume_id": session_id,
        "cwd": req.cwd,
        "prompt": c.prompt,
        "model": c.model,
        "effort": c.effort,
        "fast": c.fast,
        "fork": true,
        "resume_at": point,
    }))
    .map_err(|e| e.to_string())?;
    match crate::sessions::send_prompt_with_checkpoint(send).await {
        Ok(r) if r.session_id.is_some() => Ok(RewindResp {
            restored,
            session_id: r.session_id,
            error: None,
        }),
        Ok(_) => Ok(RewindResp {
            restored,
            session_id: None,
            error: Some("no_branch".into()),
        }),
        Err(e) if restored.is_some() => Ok(RewindResp {
            restored,
            session_id: None,
            error: Some(e),
        }),
        Err(e) => Err(e),
    }
}

// ── the conversation ────────────────────────────────────────────────────────

/// Where to branch the conversation so it ends just before the user message whose
/// record starts at byte `offset` of the transcript (the board's event offset):
/// Claude, the message's parent entry (`--resume-session-at`); Codex, the turn before
/// the message's turn (`thread/fork` `lastTurnId`).
pub fn conversation_point(
    provider: ProviderKind,
    session: &str,
    offset: u64,
) -> Result<String, String> {
    if !safe_id(session) {
        return Err("bad_id".into());
    }
    if provider == ProviderKind::Antigravity {
        return Err("conversation_unsupported".into());
    }
    let path = crate::board::transcript_path(slug(provider), session).ok_or("no_transcript")?;
    let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    match provider {
        ProviderKind::Claude => claude_point(file, offset),
        _ => codex_point(file, offset),
    }
}

/// Resolve an assistant record to the provider's native branch boundary.
/// Codex only forks at turn boundaries: never silently include a later reply.
fn assistant_point(provider: ProviderKind, session: &str, offset: u64) -> Result<String, String> {
    if !safe_id(session) || provider == ProviderKind::Antigravity {
        return Err("conversation_unsupported".into());
    }
    let path = crate::board::transcript_path(slug(provider), session).ok_or("no_transcript")?;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    match provider {
        ProviderKind::Claude => claude_assistant_point(file, offset),
        _ => codex_assistant_point(file, offset),
    }
}

fn claude_assistant_point(mut file: std::fs::File, offset: u64) -> Result<String, String> {
    file.seek(std::io::SeekFrom::Start(offset))
        .map_err(|e| e.to_string())?;
    let mut r = std::io::BufReader::new(file);
    let mut buf = Vec::new();
    read_line(&mut r, &mut buf).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_slice(&buf).map_err(|_| "not_a_message")?;
    if v["type"] != "assistant" || v["isMeta"] == true {
        return Err("not_a_message".into());
    }
    let text_only = match &v["message"]["content"] {
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(blocks) => {
            blocks.iter().filter(|b| b["type"] == "text").count() == 1
                && !blocks.iter().any(|b| b["type"] == "tool_use")
        }
        _ => false,
    };
    if !text_only {
        return Err("conversation_unsupported".into());
    }
    v["uuid"]
        .as_str()
        .filter(|id| safe_id(id))
        .map(str::to_owned)
        .ok_or_else(|| "not_a_message".into())
}

fn codex_assistant_text(v: &Value) -> Option<String> {
    let p = &v["payload"];
    match (v["type"].as_str(), p["type"].as_str(), p["role"].as_str()) {
        (Some("event_msg"), Some("agent_message"), _) => p["message"].as_str().map(str::to_owned),
        (Some("response_item"), Some("message"), Some("assistant")) => Some(
            p["content"]
                .as_array()?
                .iter()
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}

fn codex_assistant_point(file: std::fs::File, offset: u64) -> Result<String, String> {
    let mut r = std::io::BufReader::new(file);
    let mut buf = Vec::new();
    let mut at = 0;
    let mut turn = String::new();
    let mut selected: Option<(String, String)> = None;
    let mut mirrored = false;
    while read_line(&mut r, &mut buf).map_err(|e| e.to_string())? > 0 {
        let start = at;
        at += buf.len() as u64;
        let Ok(v) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        let p = &v["payload"];
        let kind = (v["type"].as_str(), p["type"].as_str());
        if start < offset {
            if matches!(
                kind,
                (Some("turn_context"), _)
                    | (Some("event_msg"), Some("task_started" | "turn_started"))
            ) && let Some(id) = p["turn_id"].as_str()
            {
                turn = id.to_owned();
            }
            continue;
        }
        if start == offset {
            let text = codex_assistant_text(&v)
                .filter(|s| !s.trim().is_empty())
                .ok_or("not_a_message")?;
            if !safe_id(&turn) {
                return Err("conversation_unsupported".into());
            }
            selected = Some((text, v["type"].as_str().unwrap_or("").to_owned()));
            continue;
        }
        let Some((text, source)) = &mut selected else {
            return Err("not_a_message".into());
        };
        if matches!(
            kind,
            (Some("event_msg"), Some("task_complete" | "turn_complete"))
        ) {
            if p["turn_id"].as_str().is_some_and(|id| id != turn) {
                return Err("conversation_unsupported".into());
            }
            return Ok(turn);
        }
        if let Some(next) = codex_assistant_text(&v) {
            // The same message can appear as both event_msg and response_item.
            let next_source = v["type"].as_str().unwrap_or("");
            if mirrored || next != *text || next_source == source {
                return Err("conversation_unsupported".into());
            }
            *source = next_source.to_owned();
            mirrored = true;
            continue;
        }
        if matches!(
            kind,
            (Some("turn_context"), _)
                | (
                    Some("event_msg"),
                    Some("task_started" | "turn_started" | "user_message")
                )
                | (
                    Some("response_item"),
                    Some(
                        "function_call"
                            | "custom_tool_call"
                            | "function_call_output"
                            | "custom_tool_call_output"
                    )
                )
        ) || codex_user_text(&v).is_some()
        {
            return Err("conversation_unsupported".into());
        }
    }
    Err("conversation_unsupported".into())
}

/// A line of at most 64 MiB (pasted images make long ones).
fn read_line<R: BufRead>(r: &mut R, buf: &mut Vec<u8>) -> std::io::Result<usize> {
    buf.clear();
    r.take(64 * 1024 * 1024).read_until(b'\n', buf)
}

fn claude_point(mut file: std::fs::File, offset: u64) -> Result<String, String> {
    file.seek(std::io::SeekFrom::Start(offset))
        .map_err(|e| e.to_string())?;
    let mut r = std::io::BufReader::new(file);
    let mut buf = Vec::new();
    read_line(&mut r, &mut buf).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_slice(&buf).map_err(|_| "not_a_message".to_owned())?;
    // Written while a turn ran, and taken into it: there is no conversation before it.
    if v["type"] == "attachment" && v["attachment"]["type"] == "queued_command" {
        return Err("conversation_unsupported".into());
    }
    if v["type"] != "user" {
        return Err("not_a_message".into());
    }
    match v["parentUuid"]
        .as_str()
        .or_else(|| v["logicalParentUuid"].as_str())
    {
        Some(p) if safe_id(p) => Ok(p.to_owned()),
        Some(_) => Err("bad_id".into()),
        // Nothing before it: the conversation would start empty.
        None => Ok(String::new()),
    }
}

fn codex_user_text(v: &Value) -> Option<String> {
    let p = &v["payload"];
    if v["type"] == "event_msg" && p["type"] == "user_message" {
        return p["message"]
            .as_str()
            .and_then(crate::sessions::visible_user_text);
    }
    if v["type"] == "response_item" && p["type"] == "message" && p["role"] == "user" {
        return crate::sessions::visible_user_text(
            &p["content"]
                .as_array()?
                .iter()
                .filter_map(|item| item["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    None
}

fn codex_point(file: std::fs::File, offset: u64) -> Result<String, String> {
    let mut r = std::io::BufReader::new(file);
    let mut buf = Vec::new();
    let mut at = 0u64;
    let mut turns: Vec<String> = Vec::new();
    let mut first_user: Option<String> = None;
    // The kinds of record the turn's first message was written as (Codex writes it twice),
    // and whether the agent did something after it.
    let mut written_as: Vec<String> = Vec::new();
    let mut worked = false;
    while at < offset {
        let n = read_line(&mut r, &mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        at += n as u64;
        let Ok(v) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        let turn = match (v["type"].as_str(), v["payload"]["type"].as_str()) {
            (Some("turn_context"), _)
            | (Some("event_msg"), Some("task_started" | "turn_started")) => {
                v["payload"]["turn_id"].as_str()
            }
            _ => None,
        };
        if let Some(t) = turn
            && turns.last().map(String::as_str) != Some(t)
        {
            turns.push(t.to_owned());
            first_user = None;
            written_as.clear();
            worked = false;
        }
        if turns.is_empty() {
            continue;
        }
        if let Some(msg) = codex_user_text(&v) {
            first_user.get_or_insert(msg);
            written_as.push(v["type"].as_str().unwrap_or("").to_owned());
        } else if first_user.is_some() {
            worked |= codex_assistant_text(&v).is_some()
                || v["payload"]["type"]
                    .as_str()
                    .is_some_and(|kind| kind.ends_with("_call") || kind.ends_with("_call_output"));
        }
    }
    if at != offset {
        return Err("not_a_message".into());
    }
    read_line(&mut r, &mut buf).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_slice(&buf).map_err(|_| "not_a_message")?;
    let selected = codex_user_text(&v).ok_or("not_a_message")?;
    // The same words sent again while the turn ran are another message.
    let again = worked || written_as.iter().any(|kind| v["type"] == kind.as_str());
    if first_user
        .as_ref()
        .is_some_and(|first| again || first != &selected)
    {
        return Err("conversation_unsupported".into());
    }
    // The message belongs to the last turn begun; the branch keeps the one before.
    match turns.len() {
        0 => Err("conversation_unsupported".into()),
        1 => Ok(String::new()),
        n => {
            let t = &turns[n - 2];
            if safe_id(t) {
                Ok(t.clone())
            } else {
                Err("bad_id".into())
            }
        }
    }
}

#[cfg(test)]
mod tests;
