use super::*;

#[tokio::test]
async fn advertised_commands_and_context_are_visible_while_session_is_held() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
assert prompt["method"] == "session/prompt"
send({"method": "session/update", "params": {"sessionId": sid, "update": {
    "sessionUpdate": "available_commands_update",
    "availableCommands": [{"name": "inspect", "description": "Inspect project"}]
}}})
send({"method": "session/update", "params": {"sessionId": sid, "update": {
    "sessionUpdate": "usage_update", "used": 120, "size": 1000
}}})
result(prompt["id"], {"stopReason": "end_turn"})
second = recv()
assert second["method"] == "session/prompt"
record("resumed", second["params"])
result(second["id"], {"stopReason": "end_turn"})
"#,
    );
    let live = live::subscribe(AGY, &fake.id);
    let id = fake.start("first scheduled turn").await.unwrap();
    wait_until(|| live.borrow().done).await;
    assert_eq!(commands(&id).await[0].insert, "/inspect ");
    wait_until(|| context(&id).is_some_and(|c| c.used == 120 && c.window == 1000)).await;
    fake.send("continue scheduled turn").await.unwrap();
    let resumed = fake.record("resumed").await;
    assert_eq!(resumed["prompt"][0]["text"], "continue scheduled turn");
    wait_until(|| live.borrow().done).await;
    fake.close().await;
    assert!(commands(&id).await.is_empty());
    assert!(context(&id).is_none());
}
