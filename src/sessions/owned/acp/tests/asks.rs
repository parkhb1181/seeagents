use super::*;
use crate::approvals;

async fn pending_ask(id: &str) -> approvals::Approval {
    wait_until(|| approvals::waiting("antigravity", id)).await;
    approvals::owned_for("antigravity", id).pop().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_replies_select_the_explicitly_chosen_options() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
assert prompt["method"] == "session/prompt"
for request_id in ["approve", "deny", "approve-always"]:
    send({"method": "session/request_permission", "id": request_id, "params": {
        "sessionId": sid,
        "toolCall": {"toolCallId": "edit-file", "kind": "edit", "title": "Edit sample.txt"},
        "options": [
            {"optionId": "always", "kind": "allow_always", "name": "Always"},
            {"optionId": "never", "kind": "reject_always", "name": "Never"},
            {"optionId": "once", "kind": "allow_once", "name": "Allow once"},
            {"optionId": "skip", "kind": "reject_once", "name": "Reject once"}
        ]
    }})
    record(request_id, recv())
result(prompt["id"], {"stopReason": "end_turn"})
"#,
    );
    let id = fake.start("edit sample.txt").await.unwrap();
    for (request_id, decision, option) in [
        ("approve", Decision::Allow, "once"),
        ("deny", Decision::Deny, "skip"),
        ("approve-always", Decision::AllowAlways, "always"),
    ] {
        let ask = pending_ask(&id).await;
        assert_eq!(ask.tool, "edit");
        assert_eq!(ask.detail, "Edit sample.txt");
        assert!(ask.questions.is_none());
        assert!(ask.allow_always);
        let reply = Reply {
            decision,
            answers: None,
        };
        assert!(approvals::answer(&ask.id, reply.clone()).await);
        assert!(!approvals::answer(&ask.id, reply).await);
        assert_eq!(
            fake.record(request_id).await,
            json!({"jsonrpc": "2.0", "id": request_id, "result": {
                "outcome": {"outcome": "selected", "optionId": option}
            }})
        );
    }
    assert!(!approvals::waiting("antigravity", &id));
    fake.close().await;
}

#[tokio::test]
async fn elicitation_pairs_each_typed_answer_with_its_own_field() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
assert prompt["method"] == "session/prompt"
params = {
    "sessionId": sid, "mode": "form",
    "requestedSchema": {"type": "object", "required": ["color"], "properties": {
        "color": {"type": "string", "title": "Color?", "enum": ["other"]},
        "color_other": {"type": "string"},
        "parts": {"type": "array", "title": "Parts?", "items": {"anyOf": [
            {"const": "c", "title": "서울, 경기"}, {"const": "other", "title": "Other"}]}},
        "parts_other": {"type": "string"}
    }}
}
for request_id, name in [(72, "form-reply"), (73, "declined")]:
    send({"method": "elicitation/create", "id": request_id, "params": params})
    record(name, recv())
result(prompt["id"], {"stopReason": "end_turn"})
"#,
    );
    let id = fake.start("choose parts").await.unwrap();
    let ask = pending_ask(&id).await;
    assert_eq!(ask.tool, approvals::ASK_TOOL);
    assert!(!ask.allow_always);
    assert!(
        !approvals::answer(
            &ask.id,
            Reply {
                decision: Decision::AllowAlways,
                answers: None
            }
        )
        .await
    );
    let questions = ask.questions.unwrap();
    assert_eq!(questions.len(), 2);
    let color = questions.iter().find(|q| q.question == "Color?").unwrap();
    assert!(color.options.is_empty() && color.other && !color.multi_select);
    let parts = questions.iter().find(|q| q.question == "Parts?").unwrap();
    assert!(parts.other && parts.multi_select);
    assert_eq!(parts.options.len(), 1);
    let label = &parts.options[0].label;
    assert_eq!(label.replace('\u{a0}', " "), "1. 서울, 경기");
    assert!(
        approvals::answer(
            &ask.id,
            answers(&[
                ("Color?", "Teal"),
                ("Parts?", &format!("{label}, Bracket, spare"))
            ]),
        )
        .await
    );
    assert_eq!(
        fake.record("form-reply").await,
        json!({"jsonrpc": "2.0", "id": 72, "result": {"action": "accept", "content": {
            "color": "other", "color_other": "Teal",
            "parts": ["c", "other"], "parts_other": "Bracket, spare"
        }}})
    );
    let ask = pending_ask(&id).await;
    assert!(
        approvals::answer(
            &ask.id,
            Reply {
                decision: Decision::Deny,
                answers: None
            }
        )
        .await
    );
    assert_eq!(
        fake.record("declined").await,
        json!({"jsonrpc": "2.0", "id": 73, "result": {"action": "decline"}})
    );
    assert!(!approvals::waiting("antigravity", &id));
    fake.close().await;
}

#[tokio::test]
async fn foreign_ask_is_cancelled_and_foreign_update_is_ignored() {
    let fake = FakeAgy::new(
        r#"
prompt = recv()
foreign = sid + "-other"
send({"method": "session/update", "params": {"sessionId": foreign, "update": {
    "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "foreign"}
}}})
send({"method": "session/request_permission", "id": "foreign", "params": {
    "sessionId": foreign, "toolCall": {"kind": "edit", "title": "Edit"},
    "options": [{"optionId": "allow", "kind": "allow_once", "name": "Allow"}]
}})
record("reply", recv())
result(prompt["id"], {"stopReason": "end_turn"})
"#,
    );
    let foreign = format!("{}-other", fake.id);
    let live = live::subscribe(AGY, &foreign);
    fake.start("first").await.unwrap();
    assert_eq!(
        fake.record("reply").await["result"]["outcome"]["outcome"],
        "cancelled"
    );
    assert!(live.borrow().text.is_empty());
    assert!(!approvals::waiting("antigravity", &foreign));
    fake.close().await;
}
