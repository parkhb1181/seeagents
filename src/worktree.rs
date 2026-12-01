//! A new session in its own git worktree: `<repo>.worktrees/<name>` next to the
//! repository, on a new branch `<name>` from the current `HEAD`, so several agents can
//! work in one project without touching each other's files.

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

async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let off = crate::review::filters_off(dir);
    let mut cmd = tokio::process::Command::new("git");
    cmd.current_dir(dir)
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
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Create the worktree for `name` from the repository that contains `cwd`.
pub async fn create(cwd: &Path, name: &str) -> Result<PathBuf, String> {
    if !valid_name(name) {
        return Err("bad_worktree_name".into());
    }
    let root = PathBuf::from(
        git(cwd, &["rev-parse", "--show-toplevel"])
            .await
            .map_err(|_| "not_a_repo")?,
    );
    let repo_name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("not_a_repo")?;
    let base = root
        .parent()
        .ok_or("not_a_repo")?
        .join(format!("{repo_name}.worktrees"));
    // '+' is outside valid_name's alphabet, so a separator cannot collide with a dash.
    let mut dir = base.join(name.replace('/', "+"));
    let legacy = base.join(name.replace('/', "-"));
    if legacy.exists() {
        let branch = git(&legacy, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await;
        if branch.as_deref() == Ok(name) {
            return Err("worktree_exists".into());
        }
        // An older checkout of feature/x already occupies feature-x. Keep it in
        // place and give the new, literal feature-x its own sibling directory.
        if dir == legacy && branch.is_ok_and(|b| b.contains('/') && b.replace('/', "-") == name) {
            dir = base.join(format!("+{name}"));
        }
    }
    if dir.exists() {
        return Err("worktree_exists".into());
    }
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let dir_s = dir.display().to_string();
    git(&root, &["worktree", "add", "-b", name, &dir_s, "HEAD"]).await?;
    Ok(dir)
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
        let dir = create(&repo.join("src"), "feature/x").await.unwrap();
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
            create(&repo, "feature/x").await.unwrap_err(),
            "worktree_exists"
        );
        let plain = create(&repo, "feature-x").await.unwrap();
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
            create(&repo, "older/y").await.unwrap_err(),
            "worktree_exists"
        );
        let escaped = create(&repo, "older-y").await.unwrap();
        assert_ne!(old, escaped);
        assert_eq!(
            create(&repo, "older-y").await.unwrap_err(),
            "worktree_exists"
        );
        assert_eq!(
            create(&repo, "bad name").await.unwrap_err(),
            "bad_worktree_name"
        );
        assert_eq!(create(&parent, "x").await.unwrap_err(), "not_a_repo");
        std::fs::remove_dir_all(&parent).ok();
    }
}
