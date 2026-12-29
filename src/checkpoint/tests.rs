use super::*;
use std::fs;
use std::process::Command;

const PROVIDER: ProviderKind = ProviderKind::Claude;
const SESSION: &str = "test-session";

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("rewind-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let fixture = Self(dir);
        fixture.git(&["init", "-q"]);
        fixture.git(&["config", "user.name", "Test"]);
        fixture.git(&["config", "user.email", "test@example.invalid"]);
        fixture.git(&["config", "commit.gpgsign", "false"]);
        fixture
    }
    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        text(&out.stdout)
    }
    fn put(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }
    async fn repo(&self, path: &str) -> Repo {
        repo_of(&self.0.join(path)).await.unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn capture(repo: &Repo, prompt: &str) -> u32 {
    let commit = snapshot(repo, KIND_TURN, prompt).await.unwrap();
    record(repo, PROVIDER, SESSION, &commit).await.unwrap()
}

#[tokio::test]
async fn rewind_keeps_files_saved_after_the_undo_snapshot() {
    let f = Fixture::new();
    f.put("edited", "original");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "initial"]);
    let repo = f.repo("").await;
    f.put("edited", "preview");
    f.put("new", "preview");
    let now = snapshot(&repo, KIND_REWIND, "test").await.unwrap();
    let entries = diff(&repo, &now, "HEAD").await.unwrap();
    for name in ["edited", "new"] {
        f.put(name, "late save");
    }
    let (written, removed, failed) = restore_entries(&repo, "HEAD", &entries).await.unwrap();
    assert_eq!((written, removed, failed.len()), (0, 0, 2));
    for name in ["edited", "new"] {
        assert_eq!(f.read(name), "late save");
    }
}

#[tokio::test]
async fn snapshot_restore_and_undo_preserve_head_index_ignored_and_sibling() {
    let f = Fixture::new();
    f.put(".gitignore", "*.ignored\n");
    f.put("work/changed", "head");
    f.put("work/deleted", "keep me");
    f.put("outside", "outside head");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-qm", "initial"]);
    f.put("work/changed", "staged");
    f.git(&["add", "work/changed"]);
    f.put("work/changed", "before prompt");
    f.put("work/untracked", "untracked before prompt");
    f.put("work/cache.ignored", "ignored");
    let index = fs::read(f.0.join(".git/index")).unwrap();
    let branch = f.git(&["symbolic-ref", "HEAD"]);
    let head = f.git(&["rev-parse", "HEAD"]);
    let repo = f.repo("work").await;
    let n = capture(&repo, "fix it").await;
    assert_eq!(n, 1);
    assert_eq!(
        checkpoints(&repo, PROVIDER, SESSION).await[0].prompt_hash,
        prompt_hash("fix it")
    );
    assert_eq!(fs::read(f.0.join(".git/index")).unwrap(), index);
    f.put("work/changed", "after");
    f.put("work/new", "new file");
    fs::remove_file(f.0.join("work/deleted")).unwrap();
    f.put("outside", "leave untouched");
    f.put("work/cache.ignored", "ignored after");
    let p = preview_at(&repo, PROVIDER, SESSION, n).await.unwrap();
    assert_eq!(p.total, 3);
    assert!(p.files.contains(&FileChange {
        path: "new".into(),
        change: Change::Remove
    }));
    f.put("work/changed", "changed after preview");
    assert_eq!(
        restore_at(&repo, PROVIDER, SESSION, n, &p.tree)
            .await
            .unwrap_err(),
        "preview_changed"
    );
    let p = preview_at(&repo, PROVIDER, SESSION, n).await.unwrap();
    let restored = restore_at(&repo, PROVIDER, SESSION, n, &p.tree)
        .await
        .unwrap();
    assert!(restored.failed.is_empty(), "{:?}", restored.failed);
    assert_eq!(restored.undo, 2);
    assert_eq!(f.read("work/changed"), "before prompt");
    assert_eq!(f.read("work/deleted"), "keep me");
    assert_eq!(f.read("work/untracked"), "untracked before prompt");
    assert!(!f.0.join("work/new").exists());
    assert_eq!(f.read("work/cache.ignored"), "ignored after");
    assert_eq!(f.read("outside"), "leave untouched");
    let p = preview_at(&repo, PROVIDER, SESSION, restored.undo)
        .await
        .unwrap();
    let undo = restore_at(&repo, PROVIDER, SESSION, restored.undo, &p.tree)
        .await
        .unwrap();
    assert!(undo.failed.is_empty(), "{:?}", undo.failed);
    assert_eq!(f.read("work/changed"), "changed after preview");
    assert_eq!(f.read("work/new"), "new file");
    assert!(!f.0.join("work/deleted").exists());
    assert_eq!(fs::read(f.0.join(".git/index")).unwrap(), index);
    assert_eq!(f.git(&["symbolic-ref", "HEAD"]), branch);
    assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
}

#[tokio::test]
async fn a_rewind_git_cannot_write_leaves_the_changed_files_in_place() {
    let f = Fixture::new();
    f.put("edited", "original");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "base"]);
    let blob = f.git(&["rev-parse", "HEAD:edited"]);
    f.put("edited", "changed");
    let repo = f.repo("").await;
    let now = snapshot(&repo, KIND_REWIND, "").await.unwrap();
    let entries = diff(&repo, &now, "HEAD").await.unwrap();
    // The earlier version cannot be read any more, as with a damaged or full disk.
    let object = f.0.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    #[cfg(windows)]
    {
        let mut p = fs::metadata(&object).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        fs::set_permissions(&object, p).unwrap();
    }
    fs::remove_file(object).unwrap();
    let (written, removed, failed) = restore_entries(&repo, "HEAD", &entries).await.unwrap();
    assert_eq!((written, removed), (0, 0));
    assert!(!failed.is_empty());
    assert_eq!(f.read("edited"), "changed");
    assert!(!fs::read_dir(&f.0).unwrap().any(|e| {
        let name = e.unwrap().file_name();
        name.to_string_lossy().starts_with(".seeagents-rewind")
    }));
}

#[tokio::test]
async fn rewind_restores_case_only_rename() {
    let f = Fixture::new();
    f.put("Foo.ts", "before");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "initial"]);
    let repo = f.repo("").await;
    let n = capture(&repo, "rename file").await;
    f.git(&["mv", "-f", "Foo.ts", "foo.ts"]);
    let p = preview_at(&repo, PROVIDER, SESSION, n).await.unwrap();
    let restored = restore_at(&repo, PROVIDER, SESSION, n, &p.tree)
        .await
        .unwrap();
    assert!(restored.failed.is_empty(), "{:?}", restored.failed);
    let names: Vec<_> = fs::read_dir(&f.0)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(names.iter().any(|n| n == "Foo.ts"));
    assert!(!names.iter().any(|n| n == "foo.ts"));
    assert_eq!(f.read("Foo.ts"), "before");
}

#[tokio::test]
async fn retention_scope_and_unborn_repository() {
    let f = Fixture::new();
    f.put("work/file", "first");
    let repo = f.repo("work").await;
    let n = capture(&repo, "first").await;
    let commit = commit_of(&repo, PROVIDER, SESSION, n).await.unwrap();
    assert!(
        commit_of(&f.repo("").await, PROVIDER, SESSION, n)
            .await
            .is_err()
    );
    for _ in 0..MAX_PER_SESSION {
        record(&repo, PROVIDER, SESSION, &commit).await.unwrap();
    }
    let list = checkpoints(&repo, PROVIDER, SESSION).await;
    assert_eq!(list.len(), MAX_PER_SESSION);
    assert_eq!(list[0].n, 2);
    assert_eq!(list.last().unwrap().n as usize, MAX_PER_SESSION + 1);
    assert!(!f.0.join(".git/index").exists());
    assert!(forget(&repo, PROVIDER, SESSION).await);
    assert!(checkpoints(&repo, PROVIDER, SESSION).await.is_empty());
}

#[test]
fn picks_conversation_point_only_from_user_record() {
    let f = Fixture::new();
    let claude = r#"{"type":"user","parentUuid":"assistant-previous"}"#;
    f.put("log", claude);
    assert_eq!(
        claude_point(fs::File::open(f.0.join("log")).unwrap(), 0).unwrap(),
        "assistant-previous"
    );
    f.put("log", r#"{"type":"user","parentUuid":null}"#);
    assert_eq!(
        claude_point(fs::File::open(f.0.join("log")).unwrap(), 0).unwrap(),
        ""
    );
    let preceding = concat!(
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\",\"turn_id\":\"turn-one\"}}\n",
        "{\"type\":\"turn_context\",\"payload\":{\"turn_id\":\"turn-one\"}}\n",
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\",\"turn_id\":\"turn-two\"}}\n",
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"text\":\"<environment_context>cwd</environment_context>\"}]}}\n"
    );
    f.put("log", &format!("{preceding}{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"hello\"}}}}\n"));
    assert_eq!(
        codex_point(
            fs::File::open(f.0.join("log")).unwrap(),
            preceding.len() as u64
        )
        .unwrap(),
        "turn-one"
    );
    assert!(codex_point(fs::File::open(f.0.join("log")).unwrap(), 0).is_err());
    // Written while a turn ran: not a place to branch from.
    f.put("log", r#"{"type":"attachment","parentUuid":"a","attachment":{"type":"queued_command","prompt":"hi"}}"#);
    assert_eq!(
        claude_point(fs::File::open(f.0.join("log")).unwrap(), 0).unwrap_err(),
        "conversation_unsupported"
    );
}

#[test]
fn the_same_words_sent_into_a_running_codex_turn_are_no_place_to_branch() {
    let f = Fixture::new();
    let turn = |id: &str| {
        format!(
            "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_started\",\"turn_id\":\"{id}\"}}}}\n"
        )
    };
    let item = "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"text\":\"continue\"}]}}\n";
    let msg = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"continue\"}}\n";
    let call = "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"shell\"}}\n";
    let start = turn("one") + &turn("two");
    let point = |before: String, selected: &str| {
        f.put("log", &format!("{before}{selected}"));
        codex_point(
            fs::File::open(f.0.join("log")).unwrap(),
            before.len() as u64,
        )
    };
    assert_eq!(point(start.clone(), item).unwrap(), "one");
    // Codex writes a message twice.
    assert_eq!(point(format!("{start}{item}"), msg).unwrap(), "one");
    assert!(point(format!("{start}{item}{msg}{call}"), item).is_err());
    assert!(point(format!("{start}{msg}{call}"), item).is_err());
    assert!(point(format!("{start}{item}{msg}"), item).is_err());
}

#[tokio::test]
async fn no_repo_and_large_untracked_snapshot_is_refused() {
    let f = Fixture::new();
    assert!(repo_of(&f.0.join("missing")).await.is_none());
    let file = fs::File::create(f.0.join("large")).unwrap();
    file.set_len(MAX_UNTRACKED_FILE + 1).unwrap();
    let repo = f.repo("").await;
    assert_eq!(
        snapshot(&repo, KIND_TURN, "test").await.unwrap_err(),
        "large_untracked_file; file: large"
    );
    // The reason stays visible (the rewind dialog lists it) until a snapshot works.
    let failure = || failures().lock().unwrap().get(&repo.top).cloned();
    assert!(begin(Some(&f.0), "test").await.0.is_none());
    assert!(failure().is_some());
    fs::remove_file(f.0.join("large")).unwrap();
    let saved = begin(Some(&f.0), "test").await.0.is_some();
    assert_eq!(saved, failure().is_none());
}

#[tokio::test]
async fn crlf_worktree_bytes_are_restored_not_the_normalized_index() {
    let f = Fixture::new();
    f.git(&["config", "core.autocrlf", "true"]);
    f.put(".gitattributes", "*.txt text eol=crlf\n");
    f.put("file.txt", "before\r\n");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-qm", "initial"]);
    let repo = f.repo("").await;
    let n = capture(&repo, "edit").await;
    f.put("file.txt", "after\n");
    let p = preview_at(&repo, PROVIDER, SESSION, n).await.unwrap();
    let res = restore_at(&repo, PROVIDER, SESSION, n, &p.tree)
        .await
        .unwrap();
    assert!(res.failed.is_empty());
    assert_eq!(f.read("file.txt"), "before\r\n");
}

#[test]
fn forks_after_assistant_record_without_including_later_replies() {
    let f = Fixture::new();
    f.put("log", r#"{"type":"assistant","uuid":"reply-one","message":{"content":[{"type":"text","text":"Hello"}]}}"#);
    assert_eq!(
        claude_assistant_point(fs::File::open(f.0.join("log")).unwrap(), 0).unwrap(),
        "reply-one"
    );
    f.put("log", r#"{"type":"assistant","uuid":"reply-two","message":{"content":[{"type":"text","text":"Hello"},{"type":"tool_use"}]}}"#);
    assert!(claude_assistant_point(fs::File::open(f.0.join("log")).unwrap(), 0).is_err());

    let prefix = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\",\"turn_id\":\"turn-one\"}}\n";
    let reply =
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"agent_message\",\"message\":\"Hello\"}}\n";
    let mirror = "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"text\":\"Hello\"}]}}\n";
    let done = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\",\"turn_id\":\"turn-one\"}}\n";
    let later =
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"agent_message\",\"message\":\"Later\"}}\n";
    f.put("log", &format!("{prefix}{reply}{mirror}{done}{later}"));
    assert_eq!(
        codex_assistant_point(
            fs::File::open(f.0.join("log")).unwrap(),
            prefix.len() as u64
        )
        .unwrap(),
        "turn-one"
    );
    f.put("log", &format!("{prefix}{reply}{later}{done}"));
    assert!(
        codex_assistant_point(
            fs::File::open(f.0.join("log")).unwrap(),
            prefix.len() as u64
        )
        .is_err()
    );
    f.put("log", &format!("{prefix}{reply}"));
    assert!(
        codex_assistant_point(
            fs::File::open(f.0.join("log")).unwrap(),
            prefix.len() as u64
        )
        .is_err()
    );
}

#[test]
fn putting_a_file_back_never_replaces_a_newer_save() {
    let dir = tempfile::tempdir().unwrap();
    let (backup, file) = (dir.path().join("0"), dir.path().join("a.txt"));
    let read = |p: &Path| std::fs::read_to_string(p).unwrap();
    std::fs::write(&backup, "changed").unwrap();
    std::fs::write(&file, "earlier").unwrap();
    let ours = saved_at(&file);
    // Saved by an editor after it was looked at, or not known at all.
    std::fs::write(&file, "typed just now").unwrap();
    for known in [ours, None] {
        assert!(put_back(&backup, &file, known).is_err());
        assert_eq!(
            (&*read(&backup), &*read(&file)),
            ("changed", "typed just now")
        );
    }
    assert!(put_back(&backup, &file, saved_at(&file)).is_ok());
    assert_eq!(read(&file), "changed");
    std::fs::rename(&file, &backup).unwrap();
    assert!(put_back(&backup, &file, None).is_ok());
    assert_eq!(read(&file), "changed");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
