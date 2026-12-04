use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_conversation_switches_its_mode_at_once() {
    let fake = FakeAgy::new(
        r#"
for _ in range(2):
    frame = recv()
    if frame["method"] == "session/prompt":
        record("prompt", frame["method"])
        result(frame["id"], {"stopReason": "end_turn"})
    else:
        record("mode", frame)
        result(frame["id"], {})
"#,
    );
    let id = fake.start("hello").await.unwrap();
    assert!(set_permission(&id, Some("plan".into()), false).await);
    let mode = fake.record("mode").await;
    // No `mode` config option listed: ACP's `session/set_mode`.
    assert_eq!(mode["method"], "session/set_mode");
    assert_eq!(mode["params"], json!({ "sessionId": id, "modeId": "plan" }));
    assert_eq!(fake.record("prompt").await, "session/prompt");
    // Skipping permissions needs another process: left to the next message.
    assert!(!set_permission(&id, Some("default".into()), true).await);
    // Nothing holds an unknown conversation.
    assert!(!set_permission("not-held", Some("plan".into()), false).await);
    fake.close().await;
}

#[tokio::test]
async fn queued_prompt_uses_the_new_mode_and_rejected_mode_blocks_a_prompt() {
    let fake = FakeAgy::new(
        r#"
first = recv()
record("started", first["method"])
plan = recv()
assert plan["params"]["modeId"] == "plan"
result(plan["id"], {})
result(first["id"], {"stopReason": "end_turn"})
queued = recv()
record("queued", queued)
result(queued["id"], {"stopReason": "end_turn"})
for _ in range(2):
    mode = recv()
    assert mode["params"]["modeId"] == "auto"
    send({"id": mode["id"], "error": {"code": -32602, "message": "mode refused"}})
barrier = recv()
record("after-refusal", barrier["method"])
result(barrier["id"], {})
"#,
    );
    let id = fake.start("first").await.unwrap();
    assert_eq!(fake.record("started").await, "session/prompt");
    let auto = Choice {
        mode: Some("auto".into()),
        ..Choice::default()
    };
    fake.send_with("queued", &auto).await.unwrap();
    assert!(set_permission(&id, Some("plan".into()), false).await);
    assert_eq!(
        fake.record("queued").await["params"],
        prompt_params(&id, "queued")
    );
    assert!(!set_permission(&id, auto.mode.clone(), false).await);
    fake.send_with("blocked", &auto).await.unwrap();
    let k = key(AGY, &id);
    wait_until(|| {
        lock(run_tracker())
            .last_error
            .get(&k)
            .is_some_and(|e| e.contains("mode refused") && e.contains("not sent"))
    })
    .await;
    assert!(set_permission(&id, Some("plan".into()), false).await);
    assert_eq!(fake.record("after-refusal").await, "session/set_mode");
    fake.close().await;
}

#[tokio::test]
async fn new_conversation_applies_and_saves_mode_before_prompt() {
    let fake = FakeAgy::new(
        r#"
mode = recv()
assert mode["method"] == "session/set_mode"
assert mode["params"]["modeId"] == "plan"
result(mode["id"], {})
prompt = recv()
assert prompt["method"] == "session/prompt"
record("first-prompt", prompt)
result(prompt["id"], {"stopReason": "end_turn"})
"#,
    );
    let picks = [("mode".into(), "plan".into())].into();
    let id = fake
        .start_with_permissions("make a plan", &picks)
        .await
        .unwrap();
    assert_eq!(
        fake.record("first-prompt").await["params"],
        prompt_params(&id, "make a plan")
    );
    assert_eq!(crate::sessions::perm::get(AGY, &id), picks);
    fake.close().await;
}
