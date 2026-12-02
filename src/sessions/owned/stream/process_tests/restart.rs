use super::*;
use crate::approvals::{self, Decision, Reply};

#[tokio::test]
async fn broken_stdin_resumes_once_and_discards_only_the_old_approval() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r message
if [ ! -f first ]; then
    printf '%s\n' "$message" > first
    trap '' TERM
    exec 0<&-
    echo '{"type":"control_request","request_id":"old","request":{"subtype":"can_use_tool","tool_name":"Read","input":{}}}'
    while [ -d "$PWD" ] && [ ! -f exit-old ]; do sleep 0.05; done
    exit 0
fi
printf '%s\n' "$@" > resumed-args
printf '%s\n' "$message" > resumed
echo '{"type":"control_request","request_id":"new","request":{"subtype":"can_use_tool","tool_name":"Write","input":{}}}'
IFS= read -r response
printf '%s\n' "$response" > response
"#,
    );
    let p = ProviderKind::Claude;
    let pane = live::subscribe(p, &fake.id);
    fake.start("original").await;
    // The old child is still alive, but it closed its stdin before emitting this ask.
    wait_for("the first child's approval", || {
        !pane.borrow().approvals.is_empty()
    })
    .await;
    let old = pane.borrow().approvals[0].id.clone();
    let old_pid = OWNED.lock().await[&key(p, &fake.id)].pid;
    let old_turns = Arc::downgrade(&OWNED.lock().await[&key(p, &fake.id)].in_turn);
    let first = fake.read_json("first").await;
    assert_eq!(first["message"]["content"][0]["text"], "original");

    fake.send("retry me").await;
    assert!(
        !registry::alive(old_pid),
        "replacement overlapped the old child"
    );
    let resumed = fake.read_json("resumed").await;
    assert_eq!(resumed["type"], "user");
    assert_eq!(resumed["message"]["content"][0]["text"], "retry me");
    let args = fs::read_to_string(fake.dir.join("resumed-args")).unwrap();
    let resume = format!("--resume={}", fake.id);
    assert!(args.lines().any(|arg| arg == resume));

    wait_for("the replacement child's approval", || {
        pane.borrow().approvals.iter().any(|a| a.tool == "Write")
    })
    .await;
    wait_for("the retired child's reader to finish", || {
        old_turns.upgrade().is_none()
    })
    .await;
    assert!(!pane.borrow().approvals.iter().any(|a| a.id == old));
    let deny = || Reply {
        decision: Decision::Deny,
        answers: None,
    };
    assert!(!approvals::answer(&old, deny()).await);
    let pending = pane.borrow().approvals.clone();
    assert_eq!(pending.len(), 1);
    assert!(approvals::answer(&pending[0].id, deny()).await);
    let response = fake.read_json("response").await;
    // A duplicated user message would have occupied this next line.
    assert_eq!(response["type"], "control_response");
    assert_eq!(response["response"]["request_id"], "new");
    fake.wait_exit().await;
}
