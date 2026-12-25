use crate::models::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;

pub const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const CODEX_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const RESET_CREDITS_URL: &str = "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits";
const PROFILE_URL: &str = "https://chatgpt.com/backend-api/wham/profiles/me";

pub fn discover_local() -> Option<AccountRecord> {
    let home = crate::gpt_accounts::primary().ok()?;
    local_account(&crate::gpt_accounts::read_auth(&home)?)
}

pub(crate) fn local_account(v: &Value) -> Option<AccountRecord> {
    let tokens = v.get("tokens")?;
    let access_token = tokens.get("access_token")?.as_str()?.trim().to_owned();
    if access_token.is_empty() {
        return None;
    }
    local_identity(v, Some(access_token))
}

fn local_identity(v: &Value, access_token: Option<String>) -> Option<AccountRecord> {
    if !matches!(v["auth_mode"].as_str(), None | Some("chatgpt")) {
        return None;
    }
    let tokens = v.get("tokens")?;
    let id_token = tokens.get("id_token").and_then(Value::as_str);
    let claims = id_token.and_then(decode_jwt_claims);

    let account_id = tokens
        .get("account_id")
        .and_then(Value::as_str)
        .or_else(|| {
            claims
                .as_ref()?
                .get("https://api.openai.com/auth")?
                .get("chatgpt_account_id")?
                .as_str()
        })?
        .trim()
        .to_owned();

    let email = claims
        .as_ref()
        .and_then(|c| c.get("email"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let label = email
        .clone()
        .unwrap_or_else(|| "Codex local account".to_owned());

    Some(AccountRecord {
        id: format!("codex-local-{account_id}"),
        provider: ProviderKind::Codex,
        source: AccountSource::LocalAuto,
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
            access_token,
            refresh_token: None, // Never take ownership of native refresh token
            id_token: id_token.map(str::to_owned),
            external_account_id: Some(account_id),
            expires_at: None,
            project_id: None,
        }),
    })
}

pub fn decode_jwt_claims(jwt: &str) -> Option<Value> {
    let parts: Vec<&str> = jwt.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(parts[1]).ok()?;
    serde_json::from_slice(&decoded).ok()
}

pub(crate) fn user_id(account: &AccountRecord) -> Option<String> {
    if account.provider != ProviderKind::Codex {
        return None;
    }
    let claims = decode_jwt_claims(account.credentials.as_ref()?.id_token.as_deref()?)?;
    // Optional: without either, people are told apart by email. `sub` would not do, a
    // token that has only that would look like someone else.
    let auth = &claims["https://api.openai.com/auth"];
    [&auth["chatgpt_user_id"], &auth["user_id"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|id| !id.trim().is_empty())
        .map(str::to_owned)
}

pub(crate) fn person_matches(
    account: &AccountRecord,
    id: Option<&str>,
    email: Option<&str>,
) -> Option<bool> {
    if let Some(id) = id
        && let Some(other) = user_id(account)
    {
        return Some(id == other);
    }
    let (a, b) = (account.email.as_deref()?.trim(), email?.trim());
    (!a.is_empty() && !b.is_empty()).then(|| a.eq_ignore_ascii_case(b))
}

fn workspace(account: &AccountRecord) -> Option<&str> {
    account
        .credentials
        .as_ref()?
        .external_account_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
}

// Prefer a confirmed match over a legacy record with no comparable identity.
// Resolve again at save time in case another login arrived during discovery.
pub(crate) fn resolve_account_id(account: &mut AccountRecord, saved: &[AccountRecord]) {
    let Some(team) = workspace(account) else {
        return;
    };
    let id = user_id(account);
    let mut legacy = None;
    let mut by_email = None;
    for old in saved.iter().filter(|a| {
        a.provider == ProviderKind::Codex
            && a.source == account.source
            && workspace(a) == Some(team)
    }) {
        match person_matches(old, id.as_deref(), account.email.as_deref()) {
            Some(true) if id.is_some() && user_id(old).is_none() => by_email = Some(old),
            Some(true) => {
                account.id.clone_from(&old.id);
                return;
            }
            None if legacy.is_none() || old.id == account.id => legacy = Some(old),
            _ => {}
        }
    }
    if let Some(old) = by_email.or(legacy) {
        account.id.clone_from(&old.id);
    } else if saved.iter().any(|a| a.id == account.id) {
        // The workspace-only id belongs to someone else. Keep both ids opaque.
        account.id = format!("{}-{}", account.id, uuid::Uuid::new_v4());
    }
}

// Borrowing credentials requires positive evidence of both workspace and person.
pub(crate) fn matching_local_login(account: &AccountRecord, local: &AccountRecord) -> bool {
    workspace(account).is_some_and(|w| workspace(local) == Some(w))
        && person_matches(account, user_id(local).as_deref(), local.email.as_deref()) == Some(true)
}

// A separate, short-lived server uses the CLI's own file login. The shared
// session server may be running on a different, explicitly selected account.
async fn try_app_server(account: &mut AccountRecord) -> Option<bool> {
    use std::{collections::HashMap, sync::LazyLock, time::Instant};
    static FAILED: LazyLock<tokio::sync::Mutex<HashMap<String, Instant>>> =
        LazyLock::new(Default::default);
    let mut failed = FAILED.try_lock().ok()?;
    failed.retain(|_, at| at.elapsed().as_secs() < 30 * 60);
    if super::backoff_until(&account.id, Utc::now()).is_some() || failed.contains_key(&account.id) {
        return None;
    }
    let home = crate::gpt_accounts::primary().ok()?.canonicalize().ok()?;
    let matches = || {
        crate::gpt_accounts::read_auth(&home)
            .and_then(|v| local_identity(&v, None))
            .is_some_and(|a| matching_local_login(account, &a))
    };
    if !matches() {
        return None;
    }
    failed.insert(account.id.clone(), Instant::now());
    let limits = crate::sessions::owned::codex::local_limits(&home).await?;
    if !matches() {
        return None;
    }
    let window = |key: &str| -> Option<Value> {
        let w = &limits[key];
        if w.is_null() {
            return Some(Value::Null);
        }
        let used = w["usedPercent"]
            .as_f64()
            .filter(|u| (0.0..=100.0).contains(u))?;
        Some(serde_json::json!({
            "used_percent": used,
            "limit_window_seconds": w["windowDurationMins"].as_u64().and_then(|m| m.checked_mul(60)),
            "reset_at": w["resetsAt"].as_i64()
        }))
    };
    let (primary, secondary) = (window("primary")?, window("secondary")?);
    if primary.is_null() && secondary.is_null() {
        return None;
    }
    let usage = serde_json::json!({"rate_limit":{"primary_window":primary,"secondary_window":secondary},
        "credits":{"balance":account.extra_credits_balance}});
    let read = parse_usage(&usage, account).ok()?;
    failed.remove(&account.id);
    account.needs_reconnect = true;
    Some(read)
}

async fn try_local_usage(
    client: &Client,
    account: &mut AccountRecord,
    original: String,
) -> Result<bool, String> {
    if super::is_rate_limited(&original) {
        return Err(original);
    }
    if let Some(local) = discover_local()
        && matching_local_login(account, &local)
        && let Some(creds) = local.credentials
        && let (Some(token), Some(id)) = (creds.access_token, creds.external_account_id)
    {
        let (usage, credits, profile) = tokio::join!(
            fetch_usage(client, &token, &id),
            fetch_reset_credits(client, &token, &id),
            fetch_profile_stats(client, &token, &id),
        );
        let usage = match usage {
            Ok(usage) => usage,
            Err(err) if unauthorized(&err) => return try_app_server(account).await.ok_or(original),
            Err(err) => return Err(local_usage_error(original, err)),
        };
        if let Ok(has_limits) = parse_usage(&usage, account) {
            apply_extras(credits, profile, account);
            account.needs_reconnect = true;
            return Ok(has_limits);
        }
    } else {
        return try_app_server(account).await.ok_or(original);
    }
    Err(original)
}

fn local_usage_error(original: String, fallback: String) -> String {
    if super::is_rate_limited(&fallback) {
        format!("{original} · {fallback}")
    } else {
        original
    }
}

/// Banked resets and token history: optional, so a failed read keeps the last ones.
fn apply_extras(
    credits: Result<Value, String>,
    profile: Result<Value, String>,
    account: &mut AccountRecord,
) {
    if let Ok(credits) = credits {
        account.api_banked_resets = parse_reset_credits(&credits);
    }
    if let Ok(profile) = profile {
        account.profile_stats = parse_profile_stats(&profile, account);
    }
}

pub async fn sync(client: &Client, account: &mut AccountRecord) -> Result<bool, String> {
    // For LocalAuto, always re-read latest token from ~/.codex/auth.json first
    if account.source == AccountSource::LocalAuto
        && let Some(fresh) = discover_local()
        && matching_local_login(account, &fresh)
    {
        account.credentials = fresh.credentials;
    }

    // Refresh OAuth-owned token if expired or expiring within 2 minutes
    if account.source == AccountSource::OAuth {
        let needs_refresh = account
            .credentials
            .as_ref()
            .and_then(|c| c.expires_at)
            .is_some_and(|exp| exp <= Utc::now().timestamp() + 120);
        if needs_refresh && let Err(err) = refresh_oauth_token(client, account).await {
            return try_local_usage(client, account, err).await;
        }
    }

    let (access_token, account_id) = {
        let creds = account
            .credentials
            .as_ref()
            .ok_or_else(|| "No Codex credentials".to_owned())?;
        let Some(at) = creds.access_token.clone().filter(|s| !s.is_empty()) else {
            let err = "No access token".to_owned();
            if account.source == AccountSource::OAuth {
                return try_local_usage(client, account, err).await;
            }
            return Err(err);
        };
        let aid = creds
            .external_account_id
            .clone()
            .ok_or_else(|| "No ChatGPT account id".to_owned())?;
        (at, aid)
    };

    let (usage_res, credits_res, profile_res) = tokio::join!(
        fetch_usage(client, &access_token, &account_id),
        fetch_reset_credits(client, &access_token, &account_id),
        fetch_profile_stats(client, &access_token, &account_id),
    );

    let (usage_res, credits_res, profile_res) = if account.source == AccountSource::OAuth
        && matches!(&usage_res, Err(e) if unauthorized(e))
    {
        if let Err(err) = refresh_oauth_token(client, account).await {
            return try_local_usage(client, account, err).await;
        }
        let creds = account.credentials.as_ref().unwrap();
        let at = creds.access_token.as_ref().unwrap();
        tokio::join!(
            retry_unauthorized(usage_res, fetch_usage(client, at, &account_id)),
            retry_unauthorized(credits_res, fetch_reset_credits(client, at, &account_id)),
            retry_unauthorized(profile_res, fetch_profile_stats(client, at, &account_id))
        )
    } else {
        (usage_res, credits_res, profile_res)
    };

    let has_limits = match usage_res {
        Err(err) if account.source == AccountSource::OAuth && unauthorized(&err) => {
            return try_local_usage(client, account, err).await;
        }
        result => parse_usage(&result?, account)?,
    };

    apply_extras(credits_res, profile_res, account);
    account.needs_reconnect = false;
    Ok(has_limits)
}

fn unauthorized(err: &str) -> bool {
    let http = err.strip_prefix("Codex API ").unwrap_or(err);
    http.starts_with("HTTP 401 ") || http.starts_with("HTTP 403 ")
}

async fn retry_unauthorized(
    result: Result<Value, String>,
    retry: impl Future<Output = Result<Value, String>>,
) -> Result<Value, String> {
    if matches!(&result, Err(e) if unauthorized(e)) {
        retry.await
    } else {
        result
    }
}

#[derive(Deserialize)]
struct RefreshResponse {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    /// Optional in practice: a response without it must not lose the rotated tokens.
    expires_in: Option<i64>,
}

pub(crate) async fn refresh_oauth_token(
    client: &Client,
    account: &mut AccountRecord,
) -> Result<(), String> {
    let refresh_token = account
        .credentials
        .as_ref()
        .and_then(|c| c.refresh_token.clone())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "No refresh token: sign in again".to_owned())?;

    #[cfg(test)]
    if let Some(reply) = super::fallback_tests::refresh(account, &refresh_token) {
        return reply;
    }
    let resp = client
        .post(CODEX_TOKEN_URL)
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", CODEX_CLIENT_ID),
            ("refresh_token", refresh_token.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("Codex token refresh failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "Codex token refresh rejected (HTTP {})",
            resp.status()
        ));
    }

    let body: RefreshResponse = resp
        .json()
        .await
        .map_err(|e| format!("Could not parse the token response: {e}"))?;

    if let Some(creds) = account.credentials.as_mut() {
        creds.access_token = Some(body.access_token);
        if let Some(rt) = body.refresh_token {
            creds.refresh_token = Some(rt);
        }
        if let Some(idt) = body.id_token {
            creds.id_token = Some(idt);
        }
        creds.expires_at = Some(Utc::now().timestamp() + body.expires_in.unwrap_or(3600));
    }
    account.needs_reconnect = false;
    Ok(())
}

async fn fetch_usage(client: &Client, token: &str, account_id: &str) -> Result<Value, String> {
    #[cfg(test)]
    if let Some(reply) = super::fallback_tests::response(USAGE_URL, token) {
        return reply;
    }
    let resp = client
        .get(USAGE_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("ChatGPT-Account-Id", account_id)
        .header("Accept", "application/json")
        .header("Originator", "Codex Desktop")
        .send()
        .await
        .map_err(|e| format!("Codex usage request failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Codex API HTTP {}", resp.status()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("Could not parse the Codex response: {e}"))
}

async fn fetch_reset_credits(
    client: &Client,
    token: &str,
    account_id: &str,
) -> Result<Value, String> {
    #[cfg(test)]
    if let Some(reply) = super::fallback_tests::response(RESET_CREDITS_URL, token) {
        return reply;
    }
    let resp = client
        .get(RESET_CREDITS_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("ChatGPT-Account-Id", account_id)
        .header("Accept", "application/json")
        .header("Originator", "Codex Desktop")
        .header("OpenAI-Beta", "codex-1")
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.json::<Value>().await.map_err(|e| e.to_string())
}

fn parse_window(w: &Value, id: String, label: String) -> Result<Option<QuotaWindow>, String> {
    if w.is_null() {
        return Ok(None);
    }
    let used = w.get("used_percent").and_then(Value::as_f64);
    let remaining = used.map(|u| (100.0 - u).clamp(0.0, 100.0));
    let window_seconds = w.get("limit_window_seconds").and_then(Value::as_u64);
    let resets_at = w
        .get("reset_at")
        .and_then(Value::as_i64)
        .and_then(|ts| DateTime::from_timestamp(ts, 0));

    if used.is_none() && window_seconds.is_none() && resets_at.is_none() {
        return Err("Unrecognized Codex usage window".into());
    }
    Ok(Some(QuotaWindow {
        id,
        label,
        remaining_percent: remaining,
        used_percent: used,
        window_seconds,
        resets_at,
        extra_note: None,
    }))
}

fn validate_rate(rate: &Value) -> Result<(), String> {
    if rate.is_null()
        || rate.get("primary_window").is_some()
        || rate.get("secondary_window").is_some()
    {
        Ok(())
    } else {
        Err("Unrecognized Codex rate limit".into())
    }
}

/// Whether the response supplied limits, including an explicit null rate_limit.
fn parse_usage(value: &Value, account: &mut AccountRecord) -> Result<bool, String> {
    let mut windows = Vec::new();
    let primary = value.get("rate_limit");
    if let Some(rate) = primary {
        validate_rate(rate)?;
        if let Some(p) = rate.get("primary_window") {
            let secs = p.get("limit_window_seconds").and_then(Value::as_u64);
            let label = if secs == Some(604800) {
                "Weekly"
            } else {
                "Session (5h)"
            };
            if let Some(w) = parse_window(p, "codex-primary".into(), label.into())? {
                windows.push(w);
            }
        }
        if let Some(s) = rate.get("secondary_window") {
            let secs = s.get("limit_window_seconds").and_then(Value::as_u64);
            let label = if secs == Some(18000) {
                "Session (5h)"
            } else {
                "Weekly (7d)"
            };
            if let Some(w) = parse_window(s, "codex-secondary".into(), label.into())? {
                windows.push(w);
            }
        }
    }

    let additional = value.get("additional_rate_limits").filter(|v| !v.is_null());
    if let Some(additional) = additional {
        let additional = additional
            .as_array()
            .ok_or("Invalid Codex additional limits")?;
        for (idx, item) in additional.iter().enumerate() {
            let raw_name = item
                .get("limit_name")
                .and_then(Value::as_str)
                .unwrap_or("Extra");
            let name = if raw_name.to_lowercase().contains("spark") {
                "Codex Spark"
            } else {
                raw_name
            };
            let rate = item
                .get("rate_limit")
                .ok_or("Missing Codex additional rate limit")?;
            validate_rate(rate)?;
            if let Some(p) = rate.get("primary_window")
                && let Some(w) =
                    parse_window(p, format!("codex-add-{idx}-p"), format!("{name} Session"))?
            {
                windows.push(w);
            }
            if let Some(s) = rate.get("secondary_window")
                && let Some(w) =
                    parse_window(s, format!("codex-add-{idx}-s"), format!("{name} Weekly"))?
            {
                windows.push(w);
            }
        }
    }

    let has_limits = primary.is_some() || additional.is_some();
    let credits = value.get("credits");
    if !has_limits
        && !credits.is_some_and(|c| {
            ["balance", "has_credits", "unlimited"]
                .iter()
                .any(|key| c.get(key).is_some())
        })
    {
        return Err("Unrecognized Codex usage response".into());
    }

    if let Some(plan) = value.get("plan_type").and_then(Value::as_str) {
        account.plan = Some(plan.to_owned());
    }

    account.extra_credits_balance = match value.pointer("/credits/balance") {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.parse::<f64>().ok(),
        _ => None,
    };

    if has_limits {
        account.windows = windows;
    }
    Ok(has_limits)
}

async fn fetch_profile_stats(
    client: &Client,
    token: &str,
    account_id: &str,
) -> Result<Value, String> {
    #[cfg(test)]
    if let Some(reply) = super::fallback_tests::response(PROFILE_URL, token) {
        return reply;
    }
    let resp = client
        .get(PROFILE_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("ChatGPT-Account-Id", account_id)
        .header("Accept", "application/json")
        .header("Originator", "Codex Desktop")
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    resp.json::<Value>().await.map_err(|e| e.to_string())
}

fn parse_profile_stats(value: &Value, account: &AccountRecord) -> Option<UsageProfileStats> {
    let stats = value.get("stats")?.as_object()?;
    let peak_daily_tokens = stats.get("peak_daily_tokens").and_then(Value::as_u64);

    let buckets = stats
        .get("daily_usage_buckets")
        .or_else(|| stats.get("dailyUsageBuckets"))
        .and_then(Value::as_array)?;

    // Parse (YYYY-MM-DD, tokens)
    let mut daily: Vec<(chrono::NaiveDate, u64)> = Vec::new();
    for b in buckets {
        let Some(date_str) = b
            .get("start_date")
            .or_else(|| b.get("date"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let Some(date) = date_str
            .get(..10)
            .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        else {
            continue;
        };
        let tok = b
            .get("tokens")
            .or_else(|| b.get("total_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        daily.push((date, tok));
    }

    let today = Utc::now().date_naive();
    let last_7d_cutoff = today - chrono::Duration::days(6);
    let mut daily_7d: Vec<DailyTokenBucket> = daily
        .iter()
        .filter(|(d, _)| *d >= last_7d_cutoff)
        .map(|(d, t)| DailyTokenBucket {
            date: d.format("%Y-%m-%d").to_string(),
            tokens: *t,
        })
        .collect();
    daily_7d.sort_by(|a, b| a.date.cmp(&b.date));

    let last_7d_tokens: u64 = daily_7d.iter().map(|b| b.tokens).sum();

    // Find current weekly window to compute tokens used since window start
    let weekly_win = account
        .windows
        .iter()
        .find(|w| w.window_seconds == Some(604800) || w.label.to_lowercase().contains("weekly"));

    let mut current_window_tokens: Option<u64> = None;
    let mut calibrated_weekly_capacity: Option<u64> = None;

    if let Some(w) = weekly_win
        && let Some(reset_at) = w.resets_at
    {
        let start = reset_at - chrono::Duration::days(7);
        let win_start = start.date_naive();
        // The profile has only UTC-day totals. Activity on a split first day
        // cannot be assigned to either week.
        let ambiguous = start.time() != chrono::NaiveTime::MIN
            && daily
                .iter()
                .any(|(day, tokens)| *day == win_start && *tokens > 0);
        let sum_in_window: u64 = daily
            .iter()
            .filter(|(d, _)| *d >= win_start && *d <= today && *d <= reset_at.date_naive())
            .map(|(_, t)| *t)
            .sum();
        if sum_in_window > 0 && !ambiguous {
            current_window_tokens = Some(sum_in_window);
            if let Some(used_pct) = w.used_percent
                && used_pct >= 5.0
            {
                let est = (sum_in_window as f64 / (used_pct / 100.0)).round() as u64;
                calibrated_weekly_capacity = Some(est);
            }
        }
    }

    Some(UsageProfileStats {
        current_window_tokens,
        last_7d_tokens: (last_7d_tokens > 0).then_some(last_7d_tokens),
        peak_daily_tokens,
        calibrated_weekly_capacity,
        daily_tokens_7d: daily_7d,
    })
}

fn parse_reset_credits(value: &Value) -> Vec<BankedResetCredit> {
    let now = Utc::now();
    let Some(credits) = value.get("credits").and_then(Value::as_array) else {
        return vec![];
    };
    let mut out = Vec::new();
    for (idx, item) in credits.iter().enumerate() {
        let status = item.get("status").and_then(Value::as_str).unwrap_or("");
        if status != "available" {
            continue;
        }
        let expires_at = item
            .get("expires_at")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        if expires_at.is_some_and(|exp| exp <= now) {
            continue;
        }
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("codex-br-{idx}"));
        out.push(BankedResetCredit {
            id,
            label: format!("Codex Banked Reset #{}", out.len() + 1),
            expires_at,
            source: "codex_api".into(),
        });
    }
    out.sort_by_key(|c| c.expires_at);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn member(id: &str, email: &str) -> AccountRecord {
        let claims = json!({"email":email, "https://api.openai.com/auth":{
            "chatgpt_account_id":"team", "chatgpt_user_id":id
        }});
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        local_account(&json!({"tokens":{
            "access_token":format!("test-{id}"), "id_token":format!("a.{payload}.b")
        }}))
        .unwrap()
    }

    #[tokio::test]
    async fn workspace_members_do_not_hide_or_replace_each_other_on_discovery() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::load_from(dir.path());
        let mut alice = member("a", "shared@example.org");
        alice.billing.monthly_cost = Some(10.0);
        let bob = member("b", "shared@example.org");
        assert!(!matching_local_login(&alice, &bob));
        assert!(matching_local_login(&bob, &member("b", "new@example.org")));
        store.merge_found_account(alice.clone()).await.unwrap();
        assert_eq!(
            store.merge_found_account(bob.clone()).await.unwrap(),
            Some(true)
        );
        let saved = store.snapshot().await.accounts;
        assert_eq!(json!(saved[0]), json!(alice));
        assert_ne!(saved[1].id, alice.id);
        assert!(saved[1].billing.monthly_cost.is_none());
        assert_eq!(
            store.merge_found_account(bob.clone()).await.unwrap(),
            Some(false)
        );
        assert_eq!(store.snapshot().await.accounts[1].id, saved[1].id);

        let mut oauth = alice.clone();
        oauth.id = "codex-oauth-team".into();
        oauth.source = AccountSource::OAuth;
        assert!(is_duplicate_login(&alice, std::slice::from_ref(&oauth)));
        assert!(!is_duplicate_login(&bob, std::slice::from_ref(&oauth)));
        store.upsert_account(oauth.clone()).await.unwrap();
        store.delete_account(&oauth.id, &[]).await.unwrap();
        assert_eq!(store.merge_found_account(alice).await.unwrap(), None);
        assert_eq!(store.merge_found_account(bob).await.unwrap(), Some(false));
        assert_eq!(store.snapshot().await.accounts[0].id, saved[1].id);
    }

    #[test]
    fn workspace_members_with_only_email_are_distinct_even_after_removal() {
        let alice = member("", "alice@example.org");
        let bob = member("", "bob@example.org");
        assert!(!same_login(&alice, &bob));
        let removed = RemovedLogin::of(&alice);
        assert!(!removed.matches(&bob));
        assert!(removed.matches(&member("", "ALICE@example.org")));
        // A saved local login that names nobody still takes the CLI's current token,
        // but nobody else's account borrows one on that evidence.
        let mut unnamed = alice.clone();
        unnamed.email = None;
        assert!(same_login(&unnamed, &alice));
        assert!(!matching_local_login(&unnamed, &alice));
    }

    #[test]
    fn local_usage_keeps_the_auth_error_and_signals_backoff() {
        let original = "Codex API HTTP 401 Unauthorized";
        let limited = "Codex API HTTP 429 Too Many Requests";
        let combined = local_usage_error(original.into(), limited.into());
        assert!(combined.contains(original) && super::super::is_rate_limited(&combined));
        assert_eq!(
            local_usage_error(original.into(), "HTTP 500".into()),
            original
        );
    }

    #[test]
    fn local_usage_requires_the_same_workspace_and_email() {
        let login = |id: Option<&str>, email: Option<&str>| {
            let mut account = super::super::test_account(ProviderKind::Codex);
            account.email = email.map(str::to_owned);
            account.credentials =
                Some(serde_json::from_value(json!({"external_account_id": id})).unwrap());
            account
        };
        let id = Some("workspace");
        let email = Some("a@example.com");
        let saved = login(id, email);
        assert!(matching_local_login(
            &saved,
            &login(id, Some("A@EXAMPLE.COM"))
        ));
        for other in [
            login(id, Some("b@example.com")),
            login(Some("other"), email),
            login(None, email),
            login(id, None),
            login(id, Some("")),
            login(Some(""), email),
        ] {
            assert!(!matching_local_login(&saved, &other));
            assert!(!matching_local_login(&other, &saved));
        }
        for incomplete in [
            login(None, email),
            login(id, None),
            login(id, Some("")),
            login(Some(""), email),
        ] {
            assert!(!matching_local_login(&incomplete, &incomplete));
        }
    }

    #[test]
    fn refresh_response_without_expires_in_keeps_the_rotated_tokens() {
        let body: RefreshResponse =
            serde_json::from_value(json!({"access_token":"a2","refresh_token":"r2"})).unwrap();
        assert_eq!(body.refresh_token.as_deref(), Some("r2"));
        assert_eq!(body.expires_in, None);
    }

    #[test]
    fn quota_reading_credits_alone_do_not_confirm_cached_windows() {
        let mut account = super::super::test_account(ProviderKind::Codex);
        let previous = Utc::now() - chrono::Duration::days(1);
        parse_usage(
            &json!({"rate_limit":{"primary_window":{"used_percent":24}}}),
            &mut account,
        )
        .unwrap();
        account.last_synced_at = Some(previous);
        account.last_error = Some("previous failure".into());
        account.failed_sync_started_at = Some(previous + chrono::Duration::minutes(1));
        let result = parse_usage(&json!({"credits":{"balance":"5"}}), &mut account);
        super::super::finish_sync(&mut account, Utc::now(), result);
        assert_eq!(account.extra_credits_balance, Some(5.0));
        assert_eq!(account.windows[0].used_percent, Some(24.0));
        assert_eq!(account.last_synced_at, Some(previous));
        assert_eq!(account.last_error.as_deref(), Some("previous failure"));

        let result = parse_usage(&json!({"rate_limit":null}), &mut account);
        super::super::finish_sync(&mut account, Utc::now(), result);
        assert!(account.windows.is_empty());
        assert!(account.last_synced_at > Some(previous));
        assert!(account.last_error.is_none());
        assert!(account.failed_sync_started_at.is_none());
    }

    #[test]
    fn missing_credits_clears_balance() {
        let mut account = super::super::test_account(ProviderKind::Codex);
        parse_usage(&json!({"credits":{"balance":"5"}}), &mut account).unwrap();
        assert_eq!(account.extra_credits_balance, Some(5.0));
        parse_usage(
            &json!({"credits":{"balance":"5"},"rate_limit":{"primary_window":{"used_percent":24}}}),
            &mut account,
        )
        .unwrap();
        for invalid in [
            json!({}),
            json!({"rate_limit":{}}),
            json!({"rate_limit":{"primary_window":{"unknown":true}}}),
        ] {
            assert!(parse_usage(&invalid, &mut account).is_err());
            assert_eq!(account.windows[0].used_percent, Some(24.0));
        }
        assert_eq!(account.extra_credits_balance, Some(5.0));
        parse_usage(&json!({"rate_limit":null}), &mut account).unwrap();
        assert_eq!(account.extra_credits_balance, None);
    }

    #[test]
    fn profile_handles_split_week_and_malformed_date() {
        let mut account = super::super::test_account(ProviderKind::Codex);
        let start = Utc::now().date_naive() - chrono::Duration::days(5);
        let until = (start + chrono::Duration::days(7))
            .and_hms_opt(15, 0, 0)
            .unwrap()
            .and_utc();
        parse_usage(&json!({"rate_limit":{"secondary_window":{"limit_window_seconds":604800, "used_percent":50.0,"reset_at":until.timestamp()}}}), &mut account).unwrap();
        let profile = json!({"stats":{"daily_usage_buckets":[
            {"date":"123456789日", "tokens":123},
            {"date": start, "tokens":900},
            {"date": start.succ_opt(), "tokens":100}
        ]}});
        let stats = parse_profile_stats(&profile, &account).unwrap();
        assert_eq!(stats.last_7d_tokens, Some(1000));
        assert_eq!(stats.current_window_tokens, None);
        assert_eq!(stats.calibrated_weekly_capacity, None);
        account.windows[0].resets_at = Some(until - chrono::Duration::hours(15));
        let stats = parse_profile_stats(&profile, &account).unwrap();
        assert_eq!(stats.current_window_tokens, Some(1000));
        assert_eq!(stats.calibrated_weekly_capacity, Some(2000));
    }

    #[tokio::test]
    async fn refreshed_token_retries_only_unauthorized_responses() {
        let (usage, credits, profile) = tokio::join!(
            retry_unauthorized(Err("Codex API HTTP 401 Unauthorized".into()), async {
                Ok(json!(1))
            }),
            retry_unauthorized(Err("HTTP 401 Unauthorized".into()), async { Ok(json!(2)) }),
            retry_unauthorized(Ok(json!(3)), async { panic!("profile already fetched") }),
        );
        assert_eq!(
            [usage.unwrap(), credits.unwrap(), profile.unwrap()],
            [json!(1), json!(2), json!(3)]
        );
        assert!(
            retry_unauthorized(Err("HTTP 500 Server Error".into()), async {
                panic!("only retry credential errors")
            })
            .await
            .is_err()
        );
    }
}
