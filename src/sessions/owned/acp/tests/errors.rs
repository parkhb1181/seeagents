use super::*;

#[tokio::test]
async fn authentication_required_during_startup_preserves_sign_in_guidance() {
    let reject = r#"
request = recv()
record("rejected-method", request["method"])
send({"id": request["id"], "error": {"code": -32000, "message": "Please authenticate"}})
"#;
    for (method, fake) in [
        ("initialize", FakeAgy::on_initialize(reject)),
        ("session/new", FakeAgy::on_open(reject)),
    ] {
        let err = fake.start("hello").await.unwrap_err();
        assert_eq!(fake.record("rejected-method").await, method);
        assert!(err.contains(SIGN_IN), "{err}");
        assert!(err.contains("Please authenticate"), "{err}");
        assert!(!unavailable(&err), "{err}");
        assert!(!holds(&fake.id).await);
        fake.close().await;
    }
}

#[tokio::test]
async fn quota_notice_fails_a_normally_ended_turn_and_leaves_session_idle() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
assert prompt["method"] == "session/prompt"
send({"method": "session/update", "params": {"sessionId": sid, "update": {
    "sessionUpdate": "agent_message_chunk",
    "content": {"type": "text", "text": "⚠ Individual quota reached. Try again later."}
}}})
result(prompt["id"], {"stopReason": "end_turn"})
"#,
    );
    let live = live::subscribe(AGY, &fake.id);
    let id = fake.start("hello").await.unwrap();
    let k = key(AGY, &id);
    wait_until(|| live.borrow().done).await;
    let notice = "Individual quota reached. Try again later.";
    assert_eq!(
        lock(run_tracker()).last_error.get(&k).map(String::as_str),
        Some(notice)
    );
    let record = registry::get(&k).unwrap();
    assert_eq!(record.last_error.as_deref(), Some(notice));
    assert_eq!(record.state, registry::State::Idle);
    assert!(holds(&id).await);
    assert!(live.borrow().text.is_empty());
    fake.close().await;
}

#[tokio::test]
async fn a_refused_turn_is_failed_and_the_next_message_clears_it() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
result(prompt["id"], {"stopReason": "refusal"})
next_prompt = recv()
record("next", next_prompt)
wait_signal("finish")
result(next_prompt["id"], {"stopReason": "end_turn"})
"#,
    );
    let live = live::subscribe(AGY, &fake.id);
    let id = fake.start("hello").await.unwrap();
    wait_until(|| live.borrow().done).await;
    // No ERROR_MESSAGE record: what the runtime saw has to make it failed.
    assert!(turn_failed(&id));
    assert_eq!(live::end_reason(AGY, &id), Some("interrupted"));
    assert_eq!(
        crate::board::status::managed_end(turn_failed(&id), live::end_reason(AGY, &id)),
        Some(crate::board::status::Status::Failed)
    );

    fake.send("again").await.unwrap();
    fake.record("next").await;
    assert!(!turn_failed(&id));
    fake.signal("finish");
    wait_until(|| live.borrow().done && live::end_reason(AGY, &id) == Some("completed")).await;
    assert!(!turn_failed(&id));
    fake.close().await;
}

#[tokio::test]
async fn process_exit_during_a_prompt_releases_its_session_and_approval() {
    let fake = FakeAgy::new(
        r#"
assert recv()["method"] == "session/prompt"
send({"method": "session/request_permission", "id": "unfinished", "params": {
    "sessionId": sid, "toolCall": {"kind": "edit", "title": "Edit a file"},
    "options": [{"optionId": "once", "kind": "allow_once"}]
}})
wait_signal("exit")
raise SystemExit(17)
"#,
    );
    let live = live::subscribe(AGY, &fake.id);
    let id = fake.start("edit").await.unwrap();
    let k = key(AGY, &id);
    wait_until(|| !live.borrow().approvals.is_empty()).await;
    let approval = live.borrow().approvals[0].id.clone();
    assert!(holds(&id).await);
    assert!(live.borrow().running);
    let pid = lock(run_tracker()).pids[&k];
    let turns = OWNED.lock().await[&k].turns.clone();
    assert_eq!(turns.load(Ordering::SeqCst), 1);

    fake.signal("exit");
    wait_until(|| turns.load(Ordering::SeqCst) == 0 && !lock(run_tracker()).pids.contains_key(&k))
        .await;
    assert!(!holds(&id).await);
    let record = registry::get(&k).unwrap();
    assert!(!record.state.live());
    // The group stays recorded: what the process started may outlive it.
    assert_eq!((record.pid, record.pgid), (None, Some(pid)));
    let running = lock(run_tracker()).running.get(&k).copied();
    assert_eq!(running, Some(false));
    assert!(live.borrow().done && !live.borrow().running);
    assert!(live.borrow().approvals.is_empty());
    assert!(!crate::approvals::answer(&approval, allow()).await);
    fake.close().await;
}

#[tokio::test]
async fn a_call_after_stdout_eof_fails_without_waiting_for_process_exit() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
assert prompt["method"] == "session/prompt"
result(prompt["id"], {"stopReason": "end_turn"})
wait_signal("close-stdout")
import os
os.close(sys.stdout.fileno())
"#,
    );
    let id = fake.start("first").await.unwrap();
    let k = key(AGY, &id);
    let peer = OWNED.lock().await[&k].peer.clone();
    let live = live::subscribe(AGY, &id);
    wait_until(|| live.borrow().done).await;
    fake.signal("close-stdout");
    wait_until(|| peer.is_closed()).await;

    // The fake still has stdin open, so writing a new prompt would succeed.
    let err = tokio::time::timeout(
        Duration::from_secs(2),
        peer.call("session/prompt", prompt_params(&id, "second"), None),
    )
    .await
    .expect("call hung after the reply pipe closed")
    .unwrap_err();
    assert!(matches!(err, CallError::Disconnected(_)), "{err:?}");

    fake.close().await;
    assert!(!OWNED.lock().await.contains_key(&k));
    assert!(!lock(run_tracker()).pids.contains_key(&k));
    assert!(registry::get(&k).unwrap().pid.is_none());
}

#[tokio::test]
async fn a_prompt_that_cannot_be_written_fails_instead_of_waiting() {
    let fake = FakeAgy::new(
        r#"
import os
prompt = recv()
result(prompt["id"], {"stopReason": "end_turn"})
# Stdin closes while stdout stays open: no reply can ever come.
os.close(0)
record("stdin-closed", True)
"#,
    );
    let id = fake.start("first").await.unwrap();
    let k = key(AGY, &id);
    let live = live::subscribe(AGY, &id);
    wait_until(|| live.borrow().done).await;
    assert_eq!(fake.record("stdin-closed").await, true);

    fake.send("second").await.unwrap();
    wait_until(|| {
        lock(run_tracker())
            .last_error
            .get(&k)
            .is_some_and(|e| e.starts_with("agy acp exited"))
    })
    .await;
    wait_until(|| live.borrow().done && !live.borrow().running).await;
    assert!(!holds(&id).await);
    fake.close().await;
}
