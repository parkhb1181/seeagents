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
