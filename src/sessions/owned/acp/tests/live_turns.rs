use super::*;

/// Reproduce both a sent-after-idle turn and a queued turn. The new prompt
/// starts with tools and a replay of the previous answer (with and without a
/// provider message ID), before it has generated any text of its own.
#[tokio::test]
async fn next_prompt_never_streams_the_previous_answer_again() {
    for queued in [false, true] {
        let fake = FakeAgy::new(
            r#"
def update(kind, **fields):
    send({"method": "session/update", "params": {"sessionId": sid, "update": {
        "sessionUpdate": kind, **fields
    }}})

def chunk(text, **fields):
    update("agent_message_chunk", content={"type": "text", "text": text}, **fields)

first = recv()
assert first["method"] == "session/prompt"
old = "Previous answer. " * 20
chunk(old[:100], messageId="old")
chunk(old[100:], messageId="old")
wait_signal("finish-first")
result(first["id"], {"stopReason": "end_turn"})

second = recv()
assert second["method"] == "session/prompt"
record("second", second["params"])
update("tool_call", toolCallId="read", status="completed", title="Read")
chunk(old, messageId="old")
chunk(old)
send({"id": "barrier", "method": "unknown", "params": {}})
record("replayed", recv()["id"])
wait_signal("new-text")
chunk("New ", messageId="new")
chunk("answer.", messageId="new")
result(second["id"], {"stopReason": "end_turn"})
"#,
        );
        let view = live::subscribe(AGY, &fake.id);
        let id = fake.start("first prompt").await.unwrap();
        wait_until(|| view.borrow().text == "Previous answer. ".repeat(20)).await;
        if queued {
            fake.send("second prompt").await.unwrap();
            assert_eq!(view.borrow().user.as_ref().unwrap().text, "first prompt");
        }
        fake.signal("finish-first");
        if !queued {
            wait_until(|| view.borrow().done).await;
            fake.send("second prompt").await.unwrap();
        }
        assert_eq!(
            fake.record("second").await,
            prompt_params(&id, "second prompt")
        );
        assert_eq!(fake.record("replayed").await, "barrier");
        {
            let snap = view.borrow();
            assert_eq!(snap.user.as_ref().unwrap().text, "second prompt");
            assert!(snap.running && !snap.done);
            assert!(
                snap.text.is_empty(),
                "prior reply reappeared in the new turn"
            );
        }
        fake.signal("new-text");
        wait_until(|| view.borrow().done && view.borrow().text == "New answer.").await;
        fake.close().await;
    }
}

#[tokio::test]
async fn loaded_history_cannot_be_replayed_into_the_first_new_prompt() {
    let _slot = crate::sessions::owned::test_gate::slot().await;
    registry::mark_reconciled();
    let fake = FakeAgy::on_open(
        r#"
def chunk(text, **fields):
    send({"method": "session/update", "params": {"sessionId": sid, "update": {
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": text}, **fields
    }}})

load = recv()
assert load["method"] == "session/load"
old = "Historical answer. " * 20
chunk(old, messageId="history")
result(load["id"], {})
prompt = recv()
assert prompt["method"] == "session/prompt"
chunk(old, messageId="history")
chunk(old)
send({"id": "barrier", "method": "unknown", "params": {}})
record("replayed", recv()["id"])
wait_signal("new-text")
# Same words under a genuinely new provider identity are not a replay.
chunk(old, messageId="fresh")
result(prompt["id"], {"stopReason": "end_turn"})
"#,
    );
    let view = live::subscribe(AGY, &fake.id);
    fake.send("new prompt").await.unwrap();
    assert_eq!(fake.record("replayed").await, "barrier");
    {
        let snap = view.borrow();
        assert!(snap.running && snap.text.is_empty());
        assert_eq!(snap.user.as_ref().unwrap().text, "new prompt");
    }
    fake.signal("new-text");
    wait_until(|| view.borrow().done && view.borrow().text == "Historical answer. ".repeat(20))
        .await;
    fake.close().await;
}

/// A provider can tag a late chunk with the prompt RPC that produced it.
/// That identity (not a match against the first words of the last answer)
/// determines whether the chunk belongs to the current prompt.
#[tokio::test]
async fn next_prompt_rejects_chunks_from_completed_prompt_rpc() {
    let fake = FakeAgy::new(
        r#"
def chunk(text, prompt):
    send({"method": "session/update", "params": {"sessionId": sid,
        "requestId": prompt["id"], "update": {"sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": text}}}})

first = recv()
assert first["method"] == "session/prompt"
chunk("Previous answer.", first)
result(first["id"], {"stopReason": "end_turn"})
second = recv()
assert second["method"] == "session/prompt"
chunk("Previous ", first)
chunk("answer.", first)
send({"id": "barrier", "method": "unknown", "params": {}})
record("replayed", recv()["id"])
wait_signal("new-text")
# A genuine new answer may begin with, or even equal, the previous answer.
chunk("Previous answer.", second)
chunk(" New content.", second)
result(second["id"], {"stopReason": "end_turn"})
"#,
    );
    let view = live::subscribe(AGY, &fake.id);
    fake.start("first prompt").await.unwrap();
    wait_until(|| view.borrow().done && view.borrow().text == "Previous answer.").await;
    let first_turn = view.borrow().turn_id.clone();
    fake.send("second prompt").await.unwrap();
    assert_eq!(fake.record("replayed").await, "barrier");
    {
        let snap = view.borrow();
        assert!(snap.running && snap.text.is_empty());
        assert_eq!(snap.user.as_ref().unwrap().text, "second prompt");
        assert_ne!(snap.turn_id, first_turn);
    }
    fake.signal("new-text");
    wait_until(|| view.borrow().done && view.borrow().text == "Previous answer. New content.")
        .await;
    fake.close().await;
}

/// Enqueuing after idle is not yet the start of an ACP turn. In particular,
/// updates that arrive during a model change still belong to the old turn.
#[tokio::test]
async fn queued_prompt_does_not_take_over_live_until_its_rpc_starts() {
    let fake = FakeAgy::new(
        r#"
def chunk(text, **fields):
    send({"method": "session/update", "params": {"sessionId": sid, "update": {
        "sessionUpdate": "agent_message_chunk",
        "content": {"type": "text", "text": text}, **fields}}})

first = recv()
assert first["method"] == "session/prompt"
chunk("Previous answer.", messageId="old")
result(first["id"], {"stopReason": "end_turn"})
config = recv()
assert config["method"] == "session/set_config_option"
chunk("Previous answer.", messageId="old")
send({"id": "before-prompt", "method": "unknown", "params": {}})
record("before-prompt", recv()["id"])
wait_signal("dispatch")
result(config["id"], {})
second = recv()
assert second["method"] == "session/prompt"
chunk("Previous ", messageId="old")
chunk("answer.", messageId="old")
send({"id": "after-prompt", "method": "unknown", "params": {}})
record("after-prompt", recv()["id"])
wait_signal("new-text")
chunk("New answer.", messageId="new")
result(second["id"], {"stopReason": "end_turn"})
"#,
    );
    let view = live::subscribe(AGY, &fake.id);
    fake.start("first prompt").await.unwrap();
    wait_until(|| view.borrow().done && view.borrow().text == "Previous answer.").await;
    let first_turn = view.borrow().turn_id.clone().unwrap();
    fake.send_with(
        "second prompt",
        &Choice {
            model: Some("other-model".into()),
            ..Choice::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(fake.record("before-prompt").await, "before-prompt");
    {
        let snap = view.borrow();
        assert_eq!(snap.turn_id.as_deref(), Some(first_turn.as_str()));
        assert_eq!(snap.user.as_ref().unwrap().text, "first prompt");
        assert_eq!(snap.text, "Previous answer.");
    }
    fake.signal("dispatch");
    assert_eq!(fake.record("after-prompt").await, "after-prompt");
    {
        let snap = view.borrow();
        assert_ne!(snap.turn_id.as_deref(), Some(first_turn.as_str()));
        assert_eq!(snap.user.as_ref().unwrap().text, "second prompt");
        assert!(snap.running && !snap.done && snap.text.is_empty());
    }
    fake.signal("new-text");
    wait_until(|| view.borrow().done && view.borrow().text == "New answer.").await;
    fake.close().await;
}
