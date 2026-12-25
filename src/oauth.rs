use crate::{
    models::*,
    providers::{
        self,
        antigravity::{AGY_CLIENT_ID, GOOGLE_TOKEN_URL, agy_client_secret},
        claude::{CLAUDE_CLIENT_ID, CLAUDE_TOKEN_URL},
        codex::{CODEX_CLIENT_ID, CODEX_TOKEN_URL, decode_jwt_claims},
    },
    store::Store,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use rand::RngCore;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::RwLock,
    time::{Instant, timeout, timeout_at},
};

const CODEX_REDIRECT: &str = "http://localhost:1455/auth/callback";
const CLAUDE_REDIRECT: &str = "https://platform.claude.com/oauth/code/callback";
const LOGIN_TTL: Duration = Duration::from_secs(300);
const READ_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_CALLBACK_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthStatus {
    Waiting,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct OAuthSessionView {
    pub id: String,
    pub provider: ProviderKind,
    pub workflow: String, // "browser_callback" | "manual_code"
    pub auth_url: String,
    pub status: OAuthStatus,
    pub account_id: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone)]
struct PendingOAuth {
    id: String,
    provider: ProviderKind,
    workflow: String,
    auth_url: String,
    state: String,
    verifier: String,
    expires: Instant,
    /// Where the provider sends the browser back; the token exchange must repeat it.
    redirect_uri: String,
    label: Option<String>,
    status: OAuthStatus,
    account_id: Option<String>,
    error: Option<String>,
}

impl PendingOAuth {
    fn claim(&mut self, state: Option<&str>) -> Result<Self, String> {
        if !matches!(self.status, OAuthStatus::Waiting)
            || self.verifier.is_empty()
            || self.expires <= Instant::now()
        {
            return Err("This sign-in has expired or was already used".into());
        }
        if state.is_some_and(|s| s != self.state) {
            return Err("OAuth state mismatch".into());
        }
        let exchange = self.clone();
        self.verifier.clear();
        self.state.clear();
        self.expires = Instant::now() + LOGIN_TTL;
        Ok(exchange)
    }

    fn fail(&mut self, error: String) {
        self.verifier.clear();
        self.state.clear();
        self.status = OAuthStatus::Failed;
        self.error = Some(error);
    }

    fn view(&self) -> OAuthSessionView {
        OAuthSessionView {
            id: self.id.clone(),
            provider: self.provider,
            workflow: self.workflow.clone(),
            auth_url: self.auth_url.clone(),
            status: self.status.clone(),
            account_id: self.account_id.clone(),
            error: self.error.clone(),
        }
    }
}

pub struct OAuthManager {
    sessions: RwLock<HashMap<String, PendingOAuth>>,
    server_addr: SocketAddr,
    closing: tokio::sync::watch::Sender<bool>,
    save_lock: tokio::sync::Mutex<()>,
    /// The Codex attempt that holds the fixed callback port 1455, if any.
    codex_listener: tokio::sync::Mutex<Option<(String, tokio::task::JoinHandle<()>)>>,
}

impl OAuthManager {
    pub fn new() -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
            server_addr: SocketAddr::from(([127, 0, 0, 1], crate::server::bound_port())),
            closing: tokio::sync::watch::channel(false).0,
            save_lock: tokio::sync::Mutex::new(()),
            codex_listener: tokio::sync::Mutex::new(None),
        }
    }

    pub fn for_server(addr: SocketAddr) -> Self {
        Self {
            server_addr: addr,
            ..Self::new()
        }
    }

    pub fn callback_html(&self, ok: bool, msg: &str) -> String {
        callback_html(self.server_addr, ok, msg)
    }

    pub fn shutdown(&self) {
        self.closing.send_replace(true);
    }

    async fn sessions(&self) -> tokio::sync::RwLockWriteGuard<'_, HashMap<String, PendingOAuth>> {
        let mut sessions = self.sessions.write().await;
        let now = Instant::now();
        sessions.retain(|_, s| {
            if matches!(s.status, OAuthStatus::Waiting) && s.expires <= now {
                s.fail("Timed out waiting for sign-in".into());
                s.expires += LOGIN_TTL;
            }
            s.expires > now
        });
        sessions
    }

    pub async fn get(&self, id: &str) -> Option<OAuthSessionView> {
        self.sessions().await.get(id).map(PendingOAuth::view)
    }

    pub async fn start(
        self: &Arc<Self>,
        provider: ProviderKind,
        label: Option<String>,
        store: Arc<Store>,
        http: Client,
    ) -> Result<OAuthSessionView, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let state = random_b64(24);
        let verifier = random_b64(32);
        let challenge = pkce_challenge(&verifier);

        match provider {
            ProviderKind::Codex => {
                // A new attempt replaces an unfinished one (its tab may be closed):
                // stop the old listener and wait until it has released the port.
                let mut slot = self.codex_listener.lock().await;
                if let Some((old, task)) = slot.take() {
                    task.abort();
                    let _ = task.await;
                    if let Some(s) = self.sessions().await.get_mut(&old)
                        && matches!(s.status, OAuthStatus::Waiting)
                    {
                        s.fail("Replaced by a newer sign-in".into());
                    }
                }
                let listener = TcpListener::bind("127.0.0.1:1455").await.map_err(|_| {
                    "The Codex sign-in port (1455) is busy. Free the port, then retry.".to_owned()
                })?;
                let nonce = random_b64(24);
                let mut url = url::Url::parse("https://auth.openai.com/oauth/authorize")
                    .map_err(|e| e.to_string())?;
                url.query_pairs_mut().extend_pairs([
                    ("client_id", CODEX_CLIENT_ID),
                    ("redirect_uri", CODEX_REDIRECT),
                    ("response_type", "code"),
                    ("scope", "openid profile email offline_access"),
                    ("state", state.as_str()),
                    ("nonce", nonce.as_str()),
                    ("code_challenge", challenge.as_str()),
                    ("code_challenge_method", "S256"),
                    ("codex_cli_simplified_flow", "true"),
                    ("id_token_add_organizations", "true"),
                    ("originator", "codex_cli_rs"),
                ]);

                let session = PendingOAuth {
                    id: id.clone(),
                    provider,
                    workflow: "browser_callback".into(),
                    auth_url: url.into(),
                    state: state.clone(),
                    verifier,
                    expires: Instant::now() + LOGIN_TTL,
                    redirect_uri: CODEX_REDIRECT.into(),
                    label,
                    status: OAuthStatus::Waiting,
                    account_id: None,
                    error: None,
                };
                let view = session.view();
                self.sessions().await.insert(id.clone(), session);

                let task = self.spawn_listener(listener, id.clone(), store, http);
                *slot = Some((id, task));
                Ok(view)
            }
            ProviderKind::Antigravity => {
                let redirect_uri = format!("http://{}/api/oauth/google/callback", self.server_addr);
                let mut url = url::Url::parse("https://accounts.google.com/o/oauth2/v2/auth")
                    .map_err(|e| e.to_string())?;
                url.query_pairs_mut().extend_pairs([
                    ("client_id", AGY_CLIENT_ID),
                    ("redirect_uri", redirect_uri.as_str()),
                    ("response_type", "code"),
                    (
                        "scope",
                        "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile",
                    ),
                    ("access_type", "offline"),
                    ("prompt", "consent select_account"),
                    ("state", state.as_str()),
                    ("code_challenge", challenge.as_str()),
                    ("code_challenge_method", "S256"),
                ]);

                let session = PendingOAuth {
                    id: id.clone(),
                    provider,
                    workflow: "browser_callback".into(),
                    auth_url: url.into(),
                    state,
                    verifier,
                    expires: Instant::now() + LOGIN_TTL,
                    redirect_uri,
                    label,
                    status: OAuthStatus::Waiting,
                    account_id: None,
                    error: None,
                };
                let view = session.view();
                self.sessions().await.insert(id, session);
                Ok(view)
            }
            ProviderKind::Claude => {
                // Like `claude` itself: the browser comes back to a one-off loopback port,
                // so no code has to be pasted. If no port can be opened, fall back to
                // Anthropic's page that shows a code to paste.
                let listener = TcpListener::bind("127.0.0.1:0").await.ok();
                let port = listener
                    .as_ref()
                    .and_then(|l| l.local_addr().ok())
                    .map(|a| a.port());
                let (workflow, redirect_uri) = match port {
                    Some(p) => ("browser_callback", format!("http://localhost:{p}/callback")),
                    None => ("manual_code", CLAUDE_REDIRECT.to_owned()),
                };
                let mut url = url::Url::parse("https://claude.ai/oauth/authorize")
                    .map_err(|e| e.to_string())?;
                url.query_pairs_mut().extend_pairs([
                    ("client_id", CLAUDE_CLIENT_ID),
                    ("redirect_uri", redirect_uri.as_str()),
                    ("response_type", "code"),
                    (
                        "scope",
                        "org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload",
                    ),
                    ("state", state.as_str()),
                ]);
                if workflow == "manual_code" {
                    url.query_pairs_mut().append_pair("code", "true");
                }
                url.query_pairs_mut().extend_pairs([
                    ("code_challenge", challenge.as_str()),
                    ("code_challenge_method", "S256"),
                ]);

                let session = PendingOAuth {
                    id: id.clone(),
                    provider,
                    workflow: workflow.into(),
                    auth_url: url.into(),
                    state,
                    verifier,
                    expires: Instant::now() + LOGIN_TTL,
                    redirect_uri,
                    label,
                    status: OAuthStatus::Waiting,
                    account_id: None,
                    error: None,
                };
                let view = session.view();
                self.sessions().await.insert(id.clone(), session);

                if let Some(listener) = listener {
                    drop(self.spawn_listener(listener, id, store, http));
                }
                Ok(view)
            }
        }
    }

    fn spawn_listener(
        self: &Arc<Self>,
        listener: TcpListener,
        id: String,
        store: Arc<Store>,
        http: Client,
    ) -> tokio::task::JoinHandle<()> {
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            let mut closing = mgr.closing.subscribe();
            let result = tokio::select! {
                _ = closing.wait_for(|closed| *closed) => return,
                result = mgr.listen_callback(listener, &id, &store, &http) => result,
            };
            if let Err(error) = result
                && let Some(s) = mgr.sessions().await.get_mut(&id)
                && matches!(s.status, OAuthStatus::Waiting)
                && !s.verifier.is_empty()
            {
                s.fail(error);
            }
        })
    }

    async fn listen_callback(
        &self,
        listener: TcpListener,
        id: &str,
        store: &Store,
        http: &Client,
    ) -> Result<(), String> {
        let (path, state, deadline) = {
            let sessions = self.sessions().await;
            let s = sessions.get(id).ok_or("Unknown OAuth session")?;
            let path = if s.provider == ProviderKind::Codex {
                "/auth/callback"
            } else {
                "/callback"
            };
            (path, s.state.clone(), s.expires)
        };
        loop {
            let accepted = timeout_at(deadline, listener.accept()).await;
            let (mut stream, _) = accepted
                .map_err(|_| "Timed out waiting for the login (5 minutes)")?
                .map_err(|e| e.to_string())?;
            let read_deadline = deadline.min(Instant::now() + READ_TIMEOUT);
            let input = timeout_at(read_deadline, read_callback(&mut stream, path, &state)).await;
            let Ok(Some(code)) = input else {
                let _ = stream.try_write(not_found().as_bytes());
                continue;
            };
            let pending = self.claim(id, Some(&state)).await?;
            let result = self
                .exchange(pending, code.as_deref().map_err(|&e| e), store, http)
                .await;
            let html = match &result {
                Ok(_) => self.callback_html(
                    true,
                    "Account connected. You can close this tab and return to SeeAgents.",
                ),
                Err(e) => self.callback_html(false, &format!("Could not connect the account: {e}")),
            };
            let _ = timeout(READ_TIMEOUT, stream.write_all(html.as_bytes())).await;
            return result.map(|_| ());
        }
    }

    async fn claim(&self, id: &str, state: Option<&str>) -> Result<PendingOAuth, String> {
        self.sessions()
            .await
            .get_mut(id)
            .ok_or("OAuth session not found")?
            .claim(state)
    }

    async fn exchange(
        &self,
        pending: PendingOAuth,
        code: Result<&str, &str>,
        store: &Store,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        let id = pending.id.clone();
        let explicit_label = pending.label.as_ref().is_some_and(|s| !s.trim().is_empty());
        let account = match code {
            Err(reason) => Err(reason.to_owned()),
            Ok(code) => match pending.provider {
                ProviderKind::Claude => Self::exchange_claude(pending, code, http).await,
                ProviderKind::Codex => Self::exchange_codex(pending, code, http).await,
                ProviderKind::Antigravity => Self::exchange_google(pending, code, http).await,
            },
        };
        let result = match account {
            Ok(mut account) => {
                // A rate limit is remembered by id: it must not hit a workspace colleague.
                if account.provider == ProviderKind::Codex {
                    let saved = store.snapshot().await.accounts;
                    providers::codex::resolve_account_id(&mut account, &saved);
                }
                providers::sync_account(http, &mut account).await;
                self.save_account(store, account, explicit_label, http)
                    .await
            }
            Err(reason) => Err(reason),
        };
        if let Some(s) = self.sessions().await.get_mut(&id) {
            s.expires = Instant::now() + LOGIN_TTL;
            match &result {
                Ok(account) => {
                    s.status = OAuthStatus::Completed;
                    s.account_id = Some(account.id.clone());
                }
                Err(reason) => s.fail(reason.clone()),
            }
        }
        result
    }

    async fn exchange_claude(
        pending: PendingOAuth,
        code: &str,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        let resp = http
            .post(CLAUDE_TOKEN_URL)
            .header("Accept", "application/json")
            .json(&json!({
                "grant_type": "authorization_code",
                "client_id": CLAUDE_CLIENT_ID,
                "code": code,
                "state": pending.state,
                "redirect_uri": pending.redirect_uri,
                "code_verifier": pending.verifier,
            }))
            .send()
            .await
            .map_err(|e| format!("Claude token exchange failed: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("Claude OAuth rejected (HTTP {status}): {text}"));
        }

        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let access_token = v
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| "No access_token in the response".to_owned())?
            .to_owned();
        let refresh_token = v
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let expires_in = v.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
        let uuid = v
            .pointer("/account/uuid")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let email = v
            .pointer("/account/email_address")
            .and_then(Value::as_str)
            .map(str::to_owned);

        let label = pending
            .label
            .filter(|s| !s.trim().is_empty())
            .or_else(|| email.clone())
            .unwrap_or_else(|| "Claude account".to_owned());

        let account = AccountRecord {
            id: format!("claude-oauth-{uuid}"),
            provider: ProviderKind::Claude,
            source: AccountSource::OAuth,
            label,
            email,
            plan: None,
            native_app_note: Some("Claude Code / Web".into()),
            task_tags: ProviderKind::Claude.default_task_tags(),
            billing: BillingInfo::default(),
            manual_banked_resets: vec![],
            api_banked_resets: vec![],
            windows: vec![],
            extra_credits_balance: None,
            profile_stats: None,
            last_synced_at: None,
            last_error: None,
            failed_sync_started_at: None,
            needs_reconnect: false,
            enabled: true,
            credentials: Some(AccountCredentials {
                access_token: Some(access_token),
                refresh_token,
                id_token: None,
                external_account_id: Some(uuid),
                expires_at: Some(Utc::now().timestamp() + expires_in),
                project_id: None,
            }),
        };

        Ok(account)
    }

    async fn exchange_codex(
        pending: PendingOAuth,
        code: &str,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        #[derive(Deserialize)]
        struct Tokens {
            access_token: String,
            refresh_token: Option<String>,
            id_token: Option<String>,
            expires_in: Option<i64>,
        }

        let resp = http
            .post(CODEX_TOKEN_URL)
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", CODEX_CLIENT_ID),
                ("code", code),
                ("redirect_uri", CODEX_REDIRECT),
                ("code_verifier", pending.verifier.as_str()),
            ])
            .send()
            .await
            .map_err(|e| format!("Token exchange failed: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "Codex token exchange rejected (HTTP {status}): {text}"
            ));
        }

        let tokens: Tokens = resp.json().await.map_err(|e| e.to_string())?;
        let claims = tokens.id_token.as_deref().and_then(decode_jwt_claims);
        let email = claims
            .as_ref()
            .and_then(|c| c.get("email"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let ext_id = claims
            .as_ref()
            .and_then(|c| c.pointer("/https:~1~1api.openai.com~1auth/chatgpt_account_id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        let label = pending
            .label
            .filter(|s| !s.trim().is_empty())
            .or_else(|| email.clone())
            .unwrap_or_else(|| "Codex account".to_owned());

        let account = AccountRecord {
            id: format!("codex-oauth-{ext_id}"),
            provider: ProviderKind::Codex,
            source: AccountSource::OAuth,
            label,
            email,
            plan: None,
            native_app_note: Some("Codex App / CLI".into()),
            task_tags: ProviderKind::Codex.default_task_tags(),
            billing: BillingInfo::default(),
            manual_banked_resets: vec![],
            api_banked_resets: vec![],
            windows: vec![],
            extra_credits_balance: None,
            profile_stats: None,
            last_synced_at: None,
            last_error: None,
            failed_sync_started_at: None,
            needs_reconnect: false,
            enabled: true,
            credentials: Some(AccountCredentials {
                access_token: Some(tokens.access_token),
                refresh_token: tokens.refresh_token,
                id_token: tokens.id_token,
                external_account_id: Some(ext_id),
                expires_at: Some(Utc::now().timestamp() + tokens.expires_in.unwrap_or(3600)),
                project_id: None,
            }),
        };

        Ok(account)
    }

    pub async fn complete_google_callback(
        &self,
        code: Result<&str, &str>,
        state: &str,
        store: &Store,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        let pending = {
            let mut sessions = self.sessions().await;
            sessions
                .values_mut()
                .find(|s| {
                    s.provider == ProviderKind::Antigravity && !state.is_empty() && s.state == state
                })
                .ok_or("No valid Antigravity OAuth session")?
                .claim(Some(state))?
        };
        self.exchange(pending, code, store, http).await
    }

    async fn exchange_google(
        pending: PendingOAuth,
        code: &str,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        #[derive(Deserialize)]
        struct GoogleTokens {
            access_token: String,
            refresh_token: Option<String>,
            expires_in: Option<i64>,
        }

        let client_secret = agy_client_secret();
        let resp = http
            .post(GOOGLE_TOKEN_URL)
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", AGY_CLIENT_ID),
                ("client_secret", client_secret.as_str()),
                ("code", code),
                ("redirect_uri", pending.redirect_uri.as_str()),
                ("code_verifier", pending.verifier.as_str()),
            ])
            .send()
            .await
            .map_err(|e| format!("Google token exchange failed: {e}"))?;

        if !resp.status().is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("Google OAuth rejected: {text}"));
        }
        let tokens: GoogleTokens = resp.json().await.map_err(|e| e.to_string())?;

        let identity = google_identity(http, &tokens.access_token).await?;
        let email = identity.email;
        let label = pending
            .label
            .filter(|s| !s.trim().is_empty())
            .or_else(|| email.clone())
            .unwrap_or_else(|| "Antigravity account".to_owned());

        let account = AccountRecord {
            id: format!(
                "antigravity-oauth-g{}",
                URL_SAFE_NO_PAD.encode(&identity.id)
            ),
            provider: ProviderKind::Antigravity,
            source: AccountSource::OAuth,
            label,
            email,
            plan: None,
            native_app_note: Some("Antigravity App (Gemini / Claude)".into()),
            task_tags: ProviderKind::Antigravity.default_task_tags(),
            billing: BillingInfo::default(),
            manual_banked_resets: vec![],
            api_banked_resets: vec![],
            windows: vec![],
            extra_credits_balance: None,
            profile_stats: None,
            last_synced_at: None,
            last_error: None,
            failed_sync_started_at: None,
            needs_reconnect: false,
            enabled: true,
            credentials: Some(AccountCredentials {
                access_token: Some(tokens.access_token),
                refresh_token: tokens.refresh_token,
                id_token: None,
                external_account_id: Some(identity.id),
                expires_at: Some(Utc::now().timestamp() + tokens.expires_in.unwrap_or(3600)),
                project_id: None,
            }),
        };

        Ok(account)
    }

    async fn save_account(
        &self,
        store: &Store,
        mut account: AccountRecord,
        explicit_label: bool,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        // Serialize first-time inserts from concurrent sign-ins. Existing accounts are
        // merged under the store's write lock, including edits made during exchange.
        let _saving = self.save_lock.lock().await;
        if account.provider == ProviderKind::Codex {
            providers::codex::resolve_account_id(&mut account, &store.snapshot().await.accounts);
        } else if account.provider == ProviderKind::Antigravity {
            let snapshot = store.snapshot().await;
            let google_id = account
                .credentials
                .as_ref()
                .and_then(|c| c.external_account_id.as_deref())
                .ok_or("Google account ID missing")?;
            if let Some(stored) = snapshot.accounts.iter().find(|a| {
                a.source == AccountSource::OAuth
                    && a.provider == account.provider
                    && a.credentials
                        .as_ref()
                        .and_then(|c| c.external_account_id.as_deref())
                        == Some(google_id)
            }) {
                account.id.clone_from(&stored.id);
            } else if let Some(email) = account.email.as_deref()
                && let Some(legacy) = snapshot.accounts.iter().find(|a| {
                    a.source == AccountSource::OAuth
                        && a.provider == account.provider
                        && a.email.as_deref() == Some(email)
                        && a.credentials
                            .as_ref()
                            .is_some_and(|c| c.external_account_id.is_none())
                })
            {
                // A legacy email address alone cannot identify the same Google user.
                // If the old identity cannot be checked, leave the saved account intact.
                let unverified = "Could not confirm the existing Google account. Refresh that account and retry, or remove it before reconnecting.";
                let old_token = legacy
                    .credentials
                    .as_ref()
                    .and_then(|c| c.access_token.as_deref())
                    .ok_or(unverified)?;
                let previous = google_identity(http, old_token)
                    .await
                    .map_err(|_| unverified)?;
                if previous.id == google_id {
                    account.id.clone_from(&legacy.id);
                }
            }
        }
        if let Some(saved) = store
            .update_account(&account.id, |existing| {
                merge_reconnected(existing, &account, explicit_label)
            })
            .await?
        {
            return Ok(saved);
        }
        store.upsert_account(account).await
    }

    pub async fn submit_manual_code(
        &self,
        session_id: &str,
        raw_input: &str,
        store: &Store,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        let provider = self
            .get(session_id)
            .await
            .ok_or("OAuth session not found")?
            .provider;
        match provider {
            ProviderKind::Codex => {
                // Allow pasting full callback URL if 1455 listener was blocked
                let parsed = url::Url::parse(raw_input.trim()).map_err(|_| {
                    "Paste the full callback URL (http://localhost:1455/auth/callback?...)"
                        .to_owned()
                })?;
                if parsed.scheme() != "http"
                    || parsed.host_str() != Some("localhost")
                    || parsed.port() != Some(1455)
                    || parsed.path() != "/auth/callback"
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                {
                    return Err("The URL is not the Codex loopback callback".into());
                }
                let pairs: HashMap<String, String> = parsed
                    .query_pairs()
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                let code = pairs
                    .get("code")
                    .ok_or_else(|| "The URL has no code parameter".to_owned())?;
                let state = pairs.get("state").ok_or("The URL has no state parameter")?;
                let pending = self.claim(session_id, Some(state)).await?;
                // The callback port is no longer needed for this attempt: free it now
                // instead of when its listener times out.
                {
                    let mut slot = self.codex_listener.lock().await;
                    if slot.as_ref().is_some_and(|(id, _)| id == session_id)
                        && let Some((_, task)) = slot.take()
                    {
                        task.abort();
                    }
                }
                self.exchange(pending, Ok(code), store, http).await
            }
            ProviderKind::Claude => {
                let trimmed = raw_input.trim();
                let (code, state) = trimmed
                    .split_once('#')
                    .map(|(c, s)| (c, Some(s)))
                    .unwrap_or((trimmed, None));
                let pending = self.claim(session_id, state).await?;
                self.exchange(pending, Ok(code), store, http).await
            }
            ProviderKind::Antigravity => {
                Err("Antigravity uses the automatic browser callback".into())
            }
        }
    }
}

fn merge_reconnected(existing: &mut AccountRecord, new: &AccountRecord, explicit_label: bool) {
    if explicit_label {
        existing.label.clone_from(&new.label);
    }
    if let Some(mut credentials) = new.credentials.clone() {
        if let Some(previous) = existing.credentials.as_ref() {
            credentials.refresh_token = credentials
                .refresh_token
                .or_else(|| previous.refresh_token.clone());
            credentials.project_id = credentials
                .project_id
                .or_else(|| previous.project_id.clone());
        }
        existing.credentials = Some(credentials);
    }
    if new.email.is_some() {
        existing.email.clone_from(&new.email);
    }
    if existing.plan.is_none() {
        existing.plan.clone_from(&new.plan);
    }
    // Any saved failure, even a later one, belongs to the login that was just replaced.
    existing.last_error.clone_from(&new.last_error);
    existing.failed_sync_started_at = new.failed_sync_started_at;
    existing.needs_reconnect = new.needs_reconnect;
    if new.last_synced_at.is_some() && new.last_synced_at < existing.last_synced_at {
        return;
    }
    if new.last_synced_at.is_some() && new.last_error.is_none() {
        existing.windows.clone_from(&new.windows);
        existing.last_synced_at = new.last_synced_at;
    }
    if !new.api_banked_resets.is_empty() {
        existing
            .api_banked_resets
            .clone_from(&new.api_banked_resets);
    }
    if new.extra_credits_balance.is_some() {
        existing.extra_credits_balance = new.extra_credits_balance;
    }
    if new.profile_stats.is_some() {
        existing.profile_stats.clone_from(&new.profile_stats);
    }
}

#[derive(Deserialize)]
struct GoogleIdentity {
    id: String,
    email: Option<String>,
}

async fn google_identity(http: &Client, access: &str) -> Result<GoogleIdentity, String> {
    let identity = http
        .get("https://www.googleapis.com/oauth2/v2/userinfo")
        .bearer_auth(access)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| "Could not confirm Google account identity")?
        .json::<GoogleIdentity>()
        .await
        .map_err(|_| "Invalid Google account identity")?;
    if identity.id.trim().is_empty() {
        return Err("Google account ID missing".into());
    }
    Ok(identity)
}

async fn read_callback(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
    path: &str,
    state: &str,
) -> Option<Result<String, &'static str>> {
    let mut request = Vec::new();
    let mut chunk = [0u8; 1024];
    while request.len() < MAX_CALLBACK_BYTES {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        let start = request.len().saturating_sub(3);
        request.extend_from_slice(&chunk[..n]);
        if let Some(i) = request[start..].windows(4).position(|w| w == b"\r\n\r\n") {
            if start + i + 4 > MAX_CALLBACK_BYTES {
                return None;
            }
            let line = std::str::from_utf8(request.split(|b| *b == b'\n').next()?).ok()?;
            let mut fields = line.split_ascii_whitespace();
            if fields.next()? != "GET" {
                return None;
            }
            let target = fields.next()?;
            if !matches!(fields.next()?, "HTTP/1.0" | "HTTP/1.1") || fields.next().is_some() {
                return None;
            }
            let (actual_path, query) = target.split_once('?')?;
            if actual_path != path {
                return None;
            }
            let params: HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes()).collect();
            if params.get("state")?.as_ref() != state {
                return None;
            }
            if params.contains_key("error") {
                return Some(Err("Sign-in was declined by the provider"));
            }
            return params
                .get("code")
                .filter(|c| !c.is_empty())
                .map(|c| Ok(c.to_string()));
        }
    }
    None
}

fn not_found() -> String {
    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
}

fn random_b64(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

fn pkce_challenge(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

/// Minimal HTML escaping for text placed into the callback page. The message can
/// carry text from the query string or from a provider's error response, and the
/// page is served from the app's own origin, so it must never be parsed as markup.
fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn callback_html(addr: SocketAddr, ok: bool, msg: &str) -> String {
    let msg = html_escape(msg);
    let home = format!("http://{addr}");
    let color = if ok { "#92caa6" } else { "#ee9693" };
    let title = if ok { "Connected" } else { "Connection failed" };
    let body = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><title>seeagents OAuth</title>
<style>body{{font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#262624;color:#f5f4ef;display:flex;align-items:center;justify-content:center;height:100vh;margin:0}}
.card{{background:#30302e;border:1px solid #3e3e38;border-radius:16px;padding:32px;max-width:440px;text-align:center}}
h1{{color:{color};margin:0 0 12px;font-size:22px}}p{{color:#c2c0b6;line-height:1.5;font-size:14px}}
a{{display:inline-block;margin-top:16px;padding:10px 18px;border-radius:10px;background:#adce7d;color:#1f1e1d;text-decoration:none;font-weight:600}}</style></head>
<body><div class="card"><h1>{title}</h1><p>{msg}</p><a href="{home}">Back to SeeAgents</a></div></body></html>"#
    );
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(provider: ProviderKind) -> PendingOAuth {
        PendingOAuth {
            id: "attempt".into(),
            provider,
            workflow: "browser_callback".into(),
            auth_url: "https://example.invalid/".into(),
            state: "expected".into(),
            verifier: "test-verifier".into(),
            expires: Instant::now() + LOGIN_TTL,
            redirect_uri: "http://localhost/callback".into(),
            label: None,
            status: OAuthStatus::Waiting,
            account_id: None,
            error: None,
        }
    }

    #[tokio::test]
    async fn callback_requires_complete_headers_expected_path_and_state() {
        for (target, accepted) in [
            ("/favicon.ico?code=test&state=expected", false),
            ("/callback?code=test", false),
            ("/callback?code=test&state=other", false),
            ("/callback?state=expected", false),
            ("/callback?code=test&state=expected", true),
        ] {
            // A small duplex buffer forces fragmentation on every request.
            let (mut client, mut server) = tokio::io::duplex(7);
            let request = format!("GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n");
            let (_, result) = tokio::join!(
                client.write_all(request.as_bytes()),
                read_callback(&mut server, "/callback", "expected")
            );
            assert_eq!(result.is_some(), accepted);
        }
        let mut partial: &[u8] = b"GET /callback?code=test&state=expected HTTP/1.1\r\n";
        assert!(
            read_callback(&mut partial, "/callback", "expected")
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn idle_socket_does_not_prevent_callback_and_decline_is_terminal() {
        let dir = std::env::temp_dir().join(format!("seeagents-oauth-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(Store::load_from(&dir));
        let mgr = Arc::new(OAuthManager::new());
        let s = pending(ProviderKind::Codex);
        mgr.sessions().await.insert(s.id.clone(), s);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        mgr.spawn_listener(listener, "attempt".into(), store, Client::new());
        let _idle = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut browser = tokio::net::TcpStream::connect(addr).await.unwrap();
        browser
            .write_all(b"GET /auth/callback?error=declined&state=expected HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut page = String::new();
        timeout(
            READ_TIMEOUT + Duration::from_secs(4),
            browser.read_to_string(&mut page),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(page.contains("Connection failed"));
        assert!(matches!(
            mgr.get("attempt").await.unwrap().status,
            OAuthStatus::Failed
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn google_callback_consumes_state_once_and_expires_sessions() {
        let dir = std::env::temp_dir().join(format!("seeagents-oauth-{}", uuid::Uuid::new_v4()));
        let store = Store::load_from(&dir);
        let http = Client::new();
        let mgr = OAuthManager::new();
        let s = pending(ProviderKind::Antigravity);
        mgr.sessions().await.insert(s.id.clone(), s);
        assert!(
            mgr.complete_google_callback(Err("declined"), "wrong", &store, &http)
                .await
                .is_err()
        );
        assert!(matches!(
            mgr.get("attempt").await.unwrap().status,
            OAuthStatus::Waiting
        ));
        let cancel = || mgr.complete_google_callback(Err("declined"), "expected", &store, &http);
        let (a, b) = tokio::join!(cancel(), cancel());
        let errors = [a.unwrap_err(), b.unwrap_err()];
        assert!(errors.iter().any(|e| e == "declined"));
        assert!(
            errors
                .iter()
                .any(|e| e == "No valid Antigravity OAuth session")
        );
        assert!(matches!(
            mgr.get("attempt").await.unwrap().status,
            OAuthStatus::Failed
        ));
        assert!(mgr.sessions().await["attempt"].verifier.is_empty());
        let mut expired = pending(ProviderKind::Antigravity);
        expired.expires = Instant::now() - Duration::from_secs(1);
        mgr.sessions().await.insert(expired.id.clone(), expired);
        assert!(matches!(
            mgr.get("attempt").await.unwrap().status,
            OAuthStatus::Failed
        ));
        mgr.sessions
            .write()
            .await
            .get_mut("attempt")
            .unwrap()
            .expires = Instant::now();
        assert!(mgr.get("attempt").await.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn codex_reconnect_keeps_workspace_members_separate() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::load_from(dir.path());
        let mgr = OAuthManager::new();
        let http = Client::new();
        let alice: AccountRecord = serde_json::from_value(json!({
            "id":"codex-oauth-team", "provider":"codex", "source":"o_auth", "enabled":true,
            "label":"Alice", "email":"alice@example.org", "billing":{"monthly_cost":10.0},
            "last_synced_at":"2026-12-09T10:00:00Z",
            "windows":[{"id":"w","label":"Weekly","remaining_percent":40.0}],
            "credentials":{"external_account_id":"team","refresh_token":"alice"}
        }))
        .unwrap();
        store.upsert_account(alice.clone()).await.unwrap();
        let mut bob: AccountRecord = serde_json::from_value(json!({
            "id":"codex-oauth-team", "provider":"codex", "source":"o_auth", "enabled":true,
            "label":"Bob", "email":"bob@example.org", "last_error":"HTTP 500",
            "credentials":{"external_account_id":"team","access_token":"bob"}
        }))
        .unwrap();
        let saved = mgr
            .save_account(&store, bob.clone(), false, &http)
            .await
            .unwrap();
        assert_ne!(saved.id, alice.id);
        assert!(!saved.id.contains('@'));
        assert_eq!(saved.label, "Bob");
        assert!(saved.billing.monthly_cost.is_none());
        assert!(saved.windows.is_empty() && saved.last_synced_at.is_none());
        assert!(saved.credentials.unwrap().refresh_token.is_none());
        bob.email = Some("BOB@example.org".into());
        let again = mgr.save_account(&store, bob, false, &http).await.unwrap();
        assert_eq!(again.id, saved.id);
        let accounts = store.snapshot().await.accounts;
        assert_eq!(accounts.len(), 2);
        assert_eq!(json!(accounts[0]), json!(alice));
    }

    #[tokio::test]
    async fn codex_reconnect_prefers_user_id_and_preserves_legacy_ids() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::load_from(dir.path());
        let mgr = OAuthManager::new();
        let http = Client::new();
        let login = |id: &str, email: Option<&str>| -> AccountRecord {
            let claims = json!({"email":email, "https://api.openai.com/auth":{
                "chatgpt_account_id":"team", "chatgpt_user_id":id
            }});
            let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
            serde_json::from_value(json!({
                "id":"codex-oauth-team", "provider":"codex", "source":"o_auth", "enabled":true,
                "label":"member", "email":email,
                "credentials":{"external_account_id":"team","id_token":format!("a.{payload}.b")}
            }))
            .unwrap()
        };
        let save = async |account| {
            mgr.save_account(&store, account, false, &http)
                .await
                .unwrap()
                .id
        };
        let shared = Some("shared@example.org");
        let alice = save(login("a", shared)).await;
        let bob = save(login("b", shared)).await;
        assert_ne!(alice, bob);
        assert_eq!(save(login("b", Some("renamed@example.org"))).await, bob);
        assert_eq!(save(login("a", None)).await, alice);
        assert_eq!(save(login("", None)).await, alice);
        assert_eq!(save(login("b", Some("renamed@example.org"))).await, bob);
        assert_eq!(store.snapshot().await.accounts.len(), 2);
    }

    #[tokio::test]
    async fn google_reconnect_matches_subject_and_preserves_unverified_legacy_row() {
        let dir = std::env::temp_dir().join(format!("seeagents-oauth-{}", uuid::Uuid::new_v4()));
        let store = Store::load_from(&dir);
        let http = Client::new();
        let mgr = OAuthManager::new();
        let mut legacy: AccountRecord = serde_json::from_value(json!({
            "id":"legacy", "provider":"antigravity", "source":"o_auth", "label":"saved",
            "email":"test-address", "enabled":false, "credentials":{},
        }))
        .unwrap();
        store.upsert_account(legacy.clone()).await.unwrap();
        let new: AccountRecord = serde_json::from_value(json!({
            "id":"new-id", "provider":"antigravity", "source":"o_auth", "label":"new",
            "email":"test-address", "enabled":true, "credentials":{"external_account_id":"subject-a"},
        })).unwrap();
        assert!(
            mgr.save_account(&store, new.clone(), false, &http)
                .await
                .is_err()
        );
        assert_eq!(store.snapshot().await.accounts.len(), 1);
        legacy.credentials.as_mut().unwrap().external_account_id = Some("subject-a".into());
        store.upsert_account(legacy).await.unwrap();
        let mut renamed = new.clone();
        renamed.email = Some("changed-address".into());
        let saved = mgr
            .save_account(&store, renamed, false, &http)
            .await
            .unwrap();
        assert_eq!(saved.id, "legacy");
        assert_eq!(saved.label, "saved");
        assert!(!saved.enabled);
        let mut other = new;
        other.credentials.as_mut().unwrap().external_account_id = Some("subject-b".into());
        let saved = mgr.save_account(&store, other, false, &http).await.unwrap();
        assert_eq!(saved.id, "new-id");
        assert_eq!(store.snapshot().await.accounts.len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn quota_reading_reconnect_distinguishes_missing_from_cleared_limits() {
        let mut old: AccountRecord = serde_json::from_value(json!({
            "id":"test", "provider":"codex", "source":"o_auth", "label":"test", "enabled":true,
            "last_synced_at":"2026-12-09T10:00:00Z",
            "windows":[{"id":"w", "label":"Weekly", "remaining_percent":40.0}]
        }))
        .unwrap();
        let previous = old.last_synced_at;
        let mut new = old.clone();
        new.windows.clear();
        new.last_synced_at = None;
        new.extra_credits_balance = Some(5.0);
        old.last_error = Some("sign in again".into());
        old.failed_sync_started_at = previous.map(|at| at + chrono::Duration::days(1));
        old.needs_reconnect = true;
        merge_reconnected(&mut old, &new, false);
        assert!(old.last_error.is_none() && old.failed_sync_started_at.is_none());
        assert!(!old.needs_reconnect);
        assert_eq!(old.windows.len(), 1);
        assert_eq!(old.last_synced_at, previous);
        assert_eq!(old.extra_credits_balance, Some(5.0));
        new.last_synced_at = Some(previous.unwrap() + chrono::Duration::hours(1));
        merge_reconnected(&mut old, &new, false);
        assert!(old.windows.is_empty());
        assert_eq!(old.last_synced_at, new.last_synced_at);
    }

    #[test]
    fn reconnect_preserves_custom_fields_and_refresh_credential() {
        let mut old: AccountRecord = serde_json::from_value(json!({
            "id": "test", "provider": "codex", "source": "o_auth", "label": "custom",
            "enabled": false, "plan": "custom-plan", "task_tags": ["custom-tag"],
            "last_synced_at": "2026-12-09T10:00:00Z",
            "windows": [{"id": "w", "label": "Weekly", "remaining_percent": 40.0}],
            "billing": {"monthly_cost": 10.0},
            "manual_banked_resets": [{"id":"m", "source":"manual", "label":"saved"}],
            "credentials": {"access_token":"before", "refresh_token":"keep"},
        }))
        .unwrap();
        let new: AccountRecord = serde_json::from_value(json!({
            "id": "test", "provider": "codex", "source": "o_auth", "label": "supplied",
            "enabled": true, "credentials": {"access_token":"after"},
            "last_error": "HTTP 500",
        }))
        .unwrap();
        let previous = old.last_synced_at;
        merge_reconnected(&mut old, &new, false);
        assert_eq!(old.last_synced_at, previous);
        assert_eq!(old.windows.len(), 1);
        assert_eq!(old.last_error, new.last_error);
        assert_eq!(old.label, "custom");
        assert_eq!(old.plan.as_deref(), Some("custom-plan"));
        assert_eq!(old.task_tags, ["custom-tag"]);
        assert_eq!(old.billing.monthly_cost, Some(10.0));
        assert_eq!(old.manual_banked_resets.len(), 1);
        assert!(!old.enabled);
        let credentials = old.credentials.as_ref().unwrap();
        assert_eq!(credentials.access_token.as_deref(), Some("after"));
        assert_eq!(credentials.refresh_token.as_deref(), Some("keep"));
        merge_reconnected(&mut old, &new, true);
        assert_eq!(old.label, "supplied");
    }

    #[test]
    fn callback_page_never_renders_message_text_as_markup() {
        let page = callback_html(
            "[::1]:1234".parse().unwrap(),
            false,
            "<script>alert(1)</script> & \"quoted\" 'single'",
        );
        assert!(!page.contains("<script>"));
        assert!(page.contains(
            "&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;quoted&quot; &#39;single&#39;"
        ));
        assert!(page.contains("Connection failed"));
        assert!(page.contains("http://[::1]:1234"));
        assert!(
            OAuthManager::new()
                .callback_html(true, "ok")
                .contains("Connected")
        );
    }
}
