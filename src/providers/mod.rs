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

/// Refreshes quota & banked resets for a single account record in-place.
pub async fn sync_account(client: &Client, account: &mut AccountRecord) {
    if account.source == AccountSource::Manual && account.credentials.is_none() {
        return;
    }

    let result = match account.provider {
        ProviderKind::Codex => codex::sync(client, account).await,
        ProviderKind::Claude => claude::sync(client, account).await,
        ProviderKind::Antigravity => antigravity::sync(client, account).await,
    };

    account.last_synced_at = Some(Utc::now());
    match result {
        Ok(()) => {
            account.last_error = None;
        }
        Err(err) => {
            account.last_error = Some(err);
        }
    }
}

/// Discovers locally signed-in accounts across Codex, Claude, and Antigravity (read-only).
pub async fn discover_local_accounts(
    client: &Client,
    include_keychain: bool,
) -> Vec<AccountRecord> {
    let settings = crate::settings::current();
    let mut found = Vec::new();

    if settings.provider_enabled(ProviderKind::Codex)
        && let Some(mut acc) = codex::discover_local()
    {
        sync_account(client, &mut acc).await;
        found.push(acc);
    }

    if settings.provider_enabled(ProviderKind::Antigravity) {
        // The official `agy` CLI first: no Google token of ours is used.
        if let Some(acc) = antigravity::discover_agy().await {
            found.push(acc);
        } else if let Some(acc) = antigravity::discover_local_rpc(client).await {
            found.push(acc);
        } else if include_keychain && let Some(mut acc) = antigravity::discover_keychain().await {
            sync_account(client, &mut acc).await;
            found.push(acc);
        }
    }

    if settings.provider_enabled(ProviderKind::Claude)
        && let Some(mut acc) = claude::discover_local(include_keychain).await
    {
        sync_account(client, &mut acc).await;
        found.push(acc);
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
