//! Codex tells of a summary with a `contextCompaction` item inside a turn; older versions
//! send `thread/compacted`.
use super::*;

fn item(method: &str, thread: &str, turn: &str, id: &str) -> Value {
    json!({ "method": method, "params": { "threadId": thread, "turnId": turn,
        "item": { "type": "contextCompaction", "id": id } } })
}

fn turn(method: &str, thread: &str, turn: &str) -> Value {
    json!({ "method": method, "params": { "threadId": thread,
        "turn": { "id": turn, "status": "completed" } } })
}

fn notice(thread: &str, turn: Option<&str>) -> Value {
    json!({ "method": "thread/compacted", "params": { "threadId": thread, "turnId": turn } })
}

fn view(thread: &str) -> live::Snapshot {
    live::subscribe(CODEX, thread).borrow().clone()
}

fn finished(thread: &str) -> bool {
    view(thread).compacted.is_some_and(|c| c.at > 0)
}

async fn asked(server: &mut FakeServer, thread: &str) {
    hold(thread);
    let (result, ()) = tokio::join!(compact(thread, true, None), async {
        let request = server.recv().await;
        assert_eq!(request["method"], "thread/compact/start");
        server.emit(json!({"id":request["id"],"result":{}})).await;
    });
    result.unwrap();
}

async fn next_goes_once(server: &mut FakeServer, thread: &str) {
    let start = server.recv().await;
    assert_eq!(start["method"], "turn/start");
    assert_eq!(start["params"]["input"][0]["text"], "next");
    server
        .emit(json!({"id":start["id"],"result":{"turn":{"id":"after"}}}))
        .await;
    server.barrier().await;
    assert!(state().threads[thread].queued.is_empty());
}

#[tokio::test]
async fn a_summary_told_by_its_item_ends_once_and_the_message_waits_for_its_turn() {
    with_server(async |server| {
        let thread = "compaction-item";
        asked(server, thread).await;
        try_turn(thread, "next", &Choice::default()).await.unwrap();
        server.emit(turn("turn/started", thread, "t1")).await;
        server.emit(item("item/started", thread, "t1", "c1")).await;
        server.barrier().await;
        assert!(view(thread).compacting);
        assert!(!finished(thread));
        server
            .emit(item("item/completed", thread, "t1", "c1"))
            .await;
        // Nothing goes out while the turn of the summary has not ended.
        server.barrier().await;
        let seen = view(thread);
        assert!(!seen.compacting && finished(thread), "{seen:?}");
        assert!(seen.compacted.as_ref().unwrap().auto);
        assert!(crate::sessions::owned::compact::done(&key(CODEX, thread)));
        // The other notice of the same summary changes nothing.
        server.emit(notice(thread, Some("t1"))).await;
        server.barrier().await;
        assert_eq!(view(thread), seen);
        assert_eq!(state().threads[thread].queued.len(), 1);
        server.emit(turn("turn/completed", thread, "t1")).await;
        next_goes_once(server, thread).await;
        // Late, and of a turn that is over.
        server.emit(notice(thread, Some("t1"))).await;
        server
            .emit(item("item/completed", thread, "t1", "c1"))
            .await;
        server.barrier().await;
        assert!(state().threads[thread].active());
    })
    .await;
}

#[tokio::test]
async fn the_older_notice_does_not_let_a_message_into_the_turn_of_the_summary() {
    with_server(async |server| {
        let thread = "compaction-notice";
        asked(server, thread).await;
        server.emit(turn("turn/started", thread, "t1")).await;
        server.emit(notice(thread, Some("t1"))).await;
        server.barrier().await;
        let seen = view(thread);
        assert!(!seen.compacting && finished(thread), "{seen:?}");
        try_turn(thread, "next", &Choice::default()).await.unwrap();
        assert_eq!(state().threads[thread].queued.len(), 1);
        // The item after the notice is the same summary.
        server
            .emit(item("item/completed", thread, "t1", "c1"))
            .await;
        server.barrier().await;
        assert_eq!(view(thread).version, seen.version);
        server.emit(turn("turn/completed", thread, "t1")).await;
        next_goes_once(server, thread).await;
    })
    .await;
}

#[tokio::test]
async fn a_summary_codex_starts_on_its_own_is_shown_and_the_turn_goes_on() {
    with_server(async |server| {
        let thread = "compaction-own";
        hold(thread);
        let choice = Choice::default();
        let (sent, ()) = tokio::join!(try_turn(thread, "work", &choice), async {
            let start = server.recv().await;
            server
                .emit(json!({"id":start["id"],"result":{"turn":{"id":"t1"}}}))
                .await;
        });
        sent.unwrap();
        server.emit(turn("turn/started", thread, "t1")).await;
        for id in ["c1", "c2"] {
            server.emit(item("item/started", thread, "t1", id)).await;
            server.barrier().await;
            assert!(view(thread).compacting && !finished(thread));
            server.emit(item("item/completed", thread, "t1", id)).await;
            server.barrier().await;
            let seen = view(thread);
            assert!(!seen.compacting && seen.running && finished(thread));
            assert!(!seen.compacted.unwrap().auto, "nobody was idle");
        }
        assert!(state().threads[thread].active());
        server.emit(turn("turn/completed", thread, "t1")).await;
        server.barrier().await;
        assert!(!state().threads[thread].active());
        assert!(finished(thread) && !view(thread).running);
    })
    .await;
}

#[tokio::test]
async fn a_summary_can_be_stopped_before_its_turn_is_named() {
    with_server(async |server| {
        let thread = "compaction-stop";
        asked(server, thread).await;
        let (stopped, ()) = tokio::join!(stop(thread), async {
            tokio::time::sleep(Duration::from_millis(60)).await;
            server.emit(turn("turn/started", thread, "t1")).await;
            server.emit(item("item/started", thread, "t1", "c1")).await;
            let interrupt = server.recv().await;
            assert_eq!(interrupt["method"], "turn/interrupt");
            assert_eq!(interrupt["params"]["turnId"], "t1");
            server.emit(json!({"id":interrupt["id"],"result":{}})).await;
        });
        assert!(stopped);
        let mut end = turn("turn/completed", thread, "t1");
        end["params"]["turn"]["status"] = json!("interrupted");
        server.emit(end).await;
        server.barrier().await;
        assert!(!state().threads[thread].active());
        assert!(!view(thread).compacting && !finished(thread));
    })
    .await;
}
