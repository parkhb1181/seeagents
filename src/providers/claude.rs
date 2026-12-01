use crate::models::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::Command;

pub const CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
pub const CLAUDE_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
// `cedar_ember=1` adds the account's banked resets (`cedar_ember.grants`) to the answer.
const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage?cedar_ember=1";
const PROFILE_URL: &str = "https://api.anthropic.com/api/oauth/profile";
const USER_AGENT: &str = "claude-code/2.1.0";

fn decode_security_hex(bytes: &[u8]) -> Vec<u8> {
    let raw = bytes.trim_ascii();
    let hex_val = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    if !raw.is_empty() && raw.len().is_multiple_of(2) && raw.iter().all(|b| hex_val(*b).is_some()) {
        let decoded: Vec<u8> = raw
            .chunks(2)
            .filter_map(|p| Some((hex_val(p[0])? << 4) | hex_val(p[1])?))
            .collect();
        if decoded.trim_ascii().starts_with(b"{")
            || decoded.trim_ascii().starts_with(b"go-keyring-base64:")
        {
            return decoded;
        }
    }
    bytes.to_vec()
}

fn decode_credential_json(bytes: &[u8]) -> Option<Value> {
    let normalized = decode_security_hex(bytes);
    let raw = std::str::from_utf8(&normalized).ok()?.trim();
    if let Some(b64) = raw.strip_prefix("go-keyring-base64:") {
        let decoded = STANDARD.decode(b64.trim()).ok()?;
        serde_json::from_slice(&decoded).ok()
    } else {
        serde_json::from_str(raw).ok()
    }
}

fn read_local_claude_email() -> Option<String> {
    let home = dirs::home_dir()?;
    for path in [
        home.join(".claude.json"),
        home.join(".claude").join(".claude.json"),
    ] {
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(v) = serde_json::from_str::<Value>(&raw)
            && let Some(email) = v
                .pointer("/oauthAccount/emailAddress")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Some(email.to_owned());
        }
    }
    None
}

pub async fn discover_local(include_keychain: bool) -> Option<AccountRecord> {
    let mut raw_bytes: Option<Vec<u8>> = None;

    if let Some(home) = dirs::home_dir() {
        let path = home.join(".claude").join(".credentials.json");
        if let Ok(bytes) = std::fs::read(&path) {
            raw_bytes = Some(bytes);
        }
    }

    if raw_bytes.is_none() && include_keychain {
        raw_bytes = read_macos_keychain("Claude Code-credentials").await;
    }

    let bytes = raw_bytes?;
    let val = decode_credential_json(&bytes)?;
    let oauth = val.get("claudeAiOauth")?.as_object()?;
    let access_token = oauth.get("accessToken")?.as_str()?.trim().to_owned();
    if access_token.is_empty() {
        return None;
    }

    let plan = format_claude_plan(
        oauth.get("subscriptionType").and_then(Value::as_str),
        oauth.get("rateLimitTier").and_then(Value::as_str),
    );
    let email = read_local_claude_email();
    let label = email
        .clone()
        .unwrap_or_else(|| "Claude Code local account".into());

    Some(AccountRecord {
        id: "claude-local-default".into(),
        provider: ProviderKind::Claude,
        source: AccountSource::LocalAuto,
        label,
        email,
        plan,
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
            refresh_token: None,
            id_token: None,
            external_account_id: None,
            expires_at: None,
            project_id: None,
        }),
    })
}

async fn read_macos_keychain(service: &str) -> Option<Vec<u8>> {
    // Elsewhere Claude Code keeps credentials in ~/.claude/.credentials.json, read by the caller.
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", service, "-w"])
            .output(),
    )
    .await
    .ok()?
    .ok()?;

    if out.status.success() && !out.stdout.is_empty() {
        Some(out.stdout)
    } else {
        None
    }
}

pub fn format_claude_plan(sub_type: Option<&str>, tier: Option<&str>) -> Option<String> {
    let raw = sub_type?.trim();
    if raw.is_empty() {
        return None;
    }
    let clean = raw.strip_prefix("claude_").unwrap_or(raw);
    let mut plan: String = clean
        .split(['_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().to_string() + &c.as_str().to_lowercase(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");

    if let Some(t) = tier
        && let Some(mult) = t.split('_').find(|p| {
            p.strip_suffix('x')
                .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
        })
    {
        plan.push(' ');
        plan.push_str(mult);
    }
    Some(plan)
}

pub async fn sync(client: &Client, account: &mut AccountRecord) -> Result<(), String> {
    if account.source == AccountSource::OAuth {
        let needs_refresh = account
            .credentials
            .as_ref()
            .and_then(|c| c.expires_at)
            .is_some_and(|exp| exp <= Utc::now().timestamp() + 120);
        if needs_refresh {
            refresh_oauth_token(client, account).await?;
        }
    }

    let token = account
        .credentials
        .as_ref()
        .and_then(|c| c.access_token.clone())
        .ok_or_else(|| "No Claude OAuth token".to_owned())?;

    let usage_res = fetch_usage(client, &token).await;
    let usage_val = match usage_res {
        Ok(v) => v,
        Err(e) if e.contains("401") && account.source == AccountSource::OAuth => {
            refresh_oauth_token(client, account).await?;
            let fresh = account
                .credentials
                .as_ref()
                .and_then(|c| c.access_token.clone())
                .unwrap();
            fetch_usage(client, &fresh).await?
        }
        Err(e) => return Err(e),
    };

    account.windows = parse_windows(&usage_val)?;
    account.api_banked_resets = parse_banked_resets(&usage_val, Utc::now());
    // Parse Claude Extra Usage / Usage Credits (`extra_usage`) if enabled on the account
    if let Some(eu) = usage_val.get("extra_usage").and_then(Value::as_object) {
        let enabled = eu
            .get("is_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let used_cents = eu.get("used_credits").and_then(Value::as_f64);
        let limit_cents = eu.get("monthly_limit").and_then(Value::as_f64);
        if enabled
            && let (Some(used), Some(limit)) = (used_cents, limit_cents)
            && limit > 0.0
        {
            let rem_usd = ((limit - used).max(0.0)) / 100.0;
            let used_pct = ((used / limit) * 100.0).clamp(0.0, 100.0);
            account.extra_credits_balance = Some(rem_usd);
            account.windows.push(QuotaWindow {
                id: "claude-extra-usage".into(),
                label: format!("Extra Usage (${:.2} left)", rem_usd),
                remaining_percent: Some((100.0 - used_pct).clamp(0.0, 100.0)),
                used_percent: Some(used_pct),
                window_seconds: None,
                resets_at: None,
                extra_note: Some(format!("${:.2} / ${:.2}", used / 100.0, limit / 100.0)),
            });
        }
    }

    // Optional profile enrichment
    let active_token = account
        .credentials
        .as_ref()
        .and_then(|c| c.access_token.clone())
        .unwrap_or(token);
    if let Ok(profile) = fetch_profile(client, &active_token).await {
        if let Some(email) = profile
            .pointer("/account/email")
            .or_else(|| profile.pointer("/account/email_address"))
            .and_then(Value::as_str)
        {
            account.email = Some(email.to_owned());
            if super::is_placeholder_label(&account.label) || account.label.is_empty() {
                account.label = email.to_owned();
            }
        }
        if let Some(plan) = format_claude_plan(
            profile
                .pointer("/organization/organization_type")
                .and_then(Value::as_str),
            profile
                .pointer("/organization/rate_limit_tier")
                .and_then(Value::as_str),
        ) {
            account.plan = Some(plan);
        }
    }

    Ok(())
}

#[derive(Deserialize)]
struct RefreshResp {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: i64,
}

async fn refresh_oauth_token(client: &Client, account: &mut AccountRecord) -> Result<(), String> {
    let rt = account
        .credentials
        .as_ref()
        .and_then(|c| c.refresh_token.clone())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "No Claude refresh token: sign in again".to_owned())?;

    let resp = client
        .post(CLAUDE_TOKEN_URL)
        .header("Accept", "application/json")
        .json(&json!({
            "grant_type": "refresh_token",
            "client_id": CLAUDE_CLIENT_ID,
            "refresh_token": rt,
        }))
        .send()
        .await
        .map_err(|e| format!("Claude token refresh failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "Claude token refresh rejected (HTTP {})",
            resp.status()
        ));
    }
    let body: RefreshResp = resp
        .json()
        .await
        .map_err(|e| format!("Could not parse the Claude token response: {e}"))?;

    if let Some(creds) = account.credentials.as_mut() {
        creds.access_token = Some(body.access_token);
        if let Some(new_rt) = body.refresh_token {
            creds.refresh_token = Some(new_rt);
        }
        creds.expires_at = Some(Utc::now().timestamp() + body.expires_in);
    }
    Ok(())
}

async fn fetch_usage(client: &Client, token: &str) -> Result<Value, String> {
    let resp = client
        .get(USAGE_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json")
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", USER_AGENT)
        .send()
        .await
        .map_err(|e| format!("Claude usage request failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Claude API HTTP {}", resp.status()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("Could not parse the Claude response: {e}"))
}

async fn fetch_profile(client: &Client, token: &str) -> Result<Value, String> {
    let resp = client
        .get(PROFILE_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json")
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", USER_AGENT)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.json::<Value>().await.map_err(|e| e.to_string())
}

fn parse_one_window(v: &Value, id: &str, label: &str, secs: u64) -> Option<QuotaWindow> {
    let obj = v.as_object()?;
    let used = obj.get("utilization").and_then(Value::as_f64)?;
    let resets_at = obj
        .get("resets_at")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));

    Some(QuotaWindow {
        id: id.into(),
        label: label.into(),
        remaining_percent: Some((100.0 - used).clamp(0.0, 100.0)),
        used_percent: Some(used.clamp(0.0, 100.0)),
        window_seconds: Some(secs),
        resets_at,
        extra_note: None,
    })
}

fn parse_windows(value: &Value) -> Result<Vec<QuotaWindow>, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "Unexpected Claude usage format".to_owned())?;
    let mut windows = Vec::new();
    const FIVE_H: u64 = 5 * 3600;
    const SEVEN_D: u64 = 7 * 86400;

    for (key, label, secs) in [
        ("five_hour", "Session (5h)", FIVE_H),
        ("seven_day", "Weekly (7d)", SEVEN_D),
        ("seven_day_opus", "Opus Weekly", SEVEN_D),
        ("seven_day_sonnet", "Sonnet Weekly", SEVEN_D),
        ("seven_day_oauth_apps", "OAuth Apps Weekly", SEVEN_D),
    ] {
        if let Some(v) = obj.get(key)
            && let Some(w) = parse_one_window(v, key, label, secs)
        {
            windows.push(w);
        }
    }

    if let Some(limits) = obj.get("limits").and_then(Value::as_array) {
        for (i, lim) in limits.iter().enumerate() {
            if lim.get("kind").and_then(Value::as_str) != Some("weekly_scoped") {
                continue;
            }
            let Some(model) = lim
                .pointer("/scope/model/display_name")
                .and_then(Value::as_str)
            else {
                continue;
            };
            let Some(used) = lim.get("percent").and_then(Value::as_f64) else {
                continue;
            };
            let resets_at = lim
                .get("resets_at")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&Utc));
            windows.push(QuotaWindow {
                id: format!("claude-limit-{i}"),
                label: format!("{model} Weekly"),
                remaining_percent: Some((100.0 - used).clamp(0.0, 100.0)),
                used_percent: Some(used.clamp(0.0, 100.0)),
                window_seconds: Some(SEVEN_D),
                resets_at,
                extra_note: None,
            });
        }
    }

    Ok(windows)
}

/// Claude banked resets: `cedar_ember.grants[]`, each with `resets_left`, an optional
/// `ends_at` and the windows it `clears`. One credit per reset left; paused, used up or
/// expired grants are skipped.
fn parse_banked_resets(value: &Value, now: DateTime<Utc>) -> Vec<BankedResetCredit> {
    let Some(grants) = value
        .get("cedar_ember")
        .and_then(|c| c.get("grants"))
        .and_then(Value::as_array)
    else {
        return vec![];
    };
    let mut out = Vec::new();
    for (g, grant) in grants.iter().enumerate() {
        if grant
            .get("paused")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let left = grant
            .get("resets_left")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(10) as usize;
        let expires_at = grant
            .get("ends_at")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc));
        if left == 0 || expires_at.is_some_and(|e| e <= now) {
            continue;
        }
        let id = grant
            .get("id")
            .or_else(|| grant.get("grant_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("grant-{g}"));
        let clears: Vec<&str> = grant
            .get("clears")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|k| match k {
                        "five_hour" => "5h",
                        "seven_day" => "Weekly",
                        "seven_day_opus" => "Opus",
                        "seven_day_sonnet" => "Sonnet",
                        other => other,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let label = if clears.is_empty() {
            "Claude Banked Reset".to_owned()
        } else {
            format!("Claude Banked Reset ({})", clears.join(" · "))
        };
        for i in 0..left {
            out.push(BankedResetCredit {
                id: format!("claude-br-{id}-{i}"),
                label: label.clone(),
                expires_at,
                source: "claude_api".into(),
            });
        }
    }
    out.sort_by_key(|c| c.expires_at);
    out
}

#[cfg(test)]
mod banked_tests {
    use super::*;

    #[test]
    fn banked_resets_from_cedar_ember_grants() {
        let now = Utc::now();
        let later = (now + chrono::Duration::days(3)).to_rfc3339();
        let past = (now - chrono::Duration::hours(1)).to_rfc3339();
        let usage = json!({ "cedar_ember": { "grants": [
            { "id": "g1", "resets_left": 2, "ends_at": later, "clears": ["five_hour", "seven_day"] },
            { "id": "g2", "resets_left": 1, "paused": true },
            { "id": "g3", "resets_left": 0 },
            { "id": "g4", "resets_left": 1, "ends_at": past },
            { "resets_left": 1 }
        ]}});
        let got = parse_banked_resets(&usage, now);
        assert_eq!(got.len(), 3);
        let g1: Vec<_> = got
            .iter()
            .filter(|c| c.id.starts_with("claude-br-g1-"))
            .collect();
        assert_eq!(g1.len(), 2, "one credit per reset left");
        assert_eq!(g1[0].label, "Claude Banked Reset (5h · Weekly)");
        assert_eq!(g1[0].source, "claude_api");
        assert!(got.iter().any(|c| c.id.starts_with("claude-br-grant-4")));
        assert!(parse_banked_resets(&json!({}), now).is_empty());
    }
}
