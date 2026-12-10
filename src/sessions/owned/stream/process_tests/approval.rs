use super::*;
use crate::approvals::{self, Decision, Reply};

#[tokio::test]
async fn background_tool_approval_after_parent_result_replies_to_its_request() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
echo '{"type":"result","is_error":false}'
echo '{"type":"control_request","parent_tool_use_id":"parent-task","request_id":"background-permission","request":{"subtype":"can_use_tool","tool_name":"Read","tool_use_id":"child-read","input":{"file_path":"notes.txt"}}}'
IFS= read -r reply
printf '%s\n' "$reply" > reply.json
"#,
    );
    let pane = live::subscribe(ProviderKind::Claude, &fake.id);
    fake.start("start a background task").await;
    wait_for("background tool approval in the session pane", || {
        pane.borrow().approvals.len() == 1
    })
    .await;
    let ask = {
        let view = pane.borrow();
        assert!(view.done && !view.running, "the parent turn finished");
        view.approvals[0].clone()
    };
    assert_eq!(ask.tool, "Read");
    assert_eq!(ask.session_id, fake.id);
    assert!(approvals::pending().contains(&ask));
    assert!(
        approvals::answer(
            &ask.id,
            Reply {
                decision: Decision::Allow,
                answers: None,
            }
        )
        .await
    );
    fake.wait_exit().await;
    assert_eq!(
        fake.read_json("reply.json").await,
        json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": "background-permission",
                "response": {
                    "behavior": "allow",
                    "toolUseID": "child-read",
                    "updatedInput": {"file_path": "notes.txt"}
                }
            }
        })
    );
}

#[tokio::test]
async fn process_exit_removes_unanswered_tool_approval() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
echo '{"type":"control_request","request_id":"pending","request":{"subtype":"can_use_tool","tool_name":"Read","input":{"file_path":"notes.txt"}}}'
IFS= read -r finish
exit 1
"#,
    );
    let pane = live::subscribe(ProviderKind::Claude, &fake.id);
    fake.start("ask for permission").await;
    wait_for("pending approval before the child exits", || {
        pane.borrow().approvals.len() == 1
    })
    .await;
    let ask = pane.borrow().approvals[0].clone();
    fake.send("exit the fake process").await;
    fake.wait_exit().await;
    assert!(pane.borrow().approvals.is_empty());
    assert!(!approvals::pending().contains(&ask));
    assert!(
        !approvals::answer(
            &ask.id,
            Reply {
                decision: Decision::Allow,
                answers: None,
            }
        )
        .await
    );
}

#[tokio::test]
async fn question_card_sends_the_selected_answer_to_the_original_claude_request() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r first
echo '{"type":"control_request","request_id":"color-request","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"color-tool","input":{"questions":[{"question":"Which color?","header":"Color","multiSelect":false,"options":[{"label":"Blue","description":"Cool"},{"label":"Red","description":"Warm"}]}]}}}'
IFS= read -r reply
printf '%s\n' "$reply" > reply.json
"#,
    );
    let pane = live::subscribe(ProviderKind::Claude, &fake.id);
    fake.start("Ask about a color").await;
    wait_for("Claude question card", || {
        !pane.borrow().approvals.is_empty()
    })
    .await;
    let ask = pane.borrow().approvals[0].clone();
    let question = &ask.questions.as_ref().unwrap()[0];
    assert_eq!(question.question, "Which color?");
    assert_eq!(question.options[1].label, "Red");
    assert!(!ask.allow_always);
    assert!(
        approvals::answer(
            &ask.id,
            Reply {
                decision: Decision::Allow,
                answers: Some([("Which color?".to_owned(), "Red".to_owned())].into()),
            }
        )
        .await
    );
    fake.wait_exit().await;
    let reply = fake.read_json("reply.json").await;
    assert_eq!(reply["response"]["request_id"], "color-request");
    let result = &reply["response"]["response"];
    assert_eq!(result["toolUseID"], "color-tool");
    assert_eq!(result["updatedInput"]["answers"]["Which color?"], "Red");
    assert!(pane.borrow().approvals.is_empty());
}
