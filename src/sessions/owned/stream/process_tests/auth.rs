use super::*;

#[tokio::test]
async fn refreshable_401_and_subagent_403_do_not_interrupt_the_turn() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r user
printf '%s\n' \
    '{"type":"system","subtype":"api_retry","error_status":401,"attempt":2}' \
    '{"type":"system","subtype":"api_retry","error_status":403,"attempt":1,"parent_tool_use_id":"child"}' \
    '{"type":"control_request","request_id":"after-retries","request":{"subtype":"elicitation"}}'
IFS= read -r reply
printf '%s\n' "$reply" > after-retries
printf '%s\n' '{"type":"result","is_error":false}'
"#,
    );
    fake.start("first").await;

    // The elicitation is a barrier: an unwanted interrupt would reach stdin first.
    let reply = fake.read_json("after-retries").await;
    assert_eq!(reply["type"], "control_response");
    assert_eq!(reply["response"]["request_id"], "after-retries");
    fake.wait_exit().await;
    let k = key(ProviderKind::Claude, &fake.id);
    assert!(!run_tracker().lock().unwrap().last_error.contains_key(&k));
}

#[tokio::test]
async fn rejected_login_interrupts_once_and_reports_the_sign_in_error() {
    for (status, attempt) in [(401, 3), (403, 1)] {
        let retry = json!({
            "type": "system", "subtype": "api_retry", "error_status": status, "attempt": attempt
        });
        let script = r#"
IFS= read -r user
printf '%s\n' 'RETRY_FRAME' 'RETRY_FRAME'
printf '%s\n' '{"type":"control_request","request_id":"after-rejection","request":{"subtype":"elicitation"}}'
IFS= read -r interrupt
printf '%s\n' "$interrupt" > interrupt
IFS= read -r reply
printf '%s\n' "$reply" > after-rejection
printf '%s\n' '{"type":"result","is_error":true,"result":"Turn interrupted"}'
IFS= read -r next
printf '%s\n' "$next" > next
"#
        .replace("RETRY_FRAME", &retry.to_string());
        let fake = FakeClaude::new(&script);
        let p = ProviderKind::Claude;
        let snapshot = live::subscribe(p, &fake.id);
        fake.start("first").await;

        let interrupt = fake.read_json("interrupt").await;
        assert_eq!(interrupt["type"], "control_request", "HTTP {status}");
        assert_eq!(interrupt["request"]["subtype"], "interrupt");
        let reply = fake.read_json("after-rejection").await;
        assert_eq!(reply["type"], "control_response", "duplicate interrupt");
        assert_eq!(reply["response"]["request_id"], "after-rejection");
        wait_for("the interrupted turn to finish", || snapshot.borrow().done).await;
        assert!(!is_busy(p, &fake.id));
        let k = key(p, &fake.id);
        assert_eq!(
            run_tracker()
                .lock()
                .unwrap()
                .last_error
                .get(&k)
                .map(String::as_str),
            Some(SIGN_IN_FAILED),
            "the interrupted result must preserve the login error for HTTP {status}"
        );

        fake.send("retry after login").await;
        let next = fake.read_json("next").await;
        assert_eq!(next["type"], "user");
        assert_eq!(next["message"]["content"][0]["text"], "retry after login");
        fake.wait_exit().await;
        assert!(!run_tracker().lock().unwrap().last_error.contains_key(&k));
    }
}

#[tokio::test]
async fn profile_home_is_used_on_start_and_resume() {
    let fake = FakeClaude::new(
        r#"
IFS= read -r user
printf '%s\n' "$CLAUDE_CONFIG_DIR" > profile-home
printf '%s\n' "$@" > cli-args
printf '%s\n' '{"type":"result","is_error":false}'
"#,
    );
    let p = ProviderKind::Claude;
    let account: crate::models::AccountRecord = serde_json::from_value(json!({
        "id": format!("fake-{}", fake.id), "label": "Fake", "provider": "claude",
        "source": "manual", "email": "test@example.invalid", "enabled": true
    }))
    .unwrap();
    let view = crate::profiles::create(&account).unwrap();
    let path = PathBuf::from(view.dir.unwrap());
    fs::write(
        path.join(".claude.json"),
        r#"{"oauthAccount":{"emailAddress":"test@example.invalid"}}"#,
    )
    .unwrap();
    fs::write(path.join(".credentials.json"), "{}").unwrap();
    crate::profiles::bind(p, &fake.id, &account.id).unwrap();

    fake.start("first").await;
    fake.wait_exit().await;
    assert_eq!(
        fs::read_to_string(fake.dir.join("profile-home"))
            .unwrap()
            .trim(),
        path.to_string_lossy()
    );
    fs::remove_file(fake.dir.join("profile-home")).unwrap();

    fake.send("second").await;
    fake.wait_exit().await;
    assert_eq!(
        fs::read_to_string(fake.dir.join("profile-home"))
            .unwrap()
            .trim(),
        path.to_string_lossy()
    );
    assert!(
        fs::read_to_string(fake.dir.join("cli-args"))
            .unwrap()
            .contains(&format!("--resume={}", fake.id))
    );
    crate::profiles::unbind(p, &fake.id);
    fs::remove_dir_all(path).unwrap();
}
