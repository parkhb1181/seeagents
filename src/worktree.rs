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
    String::from_utf8(output(dir, args).await?).map_err(|_| "invalid_git_output".into())
}

/// For lists in which a file name that is not UTF-8 may stand.
pub(crate) async fn git_lossy(dir: &Path, args: &[&str]) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&output(dir, args).await?).into_owned())
}

async fn output(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = command(dir, args).await?;
    let out = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| "git_timeout")?
        .map_err(|e| format!("git: {e}"))?;
    checked(&out)?;
    Ok(out.stdout)
}

/// For `worktree add` and `worktree remove`, which write or delete a whole checkout.
pub(crate) const CHECKOUT_LIMIT: Duration = Duration::from_secs(10 * 60);

/// [`git`] with a limit of its own. When that is over, the programs Git started end
/// too: `worktree add` leaves the checkout to another one, which would go on writing.
pub(crate) async fn git_long(dir: &Path, args: &[&str], limit: Duration) -> Result<(), String> {
    let mut cmd = command(dir, args).await?;
    crate::sessions::prepare_process_tree(&mut cmd);
    let child = cmd
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    let pid = child.id();
    let mut out = std::pin::pin!(child.wait_with_output());
    match tokio::time::timeout(limit, &mut out).await {
        Ok(out) => checked(&out.map_err(|e| format!("git: {e}"))?),
        Err(_) => {
            if let Some(pid) = pid {
                crate::sessions::kill_process_tree(pid).await;
            }
            // Its error output closes when the last of them is gone.
            let _ = tokio::time::timeout(Duration::from_secs(5), out).await;
            Err("git_timeout".into())
        }
    }
}

fn checked(out: &std::process::Output) -> Result<(), String> {
    if out.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&out.stderr)
        .trim()
        .chars()
        .take(300)
        .collect())
}

async fn command(dir: &Path, args: &[&str]) -> Result<tokio::process::Command, String> {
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
    Ok(cmd)
}

/// Make the branch `name` at the commit `start` and check it out in the new folder
/// `dir`. On failure what this call made is taken away again, and nothing else.
async fn add(
    root: PathBuf,
    dir: PathBuf,
    name: String,
    start: String,
    limit: Duration,
) -> Result<(), String> {
    // Both fail when the name is taken: what they made is known to be this call's.
    std::fs::create_dir(&dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => "worktree_exists".to_owned(),
        _ => e.to_string(),
    })?;
    if let Err(e) = git(&root, &["branch", "--no-track", &name, &start]).await {
        let _ = std::fs::remove_dir(&dir);
        let taken = branch_taken(&root, &name).await;
        return Err(if taken { "branch_exists".into() } else { e });
    }
    let path = dir.display().to_string();
    // An earlier worktree whose folder is away may hold the path: Git then refuses.
    let earlier = crate::worktree_manage::registered(&root, &dir).await;
    let Err(e) = git_long(&root, &["worktree", "add", &path, &name], limit).await else {
        return Ok(());
    };
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir)).await;
    if !earlier {
        // The registration, if Git left one: forced twice, as an unfinished one is locked.
        let unregister = ["worktree", "remove", "--force", "--force", &path];
        let _ = git_long(&root, &unregister, limit).await;
    }
    // Only while it is where this call put it.
    let branch = format!("refs/heads/{name}");
    if let Err(e) = git(&root, &["update-ref", "-d", &branch, &start]).await {
        tracing::warn!(error = %e, "the branch of a failed worktree stays");
    }
    Err(e)
}

/// Whether another branch keeps the branch `name` from being made: that name itself, or
/// one of `a` and `a/b`, which Git cannot hold together.
async fn branch_taken(root: &Path, name: &str) -> bool {
    let refs = ["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"];
    let names = git(root, &refs).await.unwrap_or_default();
    let inside = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'));
    names
        .lines()
        .any(|other| other == name || inside(other, name) || inside(name, other))
}

/// The folder in the new worktree `top` that matches `cwd` in its own checkout, or the
/// top and the path that is not in there (it was never committed).
pub async fn start_folder(cwd: &Path, top: &Path) -> (PathBuf, Option<String>) {
    let prefix = git_raw(cwd, &["rev-parse", "--show-prefix"]).await;
    let prefix = prefix.unwrap_or_default();
    let prefix = prefix.trim_end_matches(['\r', '\n']).trim_end_matches('/');
    if prefix.is_empty() {
        return (top.to_path_buf(), None);
    }
    let folder = top.join(prefix);
    // A link that was committed there must not lead out of the worktree.
    let inside = match (folder.canonicalize(), top.canonicalize()) {
        (Ok(folder), Ok(top)) => folder.is_dir() && folder.starts_with(top),
        _ => false,
    };
    if inside {
        (folder, None)
    } else {
        (top.to_path_buf(), Some(prefix.to_owned()))
    }
}

/// A Git LFS file in the new checkout `dir` that is still its pointer: the filters are
/// off, so none is downloaded. Goes by the attributes and looks at a bounded number of
/// file starts, whatever the size of the repository.
async fn lfs_pointer(dir: &Path) -> Option<String> {
    const LOOK_AT: usize = 1000;
    let args = ["ls-files", "-z", "--", ":(attr:filter=lfs)"];
    let (list, _) = crate::review::git_capped(dir, &args, 256 * 1024)
        .await
        .ok()?;
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        list.split(|b| *b == 0)
            .filter_map(|rel| std::str::from_utf8(rel).ok())
            .filter(|rel| !rel.is_empty())
            .take(LOOK_AT)
            .find(|rel| is_lfs_pointer(&dir.join(rel)))
            .map(str::to_owned)
    })
    .await
    .ok()?
}

fn is_lfs_pointer(file: &Path) -> bool {
    use std::io::Read;
    const START: &[u8] = b"version https://git-lfs.github.com/spec/";
    let mut start = [0; START.len()];
    std::fs::symlink_metadata(file).is_ok_and(|m| m.is_file() && m.len() < 1024)
        && std::fs::File::open(file).is_ok_and(|mut f| f.read_exact(&mut start).is_ok())
        && start == START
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
                        let remove = ["worktree", "remove", "--force", &path];
                        if git_long(&c.root, &remove, CHECKOUT_LIMIT).await.is_ok() {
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
    create_within(cwd, name, base, CHECKOUT_LIMIT).await
}

/// [`create_with`] for a name nobody typed: when it is taken, the next free one behind it
/// (`name-2`, `name-3`, …).
pub async fn create_numbered(
    cwd: &Path,
    name: &str,
    base: Option<&str>,
) -> Result<Created, String> {
    // A branch `seeagents` leaves no room for `seeagents/task`, whatever its number.
    let mut flat = false;
    for (at, _) in name.match_indices('/') {
        let folder = format!("refs/heads/{}", &name[..at]);
        let args = ["show-ref", "--verify", "--quiet", &folder];
        flat |= git(cwd, &args).await.is_ok();
    }
    let name = &if flat {
        name.replace('/', "-")
    } else {
        name.to_owned()
    };
    let mut made = create_with(cwd, name, base).await;
    for n in 2..=50 {
        if !matches!(&made, Err(e) if e == "branch_exists" || e == "worktree_exists") {
            break;
        }
        // A name that got this far is plain ASCII of at most 60 characters.
        let number = format!("-{n}");
        let start = &name[..name.len().min(60 - number.len())];
        made = create_with(cwd, &format!("{start}{number}"), base).await;
    }
    made
}

async fn create_within(
    cwd: &Path,
    name: &str,
    base: Option<&str>,
    limit: Duration,
) -> Result<Created, String> {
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
    let new_parent = match std::fs::create_dir(&parent_dir) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(e.to_string()),
    };
    check_parent()?;
    // On its own: a client that goes away must not leave half a checkout.
    let added = tokio::spawn(add(
        root.clone(),
        dir.clone(),
        name.to_owned(),
        start,
        limit,
    ));
    if let Err(e) = added.await.map_err(|e| e.to_string())? {
        if new_parent {
            // Only when nothing else was put into it.
            let _ = std::fs::remove_dir(&parent_dir);
        }
        return Err(e);
    }
    check_parent()?;
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Err("unsafe_worktree_parent".into());
    }
    let (from, to) = (root.clone(), dir.clone());
    let (copied, mut skipped) =
        tokio::task::spawn_blocking(move || crate::worktree_setup::copy_includes(&from, &to))
            .await
            .unwrap_or_default();
    if let Some(path) = lfs_pointer(&dir).await {
        skipped.push(crate::worktree_setup::Skipped {
            path,
            reason: "lfs_pointer",
        });
    }
    Ok(Created {
        path: dir,
        root,
        branch: name.to_owned(),
        copied,
        skipped,
    })
}

/// Tests that start Git run in a process of their own, where it reads a configuration
/// made for them instead of this user's.
#[cfg(test)]
pub(crate) mod own_git {
    use super::*;

    const MARK: &str = "SEEAGENTS_TEST_OWN_GIT";
    const CONFIG: &str = "[user]\n\tname = t\n\temail = t@t\n[init]\n\tdefaultBranch = main\n\
        [commit]\n\tgpgSign = false\n[protocol \"file\"]\n\tallow = always\n";

    /// False in the process Git may be started in. Otherwise the calling test was run
    /// there (its failure is this one's) and has nothing left to do.
    pub fn ran_apart() -> bool {
        if std::env::var_os(MARK).is_some() {
            return false;
        }
        let config = std::env::temp_dir().join(format!("seeagents-git-{}", uuid::Uuid::new_v4()));
        std::fs::write(&config, CONFIG).unwrap();
        let ran = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(MARK, "1")
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status();
        std::fs::remove_file(&config).unwrap();
        assert!(ran.unwrap().success());
        true
    }

    pub fn sh(dir: &Path, args: &[&str]) -> String {
        assert!(std::env::var_os(MARK).is_some());
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {said}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// A repository `<temp>/app` with `files` in its first commit.
    pub fn repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        // Git takes the `\\?\` form Windows gives here for the name of a host.
        let base = base.to_str().unwrap();
        let repo = Path::new(base.strip_prefix(r"\\?\").unwrap_or(base)).join("app");
        std::fs::create_dir(&repo).unwrap();
        sh(&repo, &["init", "-q"]);
        for (file, text) in files {
            std::fs::write(repo.join(file), text).unwrap();
        }
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-q", "-m", "init"]);
        (temp, repo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_branch_named_like_the_folder_of_new_ones_does_not_stop_them() {
        if own_git::ran_apart() {
            return;
        }
        let (_tmp, root) = own_git::repo(&[("a.txt", "a")]);
        own_git::sh(&root, &["branch", "seeagents"]);
        let made = create_numbered(&root, "seeagents/task", None)
            .await
            .unwrap();
        assert!(Path::new(&made.path).is_dir());
        let branches = own_git::sh(&root, &["branch", "--list", "seeagents-task"]);
        assert!(branches.contains("seeagents-task"));
        own_git::sh(&root, &["branch", "team/task"]);
        let made = create_numbered(&root, "team/task/fix", None).await.unwrap();
        assert_eq!(made.branch, "team-task-fix");
    }

    #[tokio::test]
    async fn lfs_files_left_as_pointers_are_told() {
        if own_git::ran_apart() {
            return;
        }
        let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:0\nsize 9\n";
        let (_temp, repo) = own_git::repo(&[
            (".gitattributes", "*.bin filter=lfs diff=lfs -text\n"),
            ("a.bin", "committed as it is"),
            ("b.bin", pointer),
            ("notes.txt", pointer),
        ]);
        let made = create_with(&repo, "one", None).await.unwrap();
        let told: Vec<_> = made.skipped.iter().map(|s| (&*s.path, s.reason)).collect();
        assert_eq!(told, [("b.bin", "lfs_pointer")]);

        // The attribute alone, or text that looks like a pointer, is nothing to tell.
        own_git::sh(&repo, &["rm", "-q", "b.bin"]);
        own_git::sh(&repo, &["commit", "-q", "-m", "none left"]);
        let made = create_with(&repo, "two", None).await.unwrap();
        assert_eq!(made.skipped, []);
    }

    #[tokio::test]
    async fn a_failed_creation_takes_back_only_what_it_made() {
        if own_git::ran_apart() {
            return;
        }
        let (temp, repo) = own_git::repo(&[("a.txt", "a"), ("b.txt", "b")]);
        let blob = own_git::sh(&repo, &["rev-parse", "HEAD:b.txt"]);
        let blob = repo.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
        let aside = temp.path().join("blob");
        own_git::sh(&repo, &["branch", "mine"]);
        let branches = own_git::sh(&repo, &["branch", "--format=%(refname) %(objectname)"]);
        let trees = own_git::sh(&repo, &["worktree", "list", "--porcelain"]);
        let parent = temp.path().join("app.worktrees");

        // The checkout stops halfway: a file's content cannot be read.
        std::fs::rename(&blob, &aside).unwrap();
        create_with(&repo, "feat/x", None).await.unwrap_err();
        // A branch that was there before stays, and no folder is left for it.
        create_with(&repo, "mine", None).await.unwrap_err();
        assert!(!parent.exists());
        // So do a folder and what is in it.
        std::fs::create_dir_all(parent.join("theirs")).unwrap();
        std::fs::write(parent.join("theirs/file"), "kept").unwrap();
        assert_eq!(
            create_with(&repo, "theirs", None).await.unwrap_err(),
            "worktree_exists"
        );
        assert!(parent.join("theirs/file").is_file());
        assert_eq!(
            own_git::sh(&repo, &["branch", "--format=%(refname) %(objectname)"]),
            branches
        );
        assert_eq!(
            own_git::sh(&repo, &["worktree", "list", "--porcelain"]),
            trees
        );

        // The same name works once the cause is gone.
        std::fs::rename(&aside, &blob).unwrap();
        create_with(&repo, "feat/x", None).await.unwrap();

        // An earlier worktree whose folder is away keeps its registration.
        let away = parent.join("away");
        own_git::sh(
            &repo,
            &["worktree", "add", "-q", "--detach", away.to_str().unwrap()],
        );
        std::fs::remove_dir_all(&away).unwrap();
        let trees = own_git::sh(&repo, &["worktree", "list", "--porcelain"]);
        create_with(&repo, "away", None).await.unwrap_err();
        assert!(!away.exists());
        assert_eq!(
            own_git::sh(&repo, &["worktree", "list", "--porcelain"]),
            trees
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_creation_cut_off_halfway_leaves_nothing_behind() {
        use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
        if own_git::ran_apart() {
            return;
        }
        let (temp, repo) = own_git::repo(&[("a.txt", "a")]);
        // The checkout waits for the attributes, which nobody writes.
        let attributes = repo.join(".git/info/attributes");
        let fifo = std::ffi::CString::new(attributes.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid C string; the result is checked.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let parent = temp.path().join("app.worktrees");
        let limit = Duration::from_millis(2500);
        let mut halfway = false;
        let made = tokio::select! {
            made = create_within(&repo, "slow", None, limit) => made,
            _ = async {
                loop {
                    halfway |= parent.join("slow/.git").exists();
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            } => unreachable!(),
        };
        assert_eq!(made.unwrap_err(), "git_timeout");
        assert!(halfway, "cut off in the middle of the checkout");
        // Nothing reads the pipe any more: the checkout ended too.
        let open = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&attributes);
        assert_eq!(open.unwrap_err().raw_os_error(), Some(libc::ENXIO));
        std::fs::remove_file(&attributes).unwrap();
        assert!(!parent.exists());
        assert!(!repo.join(".git/worktrees/slow").exists());
        assert_eq!(own_git::sh(&repo, &["branch", "--list", "slow"]), "");
        create_with(&repo, "slow", None).await.unwrap();
    }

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
