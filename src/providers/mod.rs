pub mod antigravity;
pub mod claude;
pub mod codex;

use crate::models::{AccountRecord, AccountSource, ProviderKind};
use chrono::Utc;
use reqwest::Client;

pub fn build_http_client() -> Client {
    // A builder failure (broken TLS backend) must not take the app down at startup.
    Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .unwrap_or_default()
}

/// Labels given to auto-discovered accounts before the real name is known
/// (current English ones and the Korean ones older versions stored).
pub fn is_placeholder_label(label: &str) -> bool {
    matches!(
        label,
        "Claude local account"
            | "Claude Code local account"
            | "Codex local account"
            | "Antigravity local account"
            | "Claude 로컬 계정"
            | "Claude Code 로컬 계정"
            | "Codex 로컬 계정"
            | "Antigravity 로컬 계정"
    )
}

/// Usage endpoints answer 429 readily. After one, an account is left alone for 15
/// minutes, doubling up to 2 hours while they keep coming; a good reading clears it.
const BACKOFF_BASE_MINUTES: i64 = 15;
const BACKOFF_MAX_STEP: u32 = 4;

type AccountBackoffs =
    std::sync::Mutex<std::collections::HashMap<String, (chrono::DateTime<Utc>, u32)>>;

fn backoff() -> &'static AccountBackoffs {
    static MAP: std::sync::OnceLock<AccountBackoffs> = std::sync::OnceLock::new();
    MAP.get_or_init(Default::default)
}

/// An HTTP 429 status in a sync error: the number on its own, not inside an id or
/// a byte count such as "14290".
pub(crate) fn is_rate_limited(error: &str) -> bool {
    error
        .split(|c: char| !c.is_ascii_digit())
        .any(|token| token == "429")
}

pub(crate) fn auth_failure(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    [
        "refresh rejected (http 400",
        "http 401",
        "http 403",
        "unauthorized",
        "sign in",
        "expired",
        "invalid_grant",
        "no access token",
        "no claude oauth token",
    ]
    .iter()
    .any(|s| error.contains(s))
}

/// The service or the network failed, not the login.
pub(crate) fn temporary_failure(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    is_rate_limited(&error)
        || error
            .split("http ")
            .skip(1)
            .any(|s| matches!(s.as_bytes(), [b'5', b'0'..=b'9', b'0'..=b'9', ..]))
        || [
            "http 408",
            "timed out",
            "timeout",
            "network",
            "offline",
            "error sending request",
            "connection refused",
            "connection reset",
            "rate limited",
        ]
        .iter()
        .any(|s| error.contains(s))
}

const ASLEEP: &str = "Local login asleep. Open or run ";

/// A local login that only its own app renews, and that app has not run for a while.
pub(crate) fn asleep_error(provider: ProviderKind) -> String {
    let app = match provider {
        ProviderKind::Claude => "Claude Code",
        ProviderKind::Codex => "Codex",
        ProviderKind::Antigravity => "Antigravity",
    };
    format!("{ASLEEP}{app} once.")
}

/// The app to open when `error` is an [`asleep_error`].
pub(crate) fn asleep_app(error: &str) -> Option<&str> {
    error.strip_prefix(ASLEEP)?.strip_suffix(" once.")
}

/// When the access token of a Claude Code or Codex login expired, if it has.
fn local_token_expired_at(a: &AccountRecord) -> Option<i64> {
    let creds = a.credentials.as_ref().filter(|_| {
        a.source == AccountSource::LocalAuto && a.provider != ProviderKind::Antigravity
    })?;
    creds
        .expires_at
        .or_else(|| codex::decode_jwt_claims(creds.access_token.as_deref()?)?["exp"].as_i64())
        .filter(|at| *at <= Utc::now().timestamp())
}

/// Tell a sleeping local login from a refused one. What was known about the same token
/// stays: it does not fall asleep after it was refused, nor does a busy service clear it.
/// Any token is refused once it has expired, so only a refusal known to be older counts,
/// and it keeps its time for the next check.
fn settle_failure(before: &AccountRecord, account: &mut AccountRecord) {
    let Some(error) = &account.last_error else {
        return;
    };
    let token = |a: &AccountRecord| a.credentials.as_ref().and_then(|c| c.access_token.clone());
    let earlier = before
        .last_error
        .as_deref()
        .filter(|_| token(before) == token(account));
    let rejected = earlier.is_some_and(auth_failure);
    let auth = auth_failure(error);
    let temporary = !auth && temporary_failure(error);
    if let Some(expired) = local_token_expired_at(account)
        && (auth || temporary && rejected)
    {
        let since = before.failed_sync_started_at;
        if rejected && since.is_some_and(|at| at.timestamp() < expired) {
            account.last_error.clone_from(&before.last_error);
            account.failed_sync_started_at = since;
        } else {
            account.last_error = Some(asleep_error(account.provider));
        }
    } else if temporary && (rejected || earlier.and_then(asleep_app).is_some()) {
        account.last_error.clone_from(&before.last_error);
    }
}

/// When `id` may be asked again after a run of 429s (`None`: now).
pub fn backoff_until(id: &str, now: chrono::DateTime<Utc>) -> Option<chrono::DateTime<Utc>> {
    let map = backoff().lock().unwrap_or_else(|e| e.into_inner());
    map.get(id)
        .map(|(until, _)| *until)
        .filter(|until| *until > now)
}

fn note_result(id: &str, rate_limited: bool, now: chrono::DateTime<Utc>) {
    let mut map = backoff().lock().unwrap_or_else(|e| e.into_inner());
    if !rate_limited {
        map.remove(id);
        return;
    }
    let step = map
        .get(id)
        .map_or(1, |(_, s)| (s + 1).min(BACKOFF_MAX_STEP));
    let wait = chrono::Duration::minutes(BACKOFF_BASE_MINUTES << (step - 1));
    map.insert(id.to_owned(), (now + wait, step));
}

/// Refreshes quota & banked resets for a single account record in-place.
pub async fn sync_account(client: &Client, account: &mut AccountRecord) {
    if account.source == AccountSource::Manual && account.credentials.is_none() {
        return;
    }
    // Still backing off after 429s: keep the last reading instead of asking again,
    // and say so, so that a manual refresh does not look like it succeeded.
    let started = Utc::now();
    let before = account.clone();
    if let Some(until) = backoff_until(&account.id, started) {
        account.failed_sync_started_at = Some(started);
        account.last_error = Some(format!(
            "Rate limited (HTTP 429). Next check after {}.",
            until.with_timezone(&chrono::Local).format("%H:%M")
        ));
        settle_failure(&before, account);
        return;
    }

    let result = match account.provider {
        ProviderKind::Codex => codex::sync(client, account).await,
        ProviderKind::Claude => claude::sync(client, account).await.map(|()| true),
        ProviderKind::Antigravity => antigravity::sync(client, account).await.map(|()| true),
    };

    finish_sync(account, started, result);
    settle_failure(&before, account);
}

fn finish_sync(
    account: &mut AccountRecord,
    started: chrono::DateTime<Utc>,
    result: Result<bool, String>,
) {
    let now = Utc::now();
    note_result(
        &account.id,
        result.as_ref().err().is_some_and(|e| is_rate_limited(e)),
        now,
    );
    match result {
        Ok(true) => {
            account.last_synced_at = Some(now);
            account.last_error = None;
            account.failed_sync_started_at = None;
        }
        // Codex only reported credits. Nothing changed about the last quota check.
        Ok(false) => {}
        Err(err) => {
            account.last_error = Some(err);
            account.failed_sync_started_at = Some(started);
        }
    }
}

/// Why a login found on this computer could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// Only its own app can renew it.
    Expired,
    /// A login SeeAgents had made in a folder of its own, which no app the user runs
    /// renews: only signing in to that account again helps.
    SignInAgain,
    /// The OS credential store refused access or did not answer.
    CredentialStore,
    /// The provider could not be asked whose login it is.
    Unreachable,
    Other,
}

/// `expired`: the login's own expiry has passed. Without a connection too, it has to be renewed.
fn skip_reason(error: &str, expired: bool) -> SkipReason {
    if expired || auth_failure(error) {
        SkipReason::Expired
    } else if temporary_failure(error) {
        SkipReason::Unreachable
    } else {
        SkipReason::Other
    }
}

/// The secret of the macOS Keychain item `args` select; `None` when there is no such item
/// (other platforms have none).
async fn keychain_item(args: &[&str]) -> Result<Option<Vec<u8>>, SkipReason> {
    #[cfg(test)]
    if let Some(answer) = fallback_tests::keychain() {
        return answer;
    }
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        tokio::process::Command::new("/usr/bin/security")
            .kill_on_drop(true)
            .arg("find-generic-password")
            .args(args)
            .arg("-w")
            .output(),
    )
    .await;
    match out {
        Ok(Ok(out)) => keychain_answer(out.status.code(), out.stdout),
        _ => Err(SkipReason::CredentialStore),
    }
}

fn keychain_answer(code: Option<i32>, secret: Vec<u8>) -> Result<Option<Vec<u8>>, SkipReason> {
    /// `errSecItemNotFound` (-25300), as `security` exits with it.
    const NOT_FOUND: i32 = 44;
    match code {
        Some(0) => Ok(Some(secret).filter(|s| !s.is_empty())),
        Some(NOT_FOUND) => Ok(None),
        _ => Err(SkipReason::CredentialStore),
    }
}

/// Discovers locally signed-in accounts across Codex, Claude, and Antigravity (read-only),
/// and says for each login that was found but could not be read why not.
/// Accounts in `known` are not synced here: the periodic refresh reads their quota, and
/// a discovered record without a reading keeps the stored limits when merged. Nor are the
/// logins in `removed`, which the caller leaves out, once it is clear that it is them.
/// `settled`: see [`claude::discover_local_all`].
pub async fn discover_local_accounts(
    client: &Client,
    include_keychain: bool,
    known: &[AccountRecord],
    removed: &[crate::models::RemovedLogin],
    settled: &[String],
) -> (Vec<AccountRecord>, Vec<(ProviderKind, SkipReason)>) {
    let settings = crate::settings::current();
    let mut found = Vec::new();
    let mut skipped = Vec::new();
    let sync_new = |acc: &AccountRecord| {
        // An id a removed login had too does not say which of the two this is.
        let known =
            known.iter().any(|saved| saved.id == acc.id) && !removed.iter().any(|r| r.id == acc.id);
        !known && !removed.iter().any(|r| r.surely_matches(acc))
    };

    if settings.provider_enabled(ProviderKind::Codex)
        && let Some(mut acc) = codex::discover_local()
    {
        codex::resolve_account_id(&mut acc, known);
        if sync_new(&acc) {
            sync_account(client, &mut acc).await;
        }
        found.push(acc);
    }

    if settings.provider_enabled(ProviderKind::Antigravity) {
        // The official `agy` CLI first: no Google token of ours is used. Where agy is
        // installed, the Keychain token (refreshed with Antigravity's own OAuth client)
        // is never used; agy is read once the user searches or refreshes.
        let agy = antigravity::discover_agy().await;
        if let Ok(Some(acc)) = agy {
            found.push(acc);
        } else if let Some(acc) = antigravity::discover_local_rpc(client).await {
            found.push(acc);
        } else if let Err(reason) = agy {
            skipped.push((ProviderKind::Antigravity, reason));
        } else if include_keychain && !antigravity::agy_installed() {
            match antigravity::discover_keychain().await {
                Ok(Some(mut acc)) => {
                    if sync_new(&acc) {
                        sync_account(client, &mut acc).await;
                    }
                    found.push(acc);
                }
                Ok(None) => {}
                Err(reason) => skipped.push((ProviderKind::Antigravity, reason)),
            }
        }
    }

    if settings.provider_enabled(ProviderKind::Claude) {
        let (logins, unread) = claude::discover_local_all(include_keychain, known, settled).await;
        for mut acc in logins {
            if sync_new(&acc) {
                sync_account(client, &mut acc).await;
            }
            found.push(acc);
        }
        skipped.extend(unread.into_iter().map(|r| (ProviderKind::Claude, r)));
    }

    (found, skipped)
}

#[cfg(test)]
fn test_account(provider: ProviderKind) -> AccountRecord {
    serde_json::from_value(serde_json::json!({
        "id": "fixture", "label": "fixture", "provider": provider,
        "source": AccountSource::OAuth, "enabled": true,
    }))
    .unwrap()
}

#[cfg(test)]
mod backoff_tests {
    use super::*;

    #[tokio::test]
    async fn failed_sync_keeps_the_last_successful_time() {
        let mut account = test_account(ProviderKind::Codex);
        let previous = Utc::now() - chrono::Duration::days(2);
        account.last_synced_at = Some(previous);
        sync_account(&Client::new(), &mut account).await;
        assert_eq!(account.last_synced_at, Some(previous));
        assert!(account.failed_sync_started_at > Some(previous));
        assert_eq!(account.last_error.as_deref(), Some("No Codex credentials"));
    }

    #[test]
    fn rate_limits_back_off_and_double_then_clear() {
        let now = Utc::now();
        let id = "backoff-test-account";
        assert!(backoff_until(id, now).is_none());
        note_result(id, true, now);
        assert_eq!(
            backoff_until(id, now),
            Some(now + chrono::Duration::minutes(15))
        );
        note_result(id, true, now);
        assert_eq!(
            backoff_until(id, now),
            Some(now + chrono::Duration::minutes(30))
        );
        for _ in 0..5 {
            note_result(id, true, now);
        }
        assert_eq!(
            backoff_until(id, now),
            Some(now + chrono::Duration::minutes(120))
        );
        assert!(backoff_until(id, now + chrono::Duration::minutes(121)).is_none());
        note_result(id, false, now);
        assert!(backoff_until(id, now).is_none());
        assert!(is_rate_limited("Claude API HTTP 429 Too Many Requests"));
        assert!(!is_rate_limited("Claude API HTTP 401 Unauthorized"));
        assert!(!is_rate_limited("response of 14290 bytes"));
        assert!(is_rate_limited("agy /usage failed: status 429"));
    }
}

#[cfg(test)]
mod fallback_tests;
