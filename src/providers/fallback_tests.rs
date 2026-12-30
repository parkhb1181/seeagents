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
        match token {
            "refused" => return Some(Err("HTTP 401 Unauthorized".into())),
            "offline" => return Some(Err("error sending request for url (private)".into())),
            "nameless" => return Some(Ok(json!({}))),
            "second" => {
                return Some(Ok(
                    json!({"account":{"uuid":"bob","email":"else@example.org"}}),
                ));
            }
            _ => {}
        }
        let uuid = if token == "live" { "alice" } else { "other" };
        Ok(json!({"account":{"uuid":uuid,"email":"same@example.org"}}))
    } else if token == "live" {
        Ok(json!({"rate_limit":{"primary_window":{"used_percent":79}},
                "five_hour":{"utilization":79}}))
    } else if token == "busy" {
        Err("API HTTP 529 <unknown status code>".into())
    } else {
        let provider = if url.contains("anthropic") {
            "Claude"
        } else {
            "Codex"
        };
        Err(format!("{provider} API HTTP 401 Unauthorized"))
    })
}

type Secret = Result<Option<Vec<u8>>, SkipReason>;
static KEYCHAIN: std::sync::Mutex<(usize, Secret)> = std::sync::Mutex::new((0, Ok(None)));

/// What the credential store of a fixture answers, counting how often it is asked.
pub(super) fn keychain() -> Option<Secret> {
    FAKE.get()?;
    let mut store = KEYCHAIN.lock().unwrap();
    store.0 += 1;
    Some(store.1.clone())
}

/// A login that is on this computer but cannot be read is not the same as none.
#[tokio::test]
async fn discovery_says_why_a_login_was_skipped() {
    if !fixture("discovery_says_why_a_login_was_skipped") {
        return;
    }
    let mut settings = crate::Settings::default();
    settings.providers.codex = false;
    settings.providers.antigravity = false;
    settings.credential_vault = true;
    crate::settings::set_current(settings);
    let default = std::path::PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    let client = Client::new();
    let settled = std::cell::RefCell::new(Vec::new());
    let discover = async || {
        let settled = settled.borrow().clone();
        let (found, skipped) = discover_local_accounts(&client, true, &[], &[], &settled).await;
        assert!(skipped.iter().all(|(p, _)| *p == ProviderKind::Claude));
        let reasons: Vec<_> = skipped.into_iter().map(|(_, reason)| reason).collect();
        (found.len(), reasons)
    };
    let login = |dir: &std::path::Path, token: &str, expires: i64, email: &str| {
        fs::write(
            dir.join(".credentials.json"),
            json!({"claudeAiOauth":{"accessToken":token,"expiresAt":expires * 1000}}).to_string(),
        )
        .unwrap();
        fs::write(
            dir.join(".claude.json"),
            json!({"oauthAccount":{"emailAddress":email}}).to_string(),
        )
        .unwrap();
    };

    // No file: the credential store is asked once.
    for (answer, reasons) in [
        (Ok(None), vec![]),
        (
            Err(SkipReason::CredentialStore),
            vec![SkipReason::CredentialStore],
        ),
        (Ok(Some(b"broken".to_vec())), vec![SkipReason::Other]),
        (Ok(Some(br#"{"mcpOAuth":{}}"#.to_vec())), vec![]),
    ] {
        *KEYCHAIN.lock().unwrap() = (0, answer);
        assert_eq!(discover().await, (0, reasons));
        assert_eq!(KEYCHAIN.lock().unwrap().0, 1);
    }

    let (past, later) = (1, Utc::now().timestamp() + 3600);
    for (token, expires, reason) in [
        ("refused", later, SkipReason::Expired),
        ("offline", past, SkipReason::Expired),
        ("offline", later, SkipReason::Unreachable),
        ("nameless", later, SkipReason::Other),
    ] {
        login(&default, token, expires, "same@example.org");
        assert_eq!(discover().await, (0, vec![reason]), "{token}");
    }

    // The same account signed in in another folder is one account, read or not.
    let mut account = test_account(ProviderKind::Claude);
    account.email = Some("same@example.org".into());
    let folder = crate::profiles::create(&account).unwrap().dir.unwrap();
    let folder = std::path::Path::new(&folder);
    login(&default, "refused", past, "Same@example.org");
    login(folder, "refused", past, "same@example.org");
    assert_eq!(discover().await, (0, vec![SkipReason::Expired]));
    login(folder, "live", later, "same@example.org");
    assert_eq!(discover().await, (1, vec![]));
    login(&default, "refused", past, "else@example.org");
    assert_eq!(discover().await, (1, vec![SkipReason::Expired]));

    // Using Claude Code renews the default login only.
    login(&default, "second", later, "else@example.org");
    for (token, expires, reason) in [
        ("refused", past, SkipReason::SignInAgain),
        ("offline", later, SkipReason::Unreachable),
    ] {
        login(folder, token, expires, "same@example.org");
        assert_eq!(discover().await, (1, vec![reason]), "{token}");
    }
    // Its account was removed, or asks for it on its own card. That is about the folder:
    // the default login goes on saying what is wrong with it.
    *settled.borrow_mut() = vec!["Same@example.org".to_owned()];
    assert_eq!(discover().await, (1, vec![]));
    login(&default, "refused", past, "same@example.org");
    assert_eq!(discover().await, (0, vec![SkipReason::Expired]));
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn only_a_missing_keychain_item_is_no_login() {
    let answer = |code| keychain_answer(code, b"secret".to_vec());
    assert_eq!(answer(Some(0)), Ok(Some(b"secret".to_vec())));
    assert_eq!(answer(Some(44)), Ok(None));
    // Cancelled, refused, locked without a prompt, killed.
    for code in [Some(128), Some(51), Some(36), None] {
        assert_eq!(answer(code), Err(SkipReason::CredentialStore));
    }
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

/// Claude Code in a terminal renewed the login, which ended the token read before it
/// expired: the next run of a session gets the new one.
#[tokio::test]
async fn a_run_gets_the_login_claude_code_renewed() {
    if !fixture("a_run_gets_the_login_claude_code_renewed") {
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    crate::settings::set_current(crate::Settings {
        credential_vault: false,
        ..Default::default()
    });
    let now = Utc::now().timestamp();
    let save = |token: &str, expires: i64| {
        let login = json!({"claudeAiOauth": {"accessToken": token, "expiresAt": expires * 1000}});
        fs::write(home.join(".credentials.json"), login.to_string()).unwrap();
    };
    let store = std::sync::Arc::new(crate::store::Store::load_from(&home.join("data")));
    crate::provider_login::init(&home.join("data"), &store, &Client::new());
    let mut account = test_account(ProviderKind::Claude);
    account.id = "claude-local-account-alice".into();
    account.source = AccountSource::LocalAuto;
    account.email = Some("same@example.org".into());
    account.credentials = Some(
        serde_json::from_value(json!({
            "access_token": "ended", "external_account_id": "alice", "expires_at": now + 3600
        }))
        .unwrap(),
    );
    store.upsert_account(account).await.unwrap();
    save("ended", now + 3600);
    crate::provider_login::choose(ProviderKind::Claude, Some("claude-local-account-alice"))
        .await
        .unwrap();
    let given = async || {
        let mut cmd = tokio::process::Command::new("unused");
        crate::provider_login::configure(&mut cmd, ProviderKind::Claude)
            .await
            .unwrap();
        cmd.as_std()
            .get_envs()
            .find(|(k, _)| *k == "CLAUDE_CODE_OAUTH_TOKEN")
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
            .unwrap()
    };
    let newer = || crate::provider_login::newer_login(ProviderKind::Claude, now + 3600);
    assert_eq!(given().await, "ended");
    assert!(!newer().await);
    // Someone else signed in there, or the provider cannot be asked.
    for token in ["second", "second", "refused", "offline"] {
        save(token, now + 7200);
        assert_eq!(given().await, "ended", "{token}");
    }
    save("live", now + 7200);
    assert!(newer().await);
    assert_eq!(given().await, "live");
}

/// The chosen account is the one Claude Code is signed in to, and its token ran out with
/// nobody using Claude Code in a terminal: Claude Code renews it itself when it runs.
#[tokio::test]
async fn the_login_of_the_cli_itself_is_left_to_it() {
    if !fixture("the_login_of_the_cli_itself_is_left_to_it") {
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    crate::settings::set_current(crate::Settings {
        credential_vault: false,
        ..Default::default()
    });
    let (past, later) = (1, Utc::now().timestamp() + 7200);
    let save = |token: &str, expires: i64, uuid: &str| {
        let login = json!({"claudeAiOauth": {"accessToken": token, "expiresAt": expires * 1000}});
        fs::write(home.join(".credentials.json"), login.to_string()).unwrap();
        let account = json!({"oauthAccount": {"accountUuid": uuid}});
        fs::write(home.join(".claude.json"), account.to_string()).unwrap();
    };
    let store = std::sync::Arc::new(crate::store::Store::load_from(&home.join("data")));
    crate::provider_login::init(&home.join("data"), &store, &Client::new());
    let id = "claude-local-account-alice";
    let mut account = test_account(ProviderKind::Claude);
    account.id = id.into();
    account.source = AccountSource::LocalAuto;
    account.credentials = Some(
        serde_json::from_value(json!({
            "access_token": "ended", "external_account_id": "alice", "expires_at": past
        }))
        .unwrap(),
    );
    store.upsert_account(account).await.unwrap();
    // The token a run gets: `None` for the login of Claude Code itself.
    let given = async |folder: Option<&str>| {
        let mut cmd = tokio::process::Command::new("unused");
        if let Some(folder) = folder {
            cmd.env("CLAUDE_CONFIG_DIR", folder);
        }
        let login = crate::provider_login::configure_login(&mut cmd, ProviderKind::Claude).await?;
        let token = cmd
            .as_std()
            .get_envs()
            .find(|(k, _)| *k == "CLAUDE_CODE_OAUTH_TOKEN")
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()));
        assert_eq!(login.cli.is_some(), token.is_none());
        Ok::<_, String>(token)
    };
    let refused = Err("quota_account_reconnect".to_owned());

    save("ended", past, "alice");
    crate::provider_login::choose(ProviderKind::Claude, Some(id))
        .await
        .unwrap();
    assert_eq!(given(None).await, Ok(None));
    assert!(crate::provider_login::still_cli_login(id).await);
    // A profile's folder has a login of its own, which is not this one.
    assert_eq!(given(Some("elsewhere")).await, refused);
    // Revoked before its time, or renewed.
    for token in ["refused", "live"] {
        save(token, later, "alice");
        assert_eq!(given(None).await, Ok(None), "{token}");
    }
    // Someone else's token under the old name.
    save("second", later, "alice");
    assert_eq!(given(None).await, refused);
    // Signed in to another account, or signed out.
    save("second", later, "bob");
    assert!(!crate::provider_login::still_cli_login(id).await);
    assert_eq!(given(None).await, refused);
    save("ended", past, "alice");
    fs::remove_file(home.join(".credentials.json")).unwrap();
    assert_eq!(given(None).await, refused);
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
        assert!(a.needs_reconnect);
        assert_eq!(
            a.credentials.as_ref().unwrap().access_token.as_deref(),
            Some(expected)
        );
    }
    a.credentials.as_mut().unwrap().access_token = Some("live".into());
    sync_account(&Client::new(), &mut a).await;
    assert!(a.last_error.is_none() && !a.needs_reconnect);
}

/// A local login nobody used for a while is not a refused one.
#[tokio::test]
async fn local_login_asleep() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    if !fixture("local_login_asleep") {
        return;
    }
    crate::settings::set_current(crate::Settings {
        credential_vault: false,
        ..Default::default()
    });
    let now = Utc::now();
    let eligible = |a: &AccountRecord, at| crate::advisor::quota_eligible(a, at);
    let day = chrono::Duration::days(1);
    let past = (now - day).timestamp();
    for provider in [ProviderKind::Claude, ProviderKind::Codex] {
        let account = |expires: i64| {
            let mut a = test_account(provider);
            a.id = format!("asleep-{provider:?}-{expires}");
            a.source = AccountSource::LocalAuto;
            a.last_synced_at = Some(now - day);
            a.windows = serde_json::from_value(json!([{"id":"w","label":"Weekly",
                "remaining_percent":95.0,"window_seconds":604800,"resets_at":now + day}]))
            .unwrap();
            // Codex keeps the expiry inside its access token.
            let jwt = format!(
                "x.{}.z",
                URL_SAFE_NO_PAD.encode(json!({"exp": expires}).to_string())
            );
            a.credentials = serde_json::from_value(if provider == ProviderKind::Codex {
                json!({"access_token":jwt,"external_account_id":"team"})
            } else {
                json!({"access_token":"old","expires_at":expires})
            })
            .unwrap();
            a
        };
        let mut a = account(past);
        for _ in 0..2 {
            sync_account(&Client::new(), &mut a).await;
            assert!(eligible(&a, now), "{provider:?} {:?}", a.last_error);
        }
        assert!(!eligible(&a, now + day), "its window has reset since");
        a.windows[0].resets_at = None;
        assert!(!eligible(&a, now), "no reset time: three hours");
        a.last_synced_at = Some(now - chrono::Duration::hours(2));
        assert!(eligible(&a, now));

        // Refused before its expiry: refused, and still so however often it is checked.
        let mut a = account((now + day).timestamp());
        sync_account(&Client::new(), &mut a).await;
        assert!(!eligible(&a, now), "{provider:?} {:?}", a.last_error);
        let error = a.last_error.take();
        let hour = chrono::Duration::hours(1);
        a = account(past);
        a.last_error.clone_from(&error);
        a.failed_sync_started_at = Some(now - day - hour);
        for _ in 0..3 {
            sync_account(&Client::new(), &mut a).await;
            assert!(!eligible(&a, now), "{provider:?} {:?}", a.last_error);
            // A wait after a 429 in between changes nothing.
            note_result(&a.id, true, now);
            sync_account(&Client::new(), &mut a).await;
            assert!(!eligible(&a, now), "{provider:?} {:?}", a.last_error);
            note_result(&a.id, false, now);
        }

        // An older version called an expired login refused, or did not say when.
        for at in [None, Some(now - day + hour)] {
            for busy in [false, true] {
                a = account(past);
                a.last_error.clone_from(&error);
                a.failed_sync_started_at = at;
                note_result(&a.id, busy, now);
                sync_account(&Client::new(), &mut a).await;
                note_result(&a.id, false, now);
                assert_eq!(a.last_error, Some(asleep_error(provider)), "{at:?} {busy}");
            }
        }
    }
}

/// A busy service says nothing new about a login that was refused.
#[tokio::test]
async fn refused_then_busy() {
    if !fixture("refused_then_busy") {
        return;
    }
    let mut a = test_account(ProviderKind::Claude);
    a.last_synced_at = Some(Utc::now());
    a.last_error = Some("Claude API HTTP 401 Unauthorized".into());
    a.credentials = serde_json::from_value(json!({"access_token":"busy"})).unwrap();
    let eligible = |a: &AccountRecord| crate::advisor::quota_eligible(a, Utc::now());
    sync_account(&Client::new(), &mut a).await;
    assert!(!eligible(&a), "{:?}", a.last_error);
    // Nor does waiting after a 429.
    note_result(&a.id, true, Utc::now());
    sync_account(&Client::new(), &mut a).await;
    assert!(!eligible(&a), "{:?}", a.last_error);
    note_result(&a.id, false, Utc::now());
    a.last_error = None;
    sync_account(&Client::new(), &mut a).await;
    assert!(a.last_error.is_some() && eligible(&a));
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
if [ -f "$CODEX_HOME/hang" ]; then
  read -r wait || { /bin/sleep 0.2; echo saved > "$CODEX_HOME/closed"; }
  [ ! -f "$CODEX_HOME/deaf" ] || exec /bin/sleep 60
  exit 0
fi
if [ -f "$CODEX_HOME/fail" ]; then
  echo '{"id":2,"error":{"message":"private-fixture"}}'
  exit 1
fi
/bin/cp "$CODEX_HOME/next" "$CODEX_HOME/auth.json"
echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":79,"windowDurationMins":300,"resetsAt":2000000000}}}}'
read -r more || { /bin/sleep 0.2; echo saved > "$CODEX_HOME/closed"; }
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
    if name == "codex_timeout" || name == "codex_deaf" {
        fs::write(home.join("hang"), "").unwrap();
        if name == "codex_deaf" {
            fs::write(home.join("deaf"), "").unwrap();
        }
        let start = std::time::Instant::now();
        sync_account(&client, &mut a).await;
        assert!(start.elapsed().as_secs() < 10);
        assert!(a.last_error.is_some() && a.last_synced_at.is_none());
        // Its input is closed first: a token rotation under way can still be saved.
        assert!(home.join("closed").exists());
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
        assert!(home.join("closed").exists(), "ended by itself");
        assert!(a.needs_reconnect);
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
        assert!(a.needs_reconnect);
        assert_eq!(a.windows[0].remaining_percent, Some(21.));
        assert_eq!(
            a.credentials.as_ref().unwrap().access_token.as_deref(),
            Some(saved)
        );
    }
    // Its own login works again.
    a.credentials.as_mut().unwrap().access_token = Some("live".into());
    sync_account(&client, &mut a).await;
    assert!(a.last_error.is_none() && !a.needs_reconnect);
}

#[cfg(unix)]
#[tokio::test]
async fn codex_timeout() {
    codex_case("codex_timeout", "alice", "alice").await;
}

#[cfg(unix)]
#[tokio::test]
async fn codex_deaf() {
    codex_case("codex_deaf", "alice", "alice").await;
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
