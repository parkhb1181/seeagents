use super::SkipReason;
use crate::models::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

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

fn read_local_claude_email(config_dir: &Path, default_home: Option<&Path>) -> Option<String> {
    read_local_claude(config_dir, default_home, "/oauthAccount/emailAddress")
}

fn read_local_claude(
    config_dir: &Path,
    default_home: Option<&Path>,
    field: &str,
) -> Option<String> {
    let legacy = default_home.map(|home| home.join(".claude.json"));
    for path in legacy
        .into_iter()
        .chain(std::iter::once(config_dir.join(".claude.json")))
    {
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(v) = serde_json::from_str::<Value>(&raw)
            && let Some(value) = v
                .pointer(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Some(value.to_owned());
        }
    }
    None
}

/// Whether Claude Code itself, as a terminal runs it, says it is signed in to `account`.
pub(crate) fn names_default_login(account: &AccountRecord) -> bool {
    let home = dirs::home_dir();
    let custom = custom_config_dir();
    let Some(dir) = custom
        .clone()
        .or_else(|| home.as_ref().map(|h| h.join(".claude")))
    else {
        return false;
    };
    let home = home.as_deref().filter(|_| custom.is_none());
    account.source == AccountSource::LocalAuto
        && account
            .credentials
            .as_ref()
            .and_then(|c| c.external_account_id.as_deref())
            .filter(|id| !id.trim().is_empty())
            .is_some_and(|id| {
                read_local_claude(&dir, home, "/oauthAccount/accountUuid").as_deref() == Some(id)
            })
}

/// [`names_default_login`], and the saved login is there and not known to be of
/// another account. An expired one counts: Claude Code renews it when it runs.
pub(crate) async fn is_default_login(client: &Client, account: &AccountRecord) -> bool {
    if !names_default_login(account) {
        return false;
    }
    let vault_allowed = crate::settings::current().credential_vault;
    let Some(login) = local_credentials(vault_allowed)
        .await
        .ok()
        .flatten()
        .and_then(|a| a.credentials)
    else {
        return false;
    };
    let known = account
        .credentials
        .as_ref()
        .is_some_and(|c| c.access_token == login.access_token);
    if known
        || login
            .expires_at
            .is_some_and(|e| e <= Utc::now().timestamp())
    {
        return true;
    }
    match fetch_profile(client, login.access_token.as_deref().unwrap_or_default()).await {
        Ok(profile) => profile_matches_account(account, &profile),
        Err(_) => true,
    }
}

fn custom_config_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// The default Claude Code login plus every SeeAgents sign-in folder (accounts added
/// with the official `claude auth login`), each identified by its Anthropic account. Then
/// why each other login there could not be read, once per account as far as that is known.
/// `settled`: emails of accounts whose sign-in folder needs no word here, because the
/// account was removed or its own card asks for a new sign-in.
pub async fn discover_local_all(
    include_keychain: bool,
    known: &[AccountRecord],
    settled: &[String],
) -> (Vec<AccountRecord>, Vec<SkipReason>) {
    let client = super::build_http_client();
    let mut found: Vec<AccountRecord> = Vec::new();
    let mut unread: Vec<Unread> = Vec::new();
    let mut logins = vec![(false, local_credentials(include_keychain).await)];
    let home = dirs::home_dir();
    for dir in crate::profiles::homes() {
        let login = discover_in(home.as_deref(), Some(&dir), include_keychain).await;
        logins.push((true, login));
    }
    for (own_folder, login) in logins {
        let mut could_not = |reason: SkipReason, email: Option<String>| {
            if !own_folder {
                unread.push((reason, email));
            } else if let Some(email) = email
                && !settled.iter().any(|s| s.eq_ignore_ascii_case(&email))
            {
                let reason = match reason {
                    SkipReason::Expired | SkipReason::Other => SkipReason::SignInAgain,
                    reason => reason,
                };
                unread.push((reason, Some(email)));
            }
        };
        let mut account = match login {
            Ok(Some(account)) => account,
            Ok(None) => continue,
            Err((reason, email)) => {
                could_not(reason, email);
                continue;
            }
        };
        let Some(token) = account
            .credentials
            .as_ref()
            .and_then(|c| c.access_token.clone())
        else {
            continue;
        };
        // This exact local credential has already been identified by the provider.
        // A rotated token still goes through profile verification.
        if known
            .iter()
            .any(|saved| unchanged_local_login(saved, &account))
        {
            continue;
        }
        let expires = |a: &AccountRecord| a.credentials.as_ref().and_then(|c| c.expires_at);
        let email = account.email.clone();
        let identified = match fetch_profile(&client, &token).await {
            Ok(profile) => identify_local(&mut account, &profile).ok_or(SkipReason::Other),
            Err(error) => {
                let past = expires(&account).is_some_and(|at| at <= Utc::now().timestamp());
                Err(super::skip_reason(&error, past))
            }
        };
        if let Err(reason) = identified {
            could_not(reason, email);
            continue;
        }
        match found.iter_mut().find(|a| a.id == account.id) {
            None => found.push(account),
            // Two folders with the same login: take the token that lasts longer.
            Some(first) if renews(expires(&account), expires(first)) => *first = account,
            Some(_) => {}
        }
    }
    // The same account can be signed in in several folders: one that was read is enough,
    // and otherwise it counts once.
    let mut skipped: Vec<Unread> = Vec::new();
    for (reason, email) in unread {
        let same = |other: &Option<String>| {
            email
                .as_deref()
                .zip(other.as_deref())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        };
        if !found.iter().any(|a| same(&a.email)) && !skipped.iter().any(|(_, e)| same(e)) {
            skipped.push((reason, email));
        }
    }
    let skipped = skipped.into_iter().map(|(reason, _)| reason).collect();
    (found, skipped)
}

fn unchanged_local_login(saved: &AccountRecord, discovered: &AccountRecord) -> bool {
    saved.provider == ProviderKind::Claude
        && saved.source == AccountSource::LocalAuto
        && saved
            .credentials
            .as_ref()
            .zip(discovered.credentials.as_ref())
            .is_some_and(|(a, b)| {
                a.external_account_id
                    .as_deref()
                    .is_some_and(|id| !id.is_empty())
                    && a.access_token.is_some()
                    && a.access_token == b.access_token
                    && a.expires_at == b.expires_at
            })
}

/// Saved Claude Code logins (default folder first, then SeeAgents sign-in folders).
async fn local_credential_candidates(include_keychain: bool) -> Vec<AccountCredentials> {
    let mut out: Vec<AccountCredentials> = Vec::new();
    let mut push = |login: Result<Option<AccountRecord>, Unread>| {
        if let Ok(Some(account)) = login
            && let Some(c) = account.credentials
            && c.access_token.is_some()
            && !out.iter().any(|o| o.access_token == c.access_token)
        {
            out.push(c);
        }
    };
    push(local_credentials(include_keychain).await);
    let home = dirs::home_dir();
    for dir in crate::profiles::homes() {
        push(discover_in(home.as_deref(), Some(&dir), include_keychain).await);
    }
    out
}

/// Accounts, and hashes of tokens that were found to be of another account or refused.
fn others() -> std::sync::MutexGuard<'static, Vec<(String, String)>> {
    static OTHERS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());
    OTHERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A local login whose token expired or was replaced: take the newer token Claude Code itself saved
/// for the same Anthropic account. SeeAgents never refreshes a local login.
pub(crate) async fn reread_local(
    client: &Client,
    account: &mut AccountRecord,
    later_than: Option<i64>,
) -> Result<Value, String> {
    let current = account
        .credentials
        .as_ref()
        .and_then(|c| c.access_token.clone());
    let vault_allowed = crate::settings::applied().is_some_and(|s| s.credential_vault);
    let now = Utc::now().timestamp();
    for fresh in local_credential_candidates(vault_allowed).await {
        if fresh.access_token == current || fresh.expires_at.is_some_and(|e| e <= now + 60) {
            continue;
        }
        // Another copy of the login may hold an older token than the one in use.
        if !renews(fresh.expires_at, later_than) {
            continue;
        }
        let Some(token) = fresh.access_token.as_deref() else {
            continue;
        };
        // Asked about once: this runs for every message.
        let pair = (account.id.clone(), format!("{:x}", Sha256::digest(token)));
        if others().contains(&pair) {
            continue;
        }
        let profile = match fetch_profile(client, token).await {
            Ok(profile) => Some(profile).filter(|p| profile_matches_account(account, p)),
            // Ended as well, and it stays so.
            Err(error) if error.starts_with("HTTP 401") => None,
            Err(_) => continue,
        };
        let Some(profile) = profile else {
            let mut others = others();
            if others.len() >= 64 {
                others.remove(0);
            }
            others.push(pair);
            continue;
        };
        if let Some(creds) = account.credentials.as_mut() {
            creds.access_token = fresh.access_token;
            creds.expires_at = fresh.expires_at;
            return Ok(profile);
        }
    }
    Err("The Claude login expired. Run Claude Code with this account once, then try again.".into())
}

/// Whether a token expiring at `expires` is worth taking for one that works until `than`:
/// only when it certainly lasts longer.
fn renews(expires: Option<i64>, than: Option<i64>) -> bool {
    than.is_none_or(|than| expires.is_some_and(|e| e > than))
}

fn profile_uuid(profile: &Value) -> Option<&str> {
    profile
        .pointer("/account/uuid")?
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

fn identify_local(account: &mut AccountRecord, profile: &Value) -> Option<()> {
    let uuid = profile_uuid(profile)?;
    account.credentials.as_mut()?.external_account_id = Some(uuid.to_owned());
    account.id = format!("claude-local-account-{uuid}");
    account.email = profile_email(profile).map(str::to_owned);
    account.label = account
        .email
        .clone()
        .unwrap_or_else(|| "Claude Code local account".into());
    Some(())
}

/// Why the login of a folder could not be read, and the email the folder names. The email
/// is only for telling logins apart: it goes no further than [`discover_local_all`].
type Unread = (SkipReason, Option<String>);

async fn local_credentials(include_keychain: bool) -> Result<Option<AccountRecord>, Unread> {
    let custom = custom_config_dir();
    discover_in(
        dirs::home_dir().as_deref(),
        custom.as_deref(),
        include_keychain,
    )
    .await
}

async fn discover_in(
    home: Option<&Path>,
    custom: Option<&Path>,
    include_keychain: bool,
) -> Result<Option<AccountRecord>, Unread> {
    let Some(dir) = custom
        .map(Path::to_owned)
        .or_else(|| home.map(|h| h.join(".claude")))
    else {
        return Ok(None);
    };
    let email = read_local_claude_email(&dir, home.filter(|_| custom.is_none()));
    // Claude Code keeps a separate Keychain service for named config directories.
    let suffix = custom.map(|path| {
        format!("{:x}", Sha256::digest(path.as_os_str().as_encoded_bytes()))[..8].to_owned()
    });
    let mut raw_bytes = std::fs::read(dir.join(".credentials.json")).ok();
    if raw_bytes.is_none() && include_keychain {
        let service = suffix
            .as_ref()
            .map(|s| format!("Claude Code-credentials-{s}"))
            .unwrap_or_else(|| "Claude Code-credentials".into());
        raw_bytes = match read_macos_keychain(&service).await {
            Ok(secret) => secret,
            Err(reason) => return Err((reason, email)),
        };
    }

    let Some(bytes) = raw_bytes else {
        return Ok(None);
    };
    let Some(val) = decode_credential_json(&bytes) else {
        return Err((SkipReason::Other, email));
    };
    // After a logout the file can still hold the logins of MCP servers.
    let oauth = &val["claudeAiOauth"];
    let Some(access_token) = oauth["accessToken"]
        .as_str()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    else {
        return Ok(None);
    };

    let plan = format_claude_plan(
        oauth.get("subscriptionType").and_then(Value::as_str),
        oauth.get("rateLimitTier").and_then(Value::as_str),
    );
    let label = email
        .clone()
        .unwrap_or_else(|| "Claude Code local account".into());

    Ok(Some(AccountRecord {
        id: format!("claude-local-{}", suffix.as_deref().unwrap_or("default")),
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
        failed_sync_started_at: None,
        needs_reconnect: false,
        enabled: true,
        credentials: Some(AccountCredentials {
            access_token: Some(access_token.to_owned()),
            refresh_token: None,
            id_token: None,
            external_account_id: None,
            // Claude Code stores milliseconds; SeeAgents never refreshes a local login,
            // so this only tells when to re-read the CLI's own file.
            expires_at: oauth
                .get("expiresAt")
                .and_then(Value::as_i64)
                .map(|ms| ms / 1000),
            project_id: None,
        }),
    }))
}

async fn read_macos_keychain(service: &str) -> Result<Option<Vec<u8>>, SkipReason> {
    // Elsewhere Claude Code keeps credentials in ~/.claude/.credentials.json, read by the caller.
    if !crate::settings::current().credential_vault {
        return Ok(None);
    }
    super::keychain_item(&["-s", service]).await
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
    let Err(error) = sync_saved(client, account).await else {
        return Ok(());
    };
    if account.source != AccountSource::OAuth || !super::auth_failure(&error) {
        return Err(error);
    }
    // Borrow only for this request. Keep the OAuth login and any rotated credentials.
    if account
        .credentials
        .as_ref()
        .and_then(|c| c.external_account_id.as_deref())
        .is_none_or(|id| id.trim().is_empty())
    {
        return Err(error);
    }
    let mut local = account.clone();
    if reread_local(client, &mut local, None).await.is_ok()
        && let Some(token) = local.credentials.and_then(|c| c.access_token)
    {
        match fetch_usage(client, &token).await {
            Ok(usage) => {
                apply_usage(&usage, account)?;
                account.needs_reconnect = true;
                return Ok(());
            }
            Err(e) if super::is_rate_limited(&e) => return Err(format!("{error} · {e}")),
            _ => {}
        }
    }
    Err(error)
}

async fn sync_saved(client: &Client, account: &mut AccountRecord) -> Result<(), String> {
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

    let mut verified_profile = None;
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
        Err(e)
            if e.starts_with("Claude API HTTP 401 ")
                && account.source == AccountSource::LocalAuto
                && (account.last_synced_at.is_some() || account.last_error.is_some()) =>
        {
            let profile = reread_local(client, account, None).await.map_err(|_| e)?;
            let fresh = account
                .credentials
                .as_ref()
                .and_then(|c| c.access_token.as_deref())
                .ok_or_else(|| "No Claude OAuth token".to_owned())?;
            verified_profile = Some(profile);
            fetch_usage(client, fresh).await?
        }
        Err(e) => return Err(e),
    };

    apply_usage(&usage_val, account)?;
    account.needs_reconnect = false;
    let active_token = account
        .credentials
        .as_ref()
        .and_then(|c| c.access_token.as_deref())
        .unwrap_or(&token);
    let profile = match verified_profile {
        Some(profile) => Some(profile),
        None => fetch_profile(client, active_token).await.ok(),
    };
    if let Some(profile) = profile {
        if let Some(id) = profile.pointer("/account/uuid").and_then(Value::as_str)
            && let Some(creds) = account.credentials.as_mut()
        {
            creds.external_account_id = Some(id.to_owned());
        }
        if let Some(email) = profile_email(&profile) {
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

fn profile_email(profile: &Value) -> Option<&str> {
    profile
        .pointer("/account/email")
        .or_else(|| profile.pointer("/account/email_address"))
        .and_then(Value::as_str)
}

fn profile_matches_account(account: &AccountRecord, profile: &Value) -> bool {
    if let Some(expected) = account
        .credentials
        .as_ref()
        .and_then(|c| c.external_account_id.as_deref())
    {
        return Some(expected) == profile_uuid(profile);
    }
    account.source == AccountSource::LocalAuto
        && account
            .email
            .as_deref()
            .zip(profile_email(profile))
            .is_some_and(|(left, right)| !left.is_empty() && left.eq_ignore_ascii_case(right))
}

fn apply_usage(usage_val: &Value, account: &mut AccountRecord) -> Result<(), String> {
    account.windows = parse_windows(usage_val)?;
    account.api_banked_resets = parse_banked_resets(usage_val, Utc::now());
    account.extra_credits_balance = None;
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

    Ok(())
}

#[derive(Deserialize)]
struct RefreshResp {
    access_token: String,
    refresh_token: Option<String>,
    /// Optional in practice: a response without it must not lose the rotated tokens.
    expires_in: Option<i64>,
}

pub(crate) async fn refresh_oauth_token(
    client: &Client,
    account: &mut AccountRecord,
) -> Result<(), String> {
    let rt = account
        .credentials
        .as_ref()
        .and_then(|c| c.refresh_token.clone())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "No Claude refresh token: sign in again".to_owned())?;

    #[cfg(test)]
    if let Some(reply) = super::fallback_tests::refresh(account, &rt) {
        return reply;
    }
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
        creds.expires_at = Some(Utc::now().timestamp() + body.expires_in.unwrap_or(3600));
    }
    account.needs_reconnect = false;
    Ok(())
}

async fn fetch_usage(client: &Client, token: &str) -> Result<Value, String> {
    #[cfg(test)]
    if let Some(reply) = super::fallback_tests::response(USAGE_URL, token) {
        return reply;
    }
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
    #[cfg(test)]
    if let Some(reply) = super::fallback_tests::response(PROFILE_URL, token) {
        return reply;
    }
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
    fn a_working_token_is_replaced_only_by_one_that_lasts_longer() {
        assert!(renews(Some(20), Some(10)));
        assert!(!renews(Some(10), Some(10)));
        assert!(!renews(None, Some(10)), "its expiry would be lost");
        assert!(renews(None, None), "the old token no longer works");
    }

    #[test]
    fn refresh_response_without_expires_in_keeps_the_rotated_tokens() {
        let body: RefreshResp =
            serde_json::from_value(json!({"access_token":"a2","refresh_token":"r2"})).unwrap();
        assert_eq!(body.refresh_token.as_deref(), Some("r2"));
        assert_eq!(body.expires_in, None);
    }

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

#[cfg(test)]
mod local_tests {
    use super::*;

    #[tokio::test]
    async fn custom_profile_stays_with_its_credentials() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = root.join("profile");
        std::fs::create_dir_all(&dir).unwrap();
        let credential =
            json!({"claudeAiOauth":{"accessToken":"fixture","expiresAt":1900000000123_i64}});
        std::fs::write(dir.join(".credentials.json"), credential.to_string()).unwrap();
        let profile = json!({"oauthAccount":{"emailAddress":"custom-identity"}});
        std::fs::write(dir.join(".claude.json"), profile.to_string()).unwrap();
        let default_profile = json!({"oauthAccount":{"emailAddress":"other-identity"}});
        std::fs::write(root.join(".claude.json"), default_profile.to_string()).unwrap();
        let found = discover_in(Some(&root), Some(&dir), false).await;
        let found = found.unwrap().unwrap();
        assert!(found.email.as_deref() == Some("custom-identity"));
        assert_ne!(found.id, "claude-local-default");
        assert_eq!(found.credentials.unwrap().expires_at, Some(1_900_000_000));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn background_discovery_skips_only_an_already_verified_credential() {
        let mut local = super::super::test_account(ProviderKind::Claude);
        local.source = AccountSource::LocalAuto;
        local.credentials = Some(AccountCredentials {
            access_token: Some("fixture".into()),
            external_account_id: Some("verified-id".into()),
            refresh_token: None,
            id_token: None,
            expires_at: Some(1234),
            project_id: None,
        });
        let mut fresh = local.clone();
        assert!(unchanged_local_login(&local, &fresh));
        fresh.credentials.as_mut().unwrap().access_token = Some("rotated".into());
        assert!(!unchanged_local_login(&local, &fresh));
        local.credentials.as_mut().unwrap().external_account_id = None;
        assert!(!unchanged_local_login(&local, &local));
    }

    #[test]
    fn discovery_requires_verified_uuid_and_distinguishes_switched_logins() {
        let mut account = super::super::test_account(ProviderKind::Claude);
        account.credentials = serde_json::from_value(json!({})).unwrap();
        assert!(identify_local(&mut account, &json!({"account":{"email":"a@b.c"}})).is_none());
        identify_local(&mut account, &json!({"account":{"uuid":"user-a"}})).unwrap();
        let first = account.id.clone();
        identify_local(&mut account, &json!({"account":{"uuid":"user-b"}})).unwrap();
        assert_ne!(first, account.id);
    }

    #[test]
    fn rotated_login_requires_matching_identity() {
        let mut account = super::super::test_account(ProviderKind::Claude);
        account.source = AccountSource::LocalAuto;
        account.email = Some("fixture".into());
        let profile = json!({"account":{"email":"Fixture","uuid":"workspace-a"}});
        assert!(profile_matches_account(&account, &profile));
        assert!(!profile_matches_account(&account, &json!({})));
        account.credentials =
            serde_json::from_value(json!({"external_account_id":"workspace-b"})).unwrap();
        assert!(!profile_matches_account(&account, &profile));
    }

    #[test]
    fn disabled_extra_usage_clears_balance_and_window() {
        let mut account = super::super::test_account(ProviderKind::Claude);
        apply_usage(
            &json!({"extra_usage":{"is_enabled":true,"used_credits":100,"monthly_limit":300}}),
            &mut account,
        )
        .unwrap();
        assert_eq!(account.extra_credits_balance, Some(2.0));
        apply_usage(&json!({"extra_usage":{"is_enabled":false}}), &mut account).unwrap();
        assert!(account.windows.is_empty());
        assert_eq!(account.extra_credits_balance, None);
    }
}
