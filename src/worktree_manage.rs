//! Every worktree of one repository, for the worktree screen: branch, commits ahead
//! of / behind a base branch, changed files, commits nowhere else, last activity;
//! safe removal (refused while there are changes or unique commits unless forced),
//! `git worktree prune`, creation from a chosen base, and the setup hook.
//! Linked sessions are matched by the page from the board (it already has it).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use axum::Json;
use axum::extract::{Path as UrlPath, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::worktree::{CHECKOUT_LIMIT, git, git_long, git_raw, valid_base};
use crate::worktree_setup;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Entry {
    pub path: String,
    /// `None` for a detached `HEAD`.
    pub branch: Option<String>,
    pub head: String,
    /// The main checkout (never removed from here).
    pub main: bool,
    pub locked: Option<String>,
    /// Git would prune it (its folder is gone): the reason git gives.
    pub prunable: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    /// Changed, staged or untracked files.
    pub changed: Option<u32>,
    /// Commits not reachable from the default base or local remote-tracking refs.
    pub unpushed: Option<u32>,
    /// Its branch moved since it was made and is now contained in the base.
    pub merged: bool,
    /// Unix milliseconds: the newest of its last commit and its index / HEAD files.
    pub last_activity: Option<i64>,
    pub subject: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Listing {
    pub root: String,
    pub base: Option<String>,
    /// Branches to start a new worktree from, newest first.
    pub branches: Vec<String>,
    pub worktrees: Vec<Entry>,
    pub setup: worktree_setup::Plan,
}

/// `git worktree list --porcelain`, main checkout first.
fn parse_porcelain(text: &str) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for block in text.split("\0\0") {
        let mut e = Entry::default();
        for line in block.split('\0') {
            let (k, v) = line.split_once(' ').unwrap_or((line, ""));
            match k {
                "worktree" => e.path = v.to_owned(),
                "HEAD" => e.head = v.to_owned(),
                "branch" => e.branch = Some(v.strip_prefix("refs/heads/").unwrap_or(v).to_owned()),
                "locked" => e.locked = Some(v.to_owned()),
                "prunable" => e.prunable = Some(v.to_owned()),
                _ => {}
            }
        }
        if !e.path.is_empty() {
            e.main = out.is_empty();
            out.push(e);
        }
    }
    out
}

/// Entries in `git status --porcelain -z` (a rename or copy carries its old path too).
fn count_status(z: &str) -> u32 {
    let mut n = 0;
    let mut parts = z.split('\0').filter(|p| !p.is_empty());
    while let Some(p) = parts.next() {
        n += 1;
        if p.as_bytes()
            .get(..2)
            .is_some_and(|xy| xy.iter().any(|b| matches!(b, b'R' | b'C')))
        {
            parts.next();
        }
    }
    n
}

async fn worktrees(cwd: &Path) -> Result<Vec<Entry>, String> {
    let text = git_raw(cwd, &["worktree", "list", "--porcelain", "-z"])
        .await
        .map_err(|_| "not_a_repo")?;
    let list = parse_porcelain(&text);
    if list.is_empty() {
        return Err("not_a_repo".into());
    }
    Ok(list)
}

pub(crate) async fn repo_root(cwd: &Path) -> Result<PathBuf, String> {
    Ok(PathBuf::from(&worktrees(cwd).await?[0].path))
}

/// The branch to compare with: `origin/HEAD`'s branch (local copy when there is
/// one), else `main` / `master`, else the main checkout's branch.
async fn default_base(root: &Path, main_branch: Option<&str>) -> Option<String> {
    let has = |r: String| async move {
        git(root, &["rev-parse", "--verify", "--quiet", &r])
            .await
            .is_ok()
    };
    if let Ok(remote) = git(
        root,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    )
    .await
    {
        let local = remote.strip_prefix("origin/").unwrap_or(&remote).to_owned();
        if has(format!("refs/heads/{local}")).await {
            return Some(local);
        }
        return Some(remote);
    }
    for b in ["main", "master"] {
        if has(format!("refs/heads/{b}")).await {
            return Some(b.to_owned());
        }
    }
    main_branch.map(str::to_owned)
}

fn mtime_ms(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64)
}

/// The worktree's own git folder (`.git` file → `gitdir:`), for its index / HEAD.
pub(crate) fn gitdir(path: &Path) -> Option<PathBuf> {
    let dot = path.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let rel = text.trim().strip_prefix("gitdir:")?.trim();
    Some(path.join(rel))
}

async fn fill(root: &Path, base: Option<&str>, safety_base: Option<&str>, e: &mut Entry) {
    let dir = PathBuf::from(&e.path);
    if e.prunable.is_some() || !dir.is_dir() || e.head.is_empty() {
        return;
    }
    if let Some(base) = base
        && let Ok(t) = git(
            root,
            &[
                "rev-list",
                "--left-right",
                "--count",
                &format!("{base}...{}", e.head),
                "--",
            ],
        )
        .await
    {
        let mut it = t.split_whitespace().filter_map(|n| n.parse().ok());
        e.behind = it.next();
        e.ahead = it.next();
    }
    if let Ok(t) = git_raw(
        &dir,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=all",
        ],
    )
    .await
    {
        e.changed = Some(count_status(&t));
    }
    if !e.main {
        let mut args = vec!["rev-list", "--count", e.head.as_str(), "--not", "--remotes"];
        if let Some(base) = safety_base
            && e.branch.as_deref() != Some(base)
        {
            args.push(base);
        }
        args.push("--");
        if let Ok(t) = git(root, &args).await {
            e.unpushed = t.trim().parse().ok();
        }
        if let Some(b) = &e.branch
            && e.ahead == Some(0)
            && base.is_some_and(|base| base != b)
        {
            // Moved since `worktree add -b` created it (one reflog line): work that
            // landed in the base, not a branch nobody touched yet.
            let r = format!("refs/heads/{b}");
            let moves = git(root, &["reflog", "show", "--format=%h", &r, "--"])
                .await
                .map(|t| t.lines().count())
                .unwrap_or(0);
            e.merged = moves >= 2;
        }
    }
    let mut last = None;
    if let Ok(t) = git(root, &["log", "-1", "--format=%ct%x00%s", &e.head, "--"]).await
        && let Some((ct, subject)) = t.split_once('\0')
    {
        last = ct.parse::<i64>().ok().map(|s| s * 1000);
        let subject: String = subject.chars().take(200).collect();
        e.subject = Some(if crate::settings::current().privacy.redact_secrets {
            crate::board::redact::redact(&subject)
        } else {
            subject
        });
    }
    if let Some(g) = gitdir(&dir) {
        for f in ["index", "HEAD", "logs/HEAD"] {
            last = last.max(mtime_ms(&g.join(f)));
        }
    }
    e.last_activity = last;
}

async fn branches(root: &Path) -> Vec<String> {
    let Ok(t) = git(
        root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--count=300",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .await
    else {
        return Vec::new();
    };
    t.lines()
        .filter(|r| !r.ends_with("/HEAD"))
        .filter_map(|r| {
            r.strip_prefix("refs/heads/")
                .or_else(|| r.strip_prefix("refs/remotes/"))
        })
        .take(200)
        .map(str::to_owned)
        .collect()
}

/// Every worktree of the repository that contains `cwd`.
pub async fn list(cwd: &Path, base: Option<&str>) -> Result<Listing, String> {
    let mut list = worktrees(cwd).await?;
    let root = PathBuf::from(&list[0].path);
    let safety_base = default_base(&root, list[0].branch.as_deref()).await;
    let requested = base.map(str::trim).filter(|b| !b.is_empty());
    let base = match requested {
        Some(b) if !valid_base(b) => return Err("bad_base".into()),
        Some(b) => Some(b.to_owned()),
        None => safety_base.clone(),
    };
    let base = match base {
        Some(b)
            if git(
                &root,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{b}^{{commit}}"),
                ],
            )
            .await
            .is_ok() =>
        {
            Some(b)
        }
        _ if requested.is_some() => return Err("bad_base".into()),
        _ => None,
    };
    // A few git calls per worktree, at most six worktrees at a time.
    let gate = Arc::new(tokio::sync::Semaphore::new(6));
    let tasks: Vec<_> = list
        .drain(..)
        .map(|mut e| {
            let (root, base, safety_base, gate) = (
                root.clone(),
                base.clone(),
                safety_base.clone(),
                gate.clone(),
            );
            tokio::spawn(async move {
                let _permit = gate.acquire().await;
                fill(&root, base.as_deref(), safety_base.as_deref(), &mut e).await;
                e
            })
        })
        .collect();
    for t in tasks {
        if let Ok(e) = t.await {
            list.push(e);
        }
    }
    let root_c = root.clone();
    let setup = tokio::task::spawn_blocking(move || worktree_setup::plan(&root_c))
        .await
        .unwrap_or_default();
    Ok(Listing {
        root: root.display().to_string(),
        base,
        branches: branches(&root).await,
        worktrees: list,
        setup,
    })
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The non-main worktree at `path` of the repository that contains `cwd`.
async fn find(cwd: &Path, path: &Path) -> Result<(PathBuf, Entry), String> {
    let list = worktrees(cwd).await?;
    let root = PathBuf::from(&list[0].path);
    let e = list
        .into_iter()
        .find(|e| same_path(Path::new(&e.path), path))
        .ok_or("not_a_worktree")?;
    if e.main {
        return Err("main_worktree".into());
    }
    Ok((root, e))
}

/// Whether Git has a worktree at `path`; also when that cannot be found out.
pub(crate) async fn registered(root: &Path, path: &Path) -> bool {
    !matches!(find(root, path).await, Err(e) if e == "not_a_worktree")
}

#[derive(Debug, PartialEq)]
pub enum RemoveError {
    /// Uncommitted changes or commits nowhere else: removal needs `force`.
    Unsafe {
        changed: u32,
        unpushed: u32,
        /// Ignored files and folders found only here (at most `IGNORED_SHOWN`).
        ignored: Vec<String>,
        /// It has submodules: Git removes it only by force, and the commits made in
        /// them go with it.
        submodules: bool,
    },
    Other(String),
}

impl From<String> for RemoveError {
    fn from(e: String) -> Self {
        RemoveError::Other(e)
    }
}

#[derive(Debug, Serialize)]
pub struct Removed {
    pub ok: bool,
    pub branch_deleted: bool,
    /// Why the branch stayed, when asked to delete it.
    pub branch_note: Option<String>,
}

#[cfg(unix)]
fn executable(file: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &std::fs::Metadata) -> bool {
    false
}

/// Edited files Git was told not to look at (`assume-unchanged`, `skip-worktree`): its
/// status leaves them out, and so does its own check before it removes a worktree.
async fn hidden_changes(dir: &Path) -> Result<u32, String> {
    let list = crate::worktree::git_lossy(dir, &["ls-files", "-v", "-s", "-z"]).await?;
    // Whether Git looks at the executable bit here.
    let modes = cfg!(unix)
        && crate::worktree::git(dir, &["config", "--type=bool", "core.filemode"])
            .await
            .is_ok_and(|v| v == "true");
    // Whether links are made as links here (where they cannot be, Git says `false`).
    let links = !crate::worktree::git(dir, &["config", "--type=bool", "core.symlinks"])
        .await
        .is_ok_and(|v| v == "false");
    let mut changed = 0;
    for row in list.split('\0') {
        // `h 100644 <hash> 0\t<path>`; a small letter or `S` is such a file.
        let Some((info, path)) = row.split_once('\t') else {
            continue;
        };
        let mut info = info.split(' ');
        let marked = info
            .next()
            .is_some_and(|t| t == "S" || t.starts_with(|c: char| c.is_ascii_lowercase()));
        let mode = info.next().unwrap_or_default();
        let hash = info.next().unwrap_or_default();
        // A name that is not UTF-8 cannot be looked at from here: better to ask.
        if marked && path.contains('\u{FFFD}') {
            changed += 1;
            continue;
        }
        // One that is not there was left out of the checkout. `160000` is a submodule.
        if !marked || mode == "160000" {
            continue;
        }
        let Ok(found) = std::fs::symlink_metadata(dir.join(path)) else {
            continue;
        };
        let same = if found.is_symlink() {
            // Git keeps where a link points as its content, on Windows with `/`.
            let to = std::fs::read_link(dir.join(path)).map_err(|e| e.to_string())?;
            let to = to.to_str().map(|to| {
                if cfg!(windows) {
                    to.replace('\\', "/")
                } else {
                    to.to_owned()
                }
            });
            mode == "120000"
                && to.is_some()
                && to
                    == crate::worktree::git_lossy(dir, &["cat-file", "blob", hash])
                        .await
                        .ok()
        } else {
            // Where links cannot be made, Git writes one as a file with its target.
            found.is_file()
                && !(links && mode == "120000")
                && !(modes && executable(&found) != (mode == "100755"))
                && crate::worktree::git(dir, &["hash-object", "--", path]).await? == hash
        };
        if !same {
            changed += 1;
        }
    }
    Ok(changed)
}

/// Remove a worktree (and its branch when `delete_branch`). Without `force`, a
/// worktree with changes or commits not integrated into the default base/remotes stays.
pub async fn remove(
    cwd: &Path,
    path: &Path,
    force: bool,
    delete_branch: bool,
) -> Result<Removed, RemoveError> {
    let (root, mut e) = find(cwd, path).await?;
    if worktree_setup::running(&e.path) {
        return Err(RemoveError::Other("setup_running".into()));
    }
    if e.locked.is_some() && !force {
        return Err(RemoveError::Other("worktree_locked".into()));
    }
    let dir = PathBuf::from(&e.path);
    if dir.is_dir() {
        if !force {
            let main = worktrees(&root).await?;
            let base = default_base(&root, main[0].branch.as_deref()).await;
            fill(&root, base.as_deref(), base.as_deref(), &mut e).await;
            let (changed, unpushed) = (e.changed.unwrap_or(0), e.unpushed.unwrap_or(0));
            if e.changed.is_none() || e.unpushed.is_none() {
                return Err(RemoveError::Other("worktree_unknown_status".into()));
            }
            let ignored = git_raw(
                &dir,
                &[
                    "ls-files",
                    "--others",
                    "--ignored",
                    "--exclude-standard",
                    "--directory",
                    "-z",
                ],
            )
            .await?;
            let mut ignored = tokio::task::spawn_blocking({
                let (root, dir) = (root.clone(), dir.clone());
                move || {
                    let copies = worktree_setup::plan(&root).copy;
                    ignored_only_here(&root, &dir, &ignored, &copies)
                }
            })
            .await
            .map_err(|_| "worktree_unknown_status".to_owned())?;
            let hidden = hidden_changes(&dir).await?;
            let changed = changed
                .saturating_add(u32::try_from(ignored.len()).unwrap_or(u32::MAX))
                .saturating_add(hidden);
            let submodules = has_submodules(&dir).await;
            if changed > 0 || unpushed > 0 || submodules {
                ignored.truncate(IGNORED_SHOWN);
                return Err(RemoveError::Unsafe {
                    changed,
                    unpushed,
                    ignored,
                    submodules,
                });
            }
        }
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
            if e.locked.is_some() {
                args.push("--force");
            }
        }
        args.push(&e.path);
        git_long(&root, &args, CHECKOUT_LIMIT).await?;
    } else {
        return Err(RemoveError::Other("worktree_missing".into()));
    }
    let mut out = Removed {
        ok: true,
        branch_deleted: false,
        branch_note: None,
    };
    if delete_branch && let Some(b) = &e.branch {
        match git(&root, &["branch", if force { "-D" } else { "-d" }, "--", b]).await {
            Ok(_) => out.branch_deleted = true,
            Err(err) => out.branch_note = Some(err),
        }
    }
    Ok(out)
}

/// Submodules filled in at the worktree `dir`, by the rule Git refuses to remove it with.
async fn has_submodules(dir: &Path) -> bool {
    const MAX_LIST: usize = 128 * 1024 * 1024;
    if gitdir(dir).is_some_and(|g| g.join("modules").is_dir()) {
        return true;
    }
    // One that kept its repository in its own folder.
    let args = ["ls-files", "--stage", "-z"];
    let (list, _) = crate::review::git_capped(dir, &args, MAX_LIST)
        .await
        .unwrap_or_default();
    list.split(|b| *b == 0)
        .filter(|line| line.starts_with(b"160000 "))
        .filter_map(|line| std::str::from_utf8(line).ok()?.split_once('\t'))
        .any(|(_, path)| dir.join(path).join(".git").exists())
}

const IGNORED_SHOWN: usize = 20;

/// Folders that tools make again: dependencies, build output and caches.
const REBUILT: &[&str] = &[
    "node_modules",
    "bower_components",
    "target",
    "build",
    "dist",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".parcel-cache",
    ".vite",
    ".cache",
    ".gradle",
    ".dart_tool",
    "DerivedData",
    "Pods",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    "coverage",
];

fn rebuilt(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| REBUILT.iter().any(|r| name == *r))
}

/// Whether removing the worktree `dir` would lose something in `rel`: a file that is not
/// the same in the main checkout `root`. `all`: also look in folders that tools make again.
fn only_here(root: &Path, dir: &Path, rel: &Path, all: bool) -> bool {
    let (mine, main) = (dir.join(rel), root.join(rel));
    match std::fs::symlink_metadata(&mine) {
        Ok(m) if m.is_dir() => {
            (all || !rebuilt(rel))
                && std::fs::read_dir(&mine).map_or(true, |mut entries| {
                    entries.any(|e| {
                        e.map_or(true, |e| {
                            only_here(root, dir, &rel.join(e.file_name()), all)
                        })
                    })
                })
        }
        Ok(m) if m.is_file() => {
            let same = std::fs::symlink_metadata(&main)
                .is_ok_and(|o| o.is_file() && o.len() == m.len())
                // A file that cannot be read is not known to be the same.
                && matches!((std::fs::read(&mine), std::fs::read(&main)), (Ok(a), Ok(b)) if a == b);
            !same
        }
        _ => true,
    }
}

/// Ignored files and folders in the worktree `dir` that removing it would lose.
/// `listing` is `git ls-files --others --ignored --directory -z`. A folder that tools
/// make again counts only when the setup hook copies something in it.
fn ignored_only_here(root: &Path, dir: &Path, listing: &str, copies: &[String]) -> Vec<String> {
    listing
        .split('\0')
        .filter(|e| !e.is_empty())
        .filter(|entry| {
            let path = entry.strip_suffix('/').unwrap_or(entry);
            let copied = copies.iter().any(|c| {
                c == path
                    || c.starts_with(&format!("{path}/"))
                    || path.starts_with(&format!("{c}/"))
            });
            only_here(root, dir, Path::new(path), copied)
        })
        .map(str::to_owned)
        .collect()
}

/// `git worktree prune -v`: what it removed, one line each.
pub async fn prune(cwd: &Path) -> Result<Vec<String>, String> {
    let list = worktrees(cwd).await?;
    let root = PathBuf::from(&list[0].path);
    let stale: Vec<String> = list
        .iter()
        .filter(|e| e.prunable.is_some())
        .map(|e| e.path.clone())
        .collect();
    git(&root, &["worktree", "prune", "--expire", "now"]).await?;
    let remaining = worktrees(&root).await?;
    Ok(stale
        .into_iter()
        .filter(|p| !remaining.iter().any(|e| &e.path == p))
        .collect())
}

// ── HTTP ──────────────────────────────────────────────────────────────────────

type Answer = (StatusCode, Value);

/// A request takes at most this long: a WebView gives up on one that stays silent for
/// a minute. Longer work is asked about again with `GET /api/worktrees/pending/{id}`.
const ANSWER_WITHIN: Duration = Duration::from_secs(20);
const MAX_PENDING: usize = 32;

type Pending = watch::Receiver<Option<Answer>>;

fn pending() -> &'static Mutex<Vec<(String, Pending)>> {
    static P: Mutex<Vec<(String, Pending)>> = Mutex::new(Vec::new());
    &P
}

/// Run `work` on its own, so a client that goes away does not stop it halfway, and
/// answer with its result, or with 202 `{pending: id}` when that takes too long.
async fn detached(
    work: impl Future<Output = Answer> + Send + 'static,
    within: Duration,
) -> Response {
    let (tx, rx) = watch::channel(None);
    tokio::spawn(async move { tx.send(Some(work.await)) });
    let id = uuid::Uuid::new_v4().simple().to_string();
    let answer = answer(&id, rx.clone(), within).await;
    if answer.status() == StatusCode::ACCEPTED
        && let Ok(mut list) = pending().lock()
    {
        // The oldest that ended goes first; work still under way is never forgotten.
        while list.len() >= MAX_PENDING
            && let Some(i) = list.iter().position(|(_, rx)| rx.borrow().is_some())
        {
            list.remove(i);
        }
        list.push((id, rx));
    }
    answer
}

async fn answer(id: &str, mut rx: Pending, within: Duration) -> Response {
    let result = tokio::time::timeout(within, rx.wait_for(Option::is_some)).await;
    let (status, body) = match result.map(|r| r.ok().and_then(|a| a.clone())) {
        Ok(Some(answer)) => answer,
        Ok(None) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "failed" }),
        ),
        Err(_) => (StatusCode::ACCEPTED, json!({ "pending": id })),
    };
    (status, Json(body)).into_response()
}

/// `GET /api/worktrees/pending/{id}`: the answer of a request that took long, or 202
/// again.
pub async fn get_pending(UrlPath(id): UrlPath<String>) -> Response {
    let rx = pending().lock().ok().and_then(|list| {
        let (_, rx) = list.iter().find(|(i, _)| *i == id)?;
        Some(rx.clone())
    });
    match rx {
        Some(rx) => answer(&id, rx, ANSWER_WITHIN).await,
        None => err(StatusCode::NOT_FOUND, "not_found"),
    }
}

fn err(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({ "error": code }))).into_response()
}

fn bad(e: String) -> Response {
    let (status, body) = refusal(e);
    (status, Json(body)).into_response()
}

fn refusal(e: String) -> Answer {
    let status = match e.as_str() {
        "not_a_repo" | "not_a_worktree" => StatusCode::NOT_FOUND,
        "main_worktree" | "worktree_locked" | "worktree_exists" | "branch_exists"
        | "setup_not_approved" => StatusCode::CONFLICT,
        _ => StatusCode::BAD_REQUEST,
    };
    (status, json!({ "error": e }))
}

fn folder(cwd: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(crate::sessions::expand_dir(cwd));
    if cwd.is_empty() || !p.is_absolute() || !p.is_dir() {
        return Err("bad_folder".into());
    }
    Ok(p)
}

#[derive(Deserialize)]
pub struct ListQuery {
    cwd: String,
    #[serde(default)]
    base: Option<String>,
}

/// `GET /api/worktrees?cwd=&base=`
pub async fn get_list(Query(q): Query<ListQuery>) -> Response {
    let dir = match folder(&q.cwd) {
        Ok(d) => d,
        Err(r) => return bad(r),
    };
    match list(&dir, q.base.as_deref()).await {
        Ok(l) => Json(l).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub struct CreateReq {
    cwd: String,
    name: String,
    #[serde(default)]
    base: Option<String>,
    /// The name was made up by the app: a taken one gets a number behind it.
    #[serde(default)]
    auto: bool,
}

/// `POST /api/worktrees` `{cwd, name, base?, auto?}`: the new worktree, the folder in it
/// to start in, what was copied into it, and the setup plan (commands are started
/// separately).
pub async fn post_create(Json(r): Json<CreateReq>) -> Response {
    let dir = match folder(&r.cwd) {
        Ok(d) => d,
        Err(r) => return bad(r),
    };
    detached(async move { created(&dir, r).await }, ANSWER_WITHIN).await
}

async fn created(dir: &Path, r: CreateReq) -> Answer {
    let (name, base) = (r.name.trim(), r.base.as_deref());
    let made = if r.auto {
        crate::worktree::create_numbered(dir, name, base).await
    } else {
        crate::worktree::create_with(dir, name, base).await
    };
    match made {
        Ok(c) => {
            let (cwd, folder_missing) = crate::worktree::start_folder(dir, &c.path).await;
            let root = c.root.clone();
            let mut setup = tokio::task::spawn_blocking(move || worktree_setup::plan(&root))
                .await
                .unwrap_or_default();
            setup.trusted &= worktree_setup::same_checkout(&c.root, &c.path).await;
            let setup_job = if setup.trusted {
                worktree_setup::start(&c.root, &c.path, false, &[])
                    .await
                    .ok()
            } else {
                None
            };
            let body = json!({
                "setup_job": setup_job,
                "path": c.path,
                "cwd": cwd,
                "folder_missing": folder_missing,
                "branch": c.branch,
                "copied": c.copied,
                "skipped": c.skipped,
                "setup": setup,
            });
            (StatusCode::OK, body)
        }
        Err(e) => refusal(e),
    }
}

#[derive(Deserialize)]
pub struct RemoveReq {
    cwd: String,
    path: String,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    delete_branch: bool,
}

/// `POST /api/worktrees/remove` `{cwd, path, force?, delete_branch?}`; 409
/// `worktree_unsafe` with the counts when it has work that would be lost.
pub async fn post_remove(Json(r): Json<RemoveReq>) -> Response {
    let dir = match folder(&r.cwd) {
        Ok(d) => d,
        Err(r) => return bad(r),
    };
    let work = async move {
        match remove(&dir, Path::new(&r.path), r.force, r.delete_branch).await {
            Ok(out) => (StatusCode::OK, json!(out)),
            Err(RemoveError::Unsafe {
                changed,
                unpushed,
                ignored,
                submodules,
            }) => (
                StatusCode::CONFLICT,
                json!({
                    "error": "worktree_unsafe",
                    "changed": changed,
                    "unpushed": unpushed,
                    "ignored": ignored,
                    "submodules": submodules,
                }),
            ),
            Err(RemoveError::Other(e)) => refusal(e),
        }
    };
    detached(work, ANSWER_WITHIN).await
}

#[derive(Deserialize)]
pub struct CwdReq {
    cwd: String,
}

/// `POST /api/worktrees/prune` `{cwd}`
pub async fn post_prune(Json(r): Json<CwdReq>) -> Response {
    let dir = match folder(&r.cwd) {
        Ok(d) => d,
        Err(r) => return bad(r),
    };
    match prune(&dir).await {
        Ok(pruned) => Json(json!({ "ok": true, "pruned": pruned })).into_response(),
        Err(e) => bad(e),
    }
}

#[derive(Deserialize)]
pub struct SetupReq {
    cwd: String,
    path: String,
    #[serde(default)]
    approve: bool,
    #[serde(default)]
    commands: Vec<String>,
}

/// `POST /api/worktrees/setup` `{cwd, path, approve?}`: start the repository's setup
/// commands in that worktree (409 `setup_not_approved` until approved once).
pub async fn post_setup(Json(r): Json<SetupReq>) -> Response {
    let dir = match folder(&r.cwd) {
        Ok(d) => d,
        Err(r) => return bad(r),
    };
    let (root, e) = match find(&dir, Path::new(&r.path)).await {
        Ok(x) => x,
        Err(e) => return bad(e),
    };
    if !Path::new(&e.path).is_dir() {
        return bad("not_a_worktree".into());
    }
    match worktree_setup::start(&root, Path::new(&e.path), r.approve, &r.commands).await {
        Ok(job) => Json(job).into_response(),
        Err(e) => bad(e),
    }
}

/// `GET /api/worktrees/setup/{id}`: the job's progress and output.
pub async fn get_setup(UrlPath(id): UrlPath<String>) -> Response {
    match worktree_setup::job(&id) {
        Some(j) => Json(j).into_response(),
        None => err(StatusCode::NOT_FOUND, "not_found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn an_ignored_file_that_cannot_be_read_is_not_taken_for_a_copy() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("seeagents-unread-{}", uuid::Uuid::new_v4()));
        let (root, dir) = (base.join("main"), base.join("tree"));
        for (folder, text) in [(&root, "one"), (&dir, "two")] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join(".env"), text).unwrap();
        }
        assert_eq!(ignored_only_here(&root, &dir, ".env\0", &[]), [".env"]);
        for folder in [&root, &dir] {
            let hidden = std::fs::Permissions::from_mode(0o000);
            std::fs::set_permissions(folder.join(".env"), hidden).unwrap();
        }
        assert_eq!(ignored_only_here(&root, &dir, ".env\0", &[]), [".env"]);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn a_new_worktree_starts_in_the_chosen_folder_under_a_free_name() {
        use crate::worktree::own_git;
        if own_git::ran_apart() {
            return;
        }
        let (_temp, repo) = own_git::repo(&[("a.txt", "a")]);
        let web = repo.join("packages/web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("b.txt"), "b").unwrap();
        own_git::sh(&repo, &["add", "."]);
        own_git::sh(&repo, &["commit", "-q", "-m", "web"]);
        let new = repo.join("packages/new");
        std::fs::create_dir(&new).unwrap();
        let make = async |from: &Path, name: &str, auto: bool| {
            let request = json!({ "cwd": from, "name": name, "auto": auto });
            created(from, serde_json::from_value(request).unwrap()).await
        };
        let trees = repo.with_file_name("app.worktrees");

        // As a path: Git and Windows write the separators differently.
        let at = |value: &Value| PathBuf::from(value.as_str().unwrap());

        // Where it was asked for, inside the new checkout.
        let (status, body) = make(&web, "one", false).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(at(&body["path"]), trees.join("one"));
        assert_eq!(at(&body["cwd"]), trees.join("one/packages/web"));
        assert_eq!(body["folder_missing"], json!(null));
        // Never committed, so it is not in there: the top, and it says so.
        let (_, body) = make(&new, "two", false).await;
        assert_eq!(at(&body["cwd"]), trees.join("two"));
        assert_eq!(body["folder_missing"], "packages/new");
        let (_, body) = make(&repo, "three", false).await;
        assert_eq!(at(&body["cwd"]), trees.join("three"));
        assert_eq!(body["folder_missing"], json!(null));

        // Only the folder is gone: the branch still has the name.
        for branch in ["one", "seeagents/readme"] {
            own_git::sh(&repo, &["branch", "--force", "kept"]);
            if branch != "one" {
                own_git::sh(&repo, &["branch", branch]);
            }
        }
        remove(&repo, &trees.join("one"), true, false)
            .await
            .unwrap();
        // Typed: refused in words the app knows, and nothing else is made.
        // A name inside a taken one, or around it, cannot be a branch either.
        for taken in ["one", "one/more", "seeagents"] {
            let refused = make(&repo, taken, false).await;
            let said = json!({ "error": "branch_exists" });
            assert_eq!(refused, (StatusCode::CONFLICT, said), "{taken}");
        }
        assert!(!trees.join("one").exists());
        // Made up from the message: the next free one.
        for free in ["seeagents/readme-2", "seeagents/readme-3"] {
            let (status, body) = make(&repo, "seeagents/readme", true).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["branch"], free);
        }
        let (_, body) = make(&repo, "not a name", true).await;
        assert_eq!(body["error"], "bad_worktree_name");
    }

    #[tokio::test]
    async fn work_in_an_ignored_folder_is_named_before_it_is_deleted() {
        let parent = std::env::temp_dir().join(format!("seeagents-ign-{}", uuid::Uuid::new_v4()));
        let repo = parent.join("app");
        std::fs::create_dir_all(repo.join("data")).unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(
            repo.join(".gitignore"),
            "data/\nnode_modules/\ntarget/\nempty/\n",
        )
        .unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-q", "-m", "init"]);
        std::fs::write(repo.join("data/shared.csv"), "1,2").unwrap();
        let tree = crate::worktree::create_with(&repo, "work", None)
            .await
            .unwrap()
            .path;
        for (file, text) in [
            ("data/shared.csv", "1,2"),
            ("data/node_modules/x.js", "made again"),
            ("web/node_modules/x.js", "made again"),
            ("target/out", "made again"),
        ] {
            let file = tree.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        std::fs::create_dir_all(tree.join("empty/inside")).unwrap();
        std::fs::write(tree.join("data/mine.csv"), "3,4").unwrap();
        assert_eq!(
            remove(&repo, &tree, false, false).await.unwrap_err(),
            RemoveError::Unsafe {
                changed: 1,
                unpushed: 0,
                ignored: vec!["data/".into()],
                submodules: false,
            }
        );
        assert!(tree.join("data/mine.csv").is_file());
        // The same in the main checkout, or made again by tools: nothing to lose.
        std::fs::remove_file(tree.join("data/mine.csv")).unwrap();
        remove(&repo, &tree, false, false).await.unwrap();
        assert!(!tree.exists());
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[tokio::test]
    async fn an_edit_git_was_told_to_overlook_keeps_the_worktree() {
        let parent = std::env::temp_dir().join(format!("seeagents-hid-{}", uuid::Uuid::new_v4()));
        let repo = parent.join("app");
        std::fs::create_dir_all(&repo).unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("config"), "one").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-q", "-m", "init"]);
        let tree = crate::worktree::create_with(&repo, "work", None)
            .await
            .unwrap()
            .path;
        sh(&tree, &["update-index", "--assume-unchanged", "config"]);
        std::fs::write(tree.join("config"), "mine").unwrap();
        assert_eq!(
            remove(&repo, &tree, false, false).await.unwrap_err(),
            RemoveError::Unsafe {
                changed: 1,
                unpushed: 0,
                ignored: vec![],
                submodules: false,
            }
        );
        std::fs::write(tree.join("config"), "one").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |m| {
                let to = std::fs::Permissions::from_mode(m);
                std::fs::set_permissions(tree.join("config"), to).unwrap();
            };
            mode(0o755);
            assert_eq!(hidden_changes(&tree).await.unwrap(), 1);
            mode(0o644);
        }
        remove(&repo, &tree, false, false).await.unwrap();
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_git_was_told_to_overlook_keeps_the_worktree() {
        use std::os::unix::fs::symlink;
        let parent = std::env::temp_dir().join(format!("seeagents-lnk-{}", uuid::Uuid::new_v4()));
        let repo = parent.join("app");
        std::fs::create_dir_all(&repo).unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        symlink("a", repo.join("current")).unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-q", "-m", "init"]);
        let tree = crate::worktree::create_with(&repo, "work", None)
            .await
            .unwrap()
            .path;
        sh(&tree, &["update-index", "--assume-unchanged", "current"]);
        assert_eq!(hidden_changes(&tree).await.unwrap(), 0);
        std::fs::remove_file(tree.join("current")).unwrap();
        symlink("b", tree.join("current")).unwrap();
        assert!(matches!(
            remove(&repo, &tree, false, false).await.unwrap_err(),
            RemoveError::Unsafe { changed: 1, .. }
        ));
        std::fs::remove_file(tree.join("current")).unwrap();
        std::fs::write(tree.join("current"), "a").unwrap();
        assert_eq!(hidden_changes(&tree).await.unwrap(), 1);
        std::fs::remove_file(tree.join("current")).unwrap();
        symlink("a", tree.join("current")).unwrap();
        remove(&repo, &tree, false, false).await.unwrap();
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[tokio::test]
    async fn nothing_is_copied_where_the_branch_does_not_ignore_it() {
        let parent = std::env::temp_dir().join(format!("seeagents-inc-{}", uuid::Uuid::new_v4()));
        let repo = parent.join("app");
        std::fs::create_dir_all(repo.join("keys")).unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a"), "a").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-q", "-m", "init"]);
        sh(&repo, &["branch", "old"]);
        std::fs::write(repo.join(".gitignore"), ".env\nkeys/\n").unwrap();
        std::fs::write(repo.join(".worktreeinclude"), ".env\nkeys\n").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-q", "-m", "rules"]);
        std::fs::write(repo.join(".env"), "x").unwrap();
        std::fs::write(repo.join("keys/one"), "x").unwrap();
        let new = crate::worktree::create_with(&repo, "new", None)
            .await
            .unwrap();
        assert_eq!(new.copied, [".env", "keys"]);
        sh(&new.path, &["checkout", "-q", "old"]);
        std::fs::remove_file(new.path.join(".env")).unwrap();
        std::fs::remove_dir_all(new.path.join("keys")).unwrap();
        let (copied, skipped) = worktree_setup::copy_includes(&repo, &new.path);
        assert!(copied.is_empty());
        assert!(skipped.iter().all(|s| s.reason == "not_ignored"));
        assert_eq!(skipped.len(), 2);
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[tokio::test]
    async fn a_worktree_with_submodules_is_removed_only_by_force() {
        use crate::worktree::own_git;
        if own_git::ran_apart() {
            return;
        }
        let (_lib_temp, lib) = own_git::repo(&[("lib.txt", "lib")]);
        let (_temp, repo) = own_git::repo(&[("a.txt", "a")]);
        own_git::sh(
            &repo,
            &["submodule", "add", "-q", lib.to_str().unwrap(), "lib"],
        );
        own_git::sh(&repo, &["commit", "-q", "-m", "lib"]);
        let make = async |name| {
            crate::worktree::create_with(&repo, name, None)
                .await
                .unwrap()
                .path
        };
        // Not filled in: Git removes it like any other.
        let empty = make("empty").await;
        remove(&repo, &empty, false, false).await.unwrap();

        let tree = make("work").await;
        own_git::sh(&tree, &["submodule", "--quiet", "update", "--init"]);
        let refused = |changed| RemoveError::Unsafe {
            changed,
            unpushed: 0,
            ignored: vec![],
            submodules: true,
        };
        assert_eq!(
            remove(&repo, &tree, false, false).await.unwrap_err(),
            refused(0)
        );
        // Said also when something else is in the way already.
        std::fs::write(tree.join("new.txt"), "new").unwrap();
        assert_eq!(
            remove(&repo, &tree, false, false).await.unwrap_err(),
            refused(1)
        );
        assert!(tree.join("lib/lib.txt").is_file());
        remove(&repo, &tree, true, false).await.unwrap();
        assert!(!tree.exists());

        // A repository of its own inside the worktree.
        let tree = make("own").await;
        own_git::sh(
            &tree,
            &[
                "clone",
                "-q",
                lib.to_str().unwrap(),
                tree.join("lib").to_str().unwrap(),
            ],
        );
        assert_eq!(
            remove(&repo, &tree, false, false).await.unwrap_err(),
            refused(0)
        );
    }

    #[tokio::test]
    async fn long_work_goes_on_and_its_answer_is_asked_for_again() {
        async fn read(r: Response) -> (StatusCode, Value) {
            let status = r.status();
            let body = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
            (status, serde_json::from_slice(&body).unwrap())
        }
        let refused = || (StatusCode::CONFLICT, json!({ "error": "worktree_unsafe" }));
        let quick = detached(async move { refused() }, ANSWER_WITHIN).await;
        assert_eq!(read(quick).await, refused());

        let (go, wait) = tokio::sync::oneshot::channel::<()>();
        let work = async move {
            wait.await.unwrap();
            refused()
        };
        let (status, body) = read(detached(work, Duration::from_millis(20)).await).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let id = body["pending"].as_str().unwrap().to_owned();
        // A client that goes away while it asks loses nothing.
        drop(
            tokio::time::timeout(Duration::from_millis(20), get_pending(UrlPath(id.clone()))).await,
        );
        go.send(()).unwrap();
        for _ in 0..2 {
            assert_eq!(
                read(get_pending(UrlPath(id.clone())).await).await,
                refused()
            );
        }
        let unknown = read(get_pending(UrlPath("other".into())).await).await;
        assert_eq!(unknown.0, StatusCode::NOT_FOUND);
    }

    #[test]
    fn porcelain_is_parsed() {
        let text = "worktree /r/app\0HEAD aaa\0branch refs/heads/main\0\0worktree /r/app.worktrees/x\0HEAD bbb\0branch refs/heads/feature/x\0locked busy\0\0worktree /gone\0HEAD ccc\0detached\0prunable gitdir file points to non-existent location\0";
        let l = parse_porcelain(text);
        assert_eq!(l.len(), 3);
        assert!(l[0].main && !l[1].main);
        assert_eq!(l[1].branch.as_deref(), Some("feature/x"));
        assert_eq!(l[1].locked.as_deref(), Some("busy"));
        assert_eq!(l[2].branch, None);
        assert!(l[2].prunable.is_some());
    }

    #[test]
    fn status_entries_are_counted() {
        assert_eq!(count_status(""), 0);
        assert_eq!(count_status(" M a\0?? b\0R  new\0old\0"), 3);
    }

    fn sh(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[tokio::test]
    async fn lifecycle_in_a_temporary_repository() {
        let parent = std::env::temp_dir().join(format!("seeagents-wtm-{}", uuid::Uuid::new_v4()));
        let repo = parent.join("app");
        std::fs::create_dir_all(&repo).unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a").unwrap();
        std::fs::write(repo.join(".gitignore"), ".env\nsecrets/\nbuild/\n").unwrap();
        std::fs::write(
            repo.join(".worktreeinclude"),
            "# copied\n.env\nsecrets\na.txt\n../evil\n*.log\nmissing\n",
        )
        .unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-q", "-m", "init"]);
        sh(&repo, &["branch", "dev"]);
        std::fs::write(repo.join(".env"), "KEY=1").unwrap();
        std::fs::create_dir_all(repo.join("secrets")).unwrap();
        std::fs::write(repo.join("secrets/k"), "k").unwrap();
        sh(
            &repo,
            &["commit", "-q", "--allow-empty", "-m", "main moves"],
        );

        #[cfg(unix)]
        {
            let container = parent.join("app.worktrees");
            let outside = parent.join("outside");
            std::fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, &container).unwrap();
            assert_eq!(
                crate::worktree::create_with(&repo, "linked", None)
                    .await
                    .unwrap_err(),
                "unsafe_worktree_parent"
            );
            assert!(std::fs::read_dir(outside).unwrap().next().is_none());
            std::fs::remove_file(container).unwrap();
        }

        // From a base branch, with the ignored files copied and the rest skipped.
        let c = crate::worktree::create_with(&repo, "feat/one", Some("dev"))
            .await
            .unwrap();
        assert_eq!(
            sh(&c.path, &["rev-parse", "HEAD"]),
            sh(&repo, &["rev-parse", "dev"])
        );
        assert_eq!(
            std::fs::read_to_string(c.path.join(".env")).unwrap(),
            "KEY=1"
        );
        assert!(c.path.join("secrets/k").is_file());
        assert_eq!(c.copied, vec![".env", "secrets"]);
        let reasons: Vec<_> = c
            .skipped
            .iter()
            .map(|s| (s.path.as_str(), s.reason))
            .collect();
        assert!(reasons.contains(&("a.txt", "not_ignored")), "{reasons:?}");
        assert!(reasons.contains(&("../evil", "unsafe_path")));
        assert!(reasons.contains(&("*.log", "pattern")));
        assert!(reasons.contains(&("missing", "missing")));
        assert_eq!(
            crate::worktree::create_with(&repo, "x", Some("--upload-pack=x"))
                .await
                .unwrap_err(),
            "bad_base"
        );
        assert_eq!(
            crate::worktree::create_with(&repo, "x", Some("nope"))
                .await
                .unwrap_err(),
            "bad_base"
        );

        // Starting from within a linked checkout still creates a sibling in
        // the main repository's worktree directory, using that checkout's HEAD.
        let nested = crate::worktree::create_with(&c.path, "nested", None)
            .await
            .unwrap();
        assert_eq!(nested.path.parent(), c.path.parent());
        assert_eq!(
            sh(&nested.path, &["rev-parse", "HEAD"]),
            sh(&c.path, &["rev-parse", "HEAD"])
        );
        assert!(nested.path.join(".env").is_file());
        std::fs::write(nested.path.join(".env"), "only here").unwrap();
        assert!(matches!(
            remove(&repo, &nested.path, false, true).await,
            Err(RemoveError::Unsafe { changed: 1, .. })
        ));
        assert_eq!(
            std::fs::read(nested.path.join(".env")).unwrap(),
            b"only here"
        );
        remove(&repo, &nested.path, true, true).await.unwrap();

        let two = crate::worktree::create_with(&repo, "feat/two", None)
            .await
            .unwrap()
            .path;
        std::fs::write(two.join("b.txt"), "b").unwrap();
        sh(&two, &["add", "b.txt"]);
        sh(&two, &["commit", "-q", "-m", "two"]);
        // Build output and unchanged copies of ignored files are not work to lose.
        std::fs::create_dir_all(two.join("build")).unwrap();
        std::fs::write(two.join("build/out.txt"), "generated").unwrap();

        let l = list(&repo, None).await.unwrap();
        assert_eq!(l.base.as_deref(), Some("main"));
        assert_eq!(l.worktrees.len(), 3);
        assert!(l.worktrees[0].main);
        assert!(l.branches.contains(&"dev".to_owned()));
        assert_eq!(l.setup.copy.len(), 6);
        let one = l
            .worktrees
            .iter()
            .find(|e| e.branch.as_deref() == Some("feat/one"))
            .unwrap();
        assert_eq!((one.ahead, one.behind), (Some(0), Some(1)));
        assert_eq!(one.changed, Some(0));
        assert_eq!(one.unpushed, Some(0));
        assert!(!one.merged, "a branch nobody moved is not 'merged'");
        assert!(one.last_activity.is_some());
        let t = l
            .worktrees
            .iter()
            .find(|e| e.branch.as_deref() == Some("feat/two"))
            .unwrap();
        assert_eq!((t.ahead, t.unpushed), (Some(1), Some(1)));

        // Safe removal: work that would be lost is refused without force.
        assert_eq!(
            remove(&repo, &two, false, true).await.unwrap_err(),
            RemoveError::Unsafe {
                changed: 0,
                unpushed: 1,
                ignored: vec![],
                submodules: false,
            }
        );
        std::fs::write(c.path.join("dirty.txt"), "x").unwrap();
        assert_eq!(
            remove(&repo, &c.path, false, false).await.unwrap_err(),
            RemoveError::Unsafe {
                changed: 1,
                unpushed: 0,
                ignored: vec![],
                submodules: false,
            }
        );
        assert_eq!(
            remove(&repo, &repo, true, false).await.unwrap_err(),
            RemoveError::Other("main_worktree".into())
        );
        assert_eq!(
            remove(&repo, &parent, true, false).await.unwrap_err(),
            RemoveError::Other("not_a_worktree".into())
        );

        // Merged: feat/two lands in main, then it is a cleanup candidate and safe.
        sh(&repo, &["merge", "-q", "--no-edit", "feat/two"]);
        let l = list(&repo, None).await.unwrap();
        let t = l
            .worktrees
            .iter()
            .find(|e| e.branch.as_deref() == Some("feat/two"))
            .unwrap();
        assert!(t.merged);
        assert_eq!(t.unpushed, Some(0));
        let r = remove(&repo, &two, false, true).await.unwrap();
        assert!(r.ok && r.branch_deleted);
        assert!(!two.exists());

        let r = remove(&repo, &c.path, true, true).await.unwrap();
        assert!(r.branch_deleted);

        // A folder deleted by hand: listed as prunable, then pruned.
        let three = crate::worktree::create_with(&repo, "feat/three", None)
            .await
            .unwrap()
            .path;
        std::fs::remove_dir_all(&three).unwrap();
        let l = list(&repo, None).await.unwrap();
        assert!(l.worktrees.iter().any(|e| e.prunable.is_some()));
        let pruned = prune(&repo).await.unwrap();
        assert_eq!(pruned.len(), 1);
        assert_eq!(list(&repo, None).await.unwrap().worktrees.len(), 1);
        assert_eq!(list(&parent, None).await.unwrap_err(), "not_a_repo");
        std::fs::remove_dir_all(&parent).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn copy_does_not_follow_links_outside_the_checkout() {
        let parent = std::env::temp_dir().join(format!("seeagents-wtl-{}", uuid::Uuid::new_v4()));
        let repo = parent.join("repo");
        let outside = parent.join("outside");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret"), "private").unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join(".gitignore"), "link\nsecret\n").unwrap();
        std::fs::write(repo.join(".worktreeinclude"), "link/secret\nsecret\n").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-q", "-m", "init"]);
        std::os::unix::fs::symlink(&outside, repo.join("link")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), repo.join("secret")).unwrap();
        let c = crate::worktree::create_with(&repo, "new", None)
            .await
            .unwrap();
        assert!(c.copied.is_empty());
        assert_eq!(c.skipped.len(), 2);
        assert!(!c.path.join("link").exists());
        assert!(!c.path.join("secret").exists());
        std::fs::remove_dir_all(&parent).ok();
    }

    #[tokio::test]
    async fn setup_commands_need_one_approval() {
        let parent = std::env::temp_dir().join(format!("seeagents-wts-{}", uuid::Uuid::new_v4()));
        let repo = parent.join("app");
        std::fs::create_dir_all(&repo).unwrap();
        let data = parent.join("data");
        let data = Some(data.as_path());
        sh(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(
            repo.join(".seeagents.json"),
            r#"{"worktree":{"setup":["echo hello > made.txt","echo \"$SEEAGENTS_WORKTREE_PATH\""]}}"#,
        )
        .unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-q", "-m", "init"]);
        let c = crate::worktree::create_with(&repo, "s", None)
            .await
            .unwrap();
        let root = PathBuf::from(&list(&repo, None).await.unwrap().root);
        assert!(!worktree_setup::plan_at(&root, data).trusted);
        assert_eq!(
            worktree_setup::start_at(&root, &c.path, false, &[], data)
                .await
                .unwrap_err(),
            "setup_not_approved"
        );
        assert_eq!(
            worktree_setup::start_at(&root, &c.path, true, &["not reviewed".into()], data)
                .await
                .unwrap_err(),
            "setup_plan_changed"
        );
        let job = worktree_setup::start_at(
            &root,
            &c.path,
            true,
            &worktree_setup::plan_at(&root, data).run,
            data,
        )
        .await
        .unwrap();
        assert!(worktree_setup::plan_at(&root, data).trusted);
        let mut view = job.clone();
        for _ in 0..200 {
            view = worktree_setup::job(&job.id).unwrap();
            if view.done {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(view.ok, Some(true), "{}", view.output);
        assert!(c.path.join("made.txt").is_file());
        assert!(view.output.contains("$ echo hello > made.txt"));
        // Changed commands need a new approval.
        std::fs::write(
            root.join(".seeagents.json"),
            r#"{"worktree":{"setup":"echo other"}}"#,
        )
        .unwrap();
        assert!(!worktree_setup::plan_at(&root, data).trusted);
        assert_eq!(
            worktree_setup::start_at(&root, &c.path, false, &[], data)
                .await
                .unwrap_err(),
            "setup_not_approved"
        );
        std::fs::remove_dir_all(&parent).ok();
    }
}
