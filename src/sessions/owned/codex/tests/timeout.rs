use super::*;
use crate::sessions::owned::is_busy;

// Advance only after the child has received the request. Real pipe I/O runs
// with the clock resumed so scheduling the child cannot trip a virtual timer.
async fn expire_request() {
    tokio::time::pause();
    tokio::time::advance(REQUEST_TIMEOUT + Duration::from_secs(1)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn unanswered_start_is_sent_once_and_late_reply_cannot_reopen_it() {
    with_server(async |server| {
        let thread = "unanswered-start";
        hold(thread);
        let choice = Choice::default();
        let (sent, id) = tokio::join!(try_turn(thread, "first", &choice), async {
            let frame = server.recv().await;
            assert_eq!(frame["method"], "turn/start");
            assert_eq!(frame["params"]["input"][0]["text"], "first");
            expire_request().await;
            frame["id"].clone()
        });
        sent.unwrap();
        assert!(is_busy(CODEX, thread));
        assert!(state().threads[thread].active());
        server.barrier().await;

        server
            .emit(json!({ "method": "turn/completed", "params": {
                "threadId": thread, "turn": { "id": "one", "status": "completed" }
            }}))
            .await;
        server
            .emit(json!({ "id": id, "result": { "turn": { "id": "one" } } }))
            .await;
        server.barrier().await;
        assert!(!is_busy(CODEX, thread));
        assert!(!state().threads[thread].active());
    })
    .await;
}

#[tokio::test]
async fn steer_timeout_after_completion_neither_resends_nor_marks_busy() {
    with_server(async |server| {
        let thread = "unanswered-steer";
        hold(thread);
        server
            .emit(json!({ "method": "turn/started", "params": {
                "threadId": thread, "turn": { "id": "one" }
            }}))
            .await;
        server.barrier().await;

        let choice = Choice::default();
        let (sent, ()) = tokio::join!(tracked(try_turn(thread, "follow up", &choice)), async {
            let steer = server.recv().await;
            assert_eq!(steer["method"], "turn/steer");
            assert_eq!(steer["params"]["expectedTurnId"], "one");
            assert_eq!(steer["params"]["input"][0]["text"], "follow up");
            server
                .emit(json!({ "method": "turn/completed", "params": {
                    "threadId": thread, "turn": { "id": "one", "status": "completed" }
                }}))
                .await;
            server.barrier().await;
            expire_request().await;
        });
        // Accepted for the chat, but whoever tracks it hears that nobody answered.
        let ((), later) = sent.unwrap();
        assert!(outcome(later.unwrap()).await.unwrap_err().uncertain);
        server.barrier().await;
        assert!(!is_busy(CODEX, thread));
        assert!(!state().threads[thread].active());
    })
    .await;
}

#[tokio::test]
async fn completion_before_start_timeout_keeps_thread_idle() {
    with_server(async |server| {
        let thread = "completed-unanswered-start";
        hold(thread);
        let choice = Choice::default();
        let (sent, ()) = tokio::join!(tracked(try_turn(thread, "first", &choice)), async {
            assert_eq!(server.recv().await["method"], "turn/start");
            server
                .emit(json!({ "method": "turn/completed", "params": {
                    "threadId": thread, "turn": { "id": "one", "status": "completed" }
                }}))
                .await;
            server.barrier().await;
            expire_request().await;
        });
        // The turn ran: whoever tracks the message is not told that it may be lost.
        assert!(sent.unwrap().1.is_none());
        server.barrier().await;
        assert!(!state().threads[thread].active());
        assert!(!is_busy(CODEX, thread));
    })
    .await;
}

#[tokio::test]
async fn an_idle_thread_settles_an_unanswered_start_and_goes_on_with_the_queue() {
    with_server(async |server| {
        let thread = "idle-unanswered-start";
        hold(thread);
        let choice = Choice::default();
        let (sent, ()) = tokio::join!(try_turn(thread, "lost", &choice), async {
            assert_eq!(server.recv().await["method"], "turn/start");
            expire_request().await;
        });
        sent.unwrap();
        let ((), waiting) = tracked(try_turn(thread, "next", &choice)).await.unwrap();
        for status in ["active", "idle"] {
            tokio::join!(check_quiet_turn(thread, None), async {
                let read = server.recv().await;
                assert_eq!(read["method"], "thread/read");
                server
                    .emit(json!({ "id": read["id"], "result": { "thread": { "status": { "type": status } } } }))
                    .await;
            });
            assert_eq!(state().threads[thread].unsure, status == "active");
        }
        let start = server.recv().await;
        assert_eq!(start["params"]["input"][0]["text"], "next");
        server
            .emit(json!({ "id": start["id"], "result": { "turn": { "id": "two" } } }))
            .await;
        assert!(outcome(waiting.unwrap()).await.is_ok());
        server
            .emit(json!({ "method": "turn/completed", "params": {
                "threadId": thread, "turn": { "id": "two", "status": "completed" }
            }}))
            .await;
        server.barrier().await;
        assert!(!state().threads[thread].active());
    })
    .await;
}

/// The turn a message was to join ends first, and nobody answers the start of a new one:
/// the monitor still finds out, and what waits behind it goes on.
#[tokio::test]
async fn the_monitor_settles_a_start_that_replaced_a_refused_steer() {
    with_server(async |server| {
        let thread = "refused-steer-lost-start";
        hold(thread);
        server
            .emit(json!({ "method": "turn/started", "params": {
                "threadId": thread, "turn": { "id": "one" }
            }}))
            .await;
        server.barrier().await;
        let choice = Choice::default();
        let (sent, ()) = tokio::join!(try_turn(thread, "follow up", &choice), async {
            let steer = server.recv().await;
            assert_eq!(steer["method"], "turn/steer");
            server
                .emit(json!({ "method": "turn/completed", "params": {
                    "threadId": thread, "turn": { "id": "one", "status": "completed" }
                }}))
                .await;
            server
                .emit(json!({ "id": steer["id"], "error": { "code": -32600, "message": "no turn" } }))
                .await;
            assert_eq!(server.recv().await["method"], "turn/start");
            expire_request().await;
        });
        sent.unwrap();
        assert!(given_up(thread));
        try_turn(thread, "next", &choice).await.unwrap();
        let later = std::time::Instant::now() + Duration::from_secs(61);
        let here = key(CODEX, thread);
        // Busy: a handoff to it is not given up, however long ago it began.
        tokio::join!(live::probe_quiet(later, |k| k == here), async {
            let read = server.recv().await;
            server
                .emit(json!({ "id": read["id"], "result": { "thread": { "status": { "type": "active" } } } }))
                .await;
        });
        assert!(live::provider_active(CODEX, thread) && !given_up(thread));
        let later = later + Duration::from_secs(121);
        tokio::join!(live::probe_quiet(later, |k| k == here), async {
            let read = server.recv().await;
            assert_eq!(read["method"], "thread/read");
            server
                .emit(json!({ "id": read["id"], "result": { "thread": { "status": { "type": "idle" } } } }))
                .await;
        });
        let start = server.recv().await;
        assert_eq!(start["params"]["input"][0]["text"], "next");
        server
            .emit(json!({ "id": start["id"], "result": { "turn": { "id": "two" } } }))
            .await;
        server
            .emit(json!({ "method": "turn/completed", "params": {
                "threadId": thread, "turn": { "id": "two", "status": "completed" }
            }}))
            .await;
        server.barrier().await;
        assert!(!state().threads[thread].active());
    })
    .await;
}

#[tokio::test]
async fn late_refusal_of_an_unanswered_start_settles_the_thread_and_starts_the_next() {
    with_server(async |server| {
        let thread = "late-refusal";
        hold(thread);
        let choice = Choice::default();
        let other = Choice {
            model: Some("model-b".into()),
            ..Choice::default()
        };
        let (sent, id) = tokio::join!(try_turn(thread, "first", &choice), async {
            let frame = server.recv().await;
            assert_eq!(frame["method"], "turn/start");
            expire_request().await;
            frame["id"].clone()
        });
        sent.unwrap();
        assert!(state().threads[thread].unsure);
        // Another model waits for the turn that may run.
        try_turn(thread, "next", &other).await.unwrap();
        server
            .emit(json!({ "id": id, "error": { "code": -32600, "message": "refused" } }))
            .await;
        let start = server.recv().await;
        assert_eq!(start["method"], "turn/start");
        assert_eq!(start["params"]["input"][0]["text"], "next");
        server
            .emit(json!({ "id": start["id"], "result": { "turn": { "id": "two" } } }))
            .await;
        server
            .emit(json!({ "method": "turn/completed", "params": {
                "threadId": thread, "turn": { "id": "two", "status": "completed" }
            }}))
            .await;
        server.barrier().await;
        assert!(!state().threads[thread].active());
        assert!(!is_busy(CODEX, thread));
    })
    .await;
}

#[tokio::test]
async fn late_thread_start_is_registered_for_idle_cleanup() {
    with_server(async |server| {
        let (result, id) = tokio::join!(
            request("thread/start", json!({}), None, REQUEST_TIMEOUT),
            async {
                let frame = server.recv().await;
                assert_eq!(frame["method"], "thread/start");
                expire_request().await;
                frame["id"].clone()
            }
        );
        assert!(matches!(result, Err(CallError::Timeout(_))));
        server
            .emit(json!({"id":id,"result":{"thread":{"id":"late-open","cwd":"/tmp"}}}))
            .await;
        server.barrier().await;
        assert!(holds("late-open"));
        assert!(registry::get(&key(CODEX, "late-open")).is_some());
    })
    .await;
}

#[tokio::test]
async fn compaction_blocks_idle_eviction_and_queues_next_message() {
    with_server(async |server| {
        let thread = "compaction-test";
        hold(thread);
        let (result, ()) = tokio::join!(compact(thread, false, None), async {
            let request = server.recv().await;
            assert_eq!(request["method"], "thread/compact/start");
            assert!(state().threads[thread].active());
            server.emit(json!({"id":request["id"],"result":{}})).await;
        });
        result.unwrap();
        assert!(state().threads[thread].active());
        assert!(!close_if_idle().await);
        try_turn(thread, "next", &Choice::default()).await.unwrap();
        assert_eq!(state().threads[thread].queued.len(), 1);
        server
            .emit(json!({"method":"thread/compacted","params":{"threadId":thread}}))
            .await;
        let start = server.recv().await;
        assert_eq!(start["method"], "turn/start");
        assert_eq!(start["params"]["input"][0]["text"], "next");
        server
            .emit(json!({"id":start["id"],"result":{"turn":{"id":"after-compact"}}}))
            .await;
        server.barrier().await;
        assert!(state().threads[thread].active());
    })
    .await;
}

#[test]
fn only_a_failure_after_the_prompt_went_out_is_uncertain() {
    let lost = || CallError::Timeout("no answer".into());
    // Opening the thread: nothing was sent yet, so a schedule may try again.
    assert!(!not_sent(lost()).uncertain);
    assert!(StartFailed::from(lost()).uncertain);
    assert!(!StartFailed::from(CallError::Rpc("refused".into())).uncertain);
    assert!(!StartFailed::from(CallError::NotSent("not running".into())).uncertain);
}
