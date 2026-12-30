//! Claude goes on with a background command (a build, a dev server) after its turn.
use super::*;

const P: ProviderKind = ProviderKind::Claude;

/// Answers every message (kept in `got`) and says what the test puts in `emit`.
const SCRIPT: &str = r#"
echo run >> runs
(while kill -0 $$ 2>/dev/null; do
    if [ -f emit ]; then mv emit emitted; cat emitted; fi
    sleep 0.02
done) &
while IFS= read -r line; do
    printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"running"}'
    printf '%s\n' "$line" >> got
    printf '%s\n' '{"type":"result","is_error":false}'
    printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"idle"}'
done
"#;

async fn started() -> FakeClaude {
    let fake = FakeClaude::new(SCRIPT);
    fake.start("first").await;
    settled(&fake, 1).await;
    fake
}

/// `n` messages were answered and nothing runs.
async fn settled(fake: &FakeClaude, n: usize) {
    wait_for("the turn to end", || {
        lines(fake, "got") == n && crate::sessions::owned::owned_idle(P, &fake.id)
    })
    .await;
    // Read, and its idle too.
    say(fake, &[]).await;
}

fn lines(fake: &FakeClaude, name: &str) -> usize {
    fs::read_to_string(fake.dir.join(name)).map_or(0, |text| text.lines().count())
}

/// Claude writes `frames`; returns once SeeAgents has read them.
async fn say(fake: &FakeClaude, frames: &[Value]) {
    let mark = new_uuid();
    let mut text = String::new();
    for frame in frames {
        text.push_str(&format!("{frame}\n"));
    }
    let last = json!({"type": "prompt_suggestion", "suggestion": mark});
    text.push_str(&format!("{last}\n"));
    fs::write(fake.dir.join("next"), text).unwrap();
    fs::rename(fake.dir.join("next"), fake.dir.join("emit")).unwrap();
    let view = live::subscribe(P, &fake.id);
    wait_for("the frames to be read", || {
        view.borrow().suggestion.as_deref() == Some(&mark)
    })
    .await;
}

fn running(tasks: &[&str]) -> Value {
    let tasks: Vec<Value> = tasks
        .iter()
        .map(|id| json!({"task_id": id, "task_type": "local_bash", "description": "npm run dev"}))
        .collect();
    json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks})
}

async fn send_with(fake: &FakeClaude, prompt: &str, args: &[&str]) -> Result<Sent, StartFailed> {
    send(
        Cli::Claude,
        &fake.dir.join("claude"),
        Some(&fake.dir),
        &fake.id,
        prompt,
        args.iter().map(|arg| arg.to_string()).collect(),
        false,
    )
    .await
}

#[tokio::test]
async fn a_process_with_background_tasks_is_kept_until_they_end() {
    // It sweeps every session of the test program.
    if crate::keep_awake::run_isolated() {
        return;
    }
    let fake = started().await;
    let k = key(P, &fake.id);
    let room = || registry::room(&registry::list(), 1);
    assert_eq!(room(), registry::Room::Evict(k.clone()));

    say(&fake, &[running(&["dev", "build"])]).await;
    sweep(Duration::ZERO).await;
    assert!(holds(P, &fake.id).await);
    assert!(!OWNED.lock().await[&k].in_turn.retired(), "idle for long");
    let released = release(&mut *OWNED.lock().await, &k, false);
    assert!(released.is_none(), "the limit");
    let told = || live::subscribe(P, &fake.id).borrow().background_tasks;
    assert_eq!(told(), 2);
    assert_eq!(room(), registry::Room::Full);

    // The same settings: into the process at once.
    fake.send("second").await;
    settled(&fake, 2).await;
    // Other ones need a new process.
    for args in [
        &["--model", "opus"][..],
        &["--permission-mode=bypassPermissions"],
    ] {
        let refused = send_with(&fake, "third", args).await.err().unwrap();
        assert_eq!(refused.message, "background_tasks_running");
        assert!(!refused.uncertain);
    }
    assert_eq!((lines(&fake, "runs"), lines(&fake, "got")), (1, 2));

    // One of them ended: the set is always the whole one.
    say(&fake, &[running(&["dev"])]).await;
    sweep(Duration::ZERO).await;
    assert!(!OWNED.lock().await[&k].in_turn.retired());
    say(&fake, &[running(&[])]).await;
    assert_eq!(room(), registry::Room::Evict(k.clone()));
    send_with(&fake, "third", &["--model", "opus"])
        .await
        .unwrap();
    settled(&fake, 3).await;
    assert_eq!((lines(&fake, "runs"), told()), (2, 0));
    sweep(Duration::ZERO).await;
    fake.wait_exit().await;
}

/// A dev server never ends by itself: the user can end it, or keep the old settings.
#[tokio::test]
async fn a_message_need_not_wait_for_background_tasks() {
    let fake = started().await;
    say(&fake, &[running(&["dev"])]).await;
    let send_as = async |how: How| {
        let args = vec!["--model".to_owned(), "opus".to_owned()];
        let bin = fake.dir.join("claude");
        let dir = Some(fake.dir.as_path());
        send(Cli::Claude, &bin, dir, &fake.id, "next", args, how).await
    };
    let join = How {
        join: true,
        ..How::default()
    };
    send_as(join).await.unwrap();
    settled(&fake, 2).await;
    assert_eq!(lines(&fake, "runs"), 1);
    assert!(send_as(How::default()).await.is_err());
    let end_tasks = How {
        end_tasks: true,
        ..How::default()
    };
    send_as(end_tasks).await.unwrap();
    settled(&fake, 3).await;
    assert_eq!(lines(&fake, "runs"), 2);
    // They ended with the process: nothing is in the way of the next change.
    fake.send("back to the default").await;
    settled(&fake, 4).await;
    assert_eq!(lines(&fake, "runs"), 3);
}

/// The token in the process cannot be renewed: a new process is worth ending the tasks
/// only once the token is of no use, and then not unasked.
#[tokio::test]
async fn a_login_about_to_expire_does_not_end_background_tasks() {
    if crate::keep_awake::run_in_empty_home() {
        return;
    }
    let now = chrono::Utc::now().timestamp();
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(crate::store::Store::load_from(dir.path()));
    crate::provider_login::init(dir.path(), &store, &reqwest::Client::new());
    let account = serde_json::from_value(json!({
        "id": "newer", "label": "x", "provider": "claude", "source": "o_auth", "enabled": false,
        "credentials": {"access_token": "fixture", "expires_at": now + 3600},
    }))
    .unwrap();
    store.upsert_account(account).await.unwrap();
    crate::provider_login::choose(P, Some("newer"))
        .await
        .unwrap();

    let fake = started().await;
    let k = key(P, &fake.id);
    let expires = async |at: i64| {
        OWNED.lock().await.get_mut(&k).unwrap().login_expires = Some(at);
    };
    say(&fake, &[running(&["dev"])]).await;
    expires(now + 60).await;
    fake.send("second").await;
    settled(&fake, 2).await;
    assert_eq!(lines(&fake, "runs"), 1);
    expires(now - 60).await;
    let refused = send_with(&fake, "third", &[]).await.err().unwrap();
    assert_eq!(refused.message, BACKGROUND);
    say(&fake, &[running(&[])]).await;
    fake.send("third").await;
    settled(&fake, 3).await;
    assert_eq!(lines(&fake, "runs"), 2);
    // On the newest login it goes on; one renewed elsewhere meanwhile replaces it,
    // however long the old one had left.
    fake.send("fourth").await;
    settled(&fake, 4).await;
    assert_eq!(lines(&fake, "runs"), 2);
    expires(now + 1800).await;
    fake.send("fifth").await;
    settled(&fake, 5).await;
    assert_eq!(lines(&fake, "runs"), 3);
    // On the login of Claude Code itself, which is of another account by now.
    OWNED.lock().await.get_mut(&k).unwrap().cli_login = Some("switched".into());
    fake.send("sixth").await;
    settled(&fake, 6).await;
    assert_eq!(lines(&fake, "runs"), 4);
}

#[test]
fn background_tasks_are_counted_from_what_claude_says() {
    let mut turns = TurnState::new("m".into());
    let mut after = |frame: Value| {
        assert!(turns.task_frame(&frame));
        turns.background()
    };
    let system = |subtype: &str, id: &str, more: Value| {
        let mut frame = json!({"type": "system", "subtype": subtype, "task_id": id});
        frame
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        frame
    };
    // Before 2.1.203: only a start and an end.
    let started = |id: &str| system("task_started", id, json!({}));
    assert_eq!(after(started("a")), 1);
    assert_eq!(after(started("b")), 2);
    let ended = json!({"status": "completed"});
    assert_eq!(after(system("task_notification", "a", ended)), 1);
    // The end of `b` was missed.
    let Some(long_ago) = Instant::now().checked_sub(TASKS_FOR) else {
        return;
    };
    turns.tasks.insert("b".into(), long_ago);
    assert_eq!(turns.background(), 0);
    // One in the foreground is part of the turn.
    let foreground = system("task_started", "c", json!({"is_backgrounded": false}));
    turns.task_frame(&foreground);
    assert_eq!(turns.background(), 0);

    // The full set is taken as it is, and the other frames no longer count.
    let mut set = running(&["dev", "watcher"]);
    set["tasks"][1]["ambient"] = json!(true);
    assert!(turns.task_frame(&set));
    assert_eq!(turns.background(), 1);
    assert!(!turns.task_frame(&started("d")));
    turns.tasks.insert("dev".into(), long_ago);
    assert_eq!(turns.background(), 1, "Claude says when it ends");
    assert!(turns.task_frame(&running(&[])));
    assert_eq!(turns.background(), 0);
}
