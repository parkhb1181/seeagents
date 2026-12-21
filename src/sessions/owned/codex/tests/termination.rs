use super::*;

#[tokio::test]
async fn closed_thread_releases_its_pending_turn_and_is_resumed_on_next_send() {
    const THREAD: &str = "closed-thread";
    with_server(async |server| {
        let view = live::subscribe(CODEX, THREAD);
        hold(THREAD);
        let choice = Choice::default();
        let first = try_turn(THREAD, "first", &choice);
        tokio::pin!(first);
        // Leave the sender suspended until another send has resumed the thread.
        let request = tokio::select! {
            r = &mut first => panic!("turn/start returned before the server replied: {r:?}"),
            frame = server.recv() => frame,
        };
        assert_eq!(request["method"], "turn/start");
        server
            .emit(json!({
                "id": "closing-ask", "method": "item/commandExecution/requestApproval",
                "params": {"threadId": THREAD, "turnId": "first-turn", "command": "pwd"}
            }))
            .await;
        server.barrier().await;
        assert!(crate::approvals::waiting("codex", THREAD));
        state()
            .threads
            .get_mut(THREAD)
            .unwrap()
            .queued
            .push_back(("later".into(), Choice::default()));

        server
            .emit(json!({"method": "thread/closed", "params": {"threadId": THREAD}}))
            .await;
        server.barrier().await;
        assert!(!holds(THREAD));
        let lost = run_tracker().lock().unwrap().last_error[&key(CODEX, THREAD)].clone();
        assert!(lost.contains("1 queued message was not sent"), "{lost}");
        assert!(!registry::owns(&key(CODEX, THREAD)));
        assert!(!crate::approvals::waiting("codex", THREAD));
        assert!(view.borrow().done && !view.borrow().running);
        assert!(state().asks.is_empty());

        // A reply to the abandoned request cannot restore the old turn.
        server
            .emit(json!({"id": request["id"], "result": {"turn": {"id": "first-turn"}}}))
            .await;
        let bin = server.bin.clone();
        let next = tokio::spawn(async move {
            send(&bin, None, THREAD, "next", &Choice::default(), false).await
        });
        let resume = server.recv().await;
        assert_eq!(resume["method"], "thread/resume");
        assert_eq!(resume["params"]["threadId"], THREAD);
        server
            .emit(json!({"id": resume["id"], "result": {"thread": {"id": THREAD}}}))
            .await;
        let start = server.recv().await;
        assert_eq!(start["method"], "turn/start");
        assert_eq!(start["params"]["threadId"], THREAD);
        server
            .emit(json!({"id": start["id"], "result": {"turn": {"id": "second-turn"}}}))
            .await;
        assert_eq!(next.await.unwrap().unwrap(), THREAD);
        let error = tokio::time::timeout(LIMIT, first)
            .await
            .expect("thread/closed must wake the sender")
            .unwrap_err();
        assert!(error.message.contains("closed"), "{error:?}");
        assert!(
            view.borrow().running,
            "the old sender cannot end the resumed turn"
        );
    })
    .await;
}

#[tokio::test]
async fn server_exit_wakes_sender_and_releases_all_threads_and_asks() {
    const RUNNING: &str = "exiting-active-thread";
    const PENDING: &str = "exiting-pending-thread";
    with_server(async |server| {
        let active_view = live::subscribe(CODEX, RUNNING);
        let pending_view = live::subscribe(CODEX, PENDING);
        hold(RUNNING);
        hold(PENDING);
        let active = tokio::spawn(async { try_turn(RUNNING, "active", &Choice::default()).await });
        let start = server.recv().await;
        assert_eq!(start["method"], "turn/start");
        server
            .emit(json!({"id": start["id"], "result": {"turn": {"id": "running-turn"}}}))
            .await;
        active.await.unwrap().unwrap();
        server
            .emit(json!({
                "id": "active-ask", "method": "item/commandExecution/requestApproval",
                "params": {"threadId": RUNNING, "turnId": "running-turn", "command": "pwd"}
            }))
            .await;
        server
            .emit(json!({
                "method": "item/started",
                "params": {"threadId": RUNNING, "item": {
                    "type": "fileChange", "id": "cached-file", "changes": [{"path": "test.txt"}]
                }}
            }))
            .await;
        server.barrier().await;
        assert!(crate::approvals::waiting("codex", RUNNING));
        let send = tokio::spawn(async { try_turn(PENDING, "pending", &Choice::default()).await });
        let pending = server.recv().await;
        assert_eq!(pending["method"], "turn/start");
        assert_eq!(pending["params"]["threadId"], PENDING);

        server.exit().await;
        let error = tokio::time::timeout(LIMIT, send)
            .await
            .expect("server exit must wake the sender")
            .unwrap()
            .unwrap_err();
        assert!(error.message.contains("app-server exited"), "{error:?}");
        for thread in [RUNNING, PENDING] {
            assert!(!holds(thread));
            assert!(!registry::owns(&key(CODEX, thread)));
        }
        assert!(active_view.borrow().done && !active_view.borrow().running);
        assert!(pending_view.borrow().done && !pending_view.borrow().running);
        assert!(!crate::approvals::waiting("codex", RUNNING));
        let st = state();
        assert!(st.pending.is_empty());
        assert!(st.asks.is_empty());
        assert!(
            st.files.is_empty(),
            "cached diffs belong to the exited server"
        );
    })
    .await;
}
