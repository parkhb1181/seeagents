use super::*;
use crate::sessions::owned::is_busy;

async fn expect_start(
    server: &mut FakeServer,
    thread: &str,
    prompt: &str,
    choice: &Choice,
) -> Value {
    let frame = server.recv().await;
    assert_eq!(frame["method"], "turn/start");
    let params = &frame["params"];
    assert_eq!(params["threadId"], thread);
    assert_eq!(params["input"][0]["text"], prompt);
    assert_eq!(params["model"], json!(choice.model));
    assert_eq!(params["effort"], json!(choice.effort));
    frame["id"].clone()
}

async fn accept_start(
    server: &mut FakeServer,
    thread: &str,
    prompt: &str,
    choice: &Choice,
    id: &str,
) {
    let rpc = expect_start(server, thread, prompt, choice).await;
    server
        .emit(json!({"id":rpc, "result":{"turn":{"id":id}}}))
        .await;
}

async fn first_turn(server: &mut FakeServer, thread: &str, choice: &Choice, id: &str) {
    hold(thread);
    let (sent, ()) = tokio::join!(
        try_turn(thread, "first", choice),
        accept_start(server, thread, "first", choice, id),
    );
    sent.unwrap();
}

async fn queue_message(thread: &str, prompt: &str, choice: &Choice) {
    tokio::time::timeout(Duration::from_secs(2), try_turn(thread, prompt, choice))
        .await
        .expect("a queued message does not wait for an RPC reply")
        .unwrap();
}

async fn complete(server: &mut FakeServer, thread: &str, id: &str, status: &str) {
    server.emit(json!({"method":"turn/completed","params":{"threadId":thread, "turn":{"id":id,"status":status}}})).await;
}

#[tokio::test]
async fn interrupted_turns_stay_stopped_as_the_next_message_starts() {
    with_server(async |server| {
        let thread = "interrupt-test";
        let choice = Choice::default();
        first_turn(server, thread, &choice, "old").await;
        let (stopped, ()) = tokio::join!(stop(thread), async {
            let frame = server.recv().await;
            assert_eq!(frame["method"], "turn/interrupt");
            assert_eq!(frame["params"], json!({"threadId":thread,"turnId":"old"}));
            server.emit(json!({"id":frame["id"], "result":{}})).await;
        });
        assert!(stopped);
        assert!(!is_busy(CODEX, thread));

        let (sent, ()) = tokio::join!(try_turn(thread, "next", &choice), async {
            let rpc = expect_start(server, thread, "next", &choice).await;
            complete(server, thread, "old", "interrupted").await;
            server.barrier().await;
            assert!(is_busy(CODEX, thread));
            server
                .emit(json!({"id":rpc,"result":{"turn":{"id":"new"}}}))
                .await;
        });
        sent.unwrap();
        assert_eq!(state().threads[thread].turn.as_deref(), Some("new"));
        complete(server, thread, "new", "completed").await;
        server.barrier().await;
        assert!(!is_busy(CODEX, thread));
        assert!(!stop(thread).await);
    })
    .await;
}

#[tokio::test]
async fn late_interrupt_acknowledgement_preserves_the_next_turns_busy_state() {
    with_server(async |server| {
        let thread = "late-interrupt-test";
        let choice = Choice::default();
        first_turn(server, thread, &choice, "old").await;
        let (stopped, ()) = tokio::join!(stop(thread), async {
            let interrupt = server.recv().await;
            assert_eq!(interrupt["method"], "turn/interrupt");
            complete(server, thread, "old", "interrupted").await;
            server.barrier().await;
            let (sent, ()) = tokio::join!(
                try_turn(thread, "next", &choice),
                accept_start(server, thread, "next", &choice, "new")
            );
            sent.unwrap();
            server
                .emit(json!({"id":interrupt["id"], "result":{}}))
                .await;
        });
        assert!(stopped);
        assert!(is_busy(CODEX, thread));
        assert_eq!(state().threads[thread].turn.as_deref(), Some("new"));
    })
    .await;
}

#[tokio::test]
async fn model_and_effort_changes_start_new_turns_in_fifo_order() {
    with_server(async |server| {
        let thread = "choice-queue-test";
        let initial = Choice {
            model: Some("model-a".into()),
            effort: Some("low".into()),
            ..Choice::default()
        };
        let model = Choice {
            model: Some("model-b".into()),
            ..Choice::default()
        };
        let effort = Choice {
            effort: Some("high".into()),
            ..Choice::default()
        };
        let inherited = Choice::default();
        first_turn(server, thread, &initial, "one").await;

        queue_message(thread, "switch model", &model).await;
        server.barrier().await;
        complete(server, thread, "one", "completed").await;
        accept_start(server, thread, "switch model", &model, "two").await;
        server.barrier().await;

        queue_message(thread, "increase effort", &effort).await;
        queue_message(thread, "follow up", &inherited).await;
        server.barrier().await;
        complete(server, thread, "two", "completed").await;
        accept_start(server, thread, "increase effort", &effort, "three").await;
        complete(server, thread, "two", "completed").await;
        server.barrier().await;
        complete(server, thread, "three", "completed").await;
        accept_start(server, thread, "follow up", &inherited, "four").await;
        complete(server, thread, "four", "completed").await;
        server.barrier().await;
        assert!(!state().threads[thread].active());
        assert!(!is_busy(CODEX, thread));
    })
    .await;
}

/// The parameters of a `turn/start` that is accepted as turn `id`.
async fn start_params(server: &mut FakeServer, id: &str) -> Value {
    let frame = server.recv().await;
    assert_eq!(frame["method"], "turn/start", "{frame}");
    server
        .emit(json!({"id":frame["id"], "result":{"turn":{"id":id}}}))
        .await;
    frame["params"].clone()
}

#[tokio::test]
async fn standard_speed_after_a_fast_turn_is_said_once() {
    with_server(async |server| {
        let thread = "standard-speed";
        let speed = |fast: &str| {
            crate::sessions::codex_choice(&None, &None, &Some(fast.into()), &[].into())
        };
        let (standard, fast) = (speed(""), speed("priority"));
        // Codex opened it at standard speed: nothing to clear.
        hold_opened(
            thread,
            &json!({"thread": {"id": thread}, "serviceTier": null}),
            None,
        );
        let (sent, params) = tokio::join!(
            try_turn(thread, "first", &standard),
            start_params(server, "one")
        );
        sent.unwrap();
        assert!(params.get("serviceTier").is_none(), "{params}");
        complete(server, thread, "one", "completed").await;
        server.barrier().await;

        let (sent, params) =
            tokio::join!(try_turn(thread, "fast", &fast), start_params(server, "two"));
        sent.unwrap();
        assert_eq!(params["serviceTier"], "priority");

        // The fast turn still runs: the next two wait, and only one clears the speed.
        queue_message(thread, "standard", &standard).await;
        queue_message(thread, "again", &standard).await;
        server.barrier().await;
        complete(server, thread, "two", "completed").await;
        let params = start_params(server, "three").await;
        assert_eq!(params["input"][0]["text"], "standard");
        assert_eq!(params.get("serviceTier"), Some(&Value::Null));
        complete(server, thread, "three", "completed").await;
        let params = start_params(server, "four").await;
        assert_eq!(params["input"][0]["text"], "again");
        assert!(params.get("serviceTier").is_none(), "{params}");
        // Applied: a standard message joins the standard turn.
        server.barrier().await;
        assert_eq!(
            plan(&state().threads[thread], &standard),
            Plan::Steer("four".into())
        );
    })
    .await;
}

#[tokio::test]
async fn standard_speed_is_said_to_a_thread_opened_fast_or_at_an_unknown_speed() {
    with_server(async |server| {
        let standard = crate::sessions::codex_choice(&None, &None, &Some("".into()), &[].into());
        for (thread, speed) in [("opened-fast", Some("priority")), ("opened-unknown", None)] {
            // An older Codex says nothing of the speed.
            let mut opened = json!({"thread": {"id": thread}});
            if let Some(speed) = speed {
                opened["serviceTier"] = json!(speed);
            }
            hold_opened(thread, &opened, None);
            for (id, said) in [("one", Some(&Value::Null)), ("two", None)] {
                let (sent, params) = tokio::join!(
                    try_turn(thread, "next", &standard),
                    start_params(server, id)
                );
                sent.unwrap();
                assert_eq!(params.get("serviceTier"), said, "{thread} {id}");
                complete(server, thread, id, "completed").await;
                server.barrier().await;
            }
        }
    })
    .await;
}

#[tokio::test]
async fn workspace_write_picked_later_asks_for_the_users_config() {
    with_server(async |server| {
        let write = crate::sessions::codex_choice(
            &None,
            &None,
            &None,
            &[("sandbox".into(), "workspace-write".into())].into(),
        );
        let inherited = Choice::default();
        let bare = json!({"type":"workspaceWrite"});
        let said = json!({"result":{"config":{"service_tier":"fast", "sandbox_mode":"read-only",
            "sandbox_workspace_write":{"writable_roots":["/extra", "relative"], "network_access":true,
                "exclude_tmpdir_env_var":true, "exclude_slash_tmp":false}}}});
        let own = json!({"type":"workspaceWrite", "networkAccess":true, "writableRoots":["/extra"],
            "excludeTmpdirEnvVar":true, "excludeSlashTmp":false});
        for (n, (answer, policy)) in [
            (Some(said), &own),
            (
                Some(json!({"result":{"config":{"sandbox_workspace_write":null}}})),
                &bare,
            ),
            (Some(json!({"error":{"code":-32601,"message":"no"}})), &bare),
            (None, &bare),
        ]
        .into_iter()
        .enumerate()
        {
            let thread = format!("write-later-{n}");
            hold_opened(
                &thread,
                &json!({"thread":{"id":thread, "cwd":"/work/app"}, "sandbox":{"type":"readOnly"}}),
                None,
            );
            // Nothing is asked for a mode the user did not pick.
            let (sent, params) = tokio::join!(
                try_turn(&thread, "as it is", &inherited),
                start_params(server, "one")
            );
            sent.unwrap();
            assert!(params.get("sandboxPolicy").is_none());
            complete(server, &thread, "one", "completed").await;
            server.barrier().await;

            let asked = Instant::now();
            let (sent, params) = tokio::join!(try_turn(&thread, "write", &write), async {
                let read = server.recv().await;
                assert_eq!(read["method"], "config/read");
                assert_eq!(
                    read["params"],
                    json!({"cwd":"/work/app", "includeLayers":false, "excludeOrigins":true})
                );
                if let Some(mut answer) = answer {
                    answer["id"] = read["id"].clone();
                    server.emit(answer).await;
                }
                start_params(server, "two").await
            });
            sent.unwrap();
            assert_eq!(&params["sandboxPolicy"], policy, "{n}");
            assert!(asked.elapsed() < Duration::from_secs(3));
            complete(server, &thread, "two", "completed").await;
            server.barrier().await;
        }
    })
    .await;
}

#[tokio::test]
async fn workspace_write_keeps_what_the_users_config_adds() {
    with_server(async |server| {
        let picks = |sandbox: &str| -> crate::sessions::perm::Picks {
            [("sandbox".into(), sandbox.into())].into()
        };
        let choice = |sandbox| crate::sessions::codex_choice(&None, &None, &None, &picks(sandbox));
        let (write, read) = (choice("workspace-write"), choice("read-only"));
        let own = json!({"type":"workspaceWrite", "networkAccess":true, "writableRoots":["/extra"],
            "excludeSlashTmp":true, "excludeTmpdirEnvVar":false});
        let bin = server.bin.clone();
        // What the opened thread reports, and the policy its first turn then needs.
        for (reported, first) in [
            (own.clone(), None),
            // Not what was picked (a thread the server still held): said again.
            (
                json!({"type":"dangerFullAccess"}),
                Some(json!({"type":"workspaceWrite"})),
            ),
            (Value::Null, Some(json!({"type":"workspaceWrite"}))),
        ] {
            let thread = uuid::Uuid::new_v4().to_string();
            let (sent, params) =
                tokio::join!(send(&bin, None, &thread, "first", &write, false), async {
                    let open = server.recv().await;
                    assert_eq!(open["method"], "thread/resume");
                    assert_eq!(open["params"]["sandbox"], "workspace-write");
                    server
                        .emit(json!({"id":open["id"],
                            "result":{"thread":{"id":thread},"sandbox":reported}}))
                        .await;
                    start_params(server, "one").await
                });
            sent.unwrap();
            assert_eq!(params.get("sandboxPolicy"), first.as_ref(), "{reported}");
            complete(server, &thread, "one", "completed").await;
            server.barrier().await;
            // Away and back: the config's own additions come along when they are known.
            for (choice, id, policy) in [
                (&read, "two", json!({"type":"readOnly"})),
                (
                    &write,
                    "three",
                    if first.is_none() {
                        own.clone()
                    } else {
                        json!({"type":"workspaceWrite"})
                    },
                ),
            ] {
                let (sent, params) =
                    tokio::join!(try_turn(&thread, "next", choice), start_params(server, id));
                sent.unwrap();
                assert_eq!(params["sandboxPolicy"], policy);
                complete(server, &thread, id, "completed").await;
                server.barrier().await;
            }
        }
    })
    .await;
}

#[tokio::test]
async fn queued_turn_reports_its_own_result_after_a_failure() {
    use crate::board::status::{Status, managed_end};

    with_server(async |server| {
        let other = Choice {
            model: Some("model-b".into()),
            ..Choice::default()
        };
        for (thread, result, expected) in [
            ("queued-success", "completed", Status::Done),
            ("queued-failure", "failed", Status::Failed),
        ] {
            first_turn(server, thread, &Choice::default(), "one").await;
            queue_message(thread, "switch model", &other).await;
            complete(server, thread, "one", "failed").await;
            accept_start(server, thread, "switch model", &other, "two").await;
            assert!(
                registry::get(&key(CODEX, thread))
                    .unwrap()
                    .last_error
                    .is_none()
            );
            complete(server, thread, "two", result).await;
            server.barrier().await;
            let record = registry::get(&key(CODEX, thread)).unwrap();
            assert_eq!(record.last_error.is_some(), expected == Status::Failed);
            assert_eq!(
                managed_end(record.last_error.is_some(), live::end_reason(CODEX, thread)),
                Some(expected)
            );
        }
    })
    .await;
}

#[tokio::test]
async fn withdrawn_queued_turn_keeps_the_previous_failure() {
    with_server(async |server| {
        let thread = "withdrawn-queue";
        let other = Choice {
            model: Some("model-b".into()),
            ..Choice::default()
        };
        first_turn(server, thread, &Choice::default(), "one").await;
        let (_, later) = tracked(try_turn(thread, "queued", &other)).await.unwrap();
        // Withdraw after finish reserves the start, before the spawned task runs.
        finish(thread, Some("one"), Some("first failed".into()), false);
        let later = later.unwrap();
        assert!(later.1.take_back());
        assert!(outcome(later).await.is_err());
        server.barrier().await;
        let record = registry::get(&key(CODEX, thread)).unwrap();
        assert_eq!(record.last_error.as_deref(), Some("first failed"));
    })
    .await;
}

#[tokio::test]
async fn rejected_queued_start_releases_the_following_message() {
    with_server(async |server| {
        let thread = "refused-choice-test";
        let inherited = Choice::default();
        let unavailable = Choice {
            model: Some("unavailable-model".into()),
            ..Choice::default()
        };
        first_turn(server, thread, &inherited, "one").await;
        queue_message(thread, "try unavailable model", &unavailable).await;
        queue_message(thread, "follow up", &inherited).await;
        complete(server, thread, "one", "completed").await;
        let refused = expect_start(server, thread, "try unavailable model", &unavailable).await;
        server
            .emit(json!({
                "id": refused,
                "error": { "code": -32602, "message": "unknown model" }
            }))
            .await;
        accept_start(server, thread, "follow up", &inherited, "two").await;
        complete(server, thread, "two", "completed").await;
        server.barrier().await;
        assert_eq!(state().threads[thread].applied, inherited);
        assert!(!state().threads[thread].active());
    })
    .await;
}

#[tokio::test]
async fn stop_cancels_the_messages_queued_behind_the_turn() {
    with_server(async |server| {
        let thread = "stop-queue-test";
        let initial = Choice::default();
        let other = Choice {
            model: Some("model-b".into()),
            ..Choice::default()
        };
        first_turn(server, thread, &initial, "one").await;
        queue_message(thread, "queued", &other).await;
        let (stopped, ()) = tokio::join!(stop(thread), async {
            let interrupt = server.recv().await;
            assert_eq!(interrupt["method"], "turn/interrupt");
            // The turn ends before the acknowledgement is read.
            complete(server, thread, "one", "interrupted").await;
            server
                .emit(json!({"id":interrupt["id"], "result":{}}))
                .await;
        });
        assert!(stopped);
        // No turn/start follows the interrupted turn.
        server.barrier().await;
        assert!(!state().threads[thread].active());
        assert!(!is_busy(CODEX, thread));
    })
    .await;
}

#[tokio::test]
async fn refused_interrupt_keeps_the_queue() {
    with_server(async |server| {
        let thread = "refused-stop-test";
        let initial = Choice::default();
        let other = Choice {
            model: Some("model-b".into()),
            ..Choice::default()
        };
        first_turn(server, thread, &initial, "one").await;
        queue_message(thread, "queued", &other).await;
        let (stopped, ()) = tokio::join!(stop(thread), async {
            let interrupt = server.recv().await;
            server
                .emit(json!({"id":interrupt["id"], "error":{"code":-32600,"message":"no"}}))
                .await;
        });
        assert!(!stopped);
        complete(server, thread, "one", "completed").await;
        accept_start(server, thread, "queued", &other, "two").await;
        complete(server, thread, "two", "completed").await;
        server.barrier().await;
        assert!(!state().threads[thread].active());
    })
    .await;
}

#[tokio::test]
async fn a_message_taken_off_the_queue_keeps_the_thread_held_until_it_starts() {
    with_server(async |server| {
        let thread = "handoff-test";
        let initial = Choice::default();
        let other = Choice {
            model: Some("model-b".into()),
            ..Choice::default()
        };
        first_turn(server, thread, &initial, "one").await;
        queue_message(thread, "queued", &other).await;
        // The test runtime runs one task at a time: the start spawned by `finish`
        // has not run yet when it returns.
        finish(thread, Some("one"), None, false);
        assert!(state().threads[thread].active());
        assert!(is_busy(CODEX, thread));
        assert!(!close_if_idle().await, "the server must not be let go of");
        accept_start(server, thread, "queued", &other, "two").await;
        complete(server, thread, "two", "completed").await;
        server.barrier().await;
        assert_eq!(state().threads[thread].starting, 0);
        assert!(!state().threads[thread].active());
    })
    .await;
}

#[tokio::test]
async fn reconnect_recovers_a_completed_message_from_the_fake_process() {
    with_server(async |server| {
        let thread = "live-resume-fixture";
        first_turn(server, thread, &Choice::default(), "t").await;
        let view = live::subscribe(CODEX, thread);
        server.emit(json!({"method":"turn/started","params":{"threadId":thread,"turn":{"id":"t"}}})).await;
        server.emit(json!({"method":"item/agentMessage/delta","params":{"threadId":thread,"itemId":"message","delta":"first"}})).await;
        server.barrier().await;
        assert_eq!(view.borrow().text, "first");
        drop(view);

        server.emit(json!({"method":"item/completed","params":{"threadId":thread,"item":{"type":"agentMessage","id":"message","text":"first and last"}}})).await;
        server.emit(json!({"method":"thread/status/changed","params":{"threadId":thread,"status":{"type":"idle"}}})).await;
        server.barrier().await;
        assert!(live::subscribe(CODEX, thread).borrow().awaiting_record);
        complete(server, thread, "t", "completed").await;
        server.barrier().await;
        let view = live::subscribe(CODEX, thread);
        let final_reply = view.borrow();
        assert_eq!(final_reply.text, "first and last");
        assert!(final_reply.done && !final_reply.running);
        assert_eq!(final_reply.turn_id.as_deref(), Some("t"));
    }).await;
}

#[tokio::test]
async fn quiet_turn_reconciles_only_its_own_terminal_record() {
    with_server(async |server| {
        let thread = "quiet-turn-health";
        first_turn(server, thread, &Choice::default(), "current").await;
        for id in ["previous", "current"] {
            tokio::join!(check_quiet_turn(thread, Some("current")), async {
                let read = server.recv().await;
                assert_eq!(read["method"], "thread/read");
                server.emit(json!({"id":read["id"],"result":{"thread":{"status":{"type":"idle"}}}})).await;
                let turns = server.recv().await;
                assert_eq!(turns["method"], "thread/turns/list");
                server.emit(json!({"id":turns["id"],"result":{"data":[{"id":id,"status":"completed"}]}})).await;
            });
            assert_eq!(is_busy(CODEX, thread), id != "current");
        }
        server.barrier().await;
    }).await;
}

#[tokio::test]
async fn a_tracked_message_behind_a_turn_reports_what_became_of_it() {
    with_server(async |server| {
        let thread = "tracked-queue";
        let choice = Choice::default();
        let other = Choice {
            model: Some("other".into()),
            ..Choice::default()
        };
        first_turn(server, thread, &choice, "one").await;
        let (_, refused) = tracked(try_turn(thread, "refused", &other)).await.unwrap();
        let (_, taken) = tracked(try_turn(thread, "taken", &other)).await.unwrap();
        let (_, dropped) = tracked(try_turn(thread, "dropped", &other)).await.unwrap();
        complete(server, thread, "one", "completed").await;
        let rpc = expect_start(server, thread, "refused", &other).await;
        server
            .emit(json!({"id":rpc, "error":{"code":-1,"message":"no such model"}}))
            .await;
        let lost = outcome(refused.unwrap()).await.unwrap_err();
        assert!(
            !lost.uncertain && lost.message.contains("no such model"),
            "{lost:?}"
        );
        accept_start(server, thread, "taken", &other, "two").await;
        assert!(outcome(taken.unwrap()).await.is_ok());
        // The queue goes away with the thread.
        state().threads.get_mut(thread).unwrap().queued.clear();
        assert!(!outcome(dropped.unwrap()).await.unwrap_err().uncertain);
        complete(server, thread, "two", "completed").await;
    })
    .await;
}

#[tokio::test]
async fn a_tracked_message_dropped_by_a_stop_says_the_user_stopped_it() {
    with_server(async |server| {
        let thread = "tracked-stop";
        let choice = Choice::default();
        let other = Choice {
            model: Some("other".into()),
            ..Choice::default()
        };
        first_turn(server, thread, &choice, "one").await;
        let (_, later) = tracked(try_turn(thread, "waits", &other)).await.unwrap();
        let (result, ()) = tokio::join!(stop_result(thread), async {
            let interrupt = server.recv().await;
            assert_eq!(interrupt["method"], "turn/interrupt");
            server
                .emit(json!({"id":interrupt["id"], "result":{}}))
                .await;
        });
        assert!(matches!(result, super::super::super::StopResult::Stopped));
        let lost = outcome(later.unwrap()).await.unwrap_err();
        assert!(lost.stopped && !lost.uncertain, "{lost:?}");
        complete(server, thread, "one", "interrupted").await;
    })
    .await;
}
