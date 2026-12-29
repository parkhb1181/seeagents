//! Finishing a session's work in the app: staging and unstaging files or single
//! hunks, discarding changes (a copy goes to the Trash first), and a pull request's
//! review comments.
//!
//! Every path a request names must be one `git status` lists for the session's
//! folder right now, and a hunk must match the current diff exactly: the request
//! picks among the changes, it never supplies a patch of its own.

use crate::review::{MAX_DIFF, gh_at, git, git_capped, git_plain};
use serde::Serialize;
use std::collections::HashMap;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_PATHS: usize = 500;
const MAX_COMMENTS: usize = 100;
const MAX_COMMENT_CHARS: usize = 4000;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FileState {
    /// Relative to the repository root, as in the diff.
    pub path: String,
    /// `git status` letter for the index (`' '` when nothing is staged).
    pub staged: char,
    /// `git status` letter for the work tree (`' '` when nothing is left to stage).
    pub unstaged: char,
    pub untracked: bool,
    /// Changes when the file is saved or staged (nothing is read for it): what [`files`] compares for
    /// a file whose content the diff leaves out. Only set by [`file_states`].
    pub stamp: String,
}

/// What is staged, by path: mode and object.
async fn staged_versions(top: &Path) -> Result<HashMap<String, String>, String> {
    let against = |tree| {
        [
            "diff-index",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            tree,
        ]
    };
    let raw = match git_capped(top, &against("HEAD"), MAX_DIFF).await {
        Ok((raw, _)) => raw,
        // Before the first commit: the empty tree.
        Err(_) => {
            let empty = against("4b825dc642cb6eb9a060e54bf8d69288fbee4904");
            git_capped(top, &empty, MAX_DIFF).await?.0
        }
    };
    let raw = String::from_utf8_lossy(&raw);
    let mut parts = raw.split('\0');
    let mut staged = HashMap::new();
    // `:<old mode> <new mode> <old object> <new object> <status>`, then the path.
    while let (Some(about), Some(path)) = (parts.next(), parts.next()) {
        let mut fields = about.split(' ').skip(1);
        if let (Some(mode), Some(object)) = (fields.next(), fields.nth(1)) {
            staged.insert(path.to_owned(), format!("{mode}-{object}"));
        }
    }
    Ok(staged)
}

/// Size and modification time of `file` itself, `|`, and what is staged of it. A review that
/// shows all of the file sends back only the end of it: its diff tells the rest.
fn stamp(file: &Path, staged: Option<&String>) -> String {
    let staged = staged.map_or("", |s| s);
    let Ok(meta) = file.symlink_metadata() else {
        return format!("missing|{staged}");
    };
    let at = meta
        .modified()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!("{:x}-{at:x}|{staged}", meta.len())
}

const STATUS: [&str; 5] = [
    "status",
    "--porcelain=v1",
    "-z",
    "--untracked-files=all",
    "--no-renames",
];

/// Changed paths in (and under) `dir`, and whether the list was cut. Git names the tracked
/// ones first, so a folder with very many new files does not push them out.
pub async fn file_states(dir: &Path) -> Result<(Vec<FileState>, bool), String> {
    let args = [&STATUS[..], &["--", "."]].concat();
    let (mut raw, cut) = git_capped(dir, &args, MAX_DIFF).await?;
    if cut {
        whole_records(&mut raw);
    }
    let mut files = parse_status(&raw);
    let top = toplevel(dir).await?;
    let staged = staged_versions(&top).await.unwrap_or_default();
    let files = tokio::task::spawn_blocking(move || {
        for file in &mut files {
            file.stamp = stamp(&top.join(&file.path), staged.get(&file.path));
        }
        files
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok((files, cut))
}

/// Drop what follows the last NUL of a cut list: half a path names another file.
pub(crate) fn whole_records(list: &mut Vec<u8>) {
    list.truncate(list.iter().rposition(|b| *b == 0).map_or(0, |p| p + 1));
}

fn parse_status(raw: &[u8]) -> Vec<FileState> {
    let mut out: Vec<FileState> = Vec::new();
    let mut deletions: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut fields = raw.split(|b| *b == 0).filter(|f| !f.is_empty());
    while let Some(f) = fields.next() {
        if f.len() < 4 {
            continue;
        }
        let (x, y) = (f[0] as char, f[1] as char);
        let Ok(path) = String::from_utf8(f[3..].to_vec()) else {
            continue;
        };
        // A rename or copy is followed by its source path.
        if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            fields.next();
        }
        let untracked = x == '?';
        if untracked && let Some(&index) = deletions.get(&path) {
            out[index].untracked = true;
            out[index].unstaged = '?';
            continue;
        }
        if x == 'D' {
            deletions.insert(path.clone(), out.len());
        }
        out.push(FileState {
            path,
            staged: if untracked { ' ' } else { x },
            unstaged: if untracked { '?' } else { y },
            untracked,
            stamp: String::new(),
        });
    }
    out
}

/// `:(top,literal)path`: relative to the root, no wildcards.
fn spec(path: &str) -> String {
    format!(":(top,literal){path}")
}

pub(crate) async fn toplevel(dir: &Path) -> Result<PathBuf, String> {
    let top = git(dir, &["rev-parse", "--show-toplevel"]).await?;
    let path = top.strip_suffix(b"\n").ok_or("invalid_git_path")?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(std::ffi::OsStr::from_bytes(path)))
    }
    #[cfg(not(unix))]
    {
        Ok(PathBuf::from(
            std::str::from_utf8(path).map_err(|_| "invalid_git_path")?,
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Stage,
    Unstage,
    Discard,
}

impl Action {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "stage" => Ok(Self::Stage),
            "unstage" => Ok(Self::Unstage),
            "discard" => Ok(Self::Discard),
            _ => Err("bad_action".into()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Outcome {
    /// Copies of discarded work, in the Trash.
    pub backups: Vec<String>,
}

/// The current changes of this folder that `paths` names, or an error when one is not.
/// Git is asked about these paths only: the list of all changes may be too long to read,
/// and one that was cut does not tell what a path is.
async fn pick(dir: &Path, paths: &[String]) -> Result<Vec<FileState>, String> {
    if paths.is_empty() || paths.len() > MAX_PATHS {
        return Err("bad_paths".into());
    }
    let prefix = git(dir, &["rev-parse", "--show-prefix"]).await?;
    let prefix = std::str::from_utf8(&prefix).map_err(|_| "invalid_git_path")?;
    let prefix = prefix.strip_suffix('\n').unwrap_or(prefix);
    let inside = |p: &String| {
        !p.is_empty()
            && p.starts_with(prefix)
            && Path::new(p)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
    };
    if !paths.iter().all(inside) {
        return Err("not_changed".into());
    }
    let specs: Vec<String> = paths.iter().map(|p| spec(p)).collect();
    let mut args = [&STATUS[..], &["--ignore-submodules=none", "--"]].concat();
    args.extend(specs.iter().map(String::as_str));
    let states = parse_status(&git(dir, &args).await?);
    let mut seen = std::collections::HashSet::new();
    paths
        .iter()
        .filter(|p| seen.insert(*p))
        .map(|p| {
            states
                .iter()
                .find(|s| &s.path == p)
                .cloned()
                .ok_or_else(|| "not_changed".to_owned())
        })
        .collect()
}

/// Stage, unstage or discard whole files.
pub async fn files_dir(
    dir: &Path,
    action: Action,
    paths: &[String],
    trash: Option<&Path>,
) -> Result<Outcome, String> {
    let _index = if action != Action::Discard {
        Some(
            crate::checkpoint::lock_for(&toplevel(dir).await?)
                .lock_owned()
                .await,
        )
    } else {
        None
    };
    let picked = pick(dir, paths).await?;
    let specs: Vec<String> = picked.iter().map(|s| spec(&s.path)).collect();
    let mut outcome = Outcome::default();
    match action {
        Action::Stage => {
            // A deleted file whose name a folder took: `add` would stage what is in there.
            let top = toplevel(dir).await?;
            let (gone, rest): (Vec<_>, Vec<_>) = picked.iter().zip(&specs).partition(|(s, _)| {
                s.unstaged == 'D'
                    && std::fs::symlink_metadata(top.join(&s.path)).is_ok_and(|m| m.is_dir())
            });
            if !rest.is_empty() {
                let mut args = vec!["add", "-A", "--"];
                args.extend(rest.iter().map(|(_, spec)| spec.as_str()));
                git_plain(dir, &args).await?;
            }
            // By its exact name, and no error when adding a file of the folder removed it.
            if !gone.is_empty() {
                let mut args = vec!["update-index", "--force-remove", "--"];
                args.extend(gone.iter().map(|(s, _)| s.path.as_str()));
                git_plain(&top, &args).await?;
            }
        }
        Action::Unstage => {
            let has_head = git(dir, &["rev-parse", "--verify", "-q", "HEAD"])
                .await
                .is_ok();
            let mut args = if has_head {
                vec!["restore", "--staged", "--"]
            } else {
                vec!["rm", "--cached", "-q", "-r", "--"]
            };
            let staged: Vec<&str> = picked
                .iter()
                .zip(&specs)
                .filter(|(s, _)| s.staged != ' ')
                .map(|(_, p)| p.as_str())
                .collect();
            if staged.is_empty() {
                return Ok(outcome);
            }
            args.extend(staged);
            git_plain(dir, &args).await?;
        }
        Action::Discard => {
            let top = toplevel(dir).await?;
            let trash = trash.ok_or("no_trash")?;
            let mut restore = vec!["restore", "--worktree", "--no-recurse-submodules", "--"];
            // Refuse directories/submodules and symlinks rather than copying their targets.
            for s in &picked {
                regular_inside(&top, &s.path)?;
            }
            for (s, p) in picked.iter().zip(&specs) {
                let file = top.join(&s.path);
                if s.untracked {
                    // Moved, not deleted: the Trash gives it back.
                    let backup = move_to(trash, &file).map_err(|e| backup_error(e, &outcome))?;
                    outcome.backups.push(backup);
                } else if s.unstaged != ' ' {
                    if regular_inside(&top, &s.path).map_err(|e| backup_error(e, &outcome))? {
                        let backup =
                            copy_to(trash, &file).map_err(|e| backup_error(e, &outcome))?;
                        outcome.backups.push(backup);
                    }
                    restore.push(p.as_str());
                }
            }
            if restore.len() > 4 {
                // With the repository's filters, as `add` above: without its smudge
                // filter a Git LFS file would be written back as pointer text.
                git_plain(dir, &restore)
                    .await
                    .map_err(|e| backup_error(e, &outcome))?;
            }
        }
    }
    Ok(outcome)
}

fn backup_error(error: String, outcome: &Outcome) -> String {
    if outcome.backups.is_empty() {
        error
    } else {
        let paths = outcome.backups.join(", ");
        let paths = if crate::settings::current().privacy.redact_secrets {
            crate::board::redact::redact(&paths)
        } else {
            paths
        };
        format!("{error}; backups: {paths}")
    }
}

fn regular_inside(top: &Path, rel: &str) -> Result<bool, String> {
    let mut path = top.to_path_buf();
    let mut parts = Path::new(rel).components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else {
            return Err("unsupported_discard_path".into());
        };
        path.push(name);
        if parts.peek().is_none() {
            return regular_or_missing(&path);
        }
        match std::fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            _ => return Err("unsupported_discard_path".into()),
        }
    }
    Err("unsupported_discard_path".into())
}

fn regular_or_missing(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err("unsupported_discard_path".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("file: {e}")),
    }
}

/// A free name for `src` in the Trash (`name.discarded`, `name.discarded.2`, …).
fn trash_name(trash: &Path, src: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(trash).map_err(|e| format!("trash: {e}"))?;
    let name = src
        .file_name()
        .ok_or("bad_path")?
        .to_string_lossy()
        .into_owned();
    for n in 1usize.. {
        let item = if n == 1 {
            format!("{name}.discarded")
        } else {
            format!("{name}.discarded.{n}")
        };
        let dest = trash.join(&item);
        if cfg!(target_os = "linux")
            && trash
                .parent()
                .is_some_and(|p| p.join("info").join(format!("{item}.trashinfo")).exists())
        {
            continue;
        }
        match std::fs::File::create_new(&dest) {
            Ok(_) => return Ok(dest),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("trash: {e}")),
        }
    }
    unreachable!()
}

fn register_trash(trash: &Path, src: &Path, dest: &Path) -> Result<Option<PathBuf>, String> {
    if !cfg!(target_os = "linux") || crate::board::trash_dir().as_deref() != Some(trash) {
        return Ok(None);
    }
    let info = trash.parent().ok_or("bad_trash")?.join("info");
    std::fs::create_dir_all(&info).map_err(|e| format!("trash: {e}"))?;
    let name = dest.file_name().ok_or("bad_path")?.to_string_lossy();
    let path = info.join(format!("{name}.trashinfo"));
    let absolute = std::path::absolute(src).map_err(|e| e.to_string())?;
    let uri = url::Url::from_file_path(absolute).map_err(|_| "bad_path")?;
    let data = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        uri.path(),
        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S")
    );
    // Never overwrite metadata for an existing item.
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("trash: {e}"))?;
    if let Err(e) = file.write_all(data.as_bytes()) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("trash: {e}"));
    }
    Ok(Some(path))
}

fn copy_to(trash: &Path, src: &Path) -> Result<String, String> {
    let dest = trash_name(trash, src)?;
    let info = register_trash(trash, src, &dest).inspect_err(|_| {
        let _ = std::fs::remove_file(&dest);
    })?;
    if let Err(e) = std::fs::copy(src, &dest) {
        let _ = std::fs::remove_file(&dest);
        if let Some(info) = info {
            let _ = std::fs::remove_file(info);
        }
        return Err(format!("trash: {e}"));
    }
    Ok(dest.display().to_string())
}

fn move_to(trash: &Path, src: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(src).map_err(|e| format!("trash: {e}"))?;
    if meta.is_dir() {
        return Err("bad_path".into());
    }
    let dest = trash_name(trash, src)?;
    let info = register_trash(trash, src, &dest).inspect_err(|_| {
        let _ = std::fs::remove_file(&dest);
    })?;
    if std::fs::rename(src, &dest).is_err() {
        // Another volume: copy, then remove.
        if let Err(e) = std::fs::copy(src, &dest) {
            let _ = std::fs::remove_file(&dest);
            if let Some(info) = info {
                let _ = std::fs::remove_file(info);
            }
            return Err(format!("trash: {e}"));
        }
        std::fs::remove_file(src).map_err(|e| format!("trash: {e}; backup: {}", dest.display()))?;
    }
    Ok(dest.display().to_string())
}

/// The file header and hunks of a one-file diff.
fn split_hunks(diff: &str) -> (String, Vec<String>) {
    let mut header = String::new();
    let mut hunks: Vec<String> = Vec::new();
    for line in diff.split_inclusive('\n') {
        if line.starts_with("@@ ") {
            hunks.push(line.to_owned());
        } else if let Some(h) = hunks.last_mut() {
            h.push_str(line);
        } else {
            header.push_str(line);
        }
    }
    (header, hunks)
}

/// Stage, unstage or discard one hunk of one file. `hunk` is the hunk as the page
/// shows it (header and lines); it must still be in the current diff.
pub async fn hunk_dir(
    dir: &Path,
    action: Action,
    path: &str,
    hunk: &str,
    trash: Option<&Path>,
) -> Result<Outcome, String> {
    let _index = if action != Action::Discard {
        Some(
            crate::checkpoint::lock_for(&toplevel(dir).await?)
                .lock_owned()
                .await,
        )
    } else {
        None
    };
    let picked = pick(dir, &[path.to_owned()]).await?;
    let state = &picked[0];
    if state.untracked && action != Action::Unstage {
        return Err("untracked".into());
    }
    let p = spec(path);
    // The diff runs without content filters: for an LFS (or other filtered) file a
    // hunk is pointer text against real content, and applying it would write that.
    if action != Action::Unstage && filtered(&toplevel(dir).await?, path).await? {
        return Err("filtered".into());
    }
    let mut args = vec![
        "diff",
        "--ignore-submodules=none",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--no-relative",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "-U3",
    ];
    if action == Action::Unstage {
        args.push("--cached");
    }
    args.extend(["--", p.as_str()]);
    let diff = git(dir, &args).await?;
    let diff = std::str::from_utf8(&diff).map_err(|_| "non_utf8")?;
    let (header, hunks) = split_hunks(diff);
    if header.contains("\nBinary files ") || header.starts_with("Binary files ") {
        return Err("binary".into());
    }
    if header
        .lines()
        .any(|l| l.starts_with("old mode ") || l.starts_with("new mode "))
    {
        return Err("mode_changed".into());
    }
    let found = hunks
        .iter()
        .find(|h| h.as_str() == hunk)
        .ok_or("hunk_changed")?;
    let patch = format!("{header}{found}");
    let top = toplevel(dir).await?;
    let mut outcome = Outcome::default();
    let mut lf_only = false;
    let file = top.join(path);
    let apply: &[&str] = match action {
        Action::Stage => &["apply", "--cached", "--whitespace=nowarn", "-"],
        Action::Unstage => &["apply", "--cached", "--reverse", "--whitespace=nowarn", "-"],
        Action::Discard => {
            let trash = trash.ok_or("no_trash")?;
            if regular_inside(&top, path)? {
                outcome.backups.push(copy_to(trash, &file)?);
                lf_only = std::fs::read(&file).is_ok_and(|b| !b.contains(&b'\r'));
            }
            &["apply", "--reverse", "--whitespace=nowarn", "-"]
        }
    };
    // From the root: the patch names paths relative to it.
    git_stdin(&top, apply, patch.as_bytes())
        .await
        .map_err(|e| backup_error(e, &outcome))?;
    // `git apply` writes the whole file back through the end-of-line conversion
    // (`core.autocrlf`, `eol`): a file kept with LF endings would come back CRLF.
    if lf_only
        && let Ok(bytes) = std::fs::read(&file)
        && bytes.windows(2).any(|w| w == b"\r\n")
    {
        let mut lf = Vec::with_capacity(bytes.len());
        for (i, b) in bytes.iter().enumerate() {
            if !(*b == b'\r' && bytes.get(i + 1) == Some(&b'\n')) {
                lf.push(*b);
            }
        }
        std::fs::write(&file, lf).map_err(|e| backup_error(format!("file: {e}"), &outcome))?;
    }
    Ok(outcome)
}

/// Whether the attributes of the repository at `root` give the file `path` (a plain
/// name, not a pathspec) a content filter (Git LFS, …).
async fn filtered(root: &Path, path: &str) -> Result<bool, String> {
    let out = git(root, &["check-attr", "-z", "filter", "--", path]).await?;
    let value = out.split(|b| *b == 0).nth(2).unwrap_or_default();
    Ok(!matches!(value, b"" | b"unspecified" | b"unset"))
}

/// Git with a patch on stdin, using the same filter policy as the diff.
async fn git_stdin(dir: &Path, args: &[&str], input: &[u8]) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let off = crate::review::filters_off_async(dir).await?;
    let mut child = crate::platform::Hidden::hidden(&mut tokio::process::Command::new("git"))
        .current_dir(dir)
        .args(&off)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("git stdin")?;
    let input = input.to_vec();
    let write = tokio::spawn(async move {
        let _ = stdin.write_all(&input).await;
    });
    let out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .map_err(|_| "git_timeout")?
        .map_err(|e| format!("git: {e}"))?;
    let _ = write.await;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr)
            .trim()
            .chars()
            .take(300)
            .collect());
    }
    Ok(())
}

// ── pull request review comments (gh) ────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PrComment {
    /// `review` (a review's summary), `inline` (on a line of the diff) or `comment`.
    pub kind: String,
    pub author: String,
    pub body: String,
    pub path: Option<String>,
    pub line: Option<u64>,
    pub url: String,
    pub at: String,
    /// Review verdict (`APPROVED`, `CHANGES_REQUESTED`, …) for `review`.
    pub state: Option<String>,
}

fn text(body: &str, redact: bool) -> String {
    let cut: String = body.trim().chars().take(MAX_COMMENT_CHARS).collect();
    if redact {
        crate::board::redact::redact(&cut)
    } else {
        cut
    }
}

fn s<'a>(v: &'a serde_json::Value, path: &[&str]) -> &'a str {
    path.iter()
        .try_fold(v, |v, k| v.get(*k))
        .and_then(|x| x.as_str())
        .unwrap_or("")
}

/// The current branch's pull request: its reviews, conversation and line comments,
/// oldest first.
pub async fn pr_comments_dir(
    gh: &Path,
    dir: &Path,
    redact: bool,
) -> Result<Vec<PrComment>, String> {
    let raw = gh_at(
        gh,
        dir,
        &["pr", "view", "--json", "number,reviews,comments"],
    )
    .await?;
    let v: serde_json::Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    let number = v.get("number").and_then(|n| n.as_u64()).ok_or("no_pr")?;
    let mut out = Vec::new();
    for r in v
        .get("reviews")
        .and_then(|r| r.as_array())
        .into_iter()
        .flatten()
    {
        let body = s(r, &["body"]);
        if body.trim().is_empty() {
            continue;
        }
        out.push(PrComment {
            kind: "review".into(),
            author: s(r, &["author", "login"]).to_owned(),
            body: text(body, redact),
            path: None,
            line: None,
            url: String::new(),
            at: s(r, &["submittedAt"]).to_owned(),
            state: Some(s(r, &["state"]).to_owned()).filter(|x| !x.is_empty()),
        });
    }
    for c in v
        .get("comments")
        .and_then(|r| r.as_array())
        .into_iter()
        .flatten()
    {
        let body = s(c, &["body"]);
        if body.trim().is_empty() {
            continue;
        }
        out.push(PrComment {
            kind: "comment".into(),
            author: s(c, &["author", "login"]).to_owned(),
            body: text(body, redact),
            path: None,
            line: None,
            url: s(c, &["url"]).to_owned(),
            at: s(c, &["createdAt"]).to_owned(),
            state: None,
        });
    }
    let endpoint = format!(
        "repos/{{owner}}/{{repo}}/pulls/{number}/comments?sort=created&direction=desc&per_page=100"
    );
    let inline = gh_at(gh, dir, &["api", &endpoint]).await?;
    let inline: Vec<serde_json::Value> =
        serde_json::from_slice(&inline).map_err(|e| e.to_string())?;
    for c in &inline {
        let body = s(c, &["body"]);
        if body.trim().is_empty() {
            continue;
        }
        let line = c
            .get("line")
            .and_then(|l| l.as_u64())
            .or_else(|| c.get("original_line").and_then(|l| l.as_u64()));
        out.push(PrComment {
            kind: "inline".into(),
            author: s(c, &["user", "login"]).to_owned(),
            body: text(body, redact),
            path: Some(s(c, &["path"]).to_owned()).filter(|p| !p.is_empty()),
            line,
            url: s(c, &["html_url"]).to_owned(),
            at: s(c, &["created_at"]).to_owned(),
            state: None,
        });
    }
    out.sort_by(|a, b| a.at.cmp(&b.at));
    if out.len() > MAX_COMMENTS {
        out.drain(..out.len() - MAX_COMMENTS);
    }
    Ok(out)
}

// ── session entry points ─────────────────────────────────────────────────────

async fn session_dir(provider: &str, id: &str) -> Result<PathBuf, String> {
    crate::remote::board_cwd(provider, id)
        .await
        .map(PathBuf::from)
        .ok_or_else(|| "not_found".to_owned())
}

/// Keep recoverable copies even on platforms without the board's OS Trash support.
fn discard_dir() -> Option<PathBuf> {
    crate::board::trash_dir()
        .or_else(|| dirs::data_local_dir().map(|d| d.join("seeagents").join("discarded")))
}

async fn discard_guard(
    provider: &str,
    id: &str,
    dir: &Path,
) -> Result<
    (
        tokio::sync::OwnedMutexGuard<()>,
        tokio::sync::OwnedMutexGuard<()>,
    ),
    String,
> {
    use crate::models::ProviderKind;
    let kind = match provider {
        "claude" => ProviderKind::Claude,
        "codex" => ProviderKind::Codex,
        "antigravity" => ProviderKind::Antigravity,
        _ => return Err("not_found".into()),
    };
    let session = crate::checkpoint::session_lock(kind, id).lock_owned().await;
    let owned = crate::sessions::owned::owns(kind, id);
    if owned {
        if !crate::sessions::owned::owned_idle(kind, id) {
            return Err("session_busy".into());
        }
    } else {
        let (provider, id) = (provider.to_owned(), id.to_owned());
        if tokio::task::spawn_blocking(move || {
            crate::board::session_owner(&provider, &id).pid.is_some()
        })
        .await
        .unwrap_or(true)
        {
            return Err("session_busy".into());
        }
    }
    let top = toplevel(dir).await?;
    let repo = crate::checkpoint::lock_for(&top).lock_owned().await;
    Ok((session, repo))
}

/// The part of a diff that belongs to each file, from its `diff --git` line on.
fn file_parts(diff: &str) -> Vec<&str> {
    let mut at: Vec<usize> = diff
        .match_indices("diff --git ")
        .map(|(i, _)| i)
        .filter(|i| *i == 0 || diff.as_bytes()[i - 1] == b'\n')
        .collect();
    at.push(diff.len());
    at.windows(2).map(|w| &diff[w[0]..w[1]]).collect()
}

/// Refuse when the review of `area` no longer has the parts of files in `shown` as they
/// were. Changes in other files do not matter.
async fn still_shown(dir: &Path, area: crate::review::Area, shown: &str) -> Result<(), String> {
    let now = crate::review::review_dir_area(dir.to_str().ok_or("bad_path")?, area).await?;
    let now = file_parts(&now.diff);
    if shown.starts_with("diff --git ") && file_parts(shown).iter().all(|p| now.contains(p)) {
        Ok(())
    } else {
        Err("file_changed".into())
    }
}

/// Refuse when one of `paths` was saved or staged after the review that gave its stamp in `stamps`.
async fn still_stamped(dir: &Path, paths: &[String], stamps: &Stamps) -> Result<(), String> {
    let top = toplevel(dir).await?;
    let staged = staged_versions(&top).await?;
    let now = |p: &String| stamp(&top.join(p), staged.get(p));
    let same = |p: &String| {
        stamps.get(p).is_none_or(|s| {
            let now = now(p);
            *s == now || (s.starts_with('|') && now.ends_with(s.as_str()))
        })
    };
    if paths.iter().all(same) {
        Ok(())
    } else {
        Err("file_changed".into())
    }
}

/// [`FileState::stamp`] by path.
pub type Stamps = std::collections::HashMap<String, String>;

/// `POST /api/sessions/{provider}/{id}/git/files`
pub async fn files(
    provider: &str,
    id: &str,
    action: &str,
    paths: &[String],
    shown: Option<(crate::review::Area, &str)>,
    stamps: &Stamps,
) -> Result<Outcome, String> {
    let action = Action::parse(action)?;
    let dir = session_dir(provider, id).await?;
    let _guard = if action == Action::Discard {
        Some(discard_guard(provider, id, &dir).await?)
    } else {
        None
    };
    if let Some((area, shown)) = shown {
        still_shown(&dir, area, shown).await?;
    }
    if !stamps.is_empty() {
        // Only changes of this folder: no other file is looked at.
        pick(&dir, paths).await?;
        still_stamped(&dir, paths, stamps).await?;
    }
    let trash = discard_dir();
    files_dir(&dir, action, paths, trash.as_deref()).await
}

/// `POST /api/sessions/{provider}/{id}/git/hunk`
pub async fn hunk(
    provider: &str,
    id: &str,
    action: &str,
    path: &str,
    hunk: &str,
) -> Result<Outcome, String> {
    let action = Action::parse(action)?;
    if hunk.len() > 512 * 1024 {
        return Err("bad_hunk".into());
    }
    let dir = session_dir(provider, id).await?;
    let _guard = if action == Action::Discard {
        Some(discard_guard(provider, id, &dir).await?)
    } else {
        None
    };
    let trash = discard_dir();
    hunk_dir(&dir, action, path, hunk, trash.as_deref()).await
}

/// `GET /api/sessions/{provider}/{id}/git/pr-comments`
pub async fn pr_comments(provider: &str, id: &str) -> Result<Vec<PrComment>, String> {
    let dir = session_dir(provider, id).await?;
    let gh = crate::platform::find_cli_binary("gh").ok_or("no_gh")?;
    pr_comments_dir(&gh, &dir, crate::settings::current().privacy.redact_secrets).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn repo() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("seeagents-gitops-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        run(&dir, &["init", "-q", "-b", "main"]);
        run(&dir, &["config", "user.name", "test"]);
        run(&dir, &["config", "user.email", "test@invalid"]);
        run(&dir, &["config", "commit.gpgSign", "false"]);
        run(&dir, &["config", "core.hooksPath", ".git/no-hooks"]);
        run(&dir, &["config", "core.autocrlf", "false"]);
        dir
    }

    async fn staged_names(dir: &Path) -> String {
        String::from_utf8(
            git(dir, &["diff", "--cached", "--name-only"])
                .await
                .unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn staging_a_file_a_folder_replaced_leaves_the_folder_out() {
        let dir = repo();
        std::fs::write(dir.join("config"), "one").unwrap();
        std::fs::write(dir.join("other"), "one").unwrap();
        run(&dir, &["add", "-A"]);
        run(&dir, &["commit", "-qm", "start"]);
        std::fs::remove_file(dir.join("config")).unwrap();
        std::fs::create_dir(dir.join("config")).unwrap();
        std::fs::write(dir.join("config/secret"), "x").unwrap();
        std::fs::write(dir.join("other"), "two").unwrap();
        files_dir(
            &dir,
            Action::Stage,
            &["config".into(), "other".into()],
            None,
        )
        .await
        .unwrap();
        assert_eq!(staged_names(&dir).await, "config\nother\n");
        // With a file of the folder in the same go.
        run(&dir, &["reset", "-q"]);
        files_dir(
            &dir,
            Action::Stage,
            &["config".into(), "config/secret".into()],
            None,
        )
        .await
        .unwrap();
        assert_eq!(staged_names(&dir).await, "config\nconfig/secret\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn discard_keeps_the_spelling_of_the_repository_root() {
        let sibling = repo();
        let mut name = sibling.as_os_str().to_os_string();
        name.push(" ");
        let real = PathBuf::from(name);
        std::fs::rename(&sibling, &real).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(real.join("draft"), "discard me").unwrap();
        std::fs::write(sibling.join("draft"), "keep me").unwrap();
        let trash = sibling.join("trash");
        let result = files_dir(&real, Action::Discard, &["draft".into()], Some(&trash))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&result.backups[0]).unwrap(), b"discard me");
        assert_eq!(std::fs::read(sibling.join("draft")).unwrap(), b"keep me");
        assert!(!real.join("draft").exists());
        std::fs::remove_dir_all(real).unwrap();
        std::fs::remove_dir_all(sibling).unwrap();
    }

    #[test]
    fn simultaneous_discard_backups_are_distinct() {
        let dir = repo();
        let trash = dir.join("trash");
        let copies: Vec<_> = (0..8)
            .map(|n| {
                let folder = dir.join(n.to_string());
                std::fs::create_dir(&folder).unwrap();
                let file = folder.join("draft");
                std::fs::write(&file, [n]).unwrap();
                let trash = trash.clone();
                std::thread::spawn(move || (n, move_to(&trash, &file).unwrap()))
            })
            .collect();
        for copy in copies {
            let (n, path) = copy.join().unwrap();
            assert_eq!(std::fs::read(path).unwrap(), [n]);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn status_records_are_parsed() {
        let raw = b"M  a.rs\0 M b.rs\0?? new file.txt\0R  to\0from\0AM c\0";
        let s = parse_status(raw);
        assert_eq!(s.len(), 5);
        assert_eq!((s[0].staged, s[0].unstaged), ('M', ' '));
        assert_eq!((s[1].staged, s[1].unstaged), (' ', 'M'));
        assert!(s[2].untracked && s[2].path == "new file.txt");
        assert_eq!(s[3].path, "to");
        assert_eq!(
            (s[4].path.as_str(), s[4].staged, s[4].unstaged),
            ("c", 'A', 'M')
        );
    }

    #[tokio::test]
    async fn files_are_staged_unstaged_and_discarded_to_the_trash() {
        let dir = repo();
        let trash = dir
            .join("../")
            .join(format!("trash-{}", uuid::Uuid::new_v4()));
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.join("sub/b.txt"), "two\n").unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("a.txt"), "ONE\n").unwrap();
        std::fs::write(dir.join("sub/b.txt"), "TWO\n").unwrap();
        std::fs::write(dir.join("sub/new.txt"), "new\n").unwrap();
        std::fs::write(dir.join("[ab].txt"), "literal\n").unwrap();

        // A path that is not a change is refused; a wildcard name is taken literally.
        assert_eq!(
            files_dir(&dir, Action::Stage, &["nope".into()], None)
                .await
                .unwrap_err(),
            "not_changed"
        );
        files_dir(&dir, Action::Stage, &["[ab].txt".into()], None)
            .await
            .unwrap();
        assert_eq!(staged_names(&dir).await, "[ab].txt\n");
        files_dir(&dir, Action::Unstage, &["[ab].txt".into()], None)
            .await
            .unwrap();
        assert_eq!(staged_names(&dir).await, "");

        files_dir(&dir, Action::Stage, &["a.txt".into()], None)
            .await
            .unwrap();
        assert_eq!(staged_names(&dir).await, "a.txt\n");
        // From a subfolder only its own changes can be named.
        assert_eq!(
            files_dir(&dir.join("sub"), Action::Stage, &["a.txt".into()], None)
                .await
                .unwrap_err(),
            "not_changed"
        );
        files_dir(&dir.join("sub"), Action::Stage, &["sub/b.txt".into()], None)
            .await
            .unwrap();
        assert_eq!(staged_names(&dir).await, "a.txt\nsub/b.txt\n");
        files_dir(&dir, Action::Unstage, &["a.txt".into()], None)
            .await
            .unwrap();
        assert_eq!(staged_names(&dir).await, "sub/b.txt\n");

        // Discard needs somewhere to keep a copy.
        assert_eq!(
            files_dir(&dir, Action::Discard, &["a.txt".into()], None)
                .await
                .unwrap_err(),
            "no_trash"
        );
        let out = files_dir(
            &dir,
            Action::Discard,
            &["a.txt".into(), "sub/new.txt".into()],
            Some(&trash),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");
        assert!(!dir.join("sub/new.txt").exists());
        assert_eq!(out.backups.len(), 2);
        assert_eq!(
            std::fs::read_to_string(trash.join("a.txt.discarded")).unwrap(),
            "ONE\n"
        );
        assert_eq!(
            std::fs::read_to_string(trash.join("new.txt.discarded")).unwrap(),
            "new\n"
        );
        // Staged work is untouched by a discard.
        assert_eq!(staged_names(&dir).await, "sub/b.txt\n");

        // Commit only what is staged.
        std::fs::write(dir.join("a.txt"), "again\n").unwrap();
        crate::review::commit_staged_dir(&dir, "staged only")
            .await
            .unwrap();
        let committed = git(&dir, &["show", "--name-only", "--format=", "HEAD"])
            .await
            .unwrap();
        assert_eq!(committed, b"sub/b.txt\n");
        assert_eq!(
            crate::review::commit_staged_dir(&dir, "again")
                .await
                .unwrap_err(),
            "nothing_staged"
        );
        // Something staged outside a subfolder session is not committed from there.
        run(&dir, &["add", "a.txt"]);
        std::fs::write(dir.join("sub/b.txt"), "three\n").unwrap();
        run(&dir, &["add", "sub/b.txt"]);
        assert_eq!(
            crate::review::commit_staged_dir(&dir.join("sub"), "x")
                .await
                .unwrap_err(),
            "staged_outside"
        );
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&trash).ok();
    }

    #[tokio::test]
    async fn only_what_was_shown_of_a_file_counts_as_unchanged() {
        use crate::review::{Area, review_dir_area};
        let dir = repo();
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        write("a.txt", "one\n");
        write("b.txt", "one\n");
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-qm", "base"]);
        // A line that looks like the start of another file is not one.
        write("a.txt", "two\ndiff --git a/x b/x\n");
        write("b.txt", "two\n");
        write("new.txt", "new\n");
        for area in [Area::All, Area::Unstaged] {
            let review = review_dir_area(dir.to_str().unwrap(), area).await.unwrap();
            let parts = file_parts(&review.diff);
            assert_eq!(parts.len(), 3, "{}", review.diff);
            assert_eq!(parts.concat(), review.diff);
            write("b.txt", "three\n");
            still_shown(&dir, area, parts[0]).await.unwrap();
            still_shown(&dir, area, parts[2]).await.unwrap();
            for gone in [parts[1], &review.diff, "", "made up"] {
                let refused = still_shown(&dir, area, gone).await;
                assert_eq!(refused.unwrap_err(), "file_changed", "{gone}");
            }
            write("new.txt", "newer\n");
            assert!(still_shown(&dir, area, parts[2]).await.is_err());
            write("b.txt", "two\n");
            write("new.txt", "new\n");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_file_left_out_of_the_diff_is_known_by_its_stamp() {
        let dir = repo();
        std::fs::write(dir.join("big.txt"), "one\n").unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("big.txt"), "0123456789\n".repeat(MAX_DIFF / 8)).unwrap();
        std::fs::write(dir.join("sub/new.bin"), [0u8, 1]).unwrap();
        let review = async || {
            let review = crate::review::review_dir(dir.to_str().unwrap()).await;
            serde_json::to_value(review.unwrap().files).unwrap()
        };
        let before = review().await;
        assert!(before[0]["stamp"].is_string(), "{before}");
        assert_eq!(before, review().await);
        std::fs::write(dir.join("sub/new.bin"), [0u8, 1, 2]).unwrap();
        let after = review().await;
        assert_eq!(before[0], after[0]);
        assert_ne!(before[1]["stamp"], after[1]["stamp"]);
        let paths = ["big.txt".to_owned(), "sub/new.bin".to_owned()];
        let given = |files: &serde_json::Value, at: usize| {
            let stamp = files[at]["stamp"].as_str().unwrap().to_owned();
            Stamps::from([(paths[at].clone(), stamp)])
        };
        for (stamps, same) in [
            (given(&after, 1), true),
            (given(&before, 0), true),
            (Stamps::new(), true),
            (given(&before, 1), false),
        ] {
            // A folder below the root: the paths are relative to the root all the same.
            let answer = still_stamped(&dir.join("sub"), &paths, &stamps).await;
            assert_eq!(answer.is_ok(), same, "{stamps:?} {answer:?}");
        }
        let staged_part = |files: &serde_json::Value| {
            let all = files[0]["stamp"].as_str().unwrap();
            let end = all[all.find('|').unwrap()..].to_owned();
            Stamps::from([(paths[0].clone(), end)])
        };
        let part = staged_part(&after);
        assert!(still_stamped(&dir, &paths, &part).await.is_ok());
        // Staged by someone else, the file itself as it was.
        run(&dir, &["add", "big.txt"]);
        let staged = still_stamped(&dir, &paths, &given(&after, 0)).await;
        assert_eq!(staged.unwrap_err(), "file_changed");
        assert!(still_stamped(&dir, &paths, &part).await.is_err());
        std::fs::remove_file(dir.join("sub/new.bin")).unwrap();
        let gone = still_stamped(&dir, &paths, &given(&after, 1)).await;
        assert_eq!(gone.unwrap_err(), "file_changed");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A folder nobody ignored yet (`node_modules`), its paths longer than the output limit.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_huge_new_folder_hides_no_tracked_change() {
        use crate::review::{Area, review_dir_area};
        let dir = repo();
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("zz.txt"), "new\n").unwrap();
        let part = "many ".repeat(40);
        let many = dir.join("m").join(&part).join(&part).join(&part);
        std::fs::create_dir_all(&many).unwrap();
        for n in 0..1400 {
            std::fs::write(many.join(format!("{part}{n}")), "").unwrap();
        }
        run(&dir, &["init", "-q", "nested"]);
        std::fs::write(dir.join("nested/f"), "x").unwrap();

        let cwd = dir.to_str().unwrap();
        let r = review_dir_area(cwd, Area::Unstaged).await.unwrap();
        assert!(r.truncated && r.diff.contains("-one\n+two"));
        assert_eq!(r.files[0].path, "a.txt");
        // No half path at the cut.
        let whole = |p: &str| !p.starts_with("m/") || p.ends_with(|c: char| c.is_ascii_digit());
        assert!(r.files.iter().all(|f| whole(&f.path)));
        // New files are no part of what is staged.
        assert!(!review_dir_area(cwd, Area::Staged).await.unwrap().truncated);

        // Only what is known to be changed is acted on, listed by the review or not.
        for path in ["a.txt", "zz.txt"] {
            files_dir(&dir, Action::Stage, &[path.into()], None)
                .await
                .unwrap();
        }
        assert_eq!(staged_names(&dir).await, "a.txt\nzz.txt\n");
        assert_eq!(pick(&dir, &["nested/".into()]).await.unwrap().len(), 1);
        for path in ["nope", "", "../a.txt", "/a.txt", "sub/../a.txt", "nested"] {
            assert_eq!(
                files_dir(&dir, Action::Stage, &[path.into()], None)
                    .await
                    .unwrap_err(),
                "not_changed",
                "{path}"
            );
        }
        assert!(pick(&dir, &["m".into()]).await.is_err());
        assert_eq!(
            pick(&dir.join("sub"), &["a.txt".into()]).await.unwrap_err(),
            "not_changed"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_single_hunk_is_staged_unstaged_and_discarded() {
        let dir = repo();
        // As on Windows: the discarded hunk must not turn an LF file into CRLF.
        run(&dir, &["config", "core.autocrlf", "true"]);
        let trash = dir
            .join("../")
            .join(format!("trash-{}", uuid::Uuid::new_v4()));
        let base: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.join("f.txt"), &base).unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-qm", "base"]);
        let edited = base
            .replace("line 2\n", "line two\n")
            .replace("line 28\n", "line twenty-eight\n");
        std::fs::write(dir.join("f.txt"), &edited).unwrap();

        let review =
            crate::review::review_dir_area(dir.to_str().unwrap(), crate::review::Area::Unstaged)
                .await
                .unwrap();
        let (_, hunks) = split_hunks(&review.diff);
        assert_eq!(hunks.len(), 2, "{}", review.diff);
        assert_eq!(review.files.len(), 1);

        // A hunk that is not in the diff (stale or made up) is refused.
        assert_eq!(
            hunk_dir(&dir, Action::Stage, "f.txt", "@@ -1 +1 @@\n-x\n+y\n", None)
                .await
                .unwrap_err(),
            "hunk_changed"
        );
        hunk_dir(&dir, Action::Stage, "f.txt", &hunks[0], None)
            .await
            .unwrap();
        let staged =
            crate::review::review_dir_area(dir.to_str().unwrap(), crate::review::Area::Staged)
                .await
                .unwrap();
        assert!(staged.diff.contains("+line two") && !staged.diff.contains("twenty-eight"));
        assert_eq!(review_state(&dir).await, ('M', 'M'));

        let (_, staged_hunks) = split_hunks(&staged.diff);
        hunk_dir(&dir, Action::Unstage, "f.txt", &staged_hunks[0], None)
            .await
            .unwrap();
        assert_eq!(review_state(&dir).await, (' ', 'M'));

        // Discard the second hunk only: the first stays in the work tree.
        hunk_dir(&dir, Action::Discard, "f.txt", &hunks[1], Some(&trash))
            .await
            .unwrap();
        let now = std::fs::read_to_string(dir.join("f.txt")).unwrap();
        assert!(now.contains("line two\n") && now.contains("line 28\n"));
        assert!(!now.contains('\r'), "{now:?}");
        assert_eq!(
            std::fs::read_to_string(trash.join("f.txt.discarded")).unwrap(),
            edited
        );
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&trash).ok();
    }

    #[tokio::test]
    async fn filtered_files_are_restored_through_their_filter() {
        let dir = repo();
        let trash = dir
            .join("../")
            .join(format!("trash-{}", uuid::Uuid::new_v4()));
        run(&dir, &["config", "core.autocrlf", "false"]);
        run(&dir, &["config", "filter.up.clean", "tr A-Z a-z"]);
        run(&dir, &["config", "filter.up.smudge", "tr a-z A-Z"]);
        std::fs::write(dir.join(".gitattributes"), "*.up filter=up\n").unwrap();
        std::fs::write(dir.join("f.up"), "HELLO\n").unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("f.up"), "HELLO\nMORE\n").unwrap();

        // A hunk of a filtered file compares stored and filtered content: refused.
        let review =
            crate::review::review_dir_area(dir.to_str().unwrap(), crate::review::Area::Unstaged)
                .await
                .unwrap();
        let (_, hunks) = split_hunks(&review.diff);
        assert_eq!(
            hunk_dir(&dir, Action::Discard, "f.up", &hunks[0], Some(&trash))
                .await
                .unwrap_err(),
            "filtered"
        );
        // A whole-file discard goes through the smudge filter, as a checkout does.
        files_dir(&dir, Action::Discard, &["f.up".into()], Some(&trash))
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("f.up")).unwrap(),
            "HELLO\n"
        );
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&trash).ok();
    }

    #[tokio::test]
    async fn subfolder_review_uses_root_relative_paths() {
        let dir = repo();
        std::fs::write(dir.join("sub/old.txt"), "one\n").unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-qm", "base"]);
        std::fs::write(dir.join("sub/old.txt"), "two\n").unwrap();
        std::fs::write(dir.join("sub/new.txt"), "new\n").unwrap();
        std::fs::write(dir.join("outside.txt"), "outside\n").unwrap();
        let sub = dir.join("sub");
        let r =
            crate::review::review_dir_area(sub.to_str().unwrap(), crate::review::Area::Unstaged)
                .await
                .unwrap();
        assert_eq!(r.files.len(), 2);
        assert!(r.diff.contains("b/sub/new.txt") && r.diff.contains("b/sub/old.txt"));
        assert!(!r.diff.contains("outside.txt"));
        files_dir(&sub, Action::Stage, &["sub/new.txt".into()], None)
            .await
            .unwrap();
        crate::review::commit_staged_dir(&sub, "new file")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("sub/old.txt")).unwrap(),
            "two\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn staged_deletion_and_recreated_file_share_one_path() {
        let states = parse_status(b"D  file\0?? file\0");
        assert_eq!(states.len(), 1);
        assert_eq!(
            (states[0].staged, states[0].unstaged, states[0].untracked),
            ('D', '?', true)
        );
    }

    /// A stand-in `gh` that logs its arguments and answers from canned files.
    #[cfg(unix)]
    fn fake_gh(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(
            dir.join("view.json"),
            r#"{"number":7,"reviews":[{"author":{"login":"rev"},"body":"Please rename","state":"CHANGES_REQUESTED","submittedAt":"2026-01-02T00:00:00Z"},{"author":{"login":"bot"},"body":"","state":"APPROVED","submittedAt":"2026-01-01T00:00:00Z"}],"comments":[{"author":{"login":"pm"},"body":"Looks good","createdAt":"2026-01-03T00:00:00Z","url":"https://github.com/o/r/pull/7#c1"}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("inline.json"),
            r#"[{"user":{"login":"rev"},"body":"off by one","path":"src/a.rs","line":null,"original_line":12,"html_url":"https://github.com/o/r/pull/7#d1","created_at":"2026-01-01T12:00:00Z"}]"#,
        )
        .unwrap();
        let bin = dir.join("gh");
        let d = dir.display();
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{d}/gh.log'\ncase \"$1 $2\" in\n  'pr view') cat '{d}/view.json' ;;\n  'api repos/{{owner}}/{{repo}}/pulls/7/comments?sort=created&direction=desc&per_page=100') cat '{d}/inline.json' ;;\n  'pr checks') printf '[{{\"name\":\"test\",\"bucket\":\"fail\"}}]'; exit 1 ;;\n  'pr create') echo 'https://github.com/o/r/pull/8' ;;\n  *) echo unexpected >&2; exit 1 ;;\nesac\n"
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn review_comments_and_pull_requests_go_through_gh() {
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let dir = repo();
        let gh = fake_gh(&dir);
        let c = pr_comments_dir(&gh, &dir, false).await.unwrap();
        let kinds: Vec<&str> = c.iter().map(|c| c.kind.as_str()).collect();
        assert_eq!(kinds, ["inline", "review", "comment"]);
        assert_eq!(c[0].path.as_deref(), Some("src/a.rs"));
        assert_eq!(c[0].line, Some(12));
        assert_eq!(c[1].state.as_deref(), Some("CHANGES_REQUESTED"));
        let checks = gh_at(&gh, &dir, &["pr", "checks", "--json", "name,bucket"])
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&checks).contains("fail"));
        let url = crate::review::create_pr_at(&gh, &dir, "Title", "Body\nmore")
            .await
            .unwrap();
        assert_eq!(url, "https://github.com/o/r/pull/8");
        let log = std::fs::read_to_string(dir.join("gh.log")).unwrap();
        assert!(
            log.contains("pr\ncreate\n--title\nTitle\n--body\nBody\nmore\n"),
            "{log}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    async fn review_state(dir: &Path) -> (char, char) {
        let (s, _) = file_states(dir).await.unwrap();
        (s[0].staged, s[0].unstaged)
    }
}
