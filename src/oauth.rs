use crate::{
    models::*,
    providers::{
        self,
        antigravity::{AGY_CLIENT_ID, GOOGLE_TOKEN_URL, agy_client_secret, sanitize_id},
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
use std::{collections::HashMap, sync::Arc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::RwLock,
};

const CODEX_REDIRECT: &str = "http://localhost:1455/auth/callback";
const CLAUDE_REDIRECT: &str = "https://platform.claude.com/oauth/code/callback";
/// Loopback redirect for the Google (Antigravity) flow. It follows the port the
/// server actually bound, which is 4747 unless that port was taken.
fn google_redirect() -> String {
    format!(
        "http://127.0.0.1:{}/api/oauth/google/callback",
        crate::server::bound_port()
    )
}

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
    /// Where the provider sends the browser back; the token exchange must repeat it.
    redirect_uri: String,
    label: Option<String>,
    status: OAuthStatus,
    account_id: Option<String>,
    error: Option<String>,
}

impl PendingOAuth {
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
    codex_listener: tokio::sync::Mutex<Option<tokio::task::AbortHandle>>,
}

impl OAuthManager {
    pub fn new() -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
            codex_listener: tokio::sync::Mutex::new(None),
        }
    }

    pub async fn get(&self, id: &str) -> Option<OAuthSessionView> {
        self.sessions.read().await.get(id).map(PendingOAuth::view)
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
                    verifier: verifier.clone(),
                    redirect_uri: CODEX_REDIRECT.into(),
                    label,
                    status: OAuthStatus::Waiting,
                    account_id: None,
                    error: None,
                };
                let view = session.view();
                self.sessions.write().await.insert(id.clone(), session);

                // Abort any stale localhost:1455 listener before starting a fresh one
                {
                    let mut guard = self.codex_listener.lock().await;
                    if let Some(prev) = guard.take() {
                        prev.abort();
                    }
                    let mgr = Arc::clone(self);
                    let handle = tokio::spawn(async move {
                        if let Err(err) = mgr.listen_codex_callback(&id, store, http).await
                            && let Some(s) = mgr.sessions.write().await.get_mut(&id)
                            && matches!(s.status, OAuthStatus::Waiting)
                        {
                            s.status = OAuthStatus::Failed;
                            s.error = Some(err);
                        }
                    });
                    *guard = Some(handle.abort_handle());
                }

                Ok(view)
            }
            ProviderKind::Antigravity => {
                let mut url = url::Url::parse("https://accounts.google.com/o/oauth2/v2/auth")
                    .map_err(|e| e.to_string())?;
                url.query_pairs_mut().extend_pairs([
                    ("client_id", AGY_CLIENT_ID),
                    ("redirect_uri", google_redirect().as_str()),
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
                    redirect_uri: google_redirect(),
                    label,
                    status: OAuthStatus::Waiting,
                    account_id: None,
                    error: None,
                };
                let view = session.view();
                self.sessions.write().await.insert(id, session);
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
                    redirect_uri,
                    label,
                    status: OAuthStatus::Waiting,
                    account_id: None,
                    error: None,
                };
                let view = session.view();
                self.sessions.write().await.insert(id.clone(), session);

                if let Some(listener) = listener {
                    let mgr = Arc::clone(self);
                    tokio::spawn(async move {
                        if let Err(err) =
                            mgr.listen_claude_callback(listener, &id, store, http).await
                            && let Some(s) = mgr.sessions.write().await.get_mut(&id)
                            && matches!(s.status, OAuthStatus::Waiting)
                        {
                            s.status = OAuthStatus::Failed;
                            s.error = Some(err);
                        }
                    });
                }
                Ok(view)
            }
        }
    }

    async fn listen_codex_callback(
        &self,
        session_id: &str,
        store: Arc<Store>,
        http: Client,
    ) -> Result<(), String> {
        let listener = TcpListener::bind("127.0.0.1:1455").await.map_err(|e| {
            format!("Could not bind port 1455 (paste the callback URL manually instead): {e}")
        })?;

        let accept_res =
            tokio::time::timeout(std::time::Duration::from_secs(300), listener.accept())
                .await
                .map_err(|_| "Timed out waiting for the login (5 minutes)".to_owned())?;

        let (mut stream, _) = accept_res.map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 4096];
        let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
        let req_str = String::from_utf8_lossy(&buf[..n]);
        let first_line = req_str.lines().next().unwrap_or("");
        let target = first_line.split_whitespace().nth(1).unwrap_or("");

        let parsed = url::Url::parse(&format!("http://localhost:1455{target}"))
            .map_err(|_| "Malformed callback request".to_owned())?;

        let pairs: HashMap<String, String> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();

        let Some(code) = pairs.get("code") else {
            let err_html = callback_html(false, "No authorization code was received.");
            let _ = stream.write_all(err_html.as_bytes()).await;
            return Err("The callback has no code parameter".into());
        };

        let result = self
            .complete_codex_with_code(
                session_id,
                code,
                pairs.get("state").map(String::as_str),
                &store,
                &http,
            )
            .await;

        let html = match &result {
            Ok(_) => callback_html(
                true,
                "OpenAI Codex account added. You can close this tab and return to SeeAgents.",
            ),
            Err(e) => callback_html(false, &format!("Could not connect the account: {e}")),
        };
        let _ = stream.write_all(html.as_bytes()).await;
        result.map(|_| ())
    }

    /// Wait (5 minutes at most) for the browser to come back to the loopback port.
    /// Requests for other paths (a favicon, a probe) are answered and ignored.
    async fn listen_claude_callback(
        &self,
        listener: TcpListener,
        session_id: &str,
        store: Arc<Store>,
        http: Client,
    ) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(300);
        loop {
            let accepted = tokio::time::timeout_at(deadline, listener.accept())
                .await
                .map_err(|_| "Timed out waiting for the login (5 minutes)".to_owned())?;
            let (mut stream, _) = accepted.map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
            let req_str = String::from_utf8_lossy(&buf[..n]);
            let target = req_str
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("")
                .to_owned();
            let Ok(parsed) = url::Url::parse(&format!("http://localhost{target}")) else {
                let _ = stream.write_all(not_found().as_bytes()).await;
                continue;
            };
            if parsed.path() != "/callback" {
                let _ = stream.write_all(not_found().as_bytes()).await;
                continue;
            }
            let pairs: HashMap<String, String> = parsed
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            let result = match (pairs.get("code"), pairs.get("error")) {
                (Some(code), _) => {
                    // The loopback callback must carry the state we sent.
                    self.complete_claude_with_code(
                        session_id,
                        code,
                        Some(pairs.get("state").map_or("", String::as_str)),
                        &store,
                        &http,
                    )
                    .await
                }
                (None, Some(err)) => Err(format!("Claude sign-in was cancelled ({err})")),
                (None, None) => Err("The callback has no code parameter".into()),
            };
            let html = match &result {
                Ok(_) => callback_html(
                    true,
                    "Claude account added. You can close this tab and return to SeeAgents.",
                ),
                Err(e) => callback_html(false, &format!("Could not connect the account: {e}")),
            };
            let _ = stream.write_all(html.as_bytes()).await;
            return result.map(|_| ());
        }
    }

    /// Exchange a Claude authorization code (from the loopback callback or pasted).
    async fn complete_claude_with_code(
        &self,
        session_id: &str,
        code: &str,
        returned_state: Option<&str>,
        store: &Store,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        let pending = self
            .sessions
            .read()
            .await
            .get(session_id)
            .cloned()
            .ok_or_else(|| "OAuth session not found".to_owned())?;
        if let Some(st) = returned_state
            && st != pending.state
        {
            return Err("The state of the Claude authorization code does not match".into());
        }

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

        let mut account = AccountRecord {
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

        providers::sync_account(http, &mut account).await;
        let saved = store.upsert_account(account).await?;

        if let Some(s) = self.sessions.write().await.get_mut(session_id) {
            s.status = OAuthStatus::Completed;
            s.account_id = Some(saved.id.clone());
        }
        Ok(saved)
    }

    pub async fn complete_codex_with_code(
        &self,
        session_id: &str,
        code: &str,
        returned_state: Option<&str>,
        store: &Store,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        let pending = self
            .sessions
            .read()
            .await
            .get(session_id)
            .cloned()
            .ok_or_else(|| "OAuth session not found".to_owned())?;

        if let Some(st) = returned_state
            && st != pending.state
        {
            return Err("OAuth state mismatch".into());
        }

        #[derive(Deserialize)]
        struct Tokens {
            access_token: String,
            refresh_token: Option<String>,
            id_token: Option<String>,
            expires_in: i64,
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

        let mut account = AccountRecord {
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
            enabled: true,
            credentials: Some(AccountCredentials {
                access_token: Some(tokens.access_token),
                refresh_token: tokens.refresh_token,
                id_token: tokens.id_token,
                external_account_id: Some(ext_id),
                expires_at: Some(Utc::now().timestamp() + tokens.expires_in),
                project_id: None,
            }),
        };

        providers::sync_account(http, &mut account).await;
        let saved = store.upsert_account(account).await?;

        if let Some(s) = self.sessions.write().await.get_mut(session_id) {
            s.status = OAuthStatus::Completed;
            s.account_id = Some(saved.id.clone());
        }
        Ok(saved)
    }

    pub async fn complete_google_callback(
        &self,
        code: &str,
        state: &str,
        store: &Store,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        let session_id = {
            let guard = self.sessions.read().await;
            guard
                .values()
                .find(|s| s.provider == ProviderKind::Antigravity && s.state == state)
                .map(|s| s.id.clone())
                .ok_or_else(|| "No valid Antigravity OAuth session".to_owned())?
        };
        let pending = self
            .sessions
            .read()
            .await
            .get(&session_id)
            .cloned()
            .unwrap();

        #[derive(Deserialize)]
        struct GoogleTokens {
            access_token: String,
            refresh_token: Option<String>,
            expires_in: i64,
        }

        let client_secret = agy_client_secret();
        let resp = http
            .post(GOOGLE_TOKEN_URL)
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", AGY_CLIENT_ID),
                ("client_secret", client_secret.as_str()),
                ("code", code),
                ("redirect_uri", google_redirect().as_str()),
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

        // Fetch email for stable multi-account ID
        let mut email: Option<String> = None;
        if let Ok(u) = http
            .get("https://www.googleapis.com/oauth2/v2/userinfo")
            .header("Authorization", format!("Bearer {}", tokens.access_token))
            .send()
            .await
            && let Ok(v) = u.json::<Value>().await
        {
            email = v.get("email").and_then(Value::as_str).map(str::to_owned);
        }

        let id_suffix = email
            .as_deref()
            .map(sanitize_id)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let label = pending
            .label
            .filter(|s| !s.trim().is_empty())
            .or_else(|| email.clone())
            .unwrap_or_else(|| "Antigravity account".to_owned());

        let mut account = AccountRecord {
            id: format!("antigravity-oauth-{id_suffix}"),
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
            enabled: true,
            credentials: Some(AccountCredentials {
                access_token: Some(tokens.access_token),
                refresh_token: tokens.refresh_token,
                id_token: None,
                external_account_id: None,
                expires_at: Some(Utc::now().timestamp() + tokens.expires_in),
                project_id: None,
            }),
        };

        providers::sync_account(http, &mut account).await;
        let saved = store.upsert_account(account).await?;

        if let Some(s) = self.sessions.write().await.get_mut(&session_id) {
            s.status = OAuthStatus::Completed;
            s.account_id = Some(saved.id.clone());
        }
        Ok(saved)
    }

    pub async fn submit_manual_code(
        &self,
        session_id: &str,
        raw_input: &str,
        store: &Store,
        http: &Client,
    ) -> Result<AccountRecord, String> {
        let pending = self
            .sessions
            .read()
            .await
            .get(session_id)
            .cloned()
            .ok_or_else(|| "OAuth session not found".to_owned())?;

        match pending.provider {
            ProviderKind::Codex => {
                // Allow pasting full callback URL if 1455 listener was blocked
                let parsed = url::Url::parse(raw_input.trim()).map_err(|_| {
                    "Paste the full callback URL (http://localhost:1455/auth/callback?...)"
                        .to_owned()
                })?;
                let pairs: HashMap<String, String> = parsed
                    .query_pairs()
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                let code = pairs
                    .get("code")
                    .ok_or_else(|| "The URL has no code parameter".to_owned())?;
                self.complete_codex_with_code(
                    session_id,
                    code,
                    pairs.get("state").map(String::as_str),
                    store,
                    http,
                )
                .await
            }
            ProviderKind::Claude => {
                let trimmed = raw_input.trim();
                let (code, state) = trimmed
                    .split_once('#')
                    .map(|(c, s)| (c, Some(s)))
                    .unwrap_or((trimmed, None));
                self.complete_claude_with_code(session_id, code, state, store, http)
                    .await
            }
            ProviderKind::Antigravity => {
                Err("Antigravity uses the automatic browser callback".into())
            }
        }
    }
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

pub fn callback_html(ok: bool, msg: &str) -> String {
    let msg = html_escape(msg);
    let home = format!("http://127.0.0.1:{}", crate::server::bound_port());
    let color = if ok { "#10b981" } else { "#ef4444" };
    let title = if ok { "Connected" } else { "Connection failed" };
    let body = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><title>seeagents OAuth</title>
<style>body{{font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#0b1020;color:#f1f5f9;display:flex;align-items:center;justify-content:center;height:100vh;margin:0}}
.card{{background:#131b31;border:1px solid #263253;border-radius:16px;padding:32px;max-width:440px;text-align:center}}
h1{{color:{color};margin:0 0 12px;font-size:22px}}p{{color:#cbd5e1;line-height:1.5;font-size:14px}}
a{{display:inline-block;margin-top:16px;padding:10px 18px;border-radius:10px;background:#3b82f6;color:#fff;text-decoration:none;font-weight:600}}</style></head>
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

    #[test]
    fn callback_page_never_renders_message_text_as_markup() {
        let page = callback_html(false, "<script>alert(1)</script> & \"quoted\" 'single'");
        assert!(!page.contains("<script>"));
        assert!(page.contains(
            "&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;quoted&quot; &#39;single&#39;"
        ));
        assert!(page.contains("Connection failed"));
        assert!(callback_html(true, "ok").contains("Connected"));
    }
}
