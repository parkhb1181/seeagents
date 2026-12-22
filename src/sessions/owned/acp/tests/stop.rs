use super::*;

#[tokio::test]
async fn stop_cancels_the_prompt_and_ask_and_skips_queued_messages() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
assert prompt["method"] == "session/prompt"
send({"id": "pending-ask", "method": "session/request_permission", "params": {
    "sessionId": sid, "toolCall": {"kind": "edit", "title": "Edit sample.txt"},
    "options": [{"optionId": "allow", "kind": "allow_once", "name": "Allow"}]
}})
# Stop sends both frames. Their relative order is immaterial.
record("stop-frames", [recv(), recv()])
result(prompt["id"], {"stopReason": "cancelled"})
next_prompt = recv()
record("next", next_prompt)
result(next_prompt["id"], {"stopReason": "end_turn"})
"#,
    );
    let id = fake.start("running").await.unwrap();
    let live = live::subscribe(AGY, &id);
    wait_until(|| crate::approvals::waiting("antigravity", &id)).await;
    let ask = crate::approvals::owned_for("antigravity", &id)
        .pop()
        .unwrap();
    fake.send("queued A").await.unwrap();
    fake.send("queued B").await.unwrap();

    assert!(super::super::stop(&id).await);
    let frames = fake.record("stop-frames").await;
    let frames = frames.as_array().unwrap();
    assert!(
        frames.contains(&json!({"jsonrpc": "2.0", "method": "session/cancel",
        "params": {"sessionId": id}}))
    );
    assert!(
        frames.contains(&json!({"jsonrpc": "2.0", "id": "pending-ask", "result": {
            "outcome": {"outcome": "cancelled"}
        }}))
    );
    assert!(!crate::approvals::answer(&ask.id, allow()).await);
    wait_until(|| live.borrow().done).await;
    assert!(!live.borrow().running);
    assert!(holds(&id).await);
    // Stopped by the user: the board shows it stopped, not failed or done.
    assert!(!turn_failed(&id));
    assert_eq!(
        crate::board::status::managed_end(turn_failed(&id), live::end_reason(AGY, &id)),
        Some(crate::board::status::Status::Stopped)
    );

    fake.send("after stop").await.unwrap();
    let next = fake.record("next").await;
    assert_eq!(next["method"], "session/prompt");
    assert_eq!(next["params"], prompt_params(&id, "after stop"));
    wait_until(|| live.borrow().done).await;
    fake.close().await;
}

#[tokio::test]
async fn lost_session_reports_unsent_queued_messages() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
record("running", prompt)
wait_signal("lose-session")
send({"id": prompt["id"], "error": {"code": -32603, "message": "Session not found"}})
"#,
    );
    let id = fake.start("running").await.unwrap();
    let first = fake.record("running").await;
    assert_eq!(first["method"], "session/prompt");
    assert_eq!(first["params"], prompt_params(&id, "running"));
    let live = live::subscribe(AGY, &id);
    fake.send("queued A").await.unwrap();
    fake.send("queued B").await.unwrap();
    fake.signal("lose-session");
    let k = key(AGY, &id);
    // What ended the conversation stays next to the resend notice, also once the
    // ended process's exit is recorded.
    let reported = || {
        lock(run_tracker()).last_error.get(&k).is_some_and(|msg| {
            msg.starts_with("Session not found")
                && msg.contains("before this message was sent")
                && msg.contains("send it again")
        })
    };
    wait_until(|| live.borrow().done && reported()).await;
    wait_until(|| !lock(run_tracker()).pids.contains_key(&k)).await;
    assert!(reported());
    let record = registry::get(&k).unwrap();
    assert!(
        record
            .last_error
            .is_some_and(|e| e.starts_with("Session not found"))
    );
    fake.close().await;
}

#[tokio::test]
async fn stop_while_a_model_change_is_applied_drops_that_message() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
assert prompt["method"] == "session/prompt"
record("running", True)
wait_signal("finish-first")
result(prompt["id"], {"stopReason": "end_turn"})
config = recv()
assert config["method"] == "session/set_config_option"
record("config", config["params"])
wait_signal("answer-config")
result(config["id"], {})
assert recv()["method"] == "session/cancel"
after = recv()
record("after", after)
result(after["id"], {"stopReason": "end_turn"})
"#,
    );
    let id = fake.start("running").await.unwrap();
    let live = live::subscribe(AGY, &id);
    assert_eq!(fake.record("running").await, true);
    let choice = Choice {
        model: Some("other-model".into()),
        ..Choice::default()
    };
    // As a schedule does, which must not count this one as sent.
    let send = async {
        fake.send_with("changed model", &choice).await.unwrap();
        Ok(())
    };
    let ((), later) = crate::sessions::owned::codex::tracked(send).await.unwrap();
    // The queued message must not change the active prompt's model.
    fake.signal("finish-first");
    assert_eq!(fake.record("config").await["value"], "other-model");
    assert!(super::super::stop(&id).await);
    fake.signal("answer-config");
    assert!(
        crate::sessions::owned::codex::outcome(later.unwrap())
            .await
            .unwrap_err()
            .stopped
    );
    wait_until(|| {
        live.borrow().done
            && OWNED
                .try_lock()
                .is_ok_and(|o| o[&key(AGY, &id)].turns.load(Ordering::SeqCst) == 0)
    })
    .await;
    let send = async {
        fake.send_with("after stop", &choice).await.unwrap();
        Ok(())
    };
    let ((), later) = crate::sessions::owned::codex::tracked(send).await.unwrap();
    crate::sessions::owned::codex::outcome(later.unwrap())
        .await
        .unwrap();
    let after = fake.record("after").await;
    assert_eq!(after["params"], prompt_params(&id, "after stop"));
    fake.close().await;
}

#[tokio::test]
async fn late_update_after_cancel_keeps_the_live_view_stopped() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
record("ready", True)
cancel = recv()
assert cancel["method"] == "session/cancel"
result(prompt["id"], {"stopReason": "cancelled"})
wait_signal("trailing-update")
send({"method": "session/update", "params": {"sessionId": sid, "update": {
    "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "late"}
}}})
# A response on the same pipe confirms that the reader has handled the update.
send({"id": "barrier", "method": "unknown", "params": {}})
record("processed", recv()["id"])
"#,
    );
    let id = fake.start("running").await.unwrap();
    let live = live::subscribe(AGY, &id);
    assert_eq!(fake.record("ready").await, true);
    assert!(super::super::stop(&id).await);
    wait_until(|| live.borrow().done).await;
    fake.signal("trailing-update");
    assert_eq!(fake.record("processed").await, "barrier");
    assert!(live.borrow().done);
    assert!(!live.borrow().running);
    assert!(live.borrow().text.is_empty());
    fake.close().await;
}

#[tokio::test]
async fn process_exit_keeps_the_unsent_message_report_over_stderr() {
    let fake = FakeAgy::new(
        r#"
import os
prompt = recv()
assert prompt["method"] == "session/prompt"
print("fake process failure", file=sys.stderr, flush=True)
wait_signal("disconnect")
os.close(1)
wait_signal("exit")
sys.exit(17)
"#,
    );
    let id = fake.start("running").await.unwrap();
    let k = key(AGY, &id);
    let peer = OWNED.lock().await.get(&k).unwrap().peer.clone();
    wait_until(|| *lock(&peer.tail) == "fake process failure").await;
    fake.send("queued").await.unwrap();

    // Let the pending prompt and queue see EOF before exit cleanup sees the status.
    fake.signal("disconnect");
    let unsent = || {
        lock(run_tracker())
            .last_error
            .get(&k)
            .is_some_and(|msg| msg.contains("send it again"))
    };
    wait_until(unsent).await;
    fake.signal("exit");
    wait_until(|| !lock(run_tracker()).pids.contains_key(&k)).await;
    assert!(
        unsent(),
        "exit status must preserve the report for the queued message"
    );
    fake.close().await;
}

#[tokio::test]
async fn autonomous_ask_after_prompt_response_is_not_cleared_by_previous_turn() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
result(prompt["id"], {"stopReason": "end_turn"})
send({"id": "autonomous-ask", "method": "session/request_permission", "params": {
    "sessionId": sid, "toolCall": {"kind": "edit", "title": "Edit sample.txt"},
    "options": [{"optionId": "allow", "kind": "allow_once", "name": "Allow"}]
}})
record("asked", True)
record("reply", recv())
"#,
    );
    let id = fake.start("start").await.unwrap();
    fake.record("asked").await;
    wait_until(|| {
        crate::approvals::waiting("antigravity", &id)
            && OWNED.try_lock().is_ok_and(|o| {
                o.get(&key(AGY, &id))
                    .is_some_and(|run| run.turns.load(Ordering::SeqCst) == 0)
            })
    })
    .await;
    let ask = crate::approvals::owned_for("antigravity", &id)
        .pop()
        .unwrap();
    assert!(crate::approvals::answer(&ask.id, allow()).await);
    assert_eq!(fake.record("reply").await["id"], "autonomous-ask");
    fake.close().await;
}

#[tokio::test]
async fn message_queued_after_stop_reports_its_own_failure() {
    let fake = FakeAgy::new(
        r#"
first = recv()
record("started", first["method"])
assert recv()["method"] == "session/cancel"
wait_signal("finish")
result(first["id"], {"stopReason": "cancelled"})
next_prompt = recv()
send({"id": next_prompt["id"], "error": {"code": -32603, "message": "next turn failed"}})
"#,
    );
    let id = fake.start("first").await.unwrap();
    assert_eq!(fake.record("started").await, "session/prompt");
    assert!(super::super::stop(&id).await);
    fake.send("after stop").await.unwrap();
    fake.signal("finish");
    let k = key(AGY, &id);
    wait_until(|| {
        lock(run_tracker())
            .last_error
            .get(&k)
            .is_some_and(|e| e.contains("next turn failed"))
    })
    .await;
    fake.close().await;
}

#[tokio::test]
async fn a_message_antigravity_could_not_take_does_not_count_as_sent() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
import os, time
os.close(0)
result(prompt["id"], {"stopReason": "end_turn"})
record("closed", True)
time.sleep(20)
"#,
    );
    let id = fake.start("first").await.unwrap();
    let live = live::subscribe(AGY, &id);
    assert_eq!(fake.record("closed").await, true);
    wait_until(|| live.borrow().done).await;
    let send = async {
        fake.send("lost").await.unwrap();
        Ok(())
    };
    let ((), later) = crate::sessions::owned::codex::tracked(send).await.unwrap();
    let outcome = crate::sessions::owned::codex::outcome(later.unwrap()).await;
    assert!(!outcome.unwrap_err().stopped);
    fake.close().await;
}

#[tokio::test]
async fn a_schedule_deleted_while_its_model_is_set_sends_nothing() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
record("running", True)
wait_signal("finish-first")
result(prompt["id"], {"stopReason": "end_turn"})
config = recv()
assert config["method"] == "session/set_config_option"
record("config", True)
wait_signal("answer-config")
result(config["id"], {})
after = recv()
record("after", after)
result(after["id"], {"stopReason": "end_turn"})
"#,
    );
    let id = fake.start("running").await.unwrap();
    assert_eq!(fake.record("running").await, true);
    let choice = Choice {
        model: Some("other-model".into()),
        ..Choice::default()
    };
    let send = async {
        fake.send_with("deleted", &choice).await.unwrap();
        Ok(())
    };
    let ((), later) = crate::sessions::owned::codex::tracked(send).await.unwrap();
    fake.signal("finish-first");
    assert_eq!(fake.record("config").await, true);
    drop(later);
    fake.signal("answer-config");
    fake.send_with("typed", &choice).await.unwrap();
    let after = fake.record("after").await;
    assert_eq!(after["params"], prompt_params(&id, "typed"));
    fake.close().await;
}

#[tokio::test]
async fn a_schedule_deleted_while_its_conversation_opens_sends_nothing() {
    // A new conversation, and one loaded again.
    for (method, answer) in [
        ("session/new", r#"{"sessionId": sid}"#),
        ("session/load", "{}"),
    ] {
        let fake = FakeAgy::on_open(&format!(
            r#"
opening = recv()
assert opening["method"] == "{method}"
record("opening", True)
wait_signal("open")
result(opening["id"], {answer})
record("after", recv())
"#
        ));
        // Before the clock of `record` starts: other tests may hold every slot for long.
        let slot = crate::sessions::owned::test_gate::slot().await;
        *fake.slot.lock().unwrap() = Some(slot);
        let wanted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let asked = wanted.clone();
        let send = async {
            if method == "session/new" {
                fake.start("deleted").await.map(drop)
            } else {
                fake.send("deleted").await
            }
        };
        let send = crate::sessions::while_wanted(
            move || asked.load(std::sync::atomic::Ordering::SeqCst),
            send,
        );
        let delete = async {
            fake.record("opening").await;
            wanted.store(false, std::sync::atomic::Ordering::SeqCst);
            fake.signal("open");
        };
        let (sent, ()) = tokio::join!(send, delete);
        assert!(sent.unwrap_err().contains("Taken back"), "{method}");
        assert!(!holds(&fake.id).await);
        assert!(!fake.dir.join("after").exists());
        fake.close().await;
    }
}
