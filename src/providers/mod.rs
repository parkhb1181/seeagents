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
pub(crate) const BACKOFF_BASE_MINUTES: i64 = 15;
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
    if let Some(until) = backoff_until(&account.id, started) {
        account.failed_sync_started_at = Some(started);
        // A secondary 429 must not turn a rejected login into a recent network error.
        if !account
            .last_error
            .as_deref()
            .is_some_and(|e| is_rate_limited(e) && auth_failure(e))
        {
            account.last_error = Some(format!(
                "Rate limited (HTTP 429). Next check after {}.",
                until.with_timezone(&chrono::Local).format("%H:%M")
            ));
        }
        return;
    }

    let result = match account.provider {
        ProviderKind::Codex => codex::sync(client, account).await,
        ProviderKind::Claude => claude::sync(client, account).await.map(|()| true),
        ProviderKind::Antigravity => antigravity::sync(client, account).await.map(|()| true),
    };

    finish_sync(account, started, result);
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

/// Discovers locally signed-in accounts across Codex, Claude, and Antigravity (read-only).
/// Accounts in `known` are not synced here: the periodic refresh reads their quota, and
/// a discovered record without a reading keeps the stored limits when merged. Nor are the
/// logins in `removed`, which the caller leaves out, once it is clear that it is them.
pub async fn discover_local_accounts(
    client: &Client,
    include_keychain: bool,
    known: &[AccountRecord],
    removed: &[crate::models::RemovedLogin],
) -> Vec<AccountRecord> {
    let settings = crate::settings::current();
    let mut found = Vec::new();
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
        if let Some(acc) = antigravity::discover_agy().await {
            found.push(acc);
        } else if let Some(acc) = antigravity::discover_local_rpc(client).await {
            found.push(acc);
        } else if include_keychain
            && !antigravity::agy_installed()
            && let Some(mut acc) = antigravity::discover_keychain().await
        {
            if sync_new(&acc) {
                sync_account(client, &mut acc).await;
            }
            found.push(acc);
        }
    }

    if settings.provider_enabled(ProviderKind::Claude) {
        for mut acc in claude::discover_local_all(include_keychain, known).await {
            if sync_new(&acc) {
                sync_account(client, &mut acc).await;
            }
            found.push(acc);
        }
    }

    found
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
