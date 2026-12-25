use super::*;
use serde_json::{Value, json};
use std::{fs, sync::OnceLock};

static FAKE: OnceLock<()> = OnceLock::new();

pub(super) fn refresh(a: &mut AccountRecord, token: &str) -> Option<Result<(), String>> {
    FAKE.get()?;
    if token == "rotate" {
        a.credentials.as_mut()?.access_token = Some("rotated".into());
        Some(Ok(()))
    } else {
        Some(Err("token refresh rejected (HTTP 401 Unauthorized)".into()))
    }
}

pub(super) fn response(url: &str, token: &str) -> Option<Result<Value, String>> {
    FAKE.get()?;
    Some(if url.ends_with("/profile") {
        let uuid = if token == "live" { "alice" } else { "other" };
        Ok(json!({"account":{"uuid":uuid,"email":"same@example.org"}}))
    } else if token == "live" {
        Ok(json!({"rate_limit":{"primary_window":{"used_percent":79}},
                "five_hour":{"utilization":79}}))
    } else {
        let provider = if url.contains("anthropic") {
            "Claude"
        } else {
            "Codex"
        };
        Err(format!("{provider} API HTTP 401 Unauthorized"))
    })
}

// Isolate the provider homes, test endpoints and CLI override from other tests.
fn fixture(name: &str) -> bool {
    if std::env::var("TEST_QUOTA_CASE").as_deref() != Ok(name) {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            std::process::Command::new(std::env::current_exe().unwrap())
                .arg(format!("providers::fallback_tests::{name}"))
                .arg("--exact")
                .env("TEST_QUOTA_CASE", name)
                .env("CODEX_HOME", dir.path())
                .env("CLAUDE_CONFIG_DIR", dir.path())
                .status()
                .unwrap()
                .success()
        );
        return false;
    }
    FAKE.set(()).unwrap();
    true
}

#[tokio::test]
async fn claude_fallback() {
    if !fixture("claude_fallback") {
        return;
    }
    let path = std::path::PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap())
        .join(".credentials.json");
    let mut a = test_account(ProviderKind::Claude);
    let settings = crate::Settings {
        credential_vault: false,
        ..Default::default()
    };
    crate::settings::set_current(settings);
    a.email = Some("same@example.org".into());
    for (uuid, token, matched) in [
        (None, "live", false),
        (Some("alice"), "different", false),
        (Some("alice"), "live", true),
    ] {
        a.credentials = Some(
            serde_json::from_value(
                json!({"access_token":"expired","expires_at":1,"external_account_id":uuid}),
            )
            .unwrap(),
        );
        fs::write(
            &path,
            json!({"claudeAiOauth":{"accessToken":token}}).to_string(),
        )
        .unwrap();
        sync_account(&Client::new(), &mut a).await;
        assert_eq!(a.last_error.is_none(), matched);
        assert_eq!(a.last_synced_at.is_some(), matched);
        assert_eq!(
            a.credentials.as_ref().unwrap().access_token.as_deref(),
            Some("expired")
        );
    }
    assert_eq!(a.windows[0].remaining_percent, Some(21.));
    for (refresh, expected) in [("reject", "expired"), ("rotate", "rotated")] {
        let c = a.credentials.as_mut().unwrap();
        c.expires_at = None;
        c.refresh_token = Some(refresh.into());
        a.last_error = Some("old".into());
        sync_account(&Client::new(), &mut a).await;
        assert!(a.last_error.is_none() && a.failed_sync_started_at.is_none());
        assert_eq!(
            a.credentials.as_ref().unwrap().access_token.as_deref(),
            Some(expected)
        );
    }
}

#[cfg(unix)]
async fn codex_case(name: &str, before: &str, after: &str) {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use std::os::unix::fs::PermissionsExt;
    if !fixture(name) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = std::path::PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
    let login = |person: &str| {
        let claims = json!({"email":"same@example.org","https://api.openai.com/auth":{"chatgpt_user_id":person}});
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        json!({"tokens":{"account_id":"team","id_token":format!("x.{payload}.z"),"access_token":"expired"}})
    };
    let mut a = codex::local_account(&login("alice")).unwrap();
    a.source = AccountSource::OAuth;
    a.credentials.as_mut().unwrap().expires_at = Some(1);
    a.last_error = Some("old".into());
    let mut native = login(before);
    native["tokens"]["refresh_token"] = json!("local-only");
    fs::write(home.join("auth.json"), native.to_string()).unwrap();
    let parsed = crate::gpt_accounts::read_auth(&home).unwrap();
    assert!(parsed["tokens"].get("refresh_token").is_none());
    fs::write(home.join("next"), login(after).to_string()).unwrap();
    let bin = dir.path().join("fake-cli");
    let script = r#"#!/bin/sh
set -eu
[ "$3" = app-server ]
echo $$ > "$CODEX_HOME/pid"
echo run >> "$CODEX_HOME/runs"
read -r init
case "$init" in *initialize*) ;; *) exit 1;; esac
echo '{"id":1,"result":{}}'
read -r ready
read -r request
case "$request" in *account/rateLimits/read*) ;; *) exit 1;; esac
if [ -f "$CODEX_HOME/hang" ]; then read -r wait; fi
if [ -f "$CODEX_HOME/fail" ]; then
  echo '{"id":2,"error":{"message":"private-fixture"}}'
  exit 1
fi
/bin/cp "$CODEX_HOME/next" "$CODEX_HOME/auth.json"
echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":79,"windowDurationMins":300,"resetsAt":2000000000}}}}'
read -r more
"#;
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let mut settings = crate::Settings::default();
    settings.sessions.codex_path = Some(bin.to_string_lossy().into_owned());
    crate::settings::set_current(settings);
    assert_eq!(crate::sessions::find_cli_binary("codex"), Some(bin));
    let client = Client::builder().no_proxy().build().unwrap();
    note_result(&a.id, true, Utc::now());
    sync_account(&client, &mut a).await;
    assert!(!home.join("runs").exists());
    note_result(&a.id, false, Utc::now());
    if name == "codex_timeout" {
        fs::write(home.join("hang"), "").unwrap();
        let start = std::time::Instant::now();
        sync_account(&client, &mut a).await;
        assert!(start.elapsed().as_secs() < 10);
        assert!(a.last_error.is_some() && a.last_synced_at.is_none());
        let pid = fs::read_to_string(home.join("pid")).unwrap();
        assert!(
            !std::process::Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        );
        return;
    }
    sync_account(&client, &mut a).await;
    assert_eq!(home.join("runs").exists(), before == "alice");
    let expected = before == "alice" && after == "alice";
    assert_eq!(a.last_error.is_none(), expected);
    assert_eq!(a.last_synced_at.is_some(), expected);
    if expected {
        assert_eq!(a.windows[0].remaining_percent, Some(21.));
        assert_eq!(a.windows[0].window_seconds, Some(18000));
        assert_eq!(a.windows[0].resets_at.unwrap().timestamp(), 2000000000);
        assert!(a.failed_sync_started_at.is_none());
        let at = a.last_synced_at;
        fs::write(home.join("fail"), "").unwrap();
        for _ in 0..2 {
            sync_account(&client, &mut a).await;
            assert!(!a.last_error.as_ref().unwrap().contains("private-fixture"));
            assert_eq!(a.last_synced_at, at);
        }
        assert_eq!(
            fs::read_to_string(home.join("runs"))
                .unwrap()
                .lines()
                .count(),
            2
        );
    } else {
        assert!(a.windows.is_empty());
    }
    // A matching file login still works during the app-server cooldown, with
    // no enabled local dashboard row.
    let mut live = login("alice");
    live["tokens"]["access_token"] = json!("live");
    fs::write(home.join("auth.json"), live.to_string()).unwrap();
    for (expired, refresh, saved) in [
        (true, None, "expired"),
        (false, Some("reject"), "expired"),
        (false, Some("rotate"), "rotated"),
    ] {
        let c = a.credentials.as_mut().unwrap();
        c.expires_at = expired.then_some(1);
        c.refresh_token = refresh.map(str::to_owned);
        a.last_error = Some("old".into());
        sync_account(&client, &mut a).await;
        assert!(a.last_error.is_none() && a.last_synced_at.is_some());
        assert_eq!(a.windows[0].remaining_percent, Some(21.));
        assert_eq!(
            a.credentials.as_ref().unwrap().access_token.as_deref(),
            Some(saved)
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn codex_timeout() {
    codex_case("codex_timeout", "alice", "alice").await;
}

#[cfg(unix)]
#[tokio::test]
async fn codex_fallback() {
    codex_case("codex_fallback", "alice", "alice").await;
}
#[cfg(unix)]
#[tokio::test]
async fn codex_other_person() {
    codex_case("codex_other_person", "bob", "bob").await;
}
#[cfg(unix)]
#[tokio::test]
async fn codex_login_switch() {
    codex_case("codex_login_switch", "alice", "bob").await;
}
