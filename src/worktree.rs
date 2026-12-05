//! A new session in its own git worktree: `<repo>.worktrees/<name>` next to the
//! repository, on a new branch `<name>` from the current `HEAD` (or a chosen base), so
//! several agents can work in one project without touching each other's files.
//! Listing, removal and setup hooks: `worktree_manage`, `worktree_setup`.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Branch names we create: letters, digits, `._/-`, no `..`, at most 60 characters.
pub fn valid_name(name: &str) -> bool {
    let ok_chars = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'));
    !name.is_empty()
        && name.len() <= 60
        && ok_chars
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && !name.contains("..")
        && !name.contains("//")
        && !name.ends_with('/')
        && !name.ends_with(".lock")
}

/// A base to branch from: a branch, tag or commit name, never an option.
pub fn valid_base(base: &str) -> bool {
    !base.is_empty()
        && base.len() <= 200
        && !base.starts_with('-')
        && !base.contains("..")
        && base.chars().all(|c| {
            (!c.is_ascii() && !c.is_whitespace() && !c.is_control())
                || c.is_ascii_alphanumeric()
                || matches!(c, '.' | '_' | '/' | '-' | '~' | '^')
        })
}

pub(crate) async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    Ok(git_raw(dir, args).await?.trim().to_owned())
}

pub(crate) async fn git_raw(dir: &Path, args: &[&str]) -> Result<String, String> {
    let off = crate::review::filters_off_async(dir).await?;
    let mut cmd = tokio::process::Command::new("git");
    crate::platform::Hidden::hidden(&mut cmd)
        .current_dir(dir)
        // The repository's hooks, fsmonitor and content filters do not run for this.
        .args(&off)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| "git_timeout")?
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr)
            .trim()
            .chars()
            .take(300)
            .collect());
    }
    String::from_utf8(out.stdout).map_err(|_| "invalid_git_output".into())
}

/// A worktree just made, with what the setup hook copied into it.
#[derive(Debug, serde::Serialize)]
pub struct Created {
    pub path: PathBuf,
    pub root: PathBuf,
    pub branch: String,
    pub copied: Vec<String>,
    pub skipped: Vec<crate::worktree_setup::Skipped>,
}

/// Create the worktree for `name` from the repository that contains `cwd`, from
/// `base` (or `HEAD`), and copy the files the repository's setup hook lists.
pub async fn create(cwd: &Path, name: &str, base: Option<&str>) -> Result<PathBuf, String> {
    let c = create_with(cwd, name, base).await?;
    // Legacy session creation also honors already approved setup commands.
    let root = c.root.clone();
    let setup = tokio::task::spawn_blocking(move || crate::worktree_setup::plan(&root))
        .await
        .unwrap_or_default();
    if setup.trusted && crate::worktree_setup::same_checkout(&c.root, &c.path).await {
        let job = crate::worktree_setup::start(&c.root, &c.path, false, &[]).await?;
        loop {
            if let Some(view) = crate::worktree_setup::job(&job.id) {
                if view.done {
                    if view.ok != Some(true) {
                        // Left behind, the new folder and branch would refuse a retry
                        // under the same name (`worktree_exists`).
                        let path = c.path.display().to_string();
                        if git(&c.root, &["worktree", "remove", "--force", &path])
                            .await
                            .is_ok()
                        {
                            let _ = git(&c.root, &["branch", "-D", "--", &c.branch]).await;
                        }
                        return Err(format!("setup_failed: {path}"));
                    }
                    break;
                }
            } else {
                return Err("setup_job_missing".into());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    Ok(c.path)
}

pub async fn create_with(cwd: &Path, name: &str, base: Option<&str>) -> Result<Created, String> {
    if !valid_name(name) {
        return Err("bad_worktree_name".into());
    }
    let base = base.map(str::trim).filter(|b| !b.is_empty());
    if base.is_some_and(|b| !valid_base(b)) {
        return Err("bad_base".into());
    }
    let root = crate::worktree_manage::repo_root(cwd).await?;
    let repo_name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("not_a_repo")?;
    let parent_dir = root
        .parent()
        .ok_or("not_a_repo")?
        .join(format!("{repo_name}.worktrees"));
    let expected_parent = root
        .parent()
        .ok_or("not_a_repo")?
        .canonicalize()
        .map_err(|e| e.to_string())?
        .join(format!("{repo_name}.worktrees"));
    let check_parent = || {
        if std::fs::symlink_metadata(&parent_dir).is_ok_and(|m| m.is_dir())
            && parent_dir
                .canonicalize()
                .is_ok_and(|p| p == expected_parent)
        {
            Ok(())
        } else {
            Err("unsafe_worktree_parent".to_owned())
        }
    };
    // '+' is outside valid_name's alphabet, so a separator cannot collide with a dash.
    let mut dir = parent_dir.join(name.replace('/', "+"));
    let legacy = parent_dir.join(name.replace('/', "-"));
    if legacy.exists() {
        let branch = git(&legacy, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await;
        if branch.as_deref() == Ok(name) {
            return Err("worktree_exists".into());
        }
        // An older checkout of feature/x already occupies feature-x. Keep it in
        // place and give the new, literal feature-x its own sibling directory.
        if dir == legacy && branch.is_ok_and(|b| b.contains('/') && b.replace('/', "-") == name) {
            dir = parent_dir.join(format!("+{name}"));
        }
    }
    if dir.exists() {
        return Err("worktree_exists".into());
    }
    // The commit to start from, resolved before anything is written.
    let start = match base {
        Some(b) => git(
            if b == "HEAD" { cwd } else { &root },
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{b}^{{commit}}"),
            ],
        )
        .await
        .map_err(|_| "bad_base")?,
        None => git(cwd, &["rev-parse", "--verify", "HEAD"]).await?,
    };
    match std::fs::create_dir(&parent_dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.to_string()),
    }
    check_parent()?;
    let dir_s = dir.display().to_string();
    git(&root, &["worktree", "add", "-b", name, &dir_s, &start]).await?;
    check_parent()?;
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Err("unsafe_worktree_parent".into());
    }
    let (from, to) = (root.clone(), dir.clone());
    let (copied, skipped) =
        tokio::task::spawn_blocking(move || crate::worktree_setup::copy_includes(&from, &to))
            .await
            .unwrap_or_default();
    Ok(Created {
        path: dir,
        root,
        branch: name.to_owned(),
        copied,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked() {
        for ok in ["fix-login", "feature/dark-mode", "v2.1_test"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "a..b",
            "a b",
            "a/",
            "x.lock",
            "$(rm)",
            "a//b",
            &"x".repeat(61),
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn creates_a_branch_and_folder_next_to_the_repo() {
        let parent = std::env::temp_dir().join(format!("seeagents-wt-{}", uuid::Uuid::new_v4()));
        let repo = parent.join("app");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let run = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&repo)
                    .args(args)
                    .env("GIT_AUTHOR_NAME", "t")
                    .env("GIT_AUTHOR_EMAIL", "t@t")
                    .env("GIT_COMMITTER_NAME", "t")
                    .env("GIT_COMMITTER_EMAIL", "t@t")
                    .status()
                    .unwrap()
                    .success()
            );
        };
        run(&["init", "-q"]);
        std::fs::write(repo.join("src/a.txt"), "a").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init"]);
        // A post-checkout hook that would leave a marker: it must not run.
        let marker = parent.join("HOOK_RAN");
        // A smudge filter on every file would run on checkout: it must not either.
        run(&[
            "config",
            "filter.evil.smudge",
            &format!("touch {}; cat", marker.display()),
        ]);
        std::fs::write(repo.join(".gitattributes"), "* filter=evil\n").unwrap();
        run(&["add", ".gitattributes"]);
        run(&["commit", "-q", "-m", "attrs"]);
        std::fs::write(
            repo.join(".git/hooks/post-checkout"),
            format!("#!/bin/sh\ntouch {}\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                repo.join(".git/hooks/post-checkout"),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        let dir = create(&repo.join("src"), "feature/x", None).await.unwrap();
        assert_eq!(
            dir.canonicalize().unwrap(),
            parent
                .join("app.worktrees")
                .join("feature+x")
                .canonicalize()
                .unwrap()
        );
        assert!(dir.join("src/a.txt").is_file());
        assert!(!marker.exists(), "repository hooks do not run");
        assert_eq!(
            create(&repo, "feature/x", None).await.unwrap_err(),
            "worktree_exists"
        );
        let plain = create(&repo, "feature-x", None).await.unwrap();
        assert_ne!(dir, plain);
        // Simulate a checkout created with the previous folder naming scheme.
        let old = plain.parent().unwrap().join("older-y");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "older/y",
                old.to_str().unwrap(),
            ],
        )
        .await
        .unwrap();
        assert_eq!(
            create(&repo, "older/y", None).await.unwrap_err(),
            "worktree_exists"
        );
        let escaped = create(&repo, "older-y", None).await.unwrap();
        assert_ne!(old, escaped);
        assert_eq!(
            create(&repo, "older-y", None).await.unwrap_err(),
            "worktree_exists"
        );
        assert_eq!(
            create(&repo, "bad name", None).await.unwrap_err(),
            "bad_worktree_name"
        );
        assert_eq!(create(&parent, "x", None).await.unwrap_err(), "not_a_repo");
        std::fs::remove_dir_all(&parent).ok();
    }
}
