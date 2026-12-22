//! Let Codex use the access token of a dashboard account. SeeAgents remains the
//! sole owner of its OAuth refresh token; the child receives only access tokens.
use crate::models::{AccountRecord, AccountSource, ProviderKind};
use crate::providers::codex;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, RwLock, Weak};

// A strong reference would hold the server directory lease through shutdown.
static SOURCE: RwLock<Option<(Weak<Store>, reqwest::Client)>> = RwLock::new(None);
pub(super) fn init(store: Arc<Store>, client: reqwest::Client) {
    *SOURCE.write().unwrap_or_else(|e| e.into_inner()) = Some((Arc::downgrade(&store), client));
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Target {
    pub(super) account_id: String,
    pub(super) workspace: String,
}
fn target(a: &AccountRecord) -> Option<Target> {
    if a.provider != ProviderKind::Codex || a.source == AccountSource::Manual || !a.enabled {
        return None;
    }
    let c = a.credentials.as_ref()?;
    c.access_token.as_deref().filter(|s| !s.is_empty())?;
    let workspace = c.external_account_id.as_deref().filter(|s| !s.is_empty())?;
    Some(Target {
        account_id: a.id.clone(),
        workspace: workspace.to_owned(),
    })
}

#[derive(Serialize)]
pub struct Status {
    verified_email: Option<String>,
    active: Option<String>,
    eligible: Vec<String>,
    customized: bool,
}
pub fn status(accounts: &[AccountRecord]) -> Result<Status, String> {
    let saved = super::selection()?;
    let customized = saved.is_some();
    let eligible = accounts
        .iter()
        .filter_map(target)
        .map(|t| t.account_id)
        .collect();
    let active = match saved {
        Some(super::Saved::Quota(q)) => Some(q.account_id),
        // Nothing it could be: the login file is not read before an account is there.
        _ if !accounts
            .iter()
            .any(|a| a.source == AccountSource::LocalAuto && target(a).is_some()) =>
        {
            None
        }
        legacy => {
            let login = match legacy {
                Some(super::Saved::Profile(s)) => Some(s.login),
                _ => super::login(&super::primary()?),
            };
            login.and_then(|l| {
                accounts
                    .iter()
                    .find(|a| {
                        a.source == AccountSource::LocalAuto
                            && target(a).is_some_and(|t| t.workspace == l.workspace)
                            && a.email
                                .as_deref()
                                .is_some_and(|e| e.eq_ignore_ascii_case(&l.email))
                    })
                    .map(|a| a.id.clone())
            })
        }
    };
    Ok(Status {
        verified_email: crate::sessions::owned::codex::verified_email(),
        active,
        eligible,
        customized,
    })
}

pub async fn choose(account: &AccountRecord) -> Result<(), String> {
    let q = target(account).ok_or("quota_account_unavailable")?;
    q.tokens(None, false).await?;
    crate::sessions::owned::codex::switch_when_idle(|| super::save(Some(super::Saved::Quota(q))))
        .await
}

/// Remove the copy of a deleted account's login.
pub fn forget(id: &str) {
    if let Ok(root) = super::root() {
        crate::store::remove_login_copy(&account_dir(root, id).join("auth.json"));
    }
}

fn account_dir(root: &std::path::Path, id: &str) -> std::path::PathBuf {
    use sha2::{Digest, Sha256};
    root.join(format!("quota-{:x}", Sha256::digest(id.as_bytes())))
}

pub(crate) struct ExecutionLogin {
    pub(crate) params: Value,
    pub(crate) email: Option<String>,
}

fn claim_email(claims: &Value) -> Option<&str> {
    claims
        .pointer("/https:~1~1api.openai.com~1profile/email")
        .or_else(|| claims.get("email"))
        .and_then(Value::as_str)
        .filter(|email| !email.is_empty())
}

impl Target {
    pub(super) fn profile_dir(&self, root: &std::path::Path) -> std::path::PathBuf {
        account_dir(root, &self.account_id)
    }

    pub(super) fn matches(&self, account: &AccountRecord) -> bool {
        target(account)
            .is_some_and(|t| t.account_id == self.account_id && t.workspace == self.workspace)
    }

    pub(super) fn write_cli_login(
        &self,
        root: &std::path::Path,
        account: &AccountRecord,
    ) -> Result<(), String> {
        let c = account
            .credentials
            .as_ref()
            .ok_or("quota_account_unavailable")?;
        let token = c
            .access_token
            .as_deref()
            .ok_or("quota_account_unavailable")?;
        let claims = codex::decode_jwt_claims(token).ok_or("quota_account_reconnect")?;
        if claims
            .pointer("/https:~1~1api.openai.com~1auth/chatgpt_account_id")
            .and_then(Value::as_str)
            != Some(self.workspace.as_str())
            || claim_email(&claims)
                .zip(account.email.as_deref())
                .is_some_and(|(claim, row)| !claim.eq_ignore_ascii_case(row))
        {
            return Err("quota_account_changed".into());
        }
        if claims["exp"]
            .as_i64()
            .or(c.expires_at)
            .is_some_and(|exp| exp <= chrono::Utc::now().timestamp())
        {
            return Err("quota_account_reconnect".into());
        }
        let dir = self.profile_dir(root);
        crate::store::create_private_dir(&dir).map_err(|e| e.to_string())?;
        // Codex external ChatGPT auth uses the access JWT's own identity claims
        // when the provider did not supply a separate ID token.
        let login = json!({"auth_mode":"chatgptAuthTokens","tokens":{"id_token":c.id_token.as_deref().unwrap_or(token),
            "access_token":token,"refresh_token":"","account_id":self.workspace},"last_refresh":chrono::Utc::now()});
        crate::store::write_private(
            &dir.join("auth.json"),
            &serde_json::to_vec(&login).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
    }

    pub(crate) async fn tokens(
        &self,
        previous: Option<&str>,
        unauthorized: bool,
    ) -> Result<ExecutionLogin, String> {
        if previous.is_some_and(|s| s != self.workspace) {
            return Err("quota_account_changed".into());
        }
        let (store, client) = SOURCE
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|(store, client)| Some((store.upgrade()?, client.clone())))
            .ok_or("quota_account_unavailable")?;
        let lock = crate::server::account_sync_lock(&self.account_id);
        let _guard = lock.lock().await;
        let read = || async {
            store
                .snapshot()
                .await
                .accounts
                .into_iter()
                .find(|a| {
                    a.id == self.account_id
                        && target(a).is_some_and(|t| t.workspace == self.workspace)
                })
                .ok_or("quota_account_unavailable")
        };
        let mut account = read().await?;
        let now = chrono::Utc::now().timestamp();
        if account.source == AccountSource::LocalAuto
            && let Some(fresh) = codex::discover_local()
            && fresh
                .credentials
                .as_ref()
                .and_then(|c| c.external_account_id.as_deref())
                == Some(self.workspace.as_str())
            && fresh
                .email
                .as_deref()
                .zip(account.email.as_deref())
                .is_none_or(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            account.credentials = fresh.credentials;
        }
        let c = account
            .credentials
            .as_ref()
            .ok_or("quota_account_unavailable")?;
        let expiry = c.expires_at.or_else(|| {
            c.access_token
                .as_deref()
                .and_then(codex::decode_jwt_claims)?
                .get("exp")?
                .as_i64()
        });
        if account.source == AccountSource::OAuth
            && (unauthorized || expiry.is_some_and(|e| e < now + 120))
        {
            let before = account.clone();
            codex::refresh_oauth_token(&client, &mut account)
                .await
                .map_err(|_| "quota_account_reconnect")?;
            crate::server::save_account_refresh(&store, &before, account).await?;
            account = read().await?;
        } else if expiry.is_some_and(|e| e <= now) {
            return Err("quota_account_reconnect".into());
        }
        self.write_cli_login(super::root()?, &account)?;
        let c = account.credentials.ok_or("quota_account_unavailable")?;
        let token = c.access_token.ok_or("quota_account_unavailable")?;
        let email = account.email.filter(|e| !e.is_empty()).or_else(|| {
            let claims = codex::decode_jwt_claims(&token)?;
            claim_email(&claims).map(str::to_owned)
        });
        Ok(ExecutionLogin {
            params: json!({"accessToken": token, "chatgptAccountId": self.workspace}),
            email,
        })
    }
}
