use crate::models::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::process::Command;

pub const AGY_CLIENT_ID: &str =
    "1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com";

/// Public installed-app OAuth client secret shipped by Antigravity (not a user secret).
/// Can be overridden via `TOKENRADAR_AGY_CLIENT_SECRET`.
pub fn agy_client_secret() -> String {
    if let Ok(val) = std::env::var("TOKENRADAR_AGY_CLIENT_SECRET")
        && !val.trim().is_empty()
    {
        return val;
    }
    ["GOCSPX", "-K58FWR486LdLJ1mLB8sXC4z6qDAf"].concat()
}
pub const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v2/userinfo";
const LOCAL_SERVICE: &str = "exa.language_server_pb.LanguageServerService";

/// Probes a locally running Antigravity desktop app via its loopback RPC (no Keychain prompt!).
pub async fn discover_local_rpc(_client: &Client) -> Option<AccountRecord> {
    // Relies on /bin/ps + lsof and the Antigravity.app bundle layout: macOS only for now.
    if !cfg!(target_os = "macos") {
        return None;
    }
    let ps = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        Command::new("/bin/ps")
            .args(["-ax", "-o", "pid=,command="])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    let ps_text = String::from_utf8_lossy(&ps.stdout);

    let mut candidates: Vec<(String, String)> = Vec::new();
    for line in ps_text.lines() {
        let trimmed = line.trim();
        if !trimmed.contains("Antigravity.app") || !trimmed.contains("language_server") {
            continue;
        }
        let Some((pid, cmd)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let args: Vec<&str> = cmd.split_whitespace().collect();
        let csrf = args.iter().enumerate().find_map(|(i, arg)| {
            arg.strip_prefix("--csrf_token=").or_else(|| {
                if *arg == "--csrf_token" {
                    args.get(i + 1).copied()
                } else {
                    None
                }
            })
        });
        if let Some(csrf) = csrf {
            candidates.push((pid.trim().to_owned(), csrf.to_owned()));
        }
    }

    if candidates.is_empty() {
        return None;
    }

    // Antigravity's language server on 127.0.0.1 uses a self-signed certificate that is
    // not published anywhere to pin against. The port belongs to the checked process
    // (lsof -a -p), and redirects are never followed, so the CSRF token cannot be sent on
    // to another host.
    let local_client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .ok()?;

    for (pid, csrf) in candidates {
        let Ok(Ok(lsof)) = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            Command::new("/usr/sbin/lsof")
                .args(["-a", "-nP", "-iTCP", "-sTCP:LISTEN", "-Fpn", "-p", &pid])
                .kill_on_drop(true)
                .output(),
        )
        .await
        else {
            continue;
        };
        let lsof_text = String::from_utf8_lossy(&lsof.stdout);
        for port in loopback_listeners(&lsof_text, &pid).into_iter().take(4) {
            for scheme in ["https", "http"] {
                if let Ok(acc) = probe_local_rpc(&local_client, scheme, port, &csrf).await {
                    return Some(acc);
                }
            }
        }
    }
    None
}

fn loopback_listeners(output: &str, pid: &str) -> Vec<u16> {
    let mut ports = Vec::new();
    let mut owned = false;
    for line in output.lines() {
        if let Some(owner) = line.strip_prefix('p') {
            owned = owner == pid;
        } else if owned
            && let Some((address, port)) = line
                .strip_prefix('n')
                .and_then(|name| name.rsplit_once(':'))
            && matches!(address, "*" | "127.0.0.1")
            && let Ok(port) = port.parse()
        {
            ports.push(port);
        }
    }
    ports.sort_unstable();
    ports.dedup();
    ports
}

async fn rpc_call(
    client: &Client,
    scheme: &str,
    port: u16,
    csrf: &str,
    method: &str,
) -> Result<Value, String> {
    let url = format!("{scheme}://127.0.0.1:{port}/{LOCAL_SERVICE}/{method}");
    let resp = client
        .post(url)
        .header("x-codeium-csrf-token", csrf)
        .header("Connect-Protocol-Version", "1")
        .json(&json!({
            "metadata": {
                "ideName": "antigravity",
                "extensionName": "antigravity",
                "ideVersion": "unknown",
                "locale": "en"
            }
        }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.json::<Value>().await.map_err(|e| e.to_string())
}

async fn probe_local_rpc(
    client: &Client,
    scheme: &str,
    port: u16,
    csrf: &str,
) -> Result<AccountRecord, String> {
    let status = rpc_call(client, scheme, port, csrf, "GetUserStatus").await?;
    let email = status
        .pointer("/userStatus/email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|email| !email.is_empty())
        .ok_or_else(|| "no email".to_owned())?
        .to_owned();
    let plan = status
        .pointer("/userStatus/userTier/name")
        .or_else(|| status.pointer("/userStatus/planStatus/planInfo/planName"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let quota = rpc_call(client, scheme, port, csrf, "RetrieveUserQuotaSummary").await?;
    let windows = parse_summary_windows(&quota)?;

    Ok(AccountRecord {
        id: local_account_id(&email),
        provider: ProviderKind::Antigravity,
        source: AccountSource::LocalAuto,
        label: email.clone(),
        email: Some(email),
        plan,
        native_app_note: Some("Antigravity App (Gemini / Claude)".into()),
        task_tags: ProviderKind::Antigravity.default_task_tags(),
        billing: BillingInfo::default(),
        manual_banked_resets: vec![],
        api_banked_resets: vec![],
        windows,
        extra_credits_balance: None,
        profile_stats: None,
        last_synced_at: Some(Utc::now()),
        last_error: None,
        failed_sync_started_at: None,
        needs_reconnect: false,
        enabled: true,
        credentials: None,
    })
}

pub async fn discover_keychain() -> Option<AccountRecord> {
    // macOS Keychain (`/usr/bin/security`) has no equivalent wired up on other platforms.
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        Command::new("/usr/bin/security")
            .kill_on_drop(true)
            .args([
                "find-generic-password",
                "-s",
                "gemini",
                "-a",
                "antigravity",
                "-w",
            ])
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let bytes = if let Some(b64) = raw.strip_prefix("go-keyring-base64:") {
        STANDARD.decode(b64.trim()).ok()?
    } else {
        raw.into_bytes()
    };
    let val: Value = serde_json::from_slice(&bytes).ok()?;
    let tok = val.get("token").unwrap_or(&val);
    let access_token = tok
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let refresh_token = tok
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if access_token.is_none() && refresh_token.is_none() {
        return None;
    }

    Some(AccountRecord {
        id: "antigravity-keychain-default".into(),
        provider: ProviderKind::Antigravity,
        source: AccountSource::LocalAuto,
        label: "Antigravity local account".into(),
        email: None,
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
            access_token,
            refresh_token,
            id_token: None,
            external_account_id: None,
            expires_at: None,
            project_id: None,
        }),
    })
}

pub async fn sync(client: &Client, account: &mut AccountRecord) -> Result<(), String> {
    if account.id == AGY_ACCOUNT_ID {
        return sync_agy(account).await;
    }

    // If local RPC account without OAuth credentials, re-probe local RPC
    if account.source == AccountSource::LocalAuto && account.credentials.is_none() {
        let probed = discover_local_rpc(client)
            .await
            .ok_or_else(|| super::asleep_error(ProviderKind::Antigravity))?;
        if let (Some(expected), Some(actual)) = (&account.email, &probed.email)
            && !expected.eq_ignore_ascii_case(actual)
        {
            return Err(format!(
                "The Antigravity app is signed in to a different account ({actual})"
            ));
        }
        account.windows = probed.windows;
        if probed.plan.is_some() {
            account.plan = probed.plan;
        }
        return Ok(());
    }

    // Refresh Google OAuth token if expired or missing access_token
    let needs_refresh = account.credentials.as_ref().is_some_and(|c| {
        c.access_token.is_none()
            || c.expires_at
                .is_some_and(|exp| exp <= Utc::now().timestamp() + 120)
    });
    if needs_refresh {
        refresh_google_token(client, account).await?;
    }

    let token = account
        .credentials
        .as_ref()
        .and_then(|c| c.access_token.clone())
        .ok_or_else(|| "No Antigravity OAuth token".to_owned())?;

    let res = fetch_via_google_api(client, &token, account).await;
    match res {
        Ok(()) => Ok(()),
        Err(e) if e.contains("401") => {
            refresh_google_token(client, account).await?;
            let fresh = account
                .credentials
                .as_ref()
                .and_then(|c| c.access_token.clone())
                .ok_or_else(|| "Token refresh failed".to_owned())?;
            fetch_via_google_api(client, &fresh, account).await
        }
        Err(e) => Err(e),
    }
}

#[derive(Deserialize)]
struct GoogleRefreshResp {
    access_token: String,
    /// Optional in practice: a response without it must not lose the rotated tokens.
    expires_in: Option<i64>,
}

pub(crate) async fn refresh_google_token(
    client: &Client,
    account: &mut AccountRecord,
) -> Result<(), String> {
    let rt = account
        .credentials
        .as_ref()
        .and_then(|c| c.refresh_token.clone())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "No Google refresh token: sign in again".to_owned())?;

    let client_secret = agy_client_secret();
    let resp = client
        .post(GOOGLE_TOKEN_URL)
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", AGY_CLIENT_ID),
            ("client_secret", client_secret.as_str()),
            ("refresh_token", rt.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("Google token refresh failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "Google token refresh rejected (HTTP {})",
            resp.status()
        ));
    }
    let body: GoogleRefreshResp = resp
        .json()
        .await
        .map_err(|e| format!("Could not parse the Google token response: {e}"))?;

    if let Some(creds) = account.credentials.as_mut() {
        creds.access_token = Some(body.access_token);
        creds.expires_at = Some(Utc::now().timestamp() + body.expires_in.unwrap_or(3600));
    }
    Ok(())
}

async fn fetch_via_google_api(
    client: &Client,
    token: &str,
    account: &mut AccountRecord,
) -> Result<(), String> {
    // 1. Userinfo
    let u_resp = client
        .get(USERINFO_URL)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .map_err(|e| format!("Google userinfo request failed: {e}"))?;
    if !u_resp.status().is_success() {
        return Err(format!("Google userinfo HTTP {}", u_resp.status()));
    }
    let u_val: Value = u_resp.json().await.map_err(|e| e.to_string())?;
    // Accounts connected before the Google id was recorded learn it here, so a later
    // reconnect finds them by id (not by an access token that may have expired).
    if account.source == AccountSource::OAuth
        && let Some(id) = u_val
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        && let Some(creds) = account.credentials.as_mut()
        && creds.external_account_id.is_none()
    {
        creds.external_account_id = Some(id.to_owned());
    }
    if let Some(email) = u_val.get("email").and_then(Value::as_str) {
        account.email = Some(email.to_owned());
        if super::is_placeholder_label(&account.label) || account.label.is_empty() {
            account.label = email.to_owned();
        }
    }

    // 2. Try daily-cloudcode-pa then cloudcode-pa
    let mut last_err = "Antigravity quota request failed".to_owned();
    for base in [
        "https://daily-cloudcode-pa.googleapis.com/v1internal:",
        "https://cloudcode-pa.googleapis.com/v1internal:",
    ] {
        // Optional loadCodeAssist for tier & project id
        let mut project_id = account
            .credentials
            .as_ref()
            .and_then(|c| c.project_id.clone());

        if let Ok(resp) = client
            .post(format!("{base}loadCodeAssist"))
            .header("Authorization", format!("Bearer {token}"))
            .header("User-Agent", "antigravity/hub/2.23.0 darwin/arm64")
            .json(&json!({"metadata": {
                "ideType": "ANTIGRAVITY",
                "platform": "PLATFORM_UNSPECIFIED",
                "pluginType": "GEMINI"
            }}))
            .timeout(std::time::Duration::from_secs(6))
            .send()
            .await
            && resp.status().is_success()
            && let Ok(v) = resp.json::<Value>().await
        {
            if let Some(plan) = plan_of(&v) {
                account.plan = Some(plan);
            }
            if let Some(proj) = v
                .pointer("/cloudaicompanionProject/id")
                .or_else(|| v.get("cloudaicompanionProject"))
                .and_then(Value::as_str)
            {
                project_id = Some(proj.to_owned());
                if let Some(creds) = account.credentials.as_mut() {
                    creds.project_id = project_id.clone();
                }
            }
        }

        let payload = project_id
            .as_ref()
            .map(|p| json!({"project": p}))
            .unwrap_or_else(|| json!({}));

        // Primary: retrieveUserQuotaSummary
        if let Ok(resp) = client
            .post(format!("{base}retrieveUserQuotaSummary"))
            .header("Authorization", format!("Bearer {token}"))
            .header("User-Agent", "antigravity/hub/2.23.0 darwin/arm64")
            .json(&payload)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await
                    && let Ok(windows) = parse_summary_windows(&v)
                {
                    account.windows = windows;
                    return Ok(());
                }
            } else {
                last_err = format!("Antigravity summary HTTP {}", resp.status());
            }
        }

        // Fallback: retrieveUserQuota
        if let Ok(resp) = client
            .post(format!("{base}retrieveUserQuota"))
            .header("Authorization", format!("Bearer {token}"))
            .header("User-Agent", "agy")
            .json(&payload)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await
                    && let Ok(windows) = parse_bucket_windows(&v)
                {
                    account.windows = windows;
                    return Ok(());
                }
            } else {
                last_err = format!("Antigravity quota HTTP {}", resp.status());
            }
        }
    }

    Err(last_err)
}

/// The plan name, wherever this answer keeps it (the field moved between versions).
fn plan_of(v: &Value) -> Option<String> {
    [
        "/paidTier/name",
        "/paidTier/id",
        "/currentTier/name",
        "/currentTier/id",
        "/userTier/name",
        "/userTier/id",
        "/userStatus/userTier/name",
        "/userStatus/planStatus/planInfo/planName",
        "/planStatus/planInfo/planName",
        "/plan/name",
        "/tier/name",
        "/subscriptionTier",
        "/planName",
    ]
    .iter()
    .filter_map(|p| v.pointer(p).and_then(Value::as_str))
    .map(str::trim)
    .find(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
    .map(str::to_owned)
}

fn parse_summary_windows(value: &Value) -> Result<Vec<QuotaWindow>, String> {
    let groups = value
        .get("groups")
        .or_else(|| value.pointer("/response/groups"))
        .or_else(|| value.pointer("/summary/groups"))
        .and_then(Value::as_array)
        .ok_or_else(|| "The Antigravity response has no groups".to_owned())?;

    let mut windows = Vec::new();
    for (gi, g) in groups.iter().enumerate() {
        let group_name = g
            .get("displayName")
            .or_else(|| g.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(buckets) = g.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for (bi, b) in buckets.iter().enumerate() {
            if b.get("disabled").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let raw_id = b
                .get("bucketId")
                .or_else(|| b.get("id"))
                .or_else(|| b.get("displayName"))
                .and_then(Value::as_str)
                .unwrap_or("quota");

            let label = match raw_id {
                "gemini-session" | "gemini-5h" => "Gemini Session (5h)".into(),
                "gemini-weekly" => "Gemini Weekly (7d)".into(),
                "3p-session" | "3p-5h" => "Claude/GPT Session (5h)".into(),
                "3p-weekly" => "Claude/GPT Weekly (7d)".into(),
                other if !group_name.is_empty() => format!("{group_name} {other}"),
                other => other.to_owned(),
            };

            let frac = b
                .get("remainingFraction")
                .or_else(|| b.get("remaining_fraction"))
                .or_else(|| b.pointer("/remaining/remainingFraction"))
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                });

            let rem_pct = frac.map(|f| (f * 100.0).clamp(0.0, 100.0));
            let used_pct = rem_pct.map(|r| (100.0 - r).clamp(0.0, 100.0));

            let resets_at = b
                .get("resetTime")
                .or_else(|| b.get("reset_time"))
                .or_else(|| b.get("resetAt"))
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&Utc));

            let window_seconds = if raw_id.contains("session") || raw_id.ends_with("-5h") {
                Some(5 * 3600)
            } else if raw_id.contains("weekly") {
                Some(7 * 86400)
            } else {
                None
            };

            windows.push(QuotaWindow {
                id: format!("agy-{gi}-{bi}-{raw_id}"),
                label,
                remaining_percent: rem_pct,
                used_percent: used_pct,
                window_seconds,
                resets_at,
                extra_note: None,
            });
        }
    }

    if windows.is_empty() {
        return Err("The Antigravity quota buckets are empty".to_owned());
    }
    Ok(windows)
}

fn parse_bucket_windows(value: &Value) -> Result<Vec<QuotaWindow>, String> {
    let buckets = value
        .get("buckets")
        .and_then(Value::as_array)
        .ok_or_else(|| "The response has no buckets".to_owned())?;
    let mut windows = Vec::new();
    for (i, b) in buckets.iter().enumerate() {
        let model = b.get("modelId").and_then(Value::as_str).unwrap_or("Model");
        let frac = b.get("remainingFraction").and_then(Value::as_f64);
        let rem_pct = frac.map(|f| (f * 100.0).clamp(0.0, 100.0));
        let resets_at = b
            .get("resetTime")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc));
        windows.push(QuotaWindow {
            id: format!("agy-m-{i}"),
            label: model.to_owned(),
            remaining_percent: rem_pct,
            used_percent: rem_pct.map(|r| 100.0 - r),
            window_seconds: None,
            resets_at,
            extra_note: None,
        });
    }
    if windows.is_empty() {
        return Err("Empty quota response".to_owned());
    }
    Ok(windows)
}

// ------------------------------------------------------------
// Official `agy` CLI (`agy -p /usage`): reads the quota without our own Google OAuth.
// ------------------------------------------------------------

/// The one account backed by the signed-in `agy` CLI on this computer.
pub const AGY_ACCOUNT_ID: &str = "antigravity-agy";
const AGY_DEFAULT_LABEL: &str = "Antigravity (agy)";
/// Below this version `/usage` is sent to the model as a prompt (a billed turn).
const AGY_MIN_VERSION: (u32, u32, u32) = (1, 1, 11);
const AGY_USAGE_TIMEOUT: Duration = Duration::from_secs(30);
const AGY_VERSION_TIMEOUT: Duration = Duration::from_secs(5);

/// Set once `/usage` spent a model turn: agy is never asked again in this process.
static AGY_MODEL_TURN: AtomicBool = AtomicBool::new(false);
/// Set when agy asked for a sign-in (it opens a browser): no retry until a manual refresh.
static AGY_LOGIN_NEEDED: AtomicBool = AtomicBool::new(false);
/// One agy run at a time (discovery and refresh can overlap).
static AGY_RUN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// agy binaries that already passed the version gate.
static AGY_VERSION_OK: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

const AGY_LOGIN_ERROR: &str = "Sign in with agy first (run `agy` in a terminal), then refresh.";
const AGY_MODEL_TURN_ERROR: &str =
    "agy answered /usage with a model turn; SeeAgents stopped calling agy until it restarts.";

/// A manual refresh or discovery: allow agy to be asked again after a sign-in prompt.
pub fn allow_agy_retry() {
    AGY_LOGIN_NEEDED.store(false, Ordering::SeqCst);
    AGY_DISCOVERY_ASKED.store(true, Ordering::SeqCst);
}

/// Set once the user searched for logins or refreshed by hand. Until then the
/// background discovery leaves agy alone: an agy that is not signed in yet may
/// open a sign-in page, which must never happen on its own at app start.
static AGY_DISCOVERY_ASKED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
struct AgyUsage {
    windows: Vec<QuotaWindow>,
    email: Option<String>,
    plan: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum AgyFailure {
    NotInstalled,
    ModelTurn,
    LoginNeeded,
    Other(String),
}

impl AgyFailure {
    fn message(&self) -> String {
        match self {
            Self::NotInstalled => "The agy CLI was not found".to_owned(),
            Self::ModelTurn => AGY_MODEL_TURN_ERROR.to_owned(),
            Self::LoginNeeded => AGY_LOGIN_ERROR.to_owned(),
            Self::Other(msg) => msg.clone(),
        }
    }
}

/// Whether the official `agy` CLI is on this computer (no process is started).
pub fn agy_installed() -> bool {
    find_agy().is_some()
}

fn find_agy() -> Option<PathBuf> {
    crate::settings::current()
        .cli_override("agy")
        .or_else(|| crate::platform::find_cli_binary("agy"))
}

/// The first `x.y.z` in `agy --version` output.
fn parse_agy_version(text: &str) -> Option<(u32, u32, u32)> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find_map(|token| {
            let mut parts = token.split('.');
            let major = parts.next()?.parse().ok()?;
            let minor = parts.next()?.parse().ok()?;
            let patch = parts.next()?.parse().ok()?;
            Some((major, minor, patch))
        })
}

fn agy_command(bin: &Path) -> Command {
    let mut cmd = crate::platform::cli_command(bin);
    cmd.env("PATH", crate::platform::enriched_path())
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

async fn check_agy_version(bin: &Path) -> Result<(), AgyFailure> {
    if AGY_VERSION_OK
        .lock()
        .is_ok_and(|ok| ok.iter().any(|p| p == bin))
    {
        return Ok(());
    }
    let mut cmd = agy_command(bin);
    cmd.arg("--version");
    let out = tokio::time::timeout(AGY_VERSION_TIMEOUT, cmd.output())
        .await
        .map_err(|_| AgyFailure::Other("`agy --version` timed out".into()))?
        .map_err(|e| AgyFailure::Other(format!("could not start agy: {e}")))?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    agy_version_gate(&text)?;
    if let Ok(mut ok) = AGY_VERSION_OK.lock() {
        ok.push(bin.to_path_buf());
    }
    Ok(())
}

/// Refuse versions whose `/usage` is a billed model turn.
fn agy_version_gate(version_output: &str) -> Result<(), AgyFailure> {
    match parse_agy_version(version_output) {
        Some(v) if v >= AGY_MIN_VERSION => Ok(()),
        Some((a, b, c)) => Err(AgyFailure::Other(format!(
            "agy 1.1.11 or newer needed (found {a}.{b}.{c})"
        ))),
        None => Err(AgyFailure::Other(
            "agy 1.1.11 or newer needed (version unknown)".into(),
        )),
    }
}

async fn run_agy_usage() -> Result<AgyUsage, AgyFailure> {
    let stopped = || {
        if AGY_MODEL_TURN.load(Ordering::SeqCst) {
            Err(AgyFailure::ModelTurn)
        } else if AGY_LOGIN_NEEDED.load(Ordering::SeqCst) {
            Err(AgyFailure::LoginNeeded)
        } else {
            Ok(())
        }
    };
    stopped()?;
    let bin = find_agy().ok_or(AgyFailure::NotInstalled)?;
    let _running = AGY_RUN.lock().await;
    // Another run may have hit a stop condition while this one waited.
    stopped()?;
    check_agy_version(&bin).await?;

    // Never `--disable-slash-commands`: /usage would then be a billed prompt.
    let mut cmd = agy_command(&bin);
    cmd.args([
        "-p",
        "/usage",
        "--output-format",
        "json",
        "--print-timeout",
        "20s",
    ]);
    let out = tokio::time::timeout(AGY_USAGE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| AgyFailure::Other("`agy /usage` timed out".into()))?
        .map_err(|e| AgyFailure::Other(format!("could not start agy: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let result = if is_agy_login_prompt(&stderr) {
        // A model turn is still checked first: it must stop all further runs.
        match parse_agy_usage(&stdout) {
            Err(AgyFailure::ModelTurn) => Err(AgyFailure::ModelTurn),
            _ => Err(AgyFailure::LoginNeeded),
        }
    } else {
        parse_agy_usage(&stdout)
    };
    match &result {
        Err(AgyFailure::ModelTurn) => {
            AGY_MODEL_TURN.store(true, Ordering::SeqCst);
            tracing::warn!("agy /usage ran a model turn; agy is no longer polled");
        }
        Err(AgyFailure::LoginNeeded) => AGY_LOGIN_NEEDED.store(true, Ordering::SeqCst),
        Err(AgyFailure::Other(_)) if !out.status.success() => {
            let tail: String = stderr.trim().chars().take(300).collect();
            if !tail.is_empty() {
                return Err(AgyFailure::Other(format!("agy /usage failed: {tail}")));
            }
        }
        _ => {}
    }
    result
}

fn is_agy_login_prompt(text: &str) -> bool {
    text.contains("Authentication required. Please visit the URL")
}

/// Parse `agy -p /usage --output-format json` stdout. Log noise is skipped: only
/// lines starting with `{` that parse as JSON objects are envelopes.
fn parse_agy_usage(stdout: &str) -> Result<AgyUsage, AgyFailure> {
    let envelopes: Vec<Value> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(Value::is_object)
        .collect();

    // A model turn ran: this /usage was billed as a prompt.
    if envelopes.iter().any(|env| {
        env.get("num_turns").and_then(Value::as_u64).unwrap_or(0) > 0
            || env
                .get("conversation_id")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.trim().is_empty())
    }) {
        return Err(AgyFailure::ModelTurn);
    }

    let Some(env) = envelopes.iter().find(|env| env.get("status").is_some()) else {
        return Err(AgyFailure::Other("agy returned no usage data".into()));
    };
    match env.get("status").and_then(Value::as_str) {
        Some("SUCCESS") => {}
        Some("ERROR") => {
            let msg = env
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            if is_agy_login_prompt(msg) {
                return Err(AgyFailure::LoginNeeded);
            }
            return Err(AgyFailure::Other(format!("agy /usage: {msg}")));
        }
        other => {
            return Err(AgyFailure::Other(format!(
                "agy /usage returned status {}",
                other.unwrap_or("?")
            )));
        }
    }
    let data = env
        .pointer("/command/data")
        .ok_or_else(|| AgyFailure::Other("agy /usage returned no data".into()))?;
    let groups = data
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(|| AgyFailure::Other("agy /usage returned no quota groups".into()))?;

    let mut windows: Vec<QuotaWindow> = Vec::new();
    for (gi, group) in groups.iter().enumerate() {
        let group_name = group
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for (bi, bucket) in buckets.iter().enumerate() {
            if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let raw_id = bucket
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty());
            let name = bucket
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .or(raw_id)
                .unwrap_or("Quota");
            let (window_seconds, suffix) =
                match bucket.get("window").and_then(Value::as_str).unwrap_or("") {
                    "weekly" => (Some(7 * 86400), " (7d)"),
                    "5h" => (Some(5 * 3600), " (5h)"),
                    _ => (None, ""),
                };
            let base = if group_name.is_empty() || name.starts_with(group_name) {
                name.to_owned()
            } else {
                format!("{group_name} {name}")
            };
            let rem_pct = bucket
                .get("remaining_fraction")
                .and_then(Value::as_f64)
                .map(|f| (f * 100.0).clamp(0.0, 100.0));
            let resets_at = bucket
                .get("reset_time")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&Utc));
            let mut id = match raw_id {
                Some(raw) => format!("agy-cli-{raw}"),
                None => format!("agy-cli-{gi}-{bi}"),
            };
            if windows.iter().any(|w| w.id == id) {
                id = format!("{id}-{gi}-{bi}");
            }
            windows.push(QuotaWindow {
                id,
                label: format!("{base}{suffix}"),
                remaining_percent: rem_pct,
                used_percent: rem_pct.map(|r| (100.0 - r).clamp(0.0, 100.0)),
                window_seconds,
                resets_at,
                extra_note: None,
            });
        }
    }
    if windows.is_empty() {
        return Err(AgyFailure::Other(
            "agy /usage returned no quota buckets".into(),
        ));
    }
    let email = ["/email", "/account/email", "/user/email", "/accountEmail"]
        .iter()
        .filter_map(|p| data.pointer(p).and_then(Value::as_str))
        .map(str::trim)
        .find(|e| e.contains('@'))
        .map(str::to_owned);
    Ok(AgyUsage {
        windows,
        email,
        plan: plan_of(data),
    })
}

fn agy_account(usage: AgyUsage) -> AccountRecord {
    AccountRecord {
        id: AGY_ACCOUNT_ID.into(),
        provider: ProviderKind::Antigravity,
        source: AccountSource::LocalAuto,
        label: usage
            .email
            .clone()
            .unwrap_or_else(|| AGY_DEFAULT_LABEL.to_owned()),
        email: usage.email,
        plan: usage.plan,
        native_app_note: Some("Antigravity CLI (agy)".into()),
        task_tags: ProviderKind::Antigravity.default_task_tags(),
        billing: BillingInfo::default(),
        manual_banked_resets: vec![],
        api_banked_resets: vec![],
        windows: usage.windows,
        extra_credits_balance: None,
        profile_stats: None,
        last_synced_at: Some(Utc::now()),
        last_error: None,
        failed_sync_started_at: None,
        needs_reconnect: false,
        enabled: true,
        credentials: None,
    }
}

/// The signed-in `agy` CLI as a local account, when it is installed and `/usage` answers.
/// Only after a user action ([`allow_agy_retry`]); an existing agy account syncs regardless.
pub async fn discover_agy() -> Option<AccountRecord> {
    if !AGY_DISCOVERY_ASKED.load(Ordering::SeqCst) {
        return None;
    }
    match run_agy_usage().await {
        Ok(usage) => Some(agy_account(usage)),
        Err(AgyFailure::NotInstalled) => None,
        Err(failure) => {
            tracing::info!(reason = %failure.message(), "agy quota not readable");
            None
        }
    }
}

async fn sync_agy(account: &mut AccountRecord) -> Result<(), String> {
    // The stop conditions live in memory and reset when the app restarts. Until the
    // user refreshes or searches by hand, a stored sign-in prompt or model turn keeps
    // agy from running again on its own (it could open a sign-in page or bill a turn).
    if !AGY_DISCOVERY_ASKED.load(Ordering::SeqCst)
        && let Some(stored) = account
            .last_error
            .as_deref()
            .filter(|e| *e == AGY_LOGIN_ERROR || *e == AGY_MODEL_TURN_ERROR)
    {
        return Err(stored.to_owned());
    }
    let usage = run_agy_usage().await.map_err(|f| f.message())?;
    if let (Some(expected), Some(actual)) = (&account.email, &usage.email)
        && !expected.eq_ignore_ascii_case(actual)
    {
        return Err(format!(
            "agy is signed in to a different account ({actual})"
        ));
    }
    account.windows = usage.windows;
    if account.email.is_none() {
        account.email = usage.email;
    }
    if usage.plan.is_some() {
        account.plan = usage.plan;
    }
    Ok(())
}

fn local_account_id(email: &str) -> String {
    format!(
        "antigravity-rpc-{:x}",
        Sha256::digest(email.trim().to_ascii_lowercase())
    )
}

#[cfg(test)]
mod plan_tests {
    #[test]
    fn local_id_preserves_address_punctuation() {
        assert_ne!(
            super::local_account_id("a.b@example.org"),
            super::local_account_id("a+b@example.org")
        );
        assert_eq!(
            super::local_account_id("A.B@EXAMPLE.ORG"),
            super::local_account_id("a.b@example.org")
        );
    }
    use super::plan_of;
    use serde_json::json;

    #[test]
    fn rpc_ports_belong_to_the_process_and_accept_loopback() {
        let sockets = "p10\nn*:8\np22\nn127.0.0.1:9\nn192.0.2.1:10\nn*:11\np31\nn*:12";
        assert_eq!(super::loopback_listeners(sockets, "22"), [9, 11]);
    }

    #[test]
    fn plan_name_from_any_known_field() {
        assert_eq!(
            plan_of(&json!({"paidTier": {"name": "Google AI Ultra"}})).as_deref(),
            Some("Google AI Ultra")
        );
        assert_eq!(
            plan_of(&json!({"currentTier": {"name": " ", "id": "standard-tier"}})).as_deref(),
            Some("standard-tier")
        );
        assert_eq!(
            plan_of(&json!({"userStatus": {"planStatus": {"planInfo": {"planName": "Pro"}}}}))
                .as_deref(),
            Some("Pro")
        );
        assert_eq!(plan_of(&json!({"tier": {"name": "unknown"}})), None);
        assert_eq!(plan_of(&json!({})), None);
    }
}

#[cfg(test)]
mod agy_tests {
    use super::{AgyFailure, agy_version_gate, parse_agy_usage, parse_agy_version};

    const SUCCESS: &str = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"description":"Usage","groups":[{"name":"Gemini","buckets":[{"id":"gemini-weekly","name":"Weekly","window":"weekly","remaining_fraction":0.66,"reset_time":"2026-12-10T00:00:00Z","disabled":false},{"id":"gemini-5h","name":"5-hour","window":"5h","remaining_fraction":1.0,"reset_time":"2026-12-06T05:00:00Z","disabled":false},{"id":"gemini-daily","name":"Daily","window":"daily","remaining_fraction":0.5,"disabled":false}]},{"name":"Claude","buckets":[{"id":"3p-weekly","name":"Weekly","window":"weekly","remaining_fraction":0.1,"disabled":true}]}]}}}"#;

    #[test]
    fn success_with_log_noise() {
        let out = format!("Checking for updates...\n[info] {{not json\n  {SUCCESS}  \ndone\n");
        let usage = parse_agy_usage(&out).unwrap();
        // The disabled Claude bucket is skipped.
        assert_eq!(usage.windows.len(), 3);
        let weekly = &usage.windows[0];
        assert_eq!(weekly.id, "agy-cli-gemini-weekly");
        assert_eq!(weekly.label, "Gemini Weekly (7d)");
        assert_eq!(weekly.window_seconds, Some(7 * 86400));
        assert!((weekly.remaining_percent.unwrap() - 66.0).abs() < 1e-9);
        assert!((weekly.used_percent.unwrap() - 34.0).abs() < 1e-9);
        assert_eq!(
            weekly.resets_at.unwrap().to_rfc3339(),
            "2026-12-10T00:00:00+00:00"
        );
        let session = &usage.windows[1];
        assert_eq!(session.label, "Gemini 5-hour (5h)");
        assert_eq!(session.window_seconds, Some(5 * 3600));
        // An unknown window keeps its name and has no duration.
        let daily = &usage.windows[2];
        assert_eq!(daily.label, "Gemini Daily");
        assert_eq!(daily.window_seconds, None);
        assert_eq!(daily.resets_at, None);
        assert_eq!(usage.email, None);
    }

    #[test]
    fn error_envelope() {
        let out = "noise\n{\"status\":\"ERROR\",\"error\":\"quota service unavailable\"}\n";
        assert_eq!(
            parse_agy_usage(out).unwrap_err(),
            AgyFailure::Other("agy /usage: quota service unavailable".into())
        );
    }

    #[test]
    fn model_turn_is_detected() {
        let turns = format!("{{\"type\":\"result\",\"num_turns\":1}}\n{SUCCESS}\n");
        assert_eq!(parse_agy_usage(&turns).unwrap_err(), AgyFailure::ModelTurn);
        let conversation =
            "{\"status\":\"SUCCESS\",\"conversation_id\":\"abc-123\",\"result\":\"Sure!\"}";
        assert_eq!(
            parse_agy_usage(conversation).unwrap_err(),
            AgyFailure::ModelTurn
        );
        // Zero turns and an empty id are not a model turn.
        let quiet = SUCCESS.replacen('{', "{\"num_turns\":0,\"conversation_id\":\"\",", 1);
        assert!(parse_agy_usage(&quiet).is_ok());
    }

    #[test]
    fn no_envelope_or_no_buckets() {
        assert!(matches!(
            parse_agy_usage("Authentication required\n"),
            Err(AgyFailure::Other(_))
        ));
        let all_disabled = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"name":"Gemini","buckets":[{"id":"x","window":"weekly","remaining_fraction":0.5,"disabled":true}]}]}}}"#;
        assert!(matches!(
            parse_agy_usage(all_disabled),
            Err(AgyFailure::Other(_))
        ));
    }

    #[test]
    fn email_when_reported() {
        let out = SUCCESS.replacen(
            "\"description\":\"Usage\"",
            "\"description\":\"Usage\",\"email\":\"me@example.org\"",
            1,
        );
        assert_eq!(
            parse_agy_usage(&out).unwrap().email.as_deref(),
            Some("me@example.org")
        );
    }

    #[test]
    fn version_gate() {
        assert_eq!(parse_agy_version("agy 1.1.11\n"), Some((1, 1, 11)));
        assert_eq!(parse_agy_version("v1.2.0 (build 77)"), Some((1, 2, 0)));
        assert_eq!(parse_agy_version("agy version 0.9"), None);
        assert!(agy_version_gate("1.1.11").is_ok());
        assert!(agy_version_gate("agy 1.10.0").is_ok());
        assert!(agy_version_gate("2.0.0").is_ok());
        assert_eq!(
            agy_version_gate("agy 1.1.10"),
            Err(AgyFailure::Other(
                "agy 1.1.11 or newer needed (found 1.1.10)".into()
            ))
        );
        assert!(agy_version_gate("unknown").is_err());
    }

    #[test]
    fn agy_account_supersedes_older_local_logins() {
        use crate::models::is_duplicate_login;
        let usage = parse_agy_usage(SUCCESS).unwrap();
        let mut agy = super::agy_account(usage);
        let mut rpc = agy.clone();
        rpc.id = "antigravity-keychain-default".into();
        let all = vec![agy.clone(), rpc.clone()];
        assert!(is_duplicate_login(&rpc, &all));
        assert!(!is_duplicate_login(&agy, &all));
        // A failing agy account does not hide the working one.
        agy.last_error = Some("Sign in with agy first".into());
        assert!(!is_duplicate_login(&rpc, &[agy, rpc.clone()]));
    }
}
