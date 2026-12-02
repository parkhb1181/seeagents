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
async fn a_stale_idle_does_not_make_stop_skip_the_next_message() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"running"}'
IFS= read -r second
printf '%s\n' "$second" > second
# The first turn's idle, read only after the second message was written.
printf '%s\n' '{"type":"system","subtype":"session_state_changed","state":"idle"}'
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
    assert!(stop(p, &fake.id).await);
    let interrupt = fake.read_json("interrupt").await;
    assert_eq!(interrupt["request"]["subtype"], "interrupt");
    fake.wait_exit().await;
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
    // Far more than a pipe holds: the write waits on the process, which never reads.
    let big = "x".repeat(1 << 20);
    let (bin, dir, id) = (fake.dir.join("claude"), fake.dir.clone(), fake.id.clone());
    let blocked =
        tokio::spawn(
            async move { send(Cli::Claude, &bin, Some(&dir), &id, &big, vec![], false).await },
        );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!blocked.is_finished());
    assert!(stop(ProviderKind::Claude, &fake.id).await);
    let sent = tokio::time::timeout(Duration::from_secs(10), blocked)
        .await
        .expect("the send never returned")
        .unwrap();
    assert!(sent.is_err(), "the stopped message was sent again");
    fake.wait_exit().await;
    assert!(!holds(ProviderKind::Claude, &fake.id).await);
    let runs = fs::read_to_string(fake.dir.join("runs")).unwrap();
    assert_eq!(
        runs.lines().count(),
        1,
        "a new process ran the stopped message"
    );
}
