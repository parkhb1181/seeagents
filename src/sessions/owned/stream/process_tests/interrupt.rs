use super::*;

#[tokio::test]
async fn second_message_stays_busy_after_the_first_result() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
printf '%s\n' "$first" > first
IFS= read -r second
printf '%s\n' "$second" > second
first_id=$(printf '%s' "$first" | sed 's/.*"uuid":"\([^"]*\)".*/\1/')
second_id=$(printf '%s' "$second" | sed 's/.*"uuid":"\([^"]*\)".*/\1/')
printf '{"type":"result","user_message_uuid":"%s"}\n' "$first_id"
printf '%s\n' '{"type":"control_request","request_id":"second-ask","request":{"subtype":"can_use_tool","tool_name":"Read","input":{}}}'
IFS= read -r answer
printf '{"type":"result","user_message_uuid":"%s"}\n' "$second_id"
IFS= read -r finish
"#,
    );
    let provider = ProviderKind::Claude;
    let view = live::subscribe(provider, &fake.id);
    fake.start("first").await;
    let first = fake.read_json("first").await;
    fake.send("second").await;
    let second = fake.read_json("second").await;
    assert_eq!(second["message"]["content"][0]["text"], "second");
    assert_ne!(first["uuid"], second["uuid"]);

    // The ask follows the first result on stdout and holds the second turn open.
    wait_for("second turn's approval", || {
        !view.borrow().approvals.is_empty()
    })
    .await;
    assert!(is_busy(provider, &fake.id));
    assert!(view.borrow().running);
    let ask = view.borrow().approvals[0].id.clone();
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
    wait_for("both user messages settled", || {
        !is_busy(provider, &fake.id) && !view.borrow().running
    })
    .await;
    assert!(holds(provider, &fake.id).await);
    fake.send("finish").await;
    fake.wait_exit().await;
}

#[tokio::test]
async fn stop_cancels_the_queued_message_and_clears_the_pending_approval() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
printf '%s\n' '{"type":"system","subtype":"init","capabilities":["interrupt_cancel_queued_v1"]}'
printf '%s\n' '{"type":"control_request","request_id":"waiting","request":{"subtype":"can_use_tool","tool_name":"Read","input":{}}}'
IFS= read -r queued
printf '%s\n' "$queued" > queued
IFS= read -r interrupt
printf '%s\n' "$interrupt" > interrupt
request_id=$(printf '%s' "$interrupt" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
queued_id=$(printf '%s' "$queued" | sed 's/.*"uuid":"\([^"]*\)".*/\1/')
printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"cancelled":["%s"],"still_queued":[]}}}\n' "$request_id" "$queued_id"
printf '%s\n' '{"type":"result","subtype":"success"}'
IFS= read -r next
printf '%s\n' "$next" > next
"#,
    );
    let provider = ProviderKind::Claude;
    let view = live::subscribe(provider, &fake.id);
    fake.start("first").await;
    wait_for("approval after init", || {
        !view.borrow().approvals.is_empty()
    })
    .await;
    fake.send("queued").await;
    assert_eq!(
        fake.read_json("queued").await["message"]["content"][0]["text"],
        "queued"
    );

    assert!(stop(provider, &fake.id).await);
    let interrupt = fake.read_json("interrupt").await;
    assert_eq!(interrupt["type"], "control_request");
    assert_eq!(
        interrupt["request"],
        json!({"subtype":"interrupt","cancel_queued":true})
    );
    assert!(interrupt["request_id"].is_string());
    assert!(view.borrow().approvals.is_empty());
    assert!(!crate::approvals::waiting("claude", &fake.id));
    // The CLI only sends the first turn's result. The queued UUID must be
    // settled by the interrupt receipt for the live turn to end.
    wait_for("interrupt receipt and first result", || {
        !is_busy(provider, &fake.id) && !view.borrow().running
    })
    .await;
    assert!(holds(provider, &fake.id).await);
    fake.send("after stop").await;
    assert_eq!(
        fake.read_json("next").await["message"]["content"][0]["text"],
        "after stop"
    );
    fake.wait_exit().await;
}
