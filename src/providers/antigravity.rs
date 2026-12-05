use crate::models::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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
    // If local RPC account without OAuth credentials, re-probe local RPC
    if account.source == AccountSource::LocalAuto && account.credentials.is_none() {
        let probed = discover_local_rpc(client)
            .await
            .ok_or_else(|| "No running Antigravity app was found".to_owned())?;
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

async fn refresh_google_token(client: &Client, account: &mut AccountRecord) -> Result<(), String> {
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
