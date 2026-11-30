//! "Review changes": what a session changed in its folder, as a unified diff against
//! `HEAD` plus new (untracked) files, for the review pane and line notes.
//!
//! The folder is the one the board has for the session (never taken from the request).
//! Git runs with every way a repository could make it start another program turned
//! off (external diff, textconv, fsmonitor), no pager, no optional locks, and a timeout.

use serde::Serialize;
use std::{path::Path, time::Duration};

/// Largest diff sent (bytes); the rest is cut and flagged.
const MAX_DIFF: usize = 1024 * 1024;
const MAX_NEW_FILES: usize = 20;
const MAX_NEW_FILE_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Review {
    pub cwd: String,
    /// The folder is inside a git repository.
    pub repo: bool,
    /// Unified diff (`git diff HEAD`, then new files as additions).
    pub diff: String,
    pub truncated: bool,
}

async fn git(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.current_dir(cwd)
        .args([
            "-c",
            "core.fsmonitor=false",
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
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| "git_timeout")?
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr)
            .trim()
            .chars()
            .take(200)
            .collect());
    }
    Ok(out.stdout)
}

/// A new file as an all-added diff (text files only, size-capped).
fn new_file_diff(root: &Path, rel: &str) -> Option<String> {
    let path = root.join(rel);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_NEW_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    if bytes.contains(&0) {
        return None; // binary
    }
    let text = String::from_utf8(bytes).ok()?;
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
    Some(out)
}

/// The review for a folder (tests call this directly).
pub async fn review_dir(cwd: &str) -> Result<Review, String> {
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
            diff: String::new(),
            truncated: false,
        });
    }
    // An unborn branch has no HEAD: diff the index then.
    let has_head = git(dir, &["rev-parse", "--verify", "-q", "HEAD"])
        .await
        .is_ok();
    let base: &[&str] = if has_head {
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-U3",
            "HEAD",
            "--",
            ".",
        ]
    } else {
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-U3",
            "--cached",
            "--",
            ".",
        ]
    };
    let mut diff = String::from_utf8_lossy(&git(dir, base).await?).into_owned();
    let untracked = git(
        dir,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )
    .await
    .unwrap_or_default();
    for rel in untracked
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .take(MAX_NEW_FILES)
    {
        if let Some(d) = new_file_diff(dir, &String::from_utf8_lossy(rel)) {
            diff.push_str(&d);
        }
    }
    let truncated = diff.len() > MAX_DIFF;
    if truncated {
        let mut cut = MAX_DIFF;
        while !diff.is_char_boundary(cut) {
            cut -= 1;
        }
        diff.truncate(cut);
    }
    if crate::settings::current().privacy.redact_secrets {
        diff = crate::board::redact::redact(&diff);
    }
    Ok(Review {
        cwd: cwd.to_owned(),
        repo: true,
        diff,
        truncated,
    })
}

/// `GET /api/sessions/{provider}/{id}/diff`
pub async fn review_session(provider: &str, id: &str) -> Result<Review, String> {
    let cwd = crate::remote::board_cwd(provider, id)
        .await
        .ok_or("not_found")?;
    review_dir(&cwd).await
}

#[cfg(test)]
mod tests {
    use super::*;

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
            !r.diff.contains("blob.bin"),
            "binary new files are left out"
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
