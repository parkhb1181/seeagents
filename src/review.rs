//! "Review changes": what a session changed in its folder, as a unified diff against
//! `HEAD` plus new (untracked) files, for the review pane and line notes.
//!
//! The folder is the one the board has for the session (never taken from the request).
//! Git runs with every way a repository could make it start another program turned
//! off (external diff, textconv, fsmonitor), no pager, no optional locks, and a timeout.

use crate::platform::Hidden;
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// Largest diff sent (bytes); the rest is cut and flagged.
pub(crate) const MAX_DIFF: usize = 1024 * 1024;
const MAX_NEW_FILES: usize = 20;
const MAX_NEW_FILE_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Review {
    pub cwd: String,
    /// The folder is inside a git repository.
    pub repo: bool,
    pub branch: String,
    pub commit: String,
    /// Unified diff (`git diff HEAD`, then new files as additions).
    pub diff: String,
    /// The diff or the list of new files was cut. A new file whose content is left out says
    /// so in its own part of the diff instead.
    pub truncated: bool,
    /// Each changed path and where its change is (index / work tree), for staging.
    pub files: Vec<crate::git_ops::FileState>,
    /// Changed paths left out of `files`: they look like a secret themselves.
    pub hidden: usize,
}

/// Which changes a review shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Area {
    /// Everything against `HEAD`, new files included.
    #[default]
    All,
    /// Not staged yet: the work tree against the index, new files included.
    Unstaged,
    /// Staged: the index against `HEAD`.
    Staged,
}

impl Area {
    pub fn parse(s: Option<&str>) -> Self {
        match s {
            Some("unstaged") => Self::Unstaged,
            Some("staged") => Self::Staged,
            _ => Self::All,
        }
    }
}

/// `-c` overrides that switch off every content filter the repository configures
/// (`filter.<name>.clean` / `smudge` / `process`): git would otherwise run them on
/// diff, add and checkout. Reading the config itself runs nothing.
pub(crate) async fn filters_off_async(dir: &Path) -> Result<Vec<String>, String> {
    let out = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::process::Command::new("git")
            .hidden()
            .current_dir(dir)
            .args(["config", "--name-only", "--get-regexp", r"^filter\."])
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "git config timed out".to_owned())?
    .map_err(|e| format!("git config: {e}"))?;
    if !out.status.success() && (out.status.code() != Some(1) || !out.stderr.is_empty()) {
        return Err("Could not read repository filters".into());
    }
    if std::str::from_utf8(&out.stdout).is_err() {
        return Err("Could not read repository filters".into());
    }
    Ok(filter_overrides(&out.stdout))
}

fn filter_overrides(stdout: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|k| {
            let rest = k.strip_prefix("filter.")?;
            let (name, _) = rest.rsplit_once('.')?;
            Some(name.to_owned())
        })
        .collect();
    names.sort();
    names.dedup();
    names
        .iter()
        .flat_map(|n| {
            ["clean", "smudge", "process"]
                .iter()
                .flat_map(move |k| ["-c".to_owned(), format!("filter.{n}.{k}=")])
                .chain(["-c".to_owned(), format!("filter.{n}.required=false")])
        })
        .collect()
}

pub(crate) async fn git_capped(
    cwd: &Path,
    args: &[&str],
    limit: usize,
) -> Result<(Vec<u8>, bool), String> {
    git_capped_index(cwd, args, limit, None).await
}

async fn git_capped_index(
    cwd: &Path,
    args: &[&str],
    limit: usize,
    index: Option<&Path>,
) -> Result<(Vec<u8>, bool), String> {
    use tokio::io::AsyncReadExt;

    let off = filters_off_async(cwd).await?;
    let mut cmd = tokio::process::Command::new("git");
    cmd.hidden()
        .current_dir(cwd)
        .args(&off)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.quotepath=false",
            "-c",
            "diff.external=",
            "--no-pager",
        ])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    let stdout = child.stdout.take().ok_or("git stdout")?;
    let mut stderr = child.stderr.take().ok_or("git stderr")?;
    let read = async {
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let read_stdout = async {
            stdout
                .take(limit as u64 + 1)
                .read_to_end(&mut output)
                .await?;
            let truncated = output.len() > limit;
            if truncated {
                output.truncate(limit);
                child.start_kill()?;
            }
            Ok::<_, std::io::Error>((child.wait().await?, truncated))
        };
        let read_stderr = async {
            (&mut stderr).take(1024).read_to_end(&mut errors).await?;
            tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await
        };
        let ((status, truncated), _) =
            tokio::try_join!(read_stdout, read_stderr).map_err(|e| format!("git: {e}"))?;
        if !truncated && !status.success() {
            return Err(String::from_utf8_lossy(&errors)
                .trim()
                .chars()
                .take(200)
                .collect());
        }
        Ok((output, truncated))
    };
    tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .map_err(|_| "git_timeout")?
}

pub(crate) async fn git(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let (output, truncated) = git_capped(cwd, args, MAX_DIFF).await?;
    if truncated {
        return Err("git_output_too_large".into());
    }
    Ok(output)
}

/// A new file as an all-added diff (text files only, size-capped).
fn new_file_diff(root: &Path, rel: &str) -> Result<String, &'static str> {
    use std::io::Read;
    let path = root.join(rel);
    let meta = std::fs::symlink_metadata(&path).map_err(|_| "unreadable")?;
    if !meta.is_file() {
        return Err("not a regular file");
    }
    if meta.len() > MAX_NEW_FILE_BYTES {
        return Err("file size limit");
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_NEW_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| "unreadable")?;
    if bytes.len() as u64 > MAX_NEW_FILE_BYTES {
        return Err("file size limit");
    }
    if bytes.contains(&0) {
        return Err("binary");
    }
    let text = String::from_utf8(bytes).map_err(|_| "non-UTF-8")?;
    let lines: Vec<&str> = text.lines().collect();
    let mut out = format!(
        "diff --git a/{rel} b/{rel}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    );
    for l in lines {
        out.push('+');
        out.push_str(l);
        out.push('\n');
    }
    Ok(out)
}

/// The review for a folder (tests call this directly).
#[cfg(test)]
pub async fn review_dir(cwd: &str) -> Result<Review, String> {
    review_dir_area(cwd, Area::All).await
}

pub async fn review_dir_area(cwd: &str, area: Area) -> Result<Review, String> {
    let dir = Path::new(cwd);
    if !dir.is_dir() {
        return Err("no_folder".into());
    }
    let repo = git(dir, &["rev-parse", "--is-inside-work-tree"])
        .await
        .is_ok_and(|o| o.starts_with(b"true"));
    if !repo {
        return Ok(Review {
            cwd: cwd.to_owned(),
            repo: false,
            branch: String::new(),
            commit: String::new(),
            diff: String::new(),
            truncated: false,
            files: Vec::new(),
            hidden: 0,
        });
    }
    // An unborn branch has no HEAD: compare with the empty tree then.
    let branch = current_branch(dir).await.unwrap_or_default();
    let commit = revision(dir, "HEAD").await.unwrap_or_default();
    let has_head = !commit.is_empty();
    let sha256 = !has_head
        && git(dir, &["rev-parse", "--show-object-format"])
            .await
            .is_ok_and(|f| String::from_utf8_lossy(f.as_ref()).trim() == "sha256");
    let mut base = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--no-relative",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "-U3",
    ];
    match area {
        Area::All if has_head => base.push(&commit),
        Area::All if sha256 => {
            base.push("6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321")
        }
        Area::All => base.push("4b825dc642cb6eb9a060e54bf8d69288fbee4904"),
        Area::Staged if has_head => base.extend(["--cached", &commit]),
        Area::Staged => base.push("--cached"),
        Area::Unstaged => {}
    }
    base.extend(["--", "."]);
    let base = base.as_slice();
    let (tracked, mut truncated) = git_capped(dir, base, MAX_DIFF).await?;
    let mut diff = String::from_utf8_lossy(&tracked).into_owned();
    if !truncated && area != Area::Staged {
        let root = crate::git_ops::toplevel(dir).await?;
        let (mut untracked, paths_cut) = git_capped(
            dir,
            &[
                "ls-files",
                "--others",
                "--full-name",
                "--exclude-standard",
                "-z",
                "--",
                ".",
            ],
            MAX_DIFF,
        )
        .await?;
        if paths_cut {
            truncated = true;
            crate::git_ops::whole_records(&mut untracked);
        }
        for (index, bytes) in untracked
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .enumerate()
        {
            let rel = String::from_utf8_lossy(bytes);
            let result = if index < MAX_NEW_FILES {
                {
                    let root = root.clone();
                    let rel = rel.to_string();
                    tokio::task::spawn_blocking(move || new_file_diff(&root, &rel))
                        .await
                        .unwrap_or(Err("new file read failed"))
                }
            } else {
                Err("new file count limit")
            };
            match result {
                Ok(d) => diff.push_str(&d),
                Err(reason) => diff.push_str(&format!(
                    "diff --git a/{rel} b/{rel}\nnew file mode 100644\n@@ -0,0 +0,0 @@ Content omitted ({reason})\n"
                )),
            }
            if diff.len() >= MAX_DIFF {
                truncated = true;
                break;
            }
        }
    }
    if diff.len() > MAX_DIFF {
        truncated = true;
        let mut cut = MAX_DIFF;
        while !diff.is_char_boundary(cut) {
            cut -= 1;
        }
        diff.truncate(cut);
    }
    let (mut files, files_cut) = crate::git_ops::file_states(dir).await?;
    // Only new files can be missing, and they are no part of what is staged.
    truncated |= files_cut && area != Area::Staged;
    let changed = files.len();
    if crate::settings::current().privacy.redact_secrets {
        diff = crate::board::redact::redact(&diff);
        // The path is also an operation identifier; do not expose it when masked
        // or turn a masked path into a potentially ambiguous file operation.
        files.retain(|f| crate::board::redact::redact(&f.path) == f.path);
    }
    Ok(Review {
        cwd: cwd.to_owned(),
        repo: true,
        branch,
        commit,
        diff,
        truncated,
        hidden: changed - files.len(),
        files,
    })
}

/// `GET /api/sessions/{provider}/{id}/diff[?area=unstaged|staged]`
pub async fn review_session(provider: &str, id: &str, area: Area) -> Result<Review, String> {
    let cwd = crate::remote::board_cwd(provider, id)
        .await
        .ok_or("not_found")?;
    review_dir_area(&cwd, area).await
}

// ── branch, pull request and CI checks (gh) ──────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Check {
    pub name: String,
    /// `pass` | `fail` | `pending` | `skipping` | `cancel`
    pub bucket: String,
    pub link: String,
    /// The Actions run id from the link, when it is one (for the failed log).
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub url: String,
    pub checks: Vec<Check>,
    /// It is merged or closed, and the branch has commits that are not in it: another one
    /// can be opened.
    pub new_commits: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GitStatus {
    pub branch: Option<String>,
    /// Commits ahead / behind the upstream branch.
    pub ahead: u32,
    pub behind: u32,
    /// The GitHub CLI is installed and signed in for this repository.
    pub gh: bool,
    pub pr: Option<PullRequest>,
}

pub(crate) async fn gh(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let bin = crate::platform::find_cli_binary("gh").ok_or("no_gh")?;
    gh_at(&bin, cwd, args).await
}

/// Drain a command pipe while retaining only a bounded prefix or suffix.
async fn capture_pipe(
    mut pipe: impl tokio::io::AsyncRead + Unpin,
    limit: usize,
    tail: bool,
) -> std::io::Result<(Vec<u8>, bool)> {
    use tokio::io::AsyncReadExt;
    let mut output = std::collections::VecDeque::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        if tail {
            let kept = n.min(limit);
            let over = (output.len() + n).saturating_sub(limit);
            truncated |= over > 0;
            output.drain(..over.min(output.len()));
            output.extend(&chunk[n - kept..n]);
        } else {
            let kept = n.min(limit.saturating_sub(output.len()));
            truncated |= kept < n;
            output.extend(&chunk[..kept]);
        }
    }
    Ok((output.into(), truncated))
}

/// How long a command that took too long may take to clean up.
#[cfg(unix)]
const STOP_WAIT: Duration = Duration::from_secs(3);

async fn capture_command(
    cmd: &mut tokio::process::Command,
    timeout: Duration,
    limit: usize,
    tail: bool,
    name: &str,
) -> Result<(std::process::Output, bool), String> {
    crate::sessions::prepare_process_tree(cmd);
    #[cfg(windows)]
    cmd.creation_flags(
        windows_sys::Win32::System::Threading::CREATE_SUSPENDED | crate::platform::NO_WINDOW,
    );
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("{name}: {e}"))?;
    #[cfg(unix)]
    let pid = child.id();
    #[cfg(windows)]
    let job = crate::terminal::resume_in_job(&child).map_err(|e| format!("{name}: {e}"))?;
    let stdout = child.stdout.take().ok_or("missing stdout")?;
    let stderr = child.stderr.take().ok_or("missing stderr")?;
    let error_limit = if tail { limit } else { 4096 };
    let result = tokio::time::timeout(timeout, async {
        tokio::try_join!(
            child.wait(),
            capture_pipe(stdout, limit, tail),
            capture_pipe(stderr, error_limit, tail)
        )
    })
    .await;
    if !matches!(result, Ok(Ok(_))) {
        // First asked to stop: Git then removes its lock files, which would block every
        // later command in the repository.
        #[cfg(unix)]
        if let Some(leader) = child.id() {
            use crate::sessions::owned::registry::signal;
            let asked = tokio::task::spawn_blocking(move || signal(leader, false, "TERM")).await;
            if matches!(asked, Ok(true)) {
                let _ = tokio::time::timeout(STOP_WAIT, child.wait()).await;
            }
        }
        #[cfg(unix)]
        if let Some(pid) = pid {
            crate::sessions::kill_process_tree(pid).await;
        }
        #[cfg(windows)]
        drop(job);
        let _ = child.kill().await;
    }
    let (status, (stdout, truncated), (stderr, _)) = result
        .map_err(|_| format!("{name}_timeout"))?
        .map_err(|e| format!("{name}: {e}"))?;
    Ok((
        std::process::Output {
            status,
            stdout,
            stderr,
        },
        truncated,
    ))
}

/// `gh` from a given path (tests use a stand-in).
pub(crate) async fn gh_at(bin: &Path, cwd: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.current_dir(cwd)
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let tail = args.starts_with(&["run", "view"]) && args.contains(&"--log-failed");
    let (out, truncated) =
        capture_command(&mut cmd, Duration::from_secs(20), 8 * MAX_DIFF, tail, "gh").await?;
    if truncated && !tail {
        return Err("gh_output_too_large".into());
    }
    // gh pr checks exits 1 for failed checks and 8 for pending checks, while
    // still emitting the requested JSON. Those are valid check results.
    let check_result = args.starts_with(&["pr", "checks"])
        && matches!(out.status.code(), Some(1 | 8))
        && serde_json::from_slice::<Vec<serde_json::Value>>(&out.stdout).is_ok();
    if !out.status.success() && !check_result {
        return Err(String::from_utf8_lossy(&out.stderr)
            .trim()
            .chars()
            .take(200)
            .collect());
    }
    Ok(out.stdout)
}

/// `…/actions/runs/123/job/456` → `123`.
pub fn run_id_of(link: &str) -> Option<String> {
    let rest = link.split("/actions/runs/").nth(1)?;
    let id: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!id.is_empty()).then_some(id)
}

async fn current_branch(dir: &Path) -> Option<String> {
    git(dir, &["symbolic-ref", "--short", "HEAD"])
        .await
        .ok()
        .map(|b| String::from_utf8_lossy(&b).trim().to_owned())
        .filter(|b| !b.is_empty() && b != "HEAD")
}

async fn branch_status(dir: &Path) -> GitStatus {
    let branch = current_branch(dir).await;
    let (ahead, behind) = git(
        dir,
        &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
    )
    .await
    .ok()
    .and_then(|o| {
        let t = String::from_utf8_lossy(&o).into_owned();
        let mut it = t.split_whitespace().map(|n| n.parse::<u32>().unwrap_or(0));
        Some((it.next()?, it.next()?))
    })
    .unwrap_or((0, 0));
    GitStatus {
        branch,
        ahead,
        behind,
        gh: false,
        pr: None,
    }
}

/// Whether `HEAD` has commits that are neither in its pull request nor already on the branch
/// that one went to (where a squashed one arrives as another commit).
async fn commits_after_pr(dir: &Path) -> bool {
    let fields = "headRefOid,baseRefName,commits";
    let Ok(raw) = gh(dir, &["pr", "view", "--json", fields]).await else {
        return false;
    };
    let pr: serde_json::Value = serde_json::from_slice(&raw).unwrap_or_default();
    let listed = pr["commits"].as_array().into_iter().flatten();
    let mut known: Vec<String> = listed
        .map(|commit| &commit["oid"])
        .chain([&pr["headRefOid"]])
        .filter_map(|oid| oid.as_str())
        .filter(|oid| !oid.is_empty() && oid.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
        .collect();
    if known.is_empty() {
        return false;
    }
    if let Some(base) = pr["baseRefName"].as_str() {
        let remotes = format!("refs/remotes/*/{base}");
        let refs = git(dir, &["for-each-ref", "--format=%(refname)", &remotes]).await;
        let refs = refs.unwrap_or_default();
        known.extend(String::from_utf8_lossy(&refs).lines().map(str::to_owned));
    }
    // Some of the pull request may never have been fetched ("Update branch" on GitHub).
    let mut args = vec!["rev-list", "--count", "--ignore-missing", "HEAD", "--not"];
    args.extend(known.iter().map(String::as_str));
    let count = git(dir, &args).await.unwrap_or_default();
    !matches!(String::from_utf8_lossy(&count).trim(), "" | "0")
}

pub async fn git_status_dir(cwd: &str) -> Result<GitStatus, String> {
    let dir = Path::new(cwd);
    let mut status = branch_status(dir).await;
    let Ok(raw) = gh(dir, &["pr", "view", "--json", "number,title,state,url"]).await else {
        status.gh = gh(dir, &["auth", "status"]).await.is_ok();
        return Ok(status);
    };
    status.gh = true;
    let v: serde_json::Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    let checks = gh(dir, &["pr", "checks", "--json", "name,bucket,link"])
        .await
        .ok()
        .and_then(|c| serde_json::from_slice::<Vec<serde_json::Value>>(&c).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|c| {
            let s = |k: &str| c.get(k).and_then(|x| x.as_str()).unwrap_or("").to_owned();
            let link = s("link");
            Check {
                name: crate::board::redact::summary(&s("name"), 80),
                bucket: s("bucket"),
                run_id: run_id_of(&link),
                link,
            }
        })
        .collect();
    let new_commits =
        v.get("state").and_then(|s| s.as_str()) != Some("OPEN") && commits_after_pr(dir).await;
    status.pr = Some(PullRequest {
        new_commits,
        number: v.get("number").and_then(|n| n.as_u64()).unwrap_or(0),
        title: crate::board::redact::summary(
            v.get("title").and_then(|t| t.as_str()).unwrap_or(""),
            120,
        ),
        state: v
            .get("state")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_owned(),
        url: v
            .get("url")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_owned(),
        checks,
    });
    Ok(status)
}

/// `GET /api/sessions/{provider}/{id}/git`
pub async fn git_status(provider: &str, id: &str, local: bool) -> Result<GitStatus, String> {
    let cwd = crate::remote::board_cwd(provider, id)
        .await
        .ok_or("not_found")?;
    if local {
        return Ok(branch_status(Path::new(&cwd)).await);
    }
    git_status_dir(&cwd).await
}

/// The end of a failed CI run's log (`gh run view <id> --log-failed`), redacted.
pub async fn failed_log(provider: &str, id: &str, run: &str) -> Result<String, String> {
    if run.is_empty() || run.len() > 20 || !run.bytes().all(|b| b.is_ascii_digit()) {
        return Err("bad_run".into());
    }
    let cwd = crate::remote::board_cwd(provider, id)
        .await
        .ok_or("not_found")?;
    let raw = gh(Path::new(&cwd), &["run", "view", run, "--log-failed"]).await?;
    let text = String::from_utf8_lossy(&raw);
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(150)..].join("\n");
    Ok(crate::board::redact::redact(&tail))
}

/// Commit everything in the session's folder (`git add -A` + `git commit -m`), or with
/// `staged_only` just what is staged. The repository's own hooks run as they would
/// for the user.
pub async fn commit(
    provider: &str,
    id: &str,
    message: &str,
    staged_only: bool,
    from: Option<(&str, &str)>,
) -> Result<String, String> {
    let msg = message.trim();
    if msg.is_empty() || msg.len() > 5000 {
        return Err("bad_message".into());
    }
    let cwd = crate::remote::board_cwd(provider, id)
        .await
        .ok_or("not_found")?;
    commit_at(Path::new(&cwd), msg, staged_only, from).await
}

async fn commit_at(
    dir: &Path,
    msg: &str,
    staged_only: bool,
    from: Option<(&str, &str)>,
) -> Result<String, String> {
    let _lock = crate::checkpoint::lock_for(&crate::git_ops::toplevel(dir).await?)
        .lock_owned()
        .await;
    if let Some((branch, commit)) = from
        && (current_branch(dir).await.unwrap_or_default() != branch
            || revision(dir, "HEAD").await.unwrap_or_default() != commit)
    {
        return Err("push_changed".into());
    }
    if staged_only {
        return commit_staged_dir(dir, msg).await;
    }
    commit_dir(dir, msg).await
}

/// Commit the index as it is. Something staged outside the session's folder would go
/// in too, so that is refused, as is an empty index.
pub(crate) async fn commit_staged_dir(dir: &Path, msg: &str) -> Result<String, String> {
    if operation_in_progress(dir).await?
        && !git(dir, &["rev-parse", "--show-prefix"])
            .await?
            .trim_ascii()
            .is_empty()
    {
        return Err("operation_in_progress".into());
    }
    let index = SavedIndex::read(dir).await?.copy()?;
    let index = Some(index.0.as_path());
    let (tree, _) = git_capped_index(dir, &["write-tree"], MAX_DIFF, index).await?;
    let tree = std::str::from_utf8(&tree)
        .map_err(|_| "invalid_tree")?
        .trim_end();
    git_capped_index(dir, &["read-tree", tree], MAX_DIFF, index).await?;
    let (inside, inside_truncated) = git_capped_index(
        dir,
        &[
            "diff",
            "--cached",
            "--ignore-submodules=none",
            "--no-renames",
            "--no-relative",
            "--name-only",
            "-z",
            "--",
            ".",
        ],
        MAX_DIFF,
        index,
    )
    .await?;
    let (all, all_truncated) = git_capped_index(
        dir,
        &[
            "diff",
            "--cached",
            "--ignore-submodules=none",
            "--no-renames",
            "--no-relative",
            "--name-only",
            "-z",
        ],
        MAX_DIFF,
        index,
    )
    .await?;
    if inside_truncated || all_truncated {
        return Err("git_output_too_large".into());
    }
    if all.is_empty() {
        return Err("nothing_staged".into());
    }
    if inside != all {
        return Err("staged_outside".into());
    }
    let before = revision(dir, "HEAD").await;
    if let Err(e) = git_plain_index(dir, &["commit", "-m", msg], index).await {
        committed_anyway(dir, before, msg, e).await?;
    }
    let head = git(dir, &["rev-parse", "--short", "HEAD"]).await?;
    let head = String::from_utf8_lossy(&head).trim().to_owned();
    if let Err(e) = reconcile_staged(dir, tree, &head).await {
        tracing::warn!("commit succeeded but the staged files could not be updated: {e}");
    }
    Ok(head)
}

/// Apply only the hook's edits, and only to entries still at the staged version.
async fn reconcile_staged(dir: &Path, tree: &str, head: &str) -> Result<(), String> {
    let top = crate::git_ops::toplevel(dir).await?;
    let names = [
        "diff",
        "--ignore-submodules=none",
        "--name-only",
        "--no-renames",
        "-z",
        tree,
    ];
    let changed = git(&top, &[&names[..], &[head, "--"]].concat()).await?;
    if changed.is_empty() {
        return Ok(());
    }
    let now = SavedIndex::read(&top).await?;
    let copy = now.copy()?;
    let index = Some(copy.0.as_path());
    let args = [&names[..], &["--cached", "--"]].concat();
    let (later, cut) = git_capped_index(&top, &args, MAX_DIFF, index).await?;
    if cut {
        return Err("git_output_too_large".into());
    }
    // A literal pathspec can still match a whole directory after a file/directory swap.
    fn parents(p: &[u8]) -> impl Iterator<Item = &[u8]> {
        memchr::memchr_iter(b'/', p).map(|i| &p[..i])
    }
    let later: std::collections::HashSet<_> = later.split(|b| *b == 0).collect();
    let dirs: std::collections::HashSet<_> = later.iter().flat_map(|p| parents(p)).collect();
    let mut paths = Vec::new();
    for p in changed.split(|b| *b == 0) {
        if !later.contains(p) && !dirs.contains(p) && !parents(p).any(|d| later.contains(d)) {
            paths.extend_from_slice(p);
            paths.push(0);
        }
    }
    if paths.is_empty() {
        return Ok(());
    }
    let args = [
        "--literal-pathspecs",
        "restore",
        "--staged",
        "--source",
        head,
        "--pathspec-from-file=-",
        "--pathspec-file-nul",
    ];
    crate::checkpoint::git(&top, &args, index, Some(paths), git_limit()).await?;
    let bytes = tokio::fs::read(&copy.0).await.map_err(|e| e.to_string())?;
    now.replace_if_unchanged(Some(bytes)).await;
    Ok(())
}

async fn commit_dir(dir: &Path, msg: &str) -> Result<String, String> {
    // A merge, cherry-pick, revert or rebase in progress cannot be committed in part
    // (`--only`): at the repository root it is concluded with everything; from a
    // subfolder it is refused before anything is staged.
    refuse_unresolved(dir).await?;
    let commit: &[&str] = if operation_in_progress(dir).await? {
        let prefix = git(dir, &["rev-parse", "--show-prefix"]).await?;
        if !prefix.trim_ascii().is_empty() {
            return Err("operation_in_progress".into());
        }
        &["commit", "-m", msg]
    } else {
        &["commit", "--only", "-m", msg, "--", "."]
    };
    let before = revision(dir, "HEAD").await;
    let staged = SavedIndex::read(dir).await?;
    // All or nothing, whatever the user's configuration says.
    let add = ["-c", "add.ignoreErrors=false", "add", "-A", "--", "."];
    // First on a copy: it tells what this adds to the index from anything another Git
    // command stages from here on.
    let everything = staged.after(dir, &add).await?;
    git_plain(dir, &add).await?;
    if let Err(e) = git_plain(dir, commit).await {
        if revision(dir, "HEAD").await == before {
            // A refused commit (a hook, say) must not leave everything staged.
            if staged.put_back(dir, everything).await {
                return Err(e);
            }
            return Err("still_staged".into());
        }
        // The commit exists: what the index held before it is out of date.
        committed_anyway(dir, before, msg, e).await?;
    }
    let head = git(dir, &["rev-parse", "--short", "HEAD"]).await?;
    Ok(String::from_utf8_lossy(&head).trim().to_owned())
}

/// Whether a commit that failed with `error` was made all the same: only a hook that runs
/// after it can have taken too long then. One with another message is somebody else's.
async fn committed_anyway(
    dir: &Path,
    before: Option<String>,
    msg: &str,
    error: String,
) -> Result<(), String> {
    if error != "git_timeout"
        || revision(dir, "HEAD").await == before
        || revision(dir, "HEAD^").await != before
    {
        return Err(error);
    }
    let made = git(dir, &["log", "-1", "--format=%B"]).await?;
    let subject = msg.trim().lines().next().unwrap_or_default().trim_end();
    if !same_subject(&String::from_utf8_lossy(&made), subject) {
        return Err(error);
    }
    tracing::warn!("a hook was still running after the commit and was stopped");
    Ok(())
}

/// Whether the message `made` is the one with `subject`, as a hook may have changed it: with
/// something in front of it, or lines around it.
fn same_subject(made: &str, subject: &str) -> bool {
    let mut lines = made.trim().lines().map(str::trim_end);
    let first = lines.clone().next().unwrap_or_default();
    first
        .strip_suffix(subject)
        .is_some_and(|before| !before.ends_with(char::is_alphanumeric))
        || lines.any(|l| l == subject)
}

/// The commit `name` stands for, `None` when there is none (yet).
async fn revision(dir: &Path, name: &str) -> Option<String> {
    let out = git(dir, &["rev-parse", "--verify", "--quiet", name]).await;
    Some(String::from_utf8_lossy(&out.ok()?).trim().to_owned())
}

/// Move `from` over `to`. On Windows a scanner or an editor that holds `to` for a moment
/// refuses that.
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = if cfg!(windows) { 10 } else { 1 };
    loop {
        tries -= 1;
        match std::fs::rename(from, to) {
            Err(_) if tries > 0 => std::thread::sleep(Duration::from_millis(50)),
            done => return done,
        }
    }
}

/// The index at one moment.
struct SavedIndex {
    path: PathBuf,
    bytes: Option<Vec<u8>>,
}

impl SavedIndex {
    async fn read(dir: &Path) -> Result<Self, String> {
        let path = git(dir, &["rev-parse", "--git-path", "index"]).await?;
        let path = dir.join(String::from_utf8_lossy(&path).trim_end_matches(['\r', '\n']));
        let bytes = match tokio::fs::read(&path).await {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        Ok(Self { path, bytes })
    }

    fn copy(&self) -> Result<crate::checkpoint::TempIndex, String> {
        match &self.bytes {
            Some(bytes) => crate::checkpoint::TempIndex::holding(bytes),
            None => Ok(crate::checkpoint::TempIndex::new()),
        }
        .map_err(|e| e.to_string())
    }

    /// This index after a Git command; the one in use is not touched.
    async fn after(&self, dir: &Path, args: &[&str]) -> Result<Self, String> {
        let copy = self.copy()?;
        git_plain_index(dir, args, Some(&copy.0)).await?;
        Ok(Self {
            path: self.path.clone(),
            bytes: std::fs::read(&copy.0).ok(),
        })
    }

    /// The tree this index would commit.
    async fn tree(&self, dir: &Path) -> Option<Vec<u8>> {
        // On a copy: Git also writes to the index it reads.
        let copy = crate::checkpoint::TempIndex::holding(self.bytes.as_ref()?).ok()?;
        git_plain_index(dir, &["write-tree"], Some(&copy.0))
            .await
            .ok()
    }

    /// Put this index back while the one in use still stages what `ours` does. Replaced the
    /// way Git does it, through the lock file: an index another Git command changed
    /// meanwhile, or is writing right now, is left alone. `false`: everything may still be
    /// staged.
    async fn put_back(self, dir: &Path, ours: Self) -> bool {
        let Ok(now) = Self::read(dir).await else {
            return false;
        };
        // A commit that got as far as its hooks may have written the same content anew.
        if now.bytes != ours.bytes {
            let tree = now.tree(dir).await;
            if tree.is_none() || tree != ours.tree(dir).await {
                tracing::warn!("the index changed during a failed commit and was left as it is");
                return true;
            }
        }
        now.replace_if_unchanged(self.bytes).await
    }

    async fn replace_if_unchanged(self, bytes: Option<Vec<u8>>) -> bool {
        let restored = tokio::task::spawn_blocking(move || {
            use std::io::Write;
            let mut lock = self.path.clone().into_os_string();
            lock.push(".lock");
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock)?;
            let written = std::fs::read(&self.path).and_then(|current| {
                if Some(current) != self.bytes {
                    return Err(std::io::Error::other("the index changed"));
                }
                file.write_all(bytes.as_deref().unwrap_or_default())?;
                file.sync_all()
            });
            drop(file);
            if written.is_ok() && bytes.is_none() {
                // There was no index yet.
                let removed = std::fs::remove_file(&self.path);
                return std::fs::remove_file(&lock).and(removed);
            }
            written
                .and_then(|()| replace_file(Path::new(&lock), &self.path))
                .inspect_err(|_| {
                    let _ = std::fs::remove_file(&lock);
                })
        })
        .await;
        let done = matches!(restored, Ok(Ok(())));
        if !done {
            tracing::warn!("the staged files could not be updated");
        }
        done
    }
}

/// Largest conflicted file searched for markers; a larger one has to be staged by the user.
const MAX_CONFLICT_BYTES: u64 = 4 * 1024 * 1024;

/// Whether a conflicted file still has markers (`size` characters long, or the usual 7),
/// or cannot be told: not a regular file, too large, or not text. A line of seven `=` can
/// also underline a heading: staging that file says it is meant.
fn still_conflicted(path: &Path, size: usize) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return true;
    };
    if !meta.is_file() || meta.len() > MAX_CONFLICT_BYTES {
        return true;
    }
    let mut text = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|f| f.take(MAX_CONFLICT_BYTES + 1).read_to_end(&mut text));
    if read.is_err() || text.len() as u64 > MAX_CONFLICT_BYTES || text.contains(&0) {
        return true;
    }
    // Shorter than now expected, the attribute having changed: all three of one length.
    let short = |mark: u8| -> std::collections::HashSet<usize> {
        text.split(|b| *b == b'\n')
            .filter_map(|line| {
                let run = line.iter().take_while(|b| **b == mark).count();
                let ends = match line.get(run) {
                    None | Some(b'\r') => true,
                    Some(b' ') => mark != b'=',
                    _ => false,
                };
                ((2..7).contains(&run) && ends).then_some(run)
            })
            .collect()
    };
    let (ours, middle, theirs) = (short(b'<'), short(b'='), short(b'>'));
    if ours
        .iter()
        .any(|n| middle.contains(n) && theirs.contains(n))
    {
        return true;
    }
    text.split(|b| *b == b'\n').any(|line| {
        b"<>|=".iter().any(|mark| {
            let run = line.iter().take_while(|b| *b == mark).count();
            // Any longer run at a side's end counts: the attribute may have changed since.
            (run == size || run == 7 || (run > 7 && *mark != b'='))
                && match line.get(run) {
                    None | Some(b'\r') => true,
                    Some(b' ') => *mark != b'=',
                    _ => false,
                }
        })
    })
}

/// The `conflict-marker-size` attribute of each path (7 unless set), 0 for one whose
/// `merge` attribute (or `merge.default`) may leave a conflict without any marker.
async fn marker_sizes(
    top: &Path,
    paths: &[String],
) -> Result<std::collections::HashMap<String, usize>, String> {
    let mut sizes = std::collections::HashMap::new();
    let marks = |driver: &str| matches!(driver, "text" | "union");
    let default = config_get(top, "merge.default").await;
    let default_marks = default.as_deref().is_none_or(marks);
    for part in paths.chunks(100) {
        let mut args = vec!["check-attr", "-z", "conflict-marker-size", "merge", "--"];
        args.extend(part.iter().map(String::as_str));
        let out = git(top, &args).await?;
        // `<path> NUL <attribute> NUL <value> NUL`
        let fields: Vec<_> = out.split(|b| *b == 0).collect();
        for row in fields.as_chunks::<3>().0 {
            let path = String::from_utf8_lossy(row[0]).into_owned();
            let value = String::from_utf8_lossy(row[2]);
            if row[1] == b"merge" {
                let marked = match value.as_ref() {
                    "unspecified" => default_marks,
                    "set" => true,
                    driver => marks(driver),
                };
                if !marked {
                    sizes.insert(path, 0);
                }
            } else if let Ok(size) = value.parse() {
                sizes.entry(path).or_insert(size);
            }
        }
    }
    Ok(sizes)
}

/// `git add -A` marks every conflict as resolved. Refuse while a file still has conflict
/// markers, or when only the user can say whether it is resolved (one side deleted it, or
/// it is not text, or it is still exactly our side): staging that file says so.
async fn refuse_unresolved(dir: &Path) -> Result<(), String> {
    let listed = git(dir, &["ls-files", "-u", "-z", "--full-name", "--", "."]).await?;
    let top = crate::git_ops::toplevel(dir).await?;
    // `<mode> <object> <stage>\t<path>`, one per side.
    let mut sides: std::collections::BTreeMap<String, Vec<u8>> = Default::default();
    let mut ours = std::collections::BTreeMap::new();
    for row in listed.split(|b| *b == 0).filter(|row| !row.is_empty()) {
        let row = String::from_utf8_lossy(row);
        if let Some((info, path)) = row.split_once('\t') {
            let stage = info.bytes().last().unwrap_or_default();
            sides.entry(path.to_owned()).or_default().push(stage);
            if stage == b'2' {
                let object = info.split(' ').nth(1).unwrap_or_default();
                ours.insert(path.to_owned(), object.to_owned());
            }
        }
    }
    if sides.is_empty() {
        return Ok(());
    }
    let sizes = marker_sizes(&top, &sides.keys().cloned().collect::<Vec<_>>()).await?;
    let folder = top.clone();
    let (mut open, plain): (Vec<String>, Vec<String>) = tokio::task::spawn_blocking(move || {
        let open = |path: &str, stages: &[u8]| {
            let both = stages.contains(&b'2') && stages.contains(&b'3');
            let size = sizes.get(path).copied().unwrap_or(7);
            !both || size == 0 || still_conflicted(&folder.join(path), size)
        };
        let paths = sides
            .into_iter()
            .map(|(path, stages)| (open(&path, &stages), path));
        let (open, plain): (Vec<_>, Vec<_>) = paths.partition(|(open, _)| *open);
        let names = |list: Vec<(bool, String)>| list.into_iter().map(|(_, path)| path).collect();
        (names(open), names(plain))
    })
    .await
    .map_err(|e| e.to_string())?;
    // Git leaves our side as it was where it cannot write markers (the other side is
    // binary, say): adding it would drop theirs without a word.
    for path in plain {
        let now = git(&top, &["hash-object", "--", &path]).await?;
        if ours.get(&path).map(String::as_bytes) == Some(now.trim_ascii()) {
            open.push(path);
        }
    }
    if open.is_empty() {
        return Ok(());
    }
    let more = open.len().saturating_sub(5);
    let mut names = open[..open.len() - more].join(", ");
    if more > 0 {
        names.push_str(&format!(" (+{more})"));
    }
    Err(format!(
        "Conflicts are not resolved yet: {names}. Resolve and stage these files, then commit."
    ))
}

/// A merge, cherry-pick, revert or rebase is waiting to be concluded.
async fn operation_in_progress(dir: &Path) -> Result<bool, String> {
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
        "rebase-merge",
        "rebase-apply",
    ] {
        // Relative to `dir` (or absolute, which `join` keeps).
        let path = git(dir, &["rev-parse", "--git-path", name]).await?;
        let path = String::from_utf8_lossy(&path);
        if dir.join(path.trim_end_matches(['\r', '\n'])).exists() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What a push would send, and where: shown to the user, and sent back to confirm it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PushTarget {
    pub branch: String,
    pub commit: String,
    pub remote: String,
    /// Where `remote` pushes to, without a user name or password.
    pub url: String,
    /// The branch on the remote (`refs/heads/…`).
    pub target: String,
}

/// What pushing the current branch would do now. Nothing is sent.
pub async fn push_target(provider: &str, id: &str) -> Result<PushTarget, String> {
    let cwd = crate::remote::board_cwd(provider, id)
        .await
        .ok_or("not_found")?;
    Ok(resolve_push(Path::new(&cwd)).await?.0)
}

/// Push what the user confirmed (sets the upstream the first time).
pub async fn push(provider: &str, id: &str, confirmed: &PushTarget) -> Result<(), String> {
    let cwd = crate::remote::board_cwd(provider, id)
        .await
        .ok_or("not_found")?;
    push_confirmed(Path::new(&cwd), confirmed).await
}

async fn push_confirmed(dir: &Path, confirmed: &PushTarget) -> Result<(), String> {
    let (now, remote, has_upstream) = resolve_push(dir).await?;
    if now != *confirmed {
        return Err("push_changed".into());
    }
    // The commit itself, not the branch: that may move on while this runs. The remote goes
    // by name: its address may hold a login, which has no place in a process list, and
    // who can change this repository's configuration can also run hooks in it.
    let refspec = format!("{}:{}", now.commit, now.target);
    let push = [
        "push",
        "--porcelain",
        "--no-follow-tags",
        "--",
        &remote,
        &refspec,
    ];
    // A hook may print more than is kept: the push goes on all the same, and how it ended
    // comes last.
    let (out, _) = run_plain(dir, &push, None, true).await?;
    if !out.status.success() {
        return Err(push_refusal(&out));
    }
    if !has_upstream {
        // What `--set-upstream` writes; that needs a branch to push from.
        for (key, value) in [("remote", &remote), ("merge", &now.target)] {
            let key = format!("branch.{}.{key}", now.branch);
            // The push itself went well: the next one sets this again.
            if let Err(error) = git_plain(dir, &["config", &key, value]).await {
                tracing::warn!(%error, "pushed, but could not remember the upstream");
                break;
            }
        }
    }
    Ok(())
}

/// Why a push failed. A refusal is `<code>; git: <what Git and the server said>`, which the
/// app has a sentence for; anything else (no network, no login) stays Git's own text.
fn push_refusal(out: &std::process::Output) -> String {
    let stdout = printed(&out.stdout);
    let stderr = printed(&out.stderr);
    let summary = stdout.lines().find_map(|line| {
        let mut fields = line.strip_prefix("!\t")?.split('\t');
        fields.nth(1)
    });
    if let Some(summary) = summary {
        // What the server printed: its rule, and often where to read more. Git writes out the
        // escape character of what it does not take for a colour (`tput sgr0`).
        let server = stderr.replace("^[(B", "");
        let rule = server
            .lines()
            .filter_map(|line| line.strip_prefix("remote:"))
            .map(|line| line.strip_prefix(' ').unwrap_or(line))
            .filter(|line| !line.is_empty());
        return rejected([summary].into_iter().chain(rule), summary);
    }
    let said: Vec<_> = stderr
        .lines()
        .filter(|line| !line.starts_with("error: failed to push some refs"))
        .collect();
    // Without a line for the branch and without a fatal error of its own, Git was stopped
    // by the `pre-push` hook of this repository.
    let hook = out.status.code() == Some(1) && !said.iter().any(|line| line.starts_with("fatal:"));
    // Masked before it is cut: half a secret would not be recognized.
    let mask = |text: &str| crate::board::redact::redact(text).trim().to_owned();
    let said = mask(&said.join("\n"));
    if !hook {
        return match said.is_empty() {
            true => "git push failed".into(),
            false => shortened(&said, MAX_SAID / 2, MAX_SAID / 2),
        };
    }
    // A hook runs tests: what failed comes last, on one stream or the other.
    let shown = mask(&stdout);
    let room = |other: &str| (MAX_SAID - other.chars().count().min(MAX_SAID)).max(MAX_SAID / 2);
    let parts = [
        shortened(&shown, 0, room(&said)),
        shortened(&said, 0, room(&shown)),
    ];
    let text = parts.join("\n");
    format!("push_hook; git: {}", text.trim())
}

/// How much of what a hook or a server printed is shown (characters).
const MAX_SAID: usize = 2000;

/// What a program printed, as a terminal would leave it: without escape sequences, and only
/// the last state of a progress line. Lines keep their indentation.
fn printed(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines = text.lines().map(|line| {
        let line = line.trim_end_matches('\r');
        let line = line.rsplit('\r').next().unwrap_or_default();
        crate::board::redact::plain(line).trim_end().to_owned()
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The first `start` and last `end` characters of a text longer than both.
fn shortened(text: &str, start: usize, end: usize) -> String {
    let count = text.chars().count();
    if count <= start + end {
        return text.to_owned();
    }
    let first: String = text.chars().take(start).collect();
    let last: String = text.chars().skip(count - end).collect();
    format!("{first}\n…\n{last}").trim().to_owned()
}

/// The error for a branch that Git reported as `summary`, one of `[rejected] (fetch first)`,
/// `[remote rejected] (pre-receive hook declined)` and the like.
fn rejected<'a>(said: impl Iterator<Item = &'a str>, summary: &str) -> String {
    let behind = ["fetch first", "non-fast-forward"];
    let code = if behind.iter().any(|reason| summary.contains(reason)) {
        "push_behind"
    } else {
        "push_refused"
    };
    let said = said.collect::<Vec<_>>().join("\n");
    let said = crate::board::redact::redact(&said);
    let said = shortened(said.trim(), MAX_SAID / 2, MAX_SAID / 2);
    format!("{code}; git: {said}")
}

/// A remote's address as shown to the user: `https://user:token@host/…` keeps its secret.
/// Over SSH the user is part of where a push goes; only a password is left out.
fn without_login(url: &str) -> String {
    if let Some((scheme, rest)) = url.split_once("://") {
        let host = rest.split('/').next().unwrap_or_default();
        if let Some((login, bare)) = host.rsplit_once('@') {
            if scheme.to_ascii_lowercase().contains("ssh") {
                let user = login.split(':').next().unwrap_or_default();
                return format!("{scheme}://{user}@{bare}{}", &rest[host.len()..]);
            }
            return format!("{scheme}://{bare}{}", &rest[host.len()..]);
        }
    }
    url.to_owned()
}

#[cfg(test)]
async fn push_dir(dir: &Path) -> Result<(), String> {
    let (target, ..) = resolve_push(dir).await?;
    push_confirmed(dir, &target).await
}

/// The target of a push now, the remote as Git needs it (an address may hold a login, which
/// is not for showing), and whether the branch has an upstream.
async fn resolve_push(dir: &Path) -> Result<(PushTarget, String, bool), String> {
    // Resolve the current branch's own mapping. A bare `git push` could also
    // publish siblings via push.default=matching or additional push refspecs.
    let head = git(dir, &["symbolic-ref", "--quiet", "HEAD"]).await?;
    let head = std::str::from_utf8(&head)
        .map_err(|_| "invalid_branch")?
        .trim_end();
    let fields = git(
        dir,
        &["for-each-ref", "--format=%(push:remotename)%00", head],
    )
    .await?;
    let remote = std::str::from_utf8(&fields)
        .ok()
        .and_then(|s| s.trim_end().split_once('\0'))
        .map(|(remote, _)| remote)
        .ok_or("no_push_target")?;
    let branch = head.strip_prefix("refs/heads/").ok_or("invalid_branch")?;
    // An upstream is configured even when no fetch refspec maps it (a single-branch
    // clone): `%(upstream)` is empty then, and it must not be replaced.
    let has_upstream = config_get(dir, &format!("branch.{branch}.merge"))
        .await
        .is_some();
    let remotes;
    let remote = if remote.is_empty() {
        remotes = git(dir, &["remote"]).await?;
        let names = std::str::from_utf8(&remotes).map_err(|_| "invalid_push_target")?;
        match (names.lines().next(), names.lines().nth(1)) {
            (Some(only), None) => only,
            _ if names.lines().any(|n| n == "origin") => "origin",
            _ => return Err("no_push_target".into()),
        }
    } else {
        remote
    };
    // Let Git resolve refspecs and apply push.default safety checks (including
    // differently named upstreams and matching branches absent on the remote).
    let dry_run = [
        "-c",
        "push.autoSetupRemote=true",
        "push",
        "--dry-run",
        "--no-verify",
        "--no-follow-tags",
        "--porcelain",
        "--",
        remote,
    ];
    let first = pushed_ref(dir, &dry_run, head).await;
    // Git before 2.37 ignores `push.autoSetupRemote`: a branch without an upstream
    // then has no target (or the dry run fails). Name it, as that setting would:
    // the same branch name on the remote.
    let unnamed = !matches!(first, Ok(Some(_)));
    let target = if unnamed
        && !has_upstream
        && config_get(dir, &format!("remote.{remote}.push"))
            .await
            .is_none()
        && matches!(
            config_get(dir, "push.default").await.as_deref(),
            None | Some("simple" | "current" | "upstream")
        ) {
        let mut named = dry_run[2..].to_vec();
        named.push(head);
        pushed_ref(dir, &named, head).await?
    } else {
        first?
    };
    let (refspec, reached) = target.ok_or("no_push_target")?;
    let (_, target) = refspec.split_once(':').ok_or("no_push_target")?;
    // A branch may also name an address instead of a remote; `url.*.pushInsteadOf` can
    // still send that elsewhere, so it is where the dry run went.
    let urls = git(dir, &["remote", "get-url", "--push", "--all", remote]).await;
    let urls = urls.map_or(reached, |out| {
        String::from_utf8_lossy(&out).trim().to_owned()
    });
    if urls.is_empty() {
        return Err("no_push_target".into());
    }
    let urls: Vec<_> = urls.lines().map(without_login).collect();
    let target = PushTarget {
        branch: branch.to_owned(),
        commit: revision(dir, head).await.ok_or("no_push_target")?,
        remote: without_login(remote),
        url: urls.join(", "),
        target: target.to_owned(),
    };
    Ok((target, remote.to_owned(), has_upstream))
}

/// The refspec a dry run would push the branch `head` with. Only that branch's
/// line counts: another branch that a `matching` push would reject does not stop
/// it, while a rejection of this branch is reported.
/// Also the address Git said it goes to.
async fn pushed_ref(
    dir: &Path,
    dry_run: &[&str],
    head: &str,
) -> Result<Option<(String, String)>, String> {
    let (ok, stdout, stderr) = git_output(dir, dry_run).await?;
    let text = String::from_utf8_lossy(&stdout);
    let mut targets = text.lines().filter_map(|line| {
        let mut fields = line.split('\t');
        let flag = fields.next()?;
        let refs = fields.next()?;
        let (src, dst) = refs.split_once(':')?;
        (src == head && dst.starts_with("refs/heads/")).then(|| (flag, refs, fields.next()))
    });
    let found = targets.next();
    if targets.next().is_some() {
        return Err("ambiguous_push_target".into());
    }
    match found {
        Some(("!", _, summary)) => {
            let summary = summary.unwrap_or("rejected");
            Err(rejected([summary].into_iter(), summary))
        }
        Some((_, refs, _)) => {
            let to = text.lines().find_map(|line| line.strip_prefix("To "));
            Ok(Some((refs.to_owned(), to.unwrap_or_default().to_owned())))
        }
        // No line for this branch: nothing to push to, or Git stopped before any.
        None if ok => Ok(None),
        None => Err(stderr),
    }
}

/// `git config --get`, `None` when unset.
async fn config_get(dir: &Path, key: &str) -> Option<String> {
    let value = git(dir, &["config", "--get", key]).await.ok()?;
    let value = String::from_utf8_lossy(&value).trim_end().to_owned();
    (!value.is_empty()).then_some(value)
}

/// Run git; whether it succeeded, its output and (capped) error text.
async fn git_output(dir: &Path, args: &[&str]) -> Result<(bool, Vec<u8>, String), String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let (out, truncated) =
        capture_command(&mut cmd, Duration::from_secs(120), MAX_DIFF, false, "git").await?;
    if truncated {
        return Err("git_output_too_large".into());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let err = if err.trim().is_empty() {
        String::from_utf8_lossy(&out.stdout)
    } else {
        err
    };
    let err: String = err.trim().chars().take(300).collect();
    Ok((out.status.success(), out.stdout, err))
}

/// Open a pull request for the current branch with `gh`. `from`: the branch and commit the
/// user confirmed.
pub async fn create_pr(
    provider: &str,
    id: &str,
    from: Option<(&str, &str)>,
    title: &str,
    body: &str,
) -> Result<String, String> {
    let title = title.trim();
    if title.is_empty() || title.len() > 300 || body.len() > 20_000 {
        return Err("bad_title".into());
    }
    let cwd = crate::remote::board_cwd(provider, id)
        .await
        .ok_or("not_found")?;
    if let Some((branch, commit)) = from {
        let dir = Path::new(&cwd);
        let named = revision(dir, &format!("refs/heads/{branch}")).await;
        let head = git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
        if String::from_utf8_lossy(&head).trim() != branch || named.as_deref() != Some(commit) {
            return Err("push_changed".into());
        }
    }
    let bin = crate::platform::find_cli_binary("gh").ok_or("no_gh")?;
    create_pr_at(&bin, Path::new(&cwd), title, body).await
}

pub(crate) async fn create_pr_at(
    bin: &Path,
    dir: &Path,
    title: &str,
    body: &str,
) -> Result<String, String> {
    let out = gh_at(
        bin,
        dir,
        &["pr", "create", "--title", title, "--body", body],
    )
    .await?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .last()
        .unwrap_or("")
        .trim()
        .to_owned())
}

/// Git as the user runs it (hooks on), for commit and push.
pub(crate) async fn git_plain(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    git_plain_index(dir, args, None).await
}

/// How long one Git command may take (hooks and the network included).
fn git_limit() -> Duration {
    #[cfg(test)]
    if let Some(limit) = GIT_LIMIT.with(std::cell::Cell::get) {
        return limit;
    }
    Duration::from_secs(120)
}

#[cfg(test)]
thread_local! {
    static GIT_LIMIT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

async fn git_plain_index(
    dir: &Path,
    args: &[&str],
    index: Option<&Path>,
) -> Result<Vec<u8>, String> {
    // A successful commit/push remains successful even when its hook printed
    // more than the retained output limit; drain instead of killing the command.
    let (out, _) = run_plain(dir, args, index, false).await?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let outp = String::from_utf8_lossy(&out.stdout);
        let text = if err.trim().is_empty() { outp } else { err };
        return Err(text.trim().chars().take(300).collect());
    }
    Ok(out.stdout)
}

/// What Git answered (with `tail` the end of it, if it is too long), and whether more than the
/// limit was left out of it.
async fn run_plain(
    dir: &Path,
    args: &[&str],
    index: Option<&Path>,
    tail: bool,
) -> Result<(std::process::Output, bool), String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    capture_command(&mut cmd, git_limit(), MAX_DIFF, tail, "git").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn command_capture_keeps_only_the_requested_prefix_or_tail() {
        let input = b"0123456789";
        assert_eq!(
            capture_pipe(input.as_slice(), 4, false).await.unwrap(),
            (b"0123".to_vec(), true)
        );
        assert_eq!(
            capture_pipe(input.as_slice(), 4, true).await.unwrap(),
            (b"6789".to_vec(), true)
        );
        assert_eq!(
            capture_pipe(input.as_slice(), 10, true).await.unwrap(),
            (input.to_vec(), false)
        );
    }

    fn run(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn run_ids_come_from_actions_links() {
        assert_eq!(
            run_id_of("https://github.com/o/r/actions/runs/123456/job/789").as_deref(),
            Some("123456")
        );
        assert_eq!(run_id_of("https://ci.example/build/1"), None);
    }

    #[tokio::test]
    async fn commit_preserves_sibling_index_and_push_uses_configured_remote() {
        let dir = std::env::temp_dir().join(format!("seeagents-git-{}", uuid::Uuid::new_v4()));
        let repo = dir.join("repo");
        std::fs::create_dir_all(repo.join("A")).unwrap();
        std::fs::create_dir_all(repo.join("B")).unwrap();
        run(&repo, &["init", "-q", "-b", "topic"]);
        run(&repo, &["config", "user.name", "test"]);
        run(&repo, &["config", "user.email", "test@invalid"]);
        run(&repo, &["config", "commit.gpgSign", "false"]);
        run(&repo, &["config", "core.hooksPath", ".git/no-hooks"]);
        for f in ["A/changed", "A/removed", "B/keep"] {
            std::fs::write(repo.join(f), "old").unwrap();
        }
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-qm", "base"]);
        std::fs::write(repo.join("A/changed"), "changed").unwrap();
        std::fs::write(repo.join("A/new"), "new").unwrap();
        std::fs::remove_file(repo.join("A/removed")).unwrap();
        std::fs::write(repo.join("B/keep"), "staged").unwrap();
        run(&repo, &["add", "B"]);
        commit_dir(&repo.join("A"), "reviewed").await.unwrap();
        assert_eq!(
            git(&repo, &["diff", "--cached", "--name-only"])
                .await
                .unwrap(),
            b"B/keep\n"
        );
        assert_eq!(
            git(&repo, &["diff", "--name-only", "HEAD~1", "HEAD"])
                .await
                .unwrap(),
            b"A/changed\nA/new\nA/removed\n"
        );
        for remote in ["origin", "fork"] {
            let path = dir.join(remote);
            std::fs::create_dir_all(&path).unwrap();
            run(&path, &["init", "-q", "--bare"]);
            run(&repo, &["remote", "add", remote, path.to_str().unwrap()]);
        }
        run(&repo, &["config", "branch.topic.pushRemote", "fork"]);
        run(&repo, &["config", "push.default", "simple"]);
        push_dir(&repo).await.unwrap();
        assert_eq!(
            git(&repo, &["rev-parse", "--abbrev-ref", "@{u}"])
                .await
                .unwrap(),
            b"fork/topic\n"
        );
        let status = branch_status(&repo).await;
        assert_eq!(status.branch.as_deref(), Some("topic"));
        assert_eq!((status.ahead, status.behind), (0, 0));
        run(&repo, &["config", "push.default", "nothing"]);
        assert!(push_dir(&repo).await.is_err());
        run(&repo, &["config", "push.default", "simple"]);
        run(&repo, &["config", "branch.topic.merge", "refs/heads/other"]);
        assert!(push_dir(&repo).await.is_err());
        assert!(
            git(
                &dir.join("fork"),
                &["rev-parse", "--verify", "refs/heads/other"]
            )
            .await
            .is_err()
        );
        run(&repo, &["config", "branch.topic.merge", "refs/heads/topic"]);
        run(&repo, &["switch", "-c", "local-only"]);
        run(&repo, &["config", "branch.local-only.pushRemote", "fork"]);
        run(&repo, &["config", "push.default", "matching"]);
        assert!(push_dir(&repo).await.is_err());
        assert!(
            git(
                &dir.join("fork"),
                &["rev-parse", "--verify", "refs/heads/local-only"]
            )
            .await
            .is_err()
        );
        run(&repo, &["switch", "topic"]);
        // An explicit push refspec can name a different remote branch.
        run(
            &repo,
            &[
                "config",
                "remote.fork.push",
                "refs/heads/topic:refs/heads/renamed",
            ],
        );
        run(
            &repo,
            &[
                "config",
                "--add",
                "remote.fork.push",
                "refs/heads/local-only:refs/heads/unreviewed",
            ],
        );
        push_dir(&repo).await.unwrap();
        assert!(
            git(
                &dir.join("fork"),
                &["rev-parse", "--verify", "refs/heads/renamed"]
            )
            .await
            .is_ok()
        );
        assert!(
            git(
                &dir.join("fork"),
                &["rev-parse", "--verify", "refs/heads/unreviewed"]
            )
            .await
            .is_err()
        );
        assert_eq!(
            git(&repo, &["rev-parse", "--abbrev-ref", "@{u}"])
                .await
                .unwrap(),
            b"fork/topic\n"
        );
        assert!(
            git(
                &dir.join("origin"),
                &["rev-parse", "--verify", "refs/heads/topic"]
            )
            .await
            .is_err()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn test_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        run(dir, &["init", "-q", "-b", "main"]);
        run(dir, &["config", "user.name", "test"]);
        run(dir, &["config", "user.email", "test@invalid"]);
        run(dir, &["config", "commit.gpgSign", "false"]);
        run(dir, &["config", "core.hooksPath", ".git/no-hooks"]);
    }

    fn ignored_submodule(dir: &Path, path: &str) {
        test_repo(dir);
        let module = dir.join(path);
        test_repo(&module);
        run(&module, &["commit", "--allow-empty", "-qm", "one"]);
        std::fs::write(
            dir.join(".gitmodules"),
            format!("[submodule \"vendor\"]\npath = {path}\nignore = all\n"),
        )
        .unwrap();
        run(dir, &["add", ".gitmodules", path]);
        run(dir, &["commit", "-qm", "base"]);
        run(&module, &["commit", "--allow-empty", "-qm", "two"]);
        run(dir, &["add", "-f", path]);
    }

    #[tokio::test]
    async fn ignored_submodule_outside_a_staged_commit_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        ignored_submodule(dir, "vendor");
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("one"), "inside").unwrap();
        run(dir, &["add", "sub"]);
        assert_eq!(
            commit_staged_dir(&sub, "inside").await.unwrap_err(),
            "staged_outside"
        );
    }

    #[tokio::test]
    async fn ignored_submodule_inside_a_staged_commit_is_included() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        ignored_submodule(dir, "sub/vendor");
        commit_staged_dir(&dir.join("sub"), "inside").await.unwrap();
        assert_eq!(
            revision(dir, "HEAD:sub/vendor").await.unwrap(),
            revision(&dir.join("sub/vendor"), "HEAD").await.unwrap()
        );
    }

    #[tokio::test]
    async fn ignored_submodule_reconciliation_keeps_later_staging() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        ignored_submodule(dir, "vendor");
        let staged = SavedIndex::read(dir)
            .await
            .unwrap()
            .tree(dir)
            .await
            .unwrap();
        let staged = std::str::from_utf8(&staged).unwrap().trim();
        reconcile_staged(dir, staged, "HEAD").await.unwrap();
        let original = revision(dir, "HEAD:vendor").await.unwrap();
        assert_eq!(revision(dir, ":vendor").await.unwrap(), original);
        run(
            &dir.join("vendor"),
            &["commit", "--allow-empty", "-qm", "three"],
        );
        run(dir, &["add", "-f", "vendor"]);
        let later = revision(dir, ":vendor").await.unwrap();
        assert_ne!(later, original);
        reconcile_staged(dir, staged, "HEAD").await.unwrap();
        assert_eq!(revision(dir, ":vendor").await.unwrap(), later);
    }

    #[tokio::test]
    async fn ignored_submodule_is_rechecked_before_discard() {
        use crate::git_ops::{Action, files_dir};
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        ignored_submodule(dir, "vendor");
        run(dir, &["restore", "--staged", "vendor"]);
        let result = files_dir(dir, Action::Discard, &["vendor".into()], Some(dir)).await;
        assert_eq!(result.err().as_deref(), Some("unsupported_discard_path"));
        // Restoring a missing path must not check out the submodule or move its HEAD.
        run(dir, &["submodule", "absorbgitdirs", "vendor"]);
        run(dir, &["config", "submodule.vendor.active", "true"]);
        run(dir, &["config", "submodule.recurse", "true"]);
        std::fs::rename(dir.join("vendor"), dir.join("kept")).unwrap();
        let head = || std::fs::read(dir.join(".git/modules/vendor/HEAD")).unwrap();
        let before = head();
        files_dir(dir, Action::Discard, &["vendor".into()], Some(dir))
            .await
            .unwrap();
        assert!(!dir.join("vendor/.git").exists());
        assert_eq!(head(), before);
    }

    #[tokio::test]
    async fn commit_checks_the_reviewed_branch_and_head_before_staging() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        test_repo(dir);
        let review = || review_dir(dir.to_str().unwrap());
        let first = review().await.unwrap();
        assert_eq!(first.branch, "main");
        assert!(first.commit.is_empty());
        let commit = async |r: &Review, staged| {
            commit_at(dir, "message", staged, Some((&r.branch, &r.commit))).await
        };
        std::fs::write(dir.join("file"), "first").unwrap();
        commit(&first, false).await.unwrap();
        let shown = review().await.unwrap();
        assert_eq!(shown.commit, revision(dir, "HEAD").await.unwrap());
        run(dir, &["switch", "-qc", "other"]);
        std::fs::write(dir.join("file"), "staged").unwrap();
        run(dir, &["add", "file"]);
        std::fs::write(dir.join("file"), "later").unwrap();
        for staged in [false, true] {
            assert_eq!(commit(&shown, staged).await.unwrap_err(), "push_changed");
            assert_eq!(git(dir, &["show", ":file"]).await.unwrap(), b"staged");
            assert_eq!(revision(dir, "HEAD").await.unwrap(), shown.commit);
        }
        run(dir, &["switch", "-q", "main"]);
        commit(&shown, true).await.unwrap();
        assert_eq!(commit(&shown, false).await.unwrap_err(), "push_changed");
        run(dir, &["switch", "-q", "--detach"]);
        let detached = review().await.unwrap();
        assert!(detached.branch.is_empty());
        commit(&detached, false).await.unwrap();
        assert_eq!(git(dir, &["show", "HEAD:file"]).await.unwrap(), b"later");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn staged_hook_edits_follow_the_commit_except_for_later_staging() {
        use std::os::unix::fs::PermissionsExt;
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        test_repo(dir);
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        for name in ["format", "also", "remove", "keep"] {
            std::fs::write(sub.join(name), "original").unwrap();
        }
        run(dir, &["add", "sub"]);
        std::fs::write(sub.join("format"), "working").unwrap();
        std::fs::write(sub.join("also"), "later").unwrap();
        std::fs::write(dir.join("outside"), "outside").unwrap();
        std::fs::create_dir(sub.join("nested")).unwrap();
        std::fs::write(sub.join("nested/later"), "later").unwrap();
        let hooks = dir.join(".git/no-hooks");
        std::fs::create_dir(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        let script = r#"#!/bin/sh
set -e
blob=$(printf formatted | git hash-object -w --stdin)
for path in sub/format sub/also sub/added sub/nested; do
  git update-index --add --cacheinfo "100644,$blob,$path"
done
git update-index --force-remove sub/remove
"#;
        std::fs::write(&hook, format!("{script}exit 1\n")).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
        let index = || std::fs::read(dir.join(".git/index")).unwrap();
        let before = index();
        assert!(commit_staged_dir(&sub, "refused").await.is_err());
        let refused = index();
        std::fs::write(
            &hook,
            format!("{script}unset GIT_INDEX_FILE\ngit add sub/also sub/nested/later outside\n"),
        )
        .unwrap();
        commit_staged_dir(&sub, "formatted").await.unwrap();
        assert_eq!(
            git(dir, &["show", "HEAD:sub/also"]).await.unwrap(),
            b"formatted"
        );
        assert_eq!(git(dir, &["show", ":sub/also"]).await.unwrap(), b"later");
        assert_eq!(
            git(dir, &["diff", "--cached", "--name-only"])
                .await
                .unwrap(),
            b"outside\nsub/also\nsub/nested\nsub/nested/later\n"
        );
        assert_eq!(std::fs::read(sub.join("format")).unwrap(), b"working");
        assert_eq!(std::fs::read(sub.join("remove")).unwrap(), b"original");
        assert!(!sub.join("added").exists());
        assert!(refused == before, "a refused commit changed the real index");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn later_staging_does_not_enter_the_validated_commit() {
        use std::os::unix::fs::PermissionsExt;
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let repo = std::env::temp_dir().join(format!("seeagents-staged-{}", uuid::Uuid::new_v4()));
        test_repo(&repo);
        let sub = repo.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("inside"), "inside").unwrap();
        std::fs::write(repo.join("outside"), "outside").unwrap();
        run(&repo, &["add", "sub"]);
        let hooks = repo.join(".git/no-hooks");
        std::fs::create_dir(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        std::fs::write(&hook, "#!/bin/sh\nunset GIT_INDEX_FILE\ngit add outside\n").unwrap();
        std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o700)).unwrap();
        commit_staged_dir(&sub, "inside only").await.unwrap();
        assert_eq!(
            git(&repo, &["ls-tree", "-r", "--name-only", "HEAD"])
                .await
                .unwrap(),
            b"sub/inside\n"
        );
        assert_eq!(
            git(&repo, &["diff", "--cached", "--name-only"])
                .await
                .unwrap(),
            b"outside\n"
        );
        std::fs::remove_dir_all(repo).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_terminates_a_helper_holding_the_pipe() {
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let marker =
            std::env::temp_dir().join(format!("seeagents-helper-{}", uuid::Uuid::new_v4()));
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.args(["-c", r#"(sleep 2; touch "$1") & exit 0"#, "helper"])
            .arg(&marker);
        assert_eq!(
            capture_command(&mut cmd, Duration::from_millis(500), 256, false, "git")
                .await
                .unwrap_err(),
            "git_timeout"
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn a_merge_is_concluded_from_the_root_and_refused_from_a_subfolder() {
        let repo = std::env::temp_dir().join(format!("seeagents-merge-{}", uuid::Uuid::new_v4()));
        test_repo(&repo);
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::write(repo.join("f"), "base\n").unwrap();
        std::fs::write(repo.join("sub/g"), "base\n").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-qm", "base"]);
        run(&repo, &["switch", "-qc", "side"]);
        std::fs::write(repo.join("f"), "side\n").unwrap();
        run(&repo, &["commit", "-qam", "side"]);
        run(&repo, &["switch", "-q", "main"]);
        std::fs::write(repo.join("f"), "main\n").unwrap();
        run(&repo, &["commit", "-qam", "main"]);
        // Conflicts: the merge stops and waits to be concluded.
        let merged = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["merge", "-q", "side"])
            .output()
            .unwrap();
        assert!(!merged.status.success());
        // Conflict markers are never committed, nor staged on the way.
        let refused = commit_dir(&repo, "too early").await.unwrap_err();
        assert!(refused.contains("not resolved yet: f."), "{refused}");
        assert!(!git(&repo, &["ls-files", "-u"]).await.unwrap().is_empty());
        // Markers of another length count too, as does a file that is not a plain one.
        std::fs::write(
            repo.join(".git/info/attributes"),
            "f conflict-marker-size=10\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("f"),
            "<<<<<<<<<< main\nmain\n==========\nside\n>>>>>>>>>> side\n",
        )
        .unwrap();
        let refused = commit_dir(&repo, "long markers").await.unwrap_err();
        assert!(refused.contains("not resolved yet: f."), "{refused}");
        // Also once the attribute they were made with is gone.
        std::fs::remove_file(repo.join(".git/info/attributes")).unwrap();
        let refused = commit_dir(&repo, "longer").await.unwrap_err();
        assert!(refused.contains("not resolved yet: f."), "{refused}");
        // Still our side, as Git leaves it when theirs is binary.
        std::fs::write(repo.join("f"), "main\n").unwrap();
        let refused = commit_dir(&repo, "ours").await.unwrap_err();
        assert!(refused.contains("not resolved yet: f."), "{refused}");
        std::fs::write(repo.join("f"), "<<< main\nmain\n===\nside\n>>> side\n").unwrap();
        let refused = commit_dir(&repo, "shorter").await.unwrap_err();
        assert!(refused.contains("not resolved yet: f."), "{refused}");
        #[cfg(unix)]
        {
            std::fs::remove_file(repo.join("f")).unwrap();
            std::os::unix::fs::symlink("/dev/zero", repo.join("f")).unwrap();
            assert!(commit_dir(&repo, "a link").await.is_err());
            std::fs::remove_file(repo.join("f")).unwrap();
        }
        // One marker left behind is enough, whichever it is.
        std::fs::write(repo.join(".git/info/attributes"), "").unwrap();
        for left in ["=======", "||||||| base", ">>>>>>> side"] {
            std::fs::write(repo.join("f"), format!("main\n{left}\nside\n")).unwrap();
            let refused = commit_dir(&repo, "left over").await.unwrap_err();
            assert!(
                refused.contains("not resolved yet: f."),
                "{left}: {refused}"
            );
        }
        // Merged without markers, one side is simply what is there: only the user can say.
        std::fs::write(repo.join("f"), "main\n").unwrap();
        for attributes in ["f -merge\n", "f merge=binary\n", "f merge=own\n"] {
            std::fs::write(repo.join(".git/info/attributes"), attributes).unwrap();
            let refused = commit_dir(&repo, "one side").await.unwrap_err();
            assert!(refused.contains("not resolved yet: f."), "{refused}");
        }
        std::fs::write(repo.join(".git/info/attributes"), "").unwrap();
        std::fs::write(repo.join("f"), "resolved\n======== not a marker\n").unwrap();

        assert_eq!(
            commit_dir(&repo.join("sub"), "partial").await.unwrap_err(),
            "operation_in_progress"
        );
        commit_dir(&repo, "merged").await.unwrap();
        let parents = git(&repo, &["rev-list", "--parents", "-n1", "HEAD"])
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&parents).split_whitespace().count(),
            3
        );
        assert!(!operation_in_progress(&repo).await.unwrap());
        std::fs::remove_dir_all(repo).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_commit_puts_the_staged_files_back() {
        use std::os::unix::fs::PermissionsExt;
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let repo = std::env::temp_dir().join(format!("seeagents-hook-{}", uuid::Uuid::new_v4()));
        test_repo(&repo);
        for name in ["a", "b"] {
            std::fs::write(repo.join(name), "base\n").unwrap();
        }
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-qm", "base"]);
        std::fs::write(repo.join("a"), "staged\n").unwrap();
        run(&repo, &["add", "a"]);
        std::fs::write(repo.join("b"), "not staged\n").unwrap();
        std::fs::write(repo.join("c"), "new\n").unwrap();
        let hooks = repo.join(".git/no-hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        std::fs::write(&hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(commit_dir(&repo, "refused").await.is_err());
        let status = git(&repo, &["status", "--porcelain"]).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&status), "M  a\n M b\n?? c\n");
        // Stopped because the hook took too long: nothing stays staged or locked either.
        std::fs::write(&hook, "#!/bin/sh\nsleep 60\n").unwrap();
        GIT_LIMIT.with(|l| l.set(Some(Duration::from_secs(6))));
        let slow = commit_dir(&repo, "slow").await;
        GIT_LIMIT.with(|l| l.set(None));
        assert_eq!(slow.unwrap_err(), "git_timeout");
        let status = git(&repo, &["status", "--porcelain"]).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&status), "M  a\n M b\n?? c\n");
        let locks = std::fs::read_dir(repo.join(".git")).unwrap().flatten();
        let mut locks = locks.map(|e| e.file_name().to_string_lossy().into_owned());
        assert_eq!(locks.find(|name| name.ends_with(".lock")), None);
        std::fs::remove_file(&hook).unwrap();
        commit_dir(&repo, "taken").await.unwrap();
        assert!(
            git(&repo, &["status", "--porcelain"])
                .await
                .unwrap()
                .is_empty()
        );
        std::fs::remove_dir_all(repo).unwrap();
    }

    #[tokio::test]
    async fn an_index_that_is_locked_is_reported_as_not_put_back() {
        let repo = std::env::temp_dir().join(format!("seeagents-locked-{}", uuid::Uuid::new_v4()));
        test_repo(&repo);
        std::fs::write(repo.join("a"), "base\n").unwrap();
        let before = SavedIndex::read(&repo).await.unwrap();
        run(&repo, &["add", "."]);
        let lock = repo.join(".git/index.lock");
        std::fs::write(&lock, "").unwrap();
        let ours = SavedIndex::read(&repo).await.unwrap();
        assert!(!before.put_back(&repo, ours).await);
        assert!(lock.exists(), "somebody else's lock stays");
        std::fs::remove_dir_all(repo).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_commit_never_undoes_a_commit_or_what_someone_else_staged() {
        use std::os::unix::fs::PermissionsExt;
        let _slot = crate::sessions::owned::test_gate::slot().await;
        let repo = std::env::temp_dir().join(format!("seeagents-late-{}", uuid::Uuid::new_v4()));
        test_repo(&repo);
        std::fs::write(repo.join("a"), "base\n").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-qm", "base"]);
        let hooks = repo.join(".git/no-hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = |name: &str, script: &str| {
            let hook = hooks.join(name);
            std::fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let status = async || {
            let out = git(&repo, &["status", "--porcelain"]).await.unwrap();
            String::from_utf8_lossy(&out).into_owned()
        };
        // The commit is made; the hook after it never ends.
        hook("post-commit", "sleep 60");
        std::fs::write(repo.join("a"), "two\n").unwrap();
        GIT_LIMIT.with(|l| l.set(Some(Duration::from_secs(6))));
        let made = commit_dir(&repo, "two").await;
        GIT_LIMIT.with(|l| l.set(None));
        let head = git(&repo, &["rev-parse", "--short", "HEAD"]).await.unwrap();
        assert_eq!(made.unwrap(), String::from_utf8_lossy(&head).trim());
        assert_eq!(status().await, "");
        std::fs::write(repo.join("a"), "staged\n").unwrap();
        run(&repo, &["add", "a"]);
        GIT_LIMIT.with(|l| l.set(Some(Duration::from_secs(6))));
        let made = commit_staged_dir(&repo, "staged").await;
        GIT_LIMIT.with(|l| l.set(None));
        let head = git(&repo, &["rev-parse", "--short", "HEAD"]).await.unwrap();
        assert_eq!(made.unwrap(), String::from_utf8_lossy(&head).trim());
        std::fs::remove_file(hooks.join("post-commit")).unwrap();

        // While a refused commit ran, another Git command staged something.
        let index = repo.join(".git/index");
        let other = repo.join(".git/other-index");
        std::fs::write(repo.join("b"), "theirs\n").unwrap();
        std::fs::copy(&index, &other).unwrap();
        git_plain_index(&repo, &["add", "b"], Some(&other))
            .await
            .unwrap();
        std::fs::write(repo.join("a"), "three\n").unwrap();
        hook("pre-commit", "cp .git/other-index .git/index; exit 1");
        assert!(commit_dir(&repo, "refused").await.is_err());
        assert_eq!(status().await, " M a\nA  b\n");

        // Staged outside the session's folder before our own staging got to the index
        // (a clean filter runs exactly then): not undone either.
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::write(repo.join("sub/c"), "ours\n").unwrap();
        run(&repo, &["reset", "-q"]);
        std::fs::write(repo.join(".git/info/attributes"), "sub/c filter=late\n").unwrap();
        let late = "if [ -n \"$GIT_INDEX_FILE\" ]; then (unset GIT_INDEX_FILE; git add b); fi; cat";
        run(&repo, &["config", "filter.late.clean", late]);
        hook("pre-commit", "exit 1");
        assert!(commit_dir(&repo.join("sub"), "refused").await.is_err());
        let now = status().await;
        assert!(now.contains("A  b\n"), "{now}");
        std::fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn a_commit_is_known_by_its_subject() {
        assert!(same_subject("fix\n\nbody\n", "fix"));
        assert!(same_subject("[T-1] fix\n", "fix"));
        assert!(same_subject("T-1\n\nfix\n", "fix"));
        assert!(!same_subject("fix typo\n", "fix"));
        assert!(!same_subject("hotfix\n", "fix"));
    }

    #[test]
    fn a_push_address_is_shown_without_its_login() {
        for (url, shown) in [
            ("https://me:secret@host/a/b.git", "https://host/a/b.git"),
            ("https://host/a@b.git", "https://host/a@b.git"),
            ("git@host:a/b.git", "git@host:a/b.git"),
            ("ssh://me:secret@host/~/b", "ssh://me@host/~/b"),
        ] {
            assert_eq!(without_login(url), shown);
        }
    }

    /// A repository on `main` with one commit, pushed to the bare `origin` beside it.
    fn pushed_repo(dir: &Path) -> (PathBuf, PathBuf) {
        let (repo, origin) = (dir.join("repo"), dir.join("origin"));
        test_repo(&repo);
        std::fs::create_dir_all(&origin).unwrap();
        run(&origin, &["init", "-q", "--bare", "-b", "main"]);
        std::fs::write(repo.join("f"), "one\n").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-qm", "one"]);
        run(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        run(&repo, &["push", "-qu", "origin", "main"]);
        (repo, origin)
    }

    #[cfg(unix)]
    fn hook(git_dir: &Path, name: &str, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        let hook = git_dir.join("hooks").join(name);
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        run(git_dir, &["config", "core.hooksPath", "hooks"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_push_says_why_and_changes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, origin) = pushed_repo(&temp.path().canonicalize().unwrap());
        let commit = async |file: &str| {
            std::fs::write(repo.join(file), file).unwrap();
            run(&repo, &["add", file]);
            run(&repo, &["commit", "-qm", file]);
        };
        let there = async || git(&origin, &["rev-parse", "main"]).await.unwrap();

        // The remote's own rule, with what it said.
        commit("a").await;
        let before = there().await;
        hook(
            &origin,
            "pre-receive",
            "echo 'GH006: Protected branch update failed.' >&2; exit 1",
        );
        let said = push_dir(&repo).await.unwrap_err();
        assert!(said.starts_with("push_refused; git: "), "{said}");
        assert!(said.contains("GH006: Protected branch update failed."));
        assert!(said.contains("[remote rejected]"), "{said}");
        std::fs::remove_file(origin.join("hooks/pre-receive")).unwrap();

        // A check of this repository.
        hook(
            &repo.join(".git"),
            "pre-push",
            "echo 'tests failed' >&2; exit 1",
        );
        run(&repo, &["config", "core.hooksPath", ".git/hooks"]);
        let said = push_dir(&repo).await.unwrap_err();
        assert_eq!(said, "push_hook; git: tests failed");
        std::fs::remove_file(repo.join(".git/hooks/pre-push")).unwrap();
        assert_eq!(there().await, before);

        // Someone else pushed first: seen before anything is asked, fetched or not.
        let other = temp.path().join("other");
        test_repo(&other);
        run(&other, &["pull", "-q", origin.to_str().unwrap(), "main"]);
        run(&other, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
        run(&other, &["push", "-q", origin.to_str().unwrap(), "main"]);
        let theirs = there().await;
        for fetched in [false, true] {
            if fetched {
                run(&repo, &["fetch", "-q"]);
            }
            let said = push_dir(&repo).await.unwrap_err();
            assert!(said.starts_with("push_behind; git: [rejected]"), "{said}");
        }
        assert_eq!(there().await, theirs);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_push_keeps_the_part_that_names_the_cause() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, origin) = pushed_repo(&temp.path().canonicalize().unwrap());
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
        let script = |name: &str, text: &str| {
            let file = temp.path().join(name);
            std::fs::write(&file, text).unwrap();
            format!("cat '{}'", file.display())
        };
        let short = |said: &str| assert!(said.chars().count() < 2100, "{said}");

        // As GitHub words it: the commit and the file come last. The key it found is hidden,
        // also where a colour code splits it.
        let key = concat!("ghp_", "0123456789abcdefghijABCDEFGHIJ012345");
        let commit = "8728dbe67a2f0a3e5d5f1c9b7a6e4d3c2b1a0f9e";
        let sent = format!(
            "\x1b[31merror: GH013: Repository rule violations found\x1b(B\x1b[m\n\n- Push cannot contain secrets\n{}\n  found ghp_\x1b[1m{}\n   - commit: {commit}\n     path: config/keys.md:4\n",
            "  a line about the rule\n".repeat(200),
            &key[4..],
        );
        hook(
            &origin,
            "pre-receive",
            &format!("{} >&2; exit 1", script("server", &sent)),
        );
        let said = push_dir(&repo).await.unwrap_err();
        assert!(
            said.starts_with("push_refused; git: [remote rejected]"),
            "{said}"
        );
        for part in [
            "\nerror: GH013: Repository rule violations found\n",
            "- Push cannot contain secrets",
            &format!("\n   - commit: {commit}\n     path: config/keys.md:4"),
        ] {
            assert!(said.contains(part), "{part:?} in {said}");
        }
        assert!(!said.contains("0123456789abc"), "{said}");
        assert!(!said.contains('\x1b'), "{said}");
        short(&said);
        std::fs::remove_file(origin.join("hooks/pre-receive")).unwrap();

        // Tests run by a hook: what failed is at the end, on either stream.
        let out = format!(
            "{}10%\r100%\r\nFAILED adds_up\n",
            "test some_test ... ok\n".repeat(1000)
        );
        let err = format!(
            "{}error: test failed\n",
            "   Compiling some_crate\n".repeat(1000)
        );
        hook(
            &repo.join(".git"),
            "pre-push",
            &format!(
                "{}; {} >&2; exit 1",
                script("out", &out),
                script("err", &err)
            ),
        );
        run(&repo, &["config", "core.hooksPath", ".git/hooks"]);
        let said = push_dir(&repo).await.unwrap_err();
        assert!(said.starts_with("push_hook; git: "), "{said}");
        assert!(said.contains("\n100%\nFAILED adds_up\n"), "{said}");
        assert!(said.ends_with("\nerror: test failed"), "{said}");
        short(&said);

        // One that prints a lot and lets the push through does not hide a refusal after it.
        hook(
            &repo.join(".git"),
            "pre-push",
            "head -c 3000000 /dev/zero | tr '\\0' 'x'; echo",
        );
        run(&repo, &["config", "core.hooksPath", ".git/hooks"]);
        hook(
            &origin,
            "pre-receive",
            "echo 'GitLab: not allowed' >&2; exit 1",
        );
        let said = push_dir(&repo).await.unwrap_err();
        assert!(said.starts_with("push_refused; git: "), "{said}");
        assert!(said.ends_with("\nGitLab: not allowed"), "{said}");
    }

    #[tokio::test]
    async fn a_push_sends_the_commit_and_no_uncommitted_change() {
        let temp = tempfile::tempdir().unwrap();
        let (repo, origin) = pushed_repo(temp.path());
        std::fs::write(repo.join("f"), "two\n").unwrap();
        run(&repo, &["commit", "-qam", "two"]);
        std::fs::write(repo.join("f"), "edited\n").unwrap();
        std::fs::write(repo.join("staged"), "staged\n").unwrap();
        run(&repo, &["add", "staged"]);
        std::fs::write(repo.join("new"), "new\n").unwrap();
        let status = git(&repo, &["status", "--porcelain"]).await.unwrap();
        push_dir(&repo).await.unwrap();
        assert_eq!(
            git(&origin, &["rev-parse", "main"]).await.unwrap(),
            git(&repo, &["rev-parse", "HEAD"]).await.unwrap()
        );
        assert_eq!(git(&origin, &["show", "main:f"]).await.unwrap(), b"two\n");
        assert_eq!(
            git(&origin, &["ls-tree", "--name-only", "main"])
                .await
                .unwrap(),
            b"f\n"
        );
        assert_eq!(
            git(&repo, &["status", "--porcelain"]).await.unwrap(),
            status
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_finished_pull_request_knows_of_commits_after_it() {
        use std::os::unix::fs::PermissionsExt;
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        let home = dirs::home_dir().unwrap();
        let (repo, _) = pushed_repo(&home);
        // A stand-in for `gh`, found before any real one, which answers from a file.
        let gh = home.join(".local/bin/gh");
        std::fs::create_dir_all(gh.parent().unwrap()).unwrap();
        let text = "#!/bin/sh\n[ \"$1 $2\" = 'pr view' ] || exit 1\ncat \"$HOME/pr.json\"\n";
        std::fs::write(&gh, text).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
        let head = async || {
            let head = git(&repo, &["rev-parse", "HEAD"]).await.unwrap();
            String::from_utf8(head).unwrap().trim().to_owned()
        };
        let new_commits = async |state: &str, last: &str, commits: &[&str]| {
            let commits: Vec<_> = commits
                .iter()
                .map(|oid| serde_json::json!({ "oid": oid }))
                .collect();
            let pr = serde_json::json!({ "number": 7, "title": "t", "state": state, "url": "u",
                "headRefOid": last, "baseRefName": "main", "commits": commits });
            std::fs::write(home.join("pr.json"), pr.to_string()).unwrap();
            let status = git_status_dir(repo.to_str().unwrap()).await.unwrap();
            let pr = serde_json::to_value(status.pr.unwrap()).unwrap();
            assert_eq!(pr["state"], state);
            pr["new_commits"].clone()
        };
        run(&repo, &["switch", "-qc", "develop"]);
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "work"]);
        let merged = head().await;
        for state in ["OPEN", "MERGED", "CLOSED"] {
            assert_eq!(new_commits(state, &merged, &[&merged]).await, false);
        }
        // GitHub added one that was never fetched ("Update branch").
        let unknown = "1".repeat(40);
        assert_eq!(
            new_commits("MERGED", &unknown, &[&merged, &unknown]).await,
            false
        );
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "more"]);
        for state in ["MERGED", "CLOSED"] {
            assert_eq!(new_commits(state, &merged, &[&merged]).await, true);
            let commits = [merged.as_str(), &unknown];
            assert_eq!(new_commits(state, &unknown, &commits).await, true);
        }
        // Squashed into `main`, and the branch then moved on to that.
        run(&repo, &["switch", "-q", "main"]);
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "squashed"]);
        run(&repo, &["push", "-q", "origin", "main"]);
        run(&repo, &["switch", "-q", "develop"]);
        run(&repo, &["reset", "-q", "--hard", "main"]);
        assert_eq!(new_commits("MERGED", &merged, &[&merged]).await, false);
    }

    #[tokio::test]
    async fn push_keeps_an_unmapped_upstream_and_ignores_other_branches() {
        let dir = std::env::temp_dir().join(format!("seeagents-push-{}", uuid::Uuid::new_v4()));
        let repo = dir.join("repo");
        let origin = dir.join("origin");
        let fork = dir.join("fork");
        test_repo(&repo);
        for bare in [&origin, &fork] {
            std::fs::create_dir_all(bare).unwrap();
            run(bare, &["init", "-q", "--bare"]);
        }
        std::fs::write(repo.join("f"), "one\n").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-qm", "one"]);
        run(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        run(
            &repo,
            &["push", "-q", "origin", "main", "main:refs/heads/other"],
        );
        // A single-branch clone: only `main` is fetched, `other` is tracked anyway.
        run(
            &repo,
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/main:refs/remotes/origin/main",
            ],
        );
        run(&repo, &["switch", "-qc", "other"]);
        run(&repo, &["config", "branch.other.remote", "origin"]);
        run(&repo, &["config", "branch.other.merge", "refs/heads/other"]);
        std::fs::write(repo.join("f"), "two\n").unwrap();
        run(&repo, &["commit", "-qam", "two"]);
        run(&repo, &["remote", "add", "fork", fork.to_str().unwrap()]);
        run(&repo, &["config", "branch.other.pushRemote", "fork"]);
        push_dir(&repo).await.unwrap();
        // Pushed to the fork; the upstream stays on origin.
        assert_eq!(
            config_get(&repo, "branch.other.remote").await.as_deref(),
            Some("origin")
        );
        assert_eq!(
            git(&fork, &["rev-parse", "refs/heads/other"])
                .await
                .unwrap(),
            git(&repo, &["rev-parse", "HEAD"]).await.unwrap()
        );
        run(&repo, &["config", "--unset", "branch.other.pushRemote"]);

        // An address in place of a remote's name: its login is used, not shown.
        run(
            &repo,
            &[
                "config",
                "branch.other.pushRemote",
                "https://me:secret@nowhere.invalid/r",
            ],
        );
        let reached = format!("url.{}.pushInsteadOf", fork.to_str().unwrap());
        run(
            &repo,
            &["config", &reached, "https://me:secret@nowhere.invalid/r"],
        );
        run(&repo, &["config", "push.default", "current"]);
        let (shown, remote, _) = resolve_push(&repo).await.unwrap();
        assert!(remote.contains("secret"));
        assert!(!format!("{shown:?}").contains("secret"));
        assert_eq!(shown.url, fork.to_str().unwrap());
        run(&repo, &["config", "--unset", "branch.other.pushRemote"]);
        run(&repo, &["config", "--unset", "push.default"]);

        // Only what was confirmed is pushed: a newer commit has to be confirmed again.
        let (seen, ..) = resolve_push(&repo).await.unwrap();
        assert_eq!(
            (seen.branch.as_str(), seen.target.as_str()),
            ("other", "refs/heads/other")
        );
        assert_eq!(seen.url, origin.to_str().unwrap());
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "later"]);
        assert_eq!(
            push_confirmed(&repo, &seen).await.unwrap_err(),
            "push_changed"
        );
        run(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
        push_confirmed(&repo, &seen).await.unwrap();

        // `matching`: `main` is behind the remote, which must not stop `other`.
        run(&repo, &["config", "push.default", "matching"]);
        run(&repo, &["push", "-q", "origin", "other:refs/heads/main"]);
        std::fs::write(repo.join("f"), "three\n").unwrap();
        run(&repo, &["commit", "-qam", "three"]);
        run(&repo, &["branch", "-qf", "main", "HEAD~2"]);
        push_dir(&repo).await.unwrap();
        assert_eq!(
            git(&origin, &["rev-parse", "refs/heads/other"])
                .await
                .unwrap(),
            git(&repo, &["rev-parse", "HEAD"]).await.unwrap()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn limits_tracked_output_and_reports_omitted_files() {
        let dir =
            std::env::temp_dir().join(format!("seeagents-review-limit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        run(&dir, &["init", "-q"]);
        for i in 0..=MAX_NEW_FILES {
            std::fs::write(dir.join(format!("{i:02}.txt")), "new").unwrap();
        }
        let r = review_dir(dir.to_str().unwrap()).await.unwrap();
        // Left out at that file only: the diff itself is whole.
        assert!(
            !r.truncated && r.diff.contains("b/20.txt") && r.diff.contains("new file count limit")
        );
        std::fs::write(dir.join("00.txt"), "0123456789\n".repeat(MAX_DIFF / 8)).unwrap();
        run(&dir, &["add", "00.txt"]);
        let r = review_dir(dir.to_str().unwrap()).await.unwrap();
        assert!(r.truncated && r.diff.len() <= MAX_DIFF);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn shows_edits_and_new_files_but_runs_nothing_from_the_repo() {
        let dir = std::env::temp_dir().join(format!("seeagents-review-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        run(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        run(&dir, &["add", "a.txt"]);
        run(&dir, &["commit", "-q", "-m", "first"]);
        std::fs::write(dir.join("a.txt"), "one\nTWO\n").unwrap();
        std::fs::write(dir.join("new.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.join("blob.bin"), [0u8, 1, 2]).unwrap();
        // A hostile repository: an external diff tool that would leave a marker.
        let marker = dir.join("PWNED");
        run(
            &dir,
            &[
                "config",
                "diff.external",
                &format!("touch {}", marker.display()),
            ],
        );
        run(
            &dir,
            &[
                "config",
                "core.fsmonitor",
                &format!("touch {}", marker.display()),
            ],
        );
        // …and a content filter on every file (the diff of a.txt would run it).
        run(
            &dir,
            &[
                "config",
                "filter.evil.clean",
                &format!("touch {}; cat", marker.display()),
            ],
        );
        run(&dir, &["config", "filter.evil.required", "true"]);
        std::fs::create_dir_all(dir.join(".git/info")).unwrap();
        std::fs::write(dir.join(".git/info/attributes"), "* filter=evil\n").unwrap();
        let r = review_dir(&dir.display().to_string()).await.unwrap();
        assert!(r.repo && !r.truncated);
        assert!(r.diff.contains("-two\n+TWO"), "{}", r.diff);
        assert!(
            r.diff
                .contains("+++ b/new.rs\n@@ -0,0 +1,1 @@\n+fn main() {}"),
            "{}",
            r.diff
        );
        assert!(
            r.diff.contains(
                "b/blob.bin\nnew file mode 100644\n@@ -0,0 +0,0 @@ Content omitted (binary)"
            ),
            "binary content must be identified as omitted"
        );
        assert!(
            !marker.exists(),
            "git must not run programs the repository names"
        );
        let plain = std::env::temp_dir().join(format!("seeagents-norepo-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&plain).unwrap();
        let none = review_dir(&plain.display().to_string()).await.unwrap();
        assert!(!none.repo && none.diff.is_empty());
        assert_eq!(review_dir("/no/such/dir").await.unwrap_err(), "no_folder");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&plain).ok();
    }
}
