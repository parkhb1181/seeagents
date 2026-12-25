use super::*;

#[tokio::test]
async fn a_line_that_is_not_utf8_does_not_end_the_reading() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"running"}'
printf '{"type":"assistant","note":"\377\376"}\n'
printf '%s\n' '{"type":"control_request","request_id":"after-bad-bytes","request":{"subtype":"can_use_tool","tool_name":"Read","input":{}}}'
IFS= read -r reply
printf '%s\n' "$reply" > reply
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"idle"}'
IFS= read -r finish
"#,
    );
    let p = ProviderKind::Claude;
    let pane = live::subscribe(p, &fake.id);
    fake.start("first").await;
    wait_for("the approval after the broken line", || {
        !pane.borrow().approvals.is_empty()
    })
    .await;
    let ask = pane.borrow().approvals[0].id.clone();
    assert!(
        crate::approvals::answer(
            &ask,
            crate::approvals::Reply {
                decision: crate::approvals::Decision::Allow,
                answers: None,
            }
        )
        .await
    );
    assert_eq!(
        fake.read_json("reply").await["response"]["request_id"],
        "after-bad-bytes"
    );
    wait_for("the idle state after the broken line", || {
        !is_busy(p, &fake.id) && !pane.borrow().running
    })
    .await;
    fake.send("finish").await;
    fake.wait_exit().await;
}

#[tokio::test]
async fn a_claude_that_learns_to_suggest_is_restarted_and_its_suggestion_shown() {
    let fake = FakeClaude::new(
        r#"
printf '%s\n' "$*" >> args
IFS= read -r line
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"running"}'
case "$*" in *--prompt-suggestions*)
printf '%s\n' '{"type":"prompt_suggestion","suggestion":"run the tests"}';; esac
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"idle"}'
IFS= read -r finish
"#,
    );
    let p = ProviderKind::Claude;
    let pane = live::subscribe(p, &fake.id);
    fake.start("first").await;
    wait_for("the first turn to end", || !is_busy(p, &fake.id)).await;
    assert_eq!(pane.borrow().suggestion, None);
    // Updated meanwhile.
    fs::write(fake.dir.join("suggests"), "").unwrap();
    fake.send("second").await;
    wait_for("the suggestion", || {
        pane.borrow().suggestion.as_deref() == Some("run the tests")
    })
    .await;
    let args = fs::read_to_string(fake.dir.join("args")).unwrap();
    let with: Vec<_> = args
        .lines()
        .map(|line| line.contains("--prompt-suggestions true"))
        .collect();
    assert_eq!(with, [false, true]);
    wait_for("the second turn to end", || !is_busy(p, &fake.id)).await;
    fake.send("finish").await;
    fake.wait_exit().await;
}

#[tokio::test]
async fn a_stale_idle_does_not_make_stop_skip_the_next_message() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"running"}'
IFS= read -r second
printf '%s\n' "$second" > second
# The first turn's idle, read only after the second message was written.
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"idle"}'
IFS= read -r third
printf '%s\n' "$third" > third
IFS= read -r interrupt
printf '%s\n' "$interrupt" > interrupt
"#,
    );
    let p = ProviderKind::Claude;
    fake.start("first").await;
    wait_for("the first turn to run", || is_busy(p, &fake.id)).await;
    fake.send("second").await;
    fake.read_json("second").await;
    wait_for("the stale idle", || !is_busy(p, &fake.id)).await;
    let pid = OWNED.lock().await[&key(p, &fake.id)].pid;
    send(
        Cli::Claude,
        &fake.dir.join("claude"),
        Some(&fake.dir),
        &fake.id,
        "third",
        vec!["--model=other".into()],
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        fake.read_json("third").await["message"]["content"][0]["text"],
        "third"
    );
    assert_eq!(OWNED.lock().await[&key(p, &fake.id)].pid, pid);
    assert!(stop(p, &fake.id).await);
    let interrupt = fake.read_json("interrupt").await;
    assert_eq!(interrupt["request"]["subtype"], "interrupt");
    fake.wait_exit().await;
}

#[tokio::test]
async fn a_message_joins_only_a_turn_with_its_own_settings() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"running"}'
while [ -d "$PWD" ] && [ ! -f go ]; do sleep 0.02; done
printf '%s\n' '{"type":"result","is_error":false}'
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"idle"}'
IFS= read -r finish
"#,
    );
    let p = ProviderKind::Claude;
    fake.start("first").await;
    let joins = async |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        fits_turn(&fake.id, &args).await
    };
    let different: [&[&str]; 4] = [
        &["--model=other"],
        &["--effort", "high"],
        &["--settings", r#"{"fastMode":true}"#],
        // Claude takes this one only when it starts.
        &["--permission-mode=bypassPermissions"],
    ];
    assert!(joins(&[]).await);
    // Switched in place, or no setting of the turn at all.
    assert!(joins(&["--permission-mode=plan", "--add-dir=/found/later"]).await);
    for args in different {
        assert!(!joins(args).await, "{args:?}");
    }
    fs::write(fake.dir.join("go"), "").unwrap();
    wait_for("the turn to end", || !is_busy(p, &fake.id)).await;
    for args in different {
        assert!(
            joins(args).await,
            "{args:?}: the next turn starts with them"
        );
    }
    fake.send("finish").await;
    fake.wait_exit().await;
}

#[tokio::test]
async fn what_a_message_does_not_name_is_no_difference() {
    let fake = FakeClaude::new(
        r#"
echo run >> runs
IFS= read -r first
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"running"}'
while [ -d "$PWD" ] && [ ! -f go ]; do sleep 0.02; done
printf '%s\n' '{"type":"result","is_error":false}'
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"idle"}'
IFS= read -r finish
"#,
    );
    let p = ProviderKind::Claude;
    let args = |model: Option<&str>, effort: Option<&str>, fast: Option<&str>| {
        crate::sessions::model_args(p, model, effort, fast)
    };
    *fake.slot.lock().unwrap() = Some(crate::sessions::owned::test_gate::slot().await);
    start_claude(
        &fake.dir.join("claude"),
        &fake.dir,
        &fake.id,
        "first",
        args(Some("opus"), Some("high"), Some("fast")),
        &perm::Picks::new(),
    )
    .await
    .unwrap();
    fake.wait_started().await;
    // As a request says it: absent, or empty for the default.
    let kept = async |model: Option<&str>, effort: Option<&str>, fast: Option<&str>| {
        let mut args = args(model, effort, fast);
        let named = [model.is_some(), effort.is_some(), fast.is_some()];
        keep_choice(Cli::Claude, &fake.id, &mut args, named).await;
        args
    };
    for (model, effort, fast, joins) in [
        (None, None, None, true),
        (None, Some("high"), None, true),
        (Some("opus"), None, Some("fast"), true),
        (Some("haiku"), None, None, false),
        (Some(""), None, None, false),
        (None, Some(""), None, false),
        (None, None, Some(""), false),
    ] {
        let args = kept(model, effort, fast).await;
        assert_eq!(
            fits_turn(&fake.id, &args).await,
            joins,
            "{model:?} {effort:?} {fast:?}"
        );
    }
    fs::write(fake.dir.join("go"), "").unwrap();
    wait_for("the turn to end", || !is_busy(p, &fake.id)).await;
    // Idle: the same process goes on, not one with other settings.
    send(
        Cli::Claude,
        &fake.dir.join("claude"),
        Some(&fake.dir),
        &fake.id,
        "finish",
        kept(None, None, None).await,
        false,
    )
    .await
    .unwrap();
    fake.wait_exit().await;
    let runs = fs::read_to_string(fake.dir.join("runs")).unwrap();
    assert_eq!(runs.lines().count(), 1);
}

#[tokio::test]
async fn an_interrupt_receipt_withdraws_what_it_left_queued() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
IFS= read -r queued
IFS= read -r interrupt
request_id=$(printf '%s' "$interrupt" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
queued_id=$(printf '%s' "$queued" | sed 's/.*"uuid":"\([^"]*\)".*/\1/')
printf '%s\n' "$queued_id" > queued_id
# The receipt comes back at once, before anything else is read.
printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"cancelled":[],"still_queued":["%s"]}}}\n' "$request_id" "$queued_id"
IFS= read -r withdraw
printf '%s\n' "$withdraw" > withdraw
"#,
    );
    let p = ProviderKind::Claude;
    fake.start("first").await;
    fake.send("queued").await;
    assert!(stop(p, &fake.id).await);
    let withdraw = fake.read_json("withdraw").await;
    assert_eq!(withdraw["request"]["subtype"], "cancel_async_message");
    let queued = fs::read_to_string(fake.dir.join("queued_id")).unwrap();
    assert_eq!(withdraw["request"]["message_uuid"], queued.trim());
    fake.wait_exit().await;
}

#[tokio::test]
async fn the_stop_timer_spares_a_turn_claude_starts_after_the_stopped_one() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"running"}'
IFS= read -r interrupt
printf '%s\n' '{"type":"result","is_error":true,"result":"interrupted"}'
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"idle"}'
# A background task wakes Claude: a new turn, no message of ours.
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"running"}'
sleep 6
echo > survived
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"idle"}'
IFS= read -r finish
"#,
    );
    let p = ProviderKind::Claude;
    fake.start("first").await;
    wait_for("the first turn to run", || is_busy(p, &fake.id)).await;
    assert!(stop(p, &fake.id).await);
    // Past the interrupt grace: the new turn's process must still be there.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !fake.dir.join("survived").exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the stop timer ended the turn Claude started on its own");
    assert!(holds(p, &fake.id).await);
    fake.send("finish").await;
    fake.wait_exit().await;
}

#[tokio::test]
async fn a_process_that_stops_reading_holds_up_only_its_own_session() {
    let stuck = FakeClaude::new(
        r#"
IFS= read -r first
sleep 30
"#,
    );
    let other = FakeClaude::new(
        r#"
IFS= read -r first
IFS= read -r second
printf '%s\n' "$second" > second
"#,
    );
    stuck.start("first").await;
    other.start("first").await;
    // Far more than a pipe holds: this write waits on the stuck process.
    let big = "x".repeat(1 << 20);
    let (bin, dir, id) = (
        stuck.dir.join("claude"),
        stuck.dir.clone(),
        stuck.id.clone(),
    );
    let blocked = tokio::spawn(async move {
        let _ = send(Cli::Claude, &bin, Some(&dir), &id, &big, vec![], false).await;
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!blocked.is_finished());
    tokio::time::timeout(Duration::from_secs(3), other.send("second"))
        .await
        .expect("another session's message waited on the stuck process");
    assert_eq!(
        other.read_json("second").await["message"]["content"][0]["text"],
        "second"
    );
    tokio::time::timeout(
        Duration::from_secs(3),
        stop(ProviderKind::Claude, &other.id),
    )
    .await
    .expect("a stop waited on the stuck process");
    blocked.abort();
    other.wait_exit().await;
}

#[tokio::test]
async fn a_process_that_dies_mid_turn_says_so_without_stderr() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"running"}'
exit 3
"#,
    );
    let p = ProviderKind::Claude;
    fake.start("first").await;
    fake.wait_exit().await;
    let k = key(p, &fake.id);
    let err = run_tracker().lock().unwrap().last_error.get(&k).cloned();
    assert!(
        err.as_deref()
            .is_some_and(|e| e.contains("exited unexpectedly")),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_message_stopped_while_its_write_waits_is_not_started_again() {
    let fake = FakeClaude::new(
        r#"
echo run >> runs
IFS= read -r first
sleep 30
"#,
    );
    fake.start("first").await;
    wait_for("the first process to start", || {
        fake.dir.join("runs").is_file()
    })
    .await;
    let stdin = OWNED.lock().await[&key(ProviderKind::Claude, &fake.id)]
        .stdin
        .clone();
    // Far more than a pipe holds: the write waits on the process, which never reads.
    let big = "x".repeat(1 << 20);
    let (bin, dir, id) = (fake.dir.join("claude"), fake.dir.clone(), fake.id.clone());
    let blocked =
        tokio::spawn(
            async move { send(Cli::Claude, &bin, Some(&dir), &id, &big, vec![], false).await },
        );
    wait_for("the blocked stdin write", || stdin.try_lock().is_err()).await;
    assert!(!blocked.is_finished());
    assert!(stop(ProviderKind::Claude, &fake.id).await);
    let sent = tokio::time::timeout(Duration::from_secs(10), blocked)
        .await
        .expect("the send never returned")
        .unwrap();
    // A schedule tells this from a failure it may try again.
    assert!(
        sent.is_err_and(|e| e.stopped),
        "the stopped message was sent again"
    );
    fake.wait_exit().await;
    assert!(!holds(ProviderKind::Claude, &fake.id).await);
    let runs = fs::read_to_string(fake.dir.join("runs")).unwrap();
    assert_eq!(
        runs.lines().count(),
        1,
        "a new process ran the stopped message"
    );
}

#[tokio::test]
async fn mode_receipt_controls_dispatch_and_records_only_accepted_modes() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
for verdict in error error success; do
    IFS= read -r req
    printf '%s\n' "$req" > "req-$verdict"
    id=$(printf '%s' "$req" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
    printf '{"type":"control_response","response":{"subtype":"%s","request_id":"%s","error":"denied"}}\n' "$verdict" "$id"
done
IFS= read -r msg
printf '%s\n' "$msg" > accepted
"#,
    );
    fake.start("first").await;
    let bin = fake.dir.join("claude");
    assert!(!set_claude_mode(&fake.id, "plan").await);
    let send_mode = |prompt| {
        send(
            Cli::Claude,
            &bin,
            Some(&fake.dir),
            &fake.id,
            prompt,
            vec!["--permission-mode=plan".into()],
            false,
        )
    };
    assert!(
        send_mode("rejected")
            .await
            .err()
            .unwrap()
            .message
            .contains("denied")
    );
    assert!(
        OWNED.lock().await[&key(ProviderKind::Claude, &fake.id)]
            .mode
            .is_none()
    );
    send_mode("accepted").await.unwrap();
    for file in ["req-error", "req-success"] {
        assert_eq!(fake.read_json(file).await["request"]["mode"], "plan");
    }
    assert_eq!(
        fake.read_json("accepted").await["message"]["content"][0]["text"],
        "accepted"
    );
    fake.wait_exit().await;
}

#[tokio::test]
async fn stdout_eof_reaps_a_process_waiting_on_stdin() {
    let fake = FakeClaude::new("IFS= read -r first\nexec 1>&-\nIFS= read -r more");
    fake.start("first").await;
    fake.wait_exit().await;
    assert!(!holds(ProviderKind::Claude, &fake.id).await);
}

#[tokio::test]
async fn a_stopped_mode_change_does_not_dispatch_or_restart() {
    tokio::join!(stop_mode_change("success"), stop_mode_change("error"));
}

/// Claude answers the mode change (with `answer`) only after the user stopped the session.
async fn stop_mode_change(answer: &str) {
    let script = r#"
echo run >> runs
IFS= read -r first
IFS= read -r req
printf '%s\n' "$req" > pending
IFS= read -r interrupt
id=$(printf '%s' "$req" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
printf '{"type":"control_response","response":{"subtype":"ANSWER","request_id":"%s"}}\n' "$id"
IFS= read -r finish
printf '%s\n' "$finish" > final
"#;
    let fake = FakeClaude::new(&script.replace("ANSWER", answer));
    fake.start("first").await;
    let bin = fake.dir.join("claude");
    let send_pending = send(
        Cli::Claude,
        &bin,
        Some(&fake.dir),
        &fake.id,
        "stopped",
        vec!["--permission-mode=plan".into()],
        false,
    );
    let (result, ()) = tokio::join!(send_pending, async {
        fake.read_json("pending").await;
        assert!(stop(ProviderKind::Claude, &fake.id).await);
    });
    assert!(result.is_err_and(|e| e.stopped), "{answer}");
    fake.send("finish").await;
    assert_eq!(
        fake.read_json("final").await["message"]["content"][0]["text"],
        "finish"
    );
    assert_eq!(fs::read_to_string(fake.dir.join("runs")).unwrap(), "run\n");
    fake.wait_exit().await;
}

#[tokio::test]
async fn agy_init_publishes_the_first_message_before_any_reply() {
    let id = new_uuid();
    let fake = FakeClaude::new(&format!(
        r#"
printf '%s\n' "$@" > args
IFS= read -r first
echo '{{"event":"init","conversation_id":"{id}"}}'
IFS= read -r finish
"#
    ));
    let _slot = crate::sessions::owned::test_gate::slot().await;
    let p = ProviderKind::Antigravity;
    let rx = live::subscribe(p, &id);
    let picks: perm::Picks = [("mode".into(), "accept-edits".into())].into();
    start(
        Cli::Agy,
        &fake.dir.join("claude"),
        &fake.dir,
        "hello",
        vec![],
        picks.clone(),
    )
    .await
    .unwrap();
    fake.wait_started().await;
    wait_for("the first user message at init", || {
        rx.borrow().user.is_some()
    })
    .await;
    // The naming deadline must leave an already registered turn alone.
    tokio::time::pause();
    tokio::time::advance(NAMING_WAIT + Duration::from_secs(1)).await;
    tokio::time::resume();
    assert!(is_busy(p, &id));
    assert_eq!(rx.borrow().user.as_ref().unwrap().text, "hello");
    assert!(rx.borrow().running);
    assert_eq!(perm::get(p, &id), picks);
    assert!(
        fs::read_to_string(fake.dir.join("args"))
            .unwrap()
            .lines()
            .any(|arg| arg == "--mode=accept-edits")
    );
    send(
        Cli::Agy,
        &fake.dir.join("claude"),
        Some(&fake.dir),
        &id,
        "finish",
        perm::cli_args(p, &picks),
        false,
    )
    .await
    .unwrap();
    wait_for("the named process to finish", || {
        !run_tracker()
            .lock()
            .unwrap()
            .pids
            .contains_key(&key(p, &id))
    })
    .await;
}

#[tokio::test]
async fn an_unnamed_agy_ends_with_its_result_but_a_slow_start_goes_on() {
    if crate::keep_awake::run_isolated() {
        return;
    }
    let working = crate::sessions::working_turns;
    let listed = |fake: &FakeClaude| {
        registry::list()
            .iter()
            .any(|r| r.cwd.as_deref() == fake.dir.to_str())
    };
    let error = r#"echo '{"event":"result","result":{"status":"ERROR","error":"quota"}}'"#;
    let fake = FakeClaude::new(&format!("read -r first; {error}; read -r more"));
    let bin = fake.dir.join("claude");
    let run = start(Cli::Agy, &bin, &fake.dir, "hi", vec![], perm::Picks::new());
    let result = tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .unwrap();
    assert_eq!(result, Err("quota".into()));
    wait_for("the unnamed process to end", || {
        !listed(&fake) && working() == 0
    })
    .await;

    // Output extends the sleep hold, but not the start call.
    let fake = FakeClaude::new(
        r#"
read -r first
while [ ! -f go ]; do sleep 0.01; done
echo '{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"hello"}}'
touch sent
read -r more
"#,
    );
    let bin = fake.dir.join("claude");
    let run = start(Cli::Agy, &bin, &fake.dir, "hi", vec![], perm::Picks::new());
    tokio::pin!(run);
    tokio::select! {
        _ = fake.wait_started() => (),
        result = &mut run => panic!("early result: {result:?}"),
    }
    assert_eq!(working(), 1);
    tokio::time::pause();
    tokio::time::advance(NAMING_WAIT / 2).await;
    tokio::time::resume();
    fs::write(fake.dir.join("go"), "").unwrap();
    wait_for("answer delta", || fake.dir.join("sent").exists()).await;
    tokio::time::pause();
    tokio::time::advance(NAMING_WAIT / 2 + Duration::from_secs(1)).await;
    tokio::time::resume();
    let result = tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .unwrap();
    assert_eq!(result, Ok(()));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(working(), 1, "the unnamed turn recently produced output");
    tokio::time::pause();
    tokio::time::advance(NAMING_WAIT / 2).await;
    tokio::time::resume();
    wait_for("the sleep hold to end", || working() == 0).await;
    assert!(listed(&fake), "a slow start is not ended");
}

#[tokio::test]
async fn an_agy_that_ends_before_naming_its_conversation_fails_the_start() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
echo 'unknown flag --mode' >&2
exit 2
"#,
    );
    let _slot = crate::sessions::owned::test_gate::slot().await;
    let err = start(
        Cli::Agy,
        &fake.dir.join("claude"),
        &fake.dir,
        "hi",
        vec![],
        perm::Picks::new(),
    )
    .await
    .expect_err("the start must report the early exit");
    assert!(err.contains("unknown flag --mode"), "{err}");
}
