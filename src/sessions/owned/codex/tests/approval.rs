use super::*;
use crate::approvals::{self, Decision, Reply};

async fn begin_turn(server: &mut FakeServer, thread: &str) {
    hold(thread);
    server
        .emit(json!({ "method": "turn/started",
            "params": { "threadId": thread, "turn": { "id": "turn-1" } }
        }))
        .await;
}

fn elicitation(id: Value, thread: &str, message: &str) -> Value {
    json!({
        "id": id, "method": "mcpServer/elicitation/request",
        "params": {
            "threadId": thread, "turnId": "turn-1", "serverName": "example",
            "message": message, "mode": "form",
            "_meta": { "codex_approval_kind": "mcp_tool_call" },
            "requestedSchema": { "type": "object", "properties": {} }
        }
    })
}

fn reply(decision: Decision) -> Reply {
    Reply {
        decision,
        answers: None,
    }
}

#[tokio::test]
async fn mcp_decisions_reply_once_to_the_original_requests() {
    with_server(async |server| {
        let thread = "mcp-decisions";
        begin_turn(server, thread).await;
        let pane = live::subscribe(CODEX, thread);
        // Both IDs are legal JSON-RPC IDs and must remain distinguishable.
        server
            .emit(elicitation(json!(23), thread, "Inspect preview?"))
            .await;
        server
            .emit(elicitation(json!("23"), thread, "Save preview?"))
            .await;
        server.barrier().await;

        let listed = pane.borrow().approvals.clone();
        assert_eq!(listed.len(), 2);
        let find = |text: &str| {
            let ask = listed.iter().find(|a| a.detail.starts_with(text)).unwrap();
            assert_eq!(ask.tool, "mcp_tool_call");
            assert_eq!(ask.detail, format!("{text}\nMCP server: example"));
            assert!(ask.questions.is_none());
            &ask.id
        };
        let allow = find("Inspect preview?");
        let deny = find("Save preview?");
        assert!(approvals::answer(deny, reply(Decision::Deny)).await);
        assert_eq!(
            server.recv().await,
            json!({ "id": "23", "result": { "action": "cancel", "content": null,
            "_meta": { "codex_approval_cancellation_reason": "user" } } })
        );
        assert!(!approvals::answer(deny, reply(Decision::Allow)).await);
        assert!(approvals::answer(allow, reply(Decision::Allow)).await);
        assert_eq!(
            server.recv().await,
            json!({ "id": 23, "result": { "action": "accept", "content": null, "_meta": null } })
        );
        assert!(pane.borrow().approvals.is_empty());
        server.barrier().await;
    })
    .await;
}

#[tokio::test]
async fn mcp_form_is_declined_and_withdrawn_approval_cannot_be_answered() {
    with_server(async |server| {
        let thread = "mcp-withdrawal";
        begin_turn(server, thread).await;
        let mut form = elicitation(json!(5), thread, "Choose a project");
        form["params"]["requestedSchema"]["properties"] = json!({ "name": { "type": "string" } });
        server.emit(form).await;
        assert_eq!(
            server.recv().await,
            json!({ "id": 5, "result": { "action": "decline", "content": null, "_meta": null } })
        );
        assert!(approvals::owned_for("codex", thread).is_empty());

        server
            .emit(elicitation(json!(6), thread, "Open preview?"))
            .await;
        server.barrier().await;
        let ask = approvals::owned_for("codex", thread).pop().unwrap();
        server
            .emit(json!({ "method": "serverRequest/resolved",
                "params": { "threadId": thread, "requestId": 6 }
            }))
            .await;
        server.barrier().await;
        assert!(!approvals::waiting("codex", thread));
        assert!(!approvals::answer(&ask.id, reply(Decision::Allow)).await);
    })
    .await;
}

#[tokio::test]
async fn completed_turn_releases_unanswered_mcp_approval_for_idle_close() {
    with_server(async |server| {
        let thread = "mcp-completed";
        begin_turn(server, thread).await;
        server
            .emit(elicitation(json!(7), thread, "Open preview?"))
            .await;
        server.barrier().await;
        let ask = approvals::owned_for("codex", thread).pop().unwrap();
        server
            .emit(json!({ "method": "turn/completed",
                "params": { "threadId": thread, "turn": { "id": "turn-1", "status": "completed" } }
            }))
            .await;
        server.barrier().await;
        assert!(!approvals::waiting("codex", thread));
        assert!(!approvals::answer(&ask.id, reply(Decision::Allow)).await);
        assert!(close_if_idle().await);
    })
    .await;
}

#[tokio::test]
async fn an_async_question_remains_answerable_until_resolved() {
    with_server(async |server| {
        let thread = "codex-async-question";
        begin_turn(server, thread).await;
        let pane = live::subscribe(CODEX, thread);
        for id in [41, 42, 43] {
            server.emit(json!({
                "id": id, "method": "item/tool/requestUserInput",
                "params": {"threadId":thread, "turnId":"turn-1", "itemId":format!("i{id}"),
                    "isBlocking": id == 43,
                    "questions":[{"id":"color","header":"Color","question":"Which color?",
                        "options":[{"label":"Blue","description":"Cool"},{"label":"Red","description":"Warm"}]}]}
            })).await;
        }
        server.barrier().await;
        let initial = pane.borrow().approvals.clone();
        assert_eq!(initial.len(), 3);
        assert!(initial.iter().all(|a| a.questions.as_ref().unwrap()[0].options.len() == 2));
        server.emit(json!({"method":"turn/completed","params":{
            "threadId":thread,"turn":{"id":"turn-1","status":"completed"}}})).await;
        server.barrier().await;
        assert_eq!(pane.borrow().approvals.len(), 2);
        server.emit(json!({"method":"serverRequest/resolved","params":{"threadId":thread,"requestId":42}})).await;
        server.barrier().await;
        let pending = pane.borrow().approvals.clone();
        assert_eq!(pending.len(), 1);
        assert!(approvals::answer(&pending[0].id, Reply {
            decision: Decision::Allow,
            answers: Some([("Which color?".to_owned(),"Blue".to_owned())].into()),
        }).await);
        assert_eq!(server.recv().await, json!({"id":41,"result":{"answers":{"color":{"answers":["Blue"]}}}}));
        assert!(pane.borrow().approvals.is_empty());
    }).await;
}

#[tokio::test]
async fn two_questions_with_the_same_words_are_answered_apart() {
    with_server(async |server| {
        let thread = "codex-same-questions";
        begin_turn(server, thread).await;
        let pane = live::subscribe(CODEX, thread);
        let question = |id: &str| {
            json!({"id":id,"header":id,"question":"Deploy?",
            "options":[{"label":"Yes","description":""},{"label":"No","description":""}]})
        };
        server
            .emit(json!({
                "id": 51, "method": "item/tool/requestUserInput",
                "params": {"threadId":thread, "turnId":"turn-1", "itemId":"i51", "isBlocking": true,
                    "questions":[question("dev"), question("prod")]}
            }))
            .await;
        server.barrier().await;
        let pending = pane.borrow().approvals.clone();
        let asked: Vec<_> = pending[0]
            .questions
            .as_ref()
            .unwrap()
            .iter()
            .map(|q| q.question.clone())
            .collect();
        assert_ne!(asked[0], asked[1]);
        assert!(
            approvals::answer(
                &pending[0].id,
                Reply {
                    decision: Decision::Allow,
                    answers: Some(
                        [
                            (asked[0].clone(), "Yes".to_owned()),
                            (asked[1].clone(), "No".to_owned())
                        ]
                        .into()
                    ),
                }
            )
            .await
        );
        assert_eq!(
            server.recv().await,
            json!({"id":51,"result":{"answers":{
            "dev":{"answers":["Yes"]},"prod":{"answers":["No"]}}}})
        );
    })
    .await;
}
