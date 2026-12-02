use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_conversation_switches_its_mode_at_once() {
    let fake = FakeAgy::new(
        r#"
for _ in range(2):
    frame = recv()
    if frame["method"] == "session/prompt":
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
    // Skipping permissions needs another process: left to the next message.
    assert!(!set_permission(&id, Some("default".into()), true).await);
    // Nothing holds an unknown conversation.
    assert!(!set_permission("not-held", Some("plan".into()), false).await);
    fake.close().await;
}
