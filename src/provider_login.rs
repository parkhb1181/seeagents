//! Execution logins for managed Claude and Antigravity sessions. The reference on
//! disk contains only a dashboard row ID. Codex has its own app-server handshake.
use crate::models::{AccountRecord, AccountSource, ProviderKind};
use crate::providers::{antigravity, claude};
use crate::sessions::owned;
use crate::store::{Store, create_private_dir, read_optional, write_private};
use chrono::{TimeZone, Utc};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, Weak};
use tokio::sync::{RwLock as AsyncLock, RwLockReadGuard};

struct Source {
    root: PathBuf,
    store: Weak<Store>,
    http: reqwest::Client,
}
static SOURCE: RwLock<Option<Source>> = RwLock::new(None);
static CLAUDE: AsyncLock<()> = AsyncLock::const_new(());
static AGY: AsyncLock<()> = AsyncLock::const_new(());
/// Execution logins a provider rejected (a revoked or invalid token), by account ID.
/// Their next use reads or refreshes the token first, though it has not expired.
static REJECTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// A managed session's provider rejected the login it was started with.
pub fn login_rejected(p: ProviderKind) {
    if let Ok(Some(id)) = selection(p) {
        mark_rejected(&id);
    }
}
fn mark_rejected(id: &str) {
    let mut g = REJECTED.lock().unwrap_or_else(|e| e.into_inner());
    if !g.iter().any(|r| r == id) {
        g.push(id.to_owned());
    }
}
fn is_rejected(id: &str) -> bool {
    REJECTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|r| r == id)
}
pub(crate) fn clear_rejected(id: &str) {
    REJECTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|r| r != id);
}
/// The provider refused the login of an account, or it expired and nothing renews it.
/// An access token that only has to be refreshed is neither.
pub(crate) fn login_refused(account: &AccountRecord) -> bool {
    let refreshes = account
        .credentials
        .as_ref()
        .and_then(|c| c.refresh_token.as_deref())
        .is_some_and(|token| !token.is_empty());
    account.needs_reconnect
        || is_rejected(&account.id)
        || account
            .last_error
            .as_deref()
            .is_some_and(crate::providers::auth_failure)
        || !refreshes && expires_at(account).is_some_and(|at| at <= Utc::now().timestamp())
}
/// How long before its token expires a Claude process is renewed (`newer_login`), and
/// a new one is started on a newer token when there is one: a process gets only the
/// access token, which it cannot renew itself.
pub const RENEW_BEFORE: i64 = 10 * 60;
fn expires_at(account: &AccountRecord) -> Option<i64> {
    account.credentials.as_ref().and_then(|c| c.expires_at)
}
/// The stored token cannot be used as it is: near its expiry, or rejected.
fn needs_new_token(account: &AccountRecord, now: i64) -> bool {
    is_rejected(&account.id) || expires_at(account).is_some_and(|e| e < now + 90)
}
/// The stored token still works, but expires within `RENEW_BEFORE`: a newer one is
/// looked for, and the current one kept if there is none yet.
fn wants_new_token(account: &AccountRecord, now: i64) -> bool {
    expires_at(account).is_some_and(|e| e < now + RENEW_BEFORE)
}
pub fn init(dir: &Path, store: &Arc<Store>, http: &reqwest::Client) {
    *SOURCE.write().unwrap_or_else(|e| e.into_inner()) = Some(Source {
        root: dir.join("execution-accounts"),
        store: Arc::downgrade(store),
        http: http.clone(),
    });
}
fn name(p: ProviderKind) -> &'static str {
    match p {
        ProviderKind::Claude => "claude",
        ProviderKind::Antigravity => "antigravity",
        ProviderKind::Codex => "codex",
    }
}
fn lock(p: ProviderKind) -> Option<&'static AsyncLock<()>> {
    match p {
        ProviderKind::Claude => Some(&CLAUDE),
        ProviderKind::Antigravity => Some(&AGY),
        _ => None,
    }
}
pub async fn reading(p: ProviderKind) -> Option<RwLockReadGuard<'static, ()>> {
    Some(lock(p)?.read().await)
}
fn root() -> Option<PathBuf> {
    SOURCE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|s| s.root.clone())
}
fn path(root: &Path, p: ProviderKind) -> PathBuf {
    root.join(format!("{}.json", name(p)))
}
pub fn selection(p: ProviderKind) -> Result<Option<String>, String> {
    let Some(dir) = root().filter(|_| lock(p).is_some()) else {
        return Ok(None);
    };
    read_optional(&path(&dir, p))
        .map_err(|e| e.to_string())?
        .map(|b| serde_json::from_slice::<Option<String>>(&b).map_err(|e| e.to_string()))
        .transpose()
        .map(Option::flatten)
}
/// How a run is started, which decides the login it gets.
#[derive(Clone, Copy)]
pub(crate) enum Run {
    /// A session started here, on an account profile or on the CLI's own login.
    Session,
    /// `seeagents delegate`.
    Delegation,
}
/// The account whose saved login a run of this kind would use. `None`: it runs on a
/// profile's or the CLI's own login, so `needs_reconnect` says nothing about it. An
/// unreadable choice is `None` too: the run itself reports that.
pub(crate) fn saved_login_of(run: Run, p: ProviderKind) -> Option<String> {
    match (run, p) {
        (_, ProviderKind::Codex) => crate::gpt_accounts::chosen_account(),
        (Run::Session, _) => selection(p).ok().flatten(),
        // Delegated Claude and Antigravity always run on the CLI's own login.
        (Run::Delegation, _) => None,
    }
}
fn native_agy(a: &AccountRecord) -> bool {
    a.provider == ProviderKind::Antigravity
        && a.source == AccountSource::LocalAuto
        && a.id == antigravity::AGY_ACCOUNT_ID
}
/// Whether sessions can run on this account. `enabled` does not count: it is about the
/// quota, and the account is chosen by hand.
fn eligible(a: &AccountRecord) -> bool {
    lock(a.provider).is_some()
        && a.source != AccountSource::Manual
        && (native_agy(a)
            || a.credentials
                .as_ref()
                .and_then(|c| c.access_token.as_deref())
                .is_some_and(|s| !s.is_empty()))
}
pub fn status(p: ProviderKind, accounts: &[AccountRecord]) -> Result<Value, String> {
    let selected = selection(p)?;
    let visible: Vec<_> = accounts
        .iter()
        .filter(|a| a.provider == p && eligible(a) && crate::models::listed_login(a, accounts))
        .collect();
    let ids: Vec<_> = visible.iter().map(|a| &a.id).collect();
    let current = match &selected {
        Some(id) => accounts.iter().find(|a| a.provider == p && &a.id == id),
        None => accounts.iter().find(|a| a.provider == p && native_agy(a)),
    };
    // Report the canonical card only for a verified match. An unidentified CLI
    // must never mark a different login as active just because it is the only one.
    let active = current
        .and_then(|a| {
            visible
                .iter()
                .find(|v| v.id == a.id || crate::models::same_login(a, v))
        })
        .map(|a| &a.id);
    Ok(json!({"active":active,"eligible":ids,"customized":selected.is_some()}))
}
pub async fn choose(p: ProviderKind, id: Option<&str>) -> Result<(), String> {
    let _write = lock(p).ok_or("quota_account_unavailable")?.write().await;
    if let Some(id) = id
        && !runs_on_cli_login(p, id).await
    {
        credential(p, id).await?;
    }
    let dir = root().ok_or("quota_account_unavailable")?;
    let live: Vec<_> = owned::list()
        .into_iter()
        .filter(|r| r.provider == p && r.state.live())
        .collect();
    if live.iter().any(|r| {
        r.state != owned::registry::State::Idle
            || !owned::owned_idle(p, &r.session_id)
            || crate::approvals::waiting(name(p), &r.session_id)
    }) {
        return Err("quota_account_busy".into());
    }
    for r in live {
        owned::release_for_switch(p, &r.session_id).await?;
    }
    write_private(
        &path(&dir, p),
        &serde_json::to_vec(&id).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
fn source() -> Option<(Arc<Store>, reqwest::Client)> {
    SOURCE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|s| Some((s.store.upgrade()?, s.http.clone())))
}
async fn claude_account(store: &Store, id: &str) -> Option<AccountRecord> {
    let accounts = store.snapshot().await.accounts;
    accounts
        .into_iter()
        .find(|a| a.provider == ProviderKind::Claude && a.id == id && eligible(a))
}
/// Whether the account is the one Claude Code is signed in to itself. A run on it needs
/// no token from here: Claude Code renews its own login, also in the middle of a turn,
/// which a process that was handed an access token cannot.
async fn runs_on_cli_login(p: ProviderKind, id: &str) -> bool {
    if p != ProviderKind::Claude {
        return false;
    }
    let Some((store, http)) = source() else {
        return false;
    };
    match claude_account(&store, id).await {
        Some(account) => claude::is_default_login(&http, &account).await,
        None => false,
    }
}
/// A process that runs on Claude Code's own login because it was the chosen account
/// (`Login::cli`) follows that login: whether it is still of the chosen account.
pub async fn still_cli_login(id: &str) -> bool {
    let Some((store, _)) = source() else {
        return true;
    };
    match claude_account(&store, id).await {
        Some(account) => tokio::task::spawn_blocking(move || claude::names_default_login(&account))
            .await
            .unwrap_or(true),
        None => false,
    }
}
async fn credential(p: ProviderKind, id: &str) -> Result<AccountRecord, String> {
    let (store, http) = source().ok_or("quota_account_unavailable")?;
    let lock = crate::server::account_sync_lock(id);
    let _guard = lock.lock().await;
    let read = || async {
        store
            .snapshot()
            .await
            .accounts
            .into_iter()
            .find(|a| a.provider == p && a.id == id && eligible(a))
            .ok_or("quota_account_unavailable")
    };
    let mut account = read().await?;
    if native_agy(&account) {
        return Ok(account);
    }
    let now = Utc::now().timestamp();
    let needed = needs_new_token(&account, now);
    // Claude Code renews its own login at any time, which can end the token read before.
    let shared = p == ProviderKind::Claude && account.source == AccountSource::LocalAuto;
    if needed || shared || wants_new_token(&account, now) {
        let before = account.clone();
        if account.source != AccountSource::OAuth {
            // A local Claude Code login: the CLI may have saved a newer token since.
            if p != ProviderKind::Claude {
                return if needed {
                    Err("quota_account_reconnect".into())
                } else {
                    Ok(account)
                };
            }
            let later_than = expires_at(&account).filter(|_| !needed);
            if claude::reread_local(&http, &mut account, later_than)
                .await
                .is_err()
            {
                // Not renewed by Claude Code yet: the current token still works.
                return if needed {
                    Err("quota_account_reconnect".into())
                } else {
                    Ok(before)
                };
            }
            crate::server::save_account_refresh(&store, &before, account).await?;
            clear_rejected(id);
            return Ok(read().await?);
        }
        let refreshed = match p {
            ProviderKind::Claude => claude::refresh_oauth_token(&http, &mut account).await,
            ProviderKind::Antigravity => {
                antigravity::refresh_google_token(&http, &mut account).await
            }
            _ => return Err("quota_account_unavailable".into()),
        };
        if let Err(error) = &refreshed {
            if needed && crate::providers::auth_failure(error) {
                mark_rejected(id);
            }
            // Renewed early only: the current token still works.
            return if needed {
                Err("quota_account_reconnect".into())
            } else {
                Ok(before)
            };
        }
        crate::server::save_account_refresh(&store, &before, account).await?;
        clear_rejected(id);
        account = read().await?;
    }
    Ok(account)
}
/// Whether the selected login now has a token that expires later than `than` (the
/// expiry of the token a running process was started with). It renews the stored
/// token first when that one is near its expiry, and looks for a newer one that Claude
/// Code saved.
pub async fn newer_login(p: ProviderKind, than: i64) -> bool {
    let Ok(Some(id)) = selection(p) else {
        return false;
    };
    credential(p, &id)
        .await
        .ok()
        .and_then(|a| expires_at(&a))
        .is_some_and(|e| e > than)
}
/// `newer_login` for a message that waits: while the token in use has time left, an
/// answer that takes longer than a quota refresh and a lookup do counts as no. The look
/// goes on by itself.
pub async fn newer_login_soon(p: ProviderKind, than: i64) -> bool {
    if than < Utc::now().timestamp() + RENEW_BEFORE {
        return newer_login(p, than).await;
    }
    let look = tokio::spawn(newer_login(p, than));
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(8), look).await,
        Ok(Ok(true))
    )
}
/// Where the login of an Antigravity account is laid out for its sessions.
fn agy_home(root: &Path, id: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    root.join(format!("agy-{:x}", Sha256::digest(id)))
}
/// Remove the copy of a deleted account's login.
pub fn forget(id: &str) {
    if let Some(root) = root() {
        let cli = agy_home(&root, id).join(".gemini/antigravity-cli");
        crate::store::remove_login_copy(&cli.join("antigravity-oauth-token"));
    }
}
/// What would make Claude Code run on something else than the chosen account.
const CLAUDE_OVERRIDES: [&str; 7] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
];
pub async fn configure(cmd: &mut tokio::process::Command, p: ProviderKind) -> Result<(), String> {
    configure_login(cmd, p).await.map(|_| ())
}
/// The login a process was started with.
#[derive(Default)]
pub struct Login {
    /// It got an access token, which expires then.
    pub expires: Option<i64>,
    /// It runs on Claude Code's own login, which is of this chosen account.
    pub cli: Option<String>,
}
/// `configure`, and which login the process got.
pub async fn configure_login(
    cmd: &mut tokio::process::Command,
    p: ProviderKind,
) -> Result<Login, String> {
    let Some(id) = selection(p)? else {
        return Ok(Login::default());
    };
    // A profile's folder holds a login of its own.
    let own_folder = cmd
        .as_std()
        .get_envs()
        .any(|(k, v)| k == "CLAUDE_CONFIG_DIR" && v.is_some());
    if !own_folder && runs_on_cli_login(p, &id).await {
        for k in CLAUDE_OVERRIDES {
            cmd.env_remove(k);
        }
        cmd.env_remove("CLAUDE_CODE_OAUTH_TOKEN");
        clear_rejected(&id);
        return Ok(Login {
            expires: None,
            cli: Some(id),
        });
    }
    let account = credential(p, &id).await?;
    if native_agy(&account) {
        return Ok(Login::default());
    }
    let c = account.credentials.ok_or("quota_account_unavailable")?;
    let token = c.access_token.ok_or("quota_account_unavailable")?;
    if p == ProviderKind::Claude {
        for k in CLAUDE_OVERRIDES {
            cmd.env_remove(k);
        }
        cmd.env("CLAUDE_CODE_OAUTH_TOKEN", token);
        return Ok(Login {
            expires: c.expires_at,
            cli: None,
        });
    }
    let dir = agy_home(&root().ok_or("quota_account_unavailable")?, &id);
    let native = dirs::home_dir()
        .ok_or("Missing home directory")?
        .join(".gemini");
    let gemini = dir.join(".gemini");
    let cli = gemini.join("antigravity-cli");
    create_private_dir(&cli).map_err(|e| e.to_string())?;
    for sub in ["conversations", "brain", "annotations"] {
        let source = native.join("antigravity-cli").join(sub);
        if !source.is_dir() {
            create_private_dir(&source).map_err(|e| e.to_string())?;
        }
        crate::gpt_accounts::link(&source, &cli.join(sub), true)?;
    }
    for sub in ["settings.json", "GEMINI.md", "skills", "mcp_config.json"] {
        let src = native.join("antigravity-cli").join(sub);
        if src.exists() {
            crate::gpt_accounts::link(&src, &cli.join(sub), src.is_dir())?;
        }
    }
    share_agy_config(&native, &gemini)?;
    let expiry = c
        .expires_at
        .and_then(|e| Utc.timestamp_opt(e, 0).single())
        .unwrap_or_else(|| Utc::now() + chrono::Duration::minutes(50));
    // With the refresh token agy renews the login itself, so a session longer than
    // one access token does not lose its sign-in halfway.
    let mut token_json =
        json!({"token_type":"Bearer","access_token":token,"expiry":expiry.to_rfc3339()});
    if let Some(rt) = c.refresh_token.as_deref().filter(|s| !s.is_empty()) {
        token_json["refresh_token"] = json!(rt);
    }
    let auth = json!({"auth_method":"consumer","token":token_json});
    write_private(
        &cli.join("antigravity-oauth-token"),
        &serde_json::to_vec(&auth).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    for k in [
        "AGY_ADC_AUTH",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GOOGLE_GEMINI_BASE_URL",
        "ANTIGRAVITY_APP_DATA_DIR",
        "ANTIGRAVITY_CONFIG_REL_DIR",
        "ANTIGRAVITY_CREDENTIAL_SCOPE",
    ] {
        cmd.env_remove(k);
    }
    keep_user_home_tools(cmd, &dir);
    cmd.env("HOME", &dir)
        .env("USERPROFILE", &dir)
        .env("GEMINI_HOME", &gemini)
        .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1");
    Ok(Login::default())
}

/// agy reads the user's own setup from `~/.gemini/config` (skills, MCP servers,
/// plugins, rules, hooks, workflows, permission settings in `config.json`) and the
/// global rules beside it (`~/.gemini/GEMINI.md`, `AGENTS.md`). A selected login's
/// home shares them, so a session on another account keeps the same tools.
fn share_agy_config(native: &Path, gemini: &Path) -> Result<(), String> {
    let config = native.join("config");
    if config.is_dir() {
        let dest = gemini.join("config");
        // A home made before sharing can hold a config agy created for itself.
        if std::fs::symlink_metadata(&dest).is_ok_and(|m| m.file_type().is_dir()) {
            let aside = gemini.join(format!("config.local-{}", uuid::Uuid::new_v4().simple()));
            std::fs::rename(&dest, &aside).map_err(|e| e.to_string())?;
        }
        crate::gpt_accounts::link(&config, &dest, true)?;
    }
    for name in ["GEMINI.md", "AGENTS.md"] {
        let src = native.join(name);
        let dest = gemini.join(name);
        if src.is_file() && std::fs::symlink_metadata(&dest).is_err() {
            crate::gpt_accounts::link(&src, &dest, false)?;
        }
    }
    Ok(())
}

/// agy runs with a separate home so it picks the selected login. The tools it starts
/// (git, npm, cargo, ssh) still need the user's own settings and keys from the real
/// home: point them there, and share the files they look up only under `~`.
fn keep_user_home_tools(cmd: &mut tokio::process::Command, fake_home: &Path) {
    let Some(real) = dirs::home_dir() else { return };
    let set_if_unset = |cmd: &mut tokio::process::Command, key: &str, path: PathBuf| {
        if std::env::var_os(key).is_none() && path.exists() {
            cmd.env(key, path);
        }
    };
    set_if_unset(cmd, "GIT_CONFIG_GLOBAL", real.join(".gitconfig"));
    set_if_unset(cmd, "NPM_CONFIG_USERCONFIG", real.join(".npmrc"));
    set_if_unset(cmd, "CARGO_HOME", real.join(".cargo"));
    set_if_unset(cmd, "RUSTUP_HOME", real.join(".rustup"));
    for (name, directory) in [(".ssh", true), (".git-credentials", false)] {
        let source = real.join(name);
        let dest = fake_home.join(name);
        if source.exists() && !dest.exists() {
            let _ = crate::gpt_accounts::link(&source, &dest, directory);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RENEW_BEFORE, clear_rejected, mark_rejected, needs_new_token, share_agy_config,
        wants_new_token,
    };
    use crate::models::AccountRecord;
    use std::fs;

    #[test]
    fn a_rejected_login_gets_a_new_token_before_its_expiry() {
        let id = format!("claude-local-account-{}", uuid::Uuid::new_v4());
        let now = 1_000_000;
        let account = |expires_at: i64| -> AccountRecord {
            serde_json::from_value(serde_json::json!({
                "id": id, "label": "x", "provider": "claude", "source": "local_auto",
                "enabled": true,
                "credentials": {"access_token": "t", "expires_at": expires_at},
            }))
            .unwrap()
        };
        assert!(!needs_new_token(&account(now + 3600), now));
        assert!(needs_new_token(&account(now + 30), now), "near its expiry");
        mark_rejected(&id);
        mark_rejected(&id);
        assert!(
            needs_new_token(&account(now + 3600), now),
            "revoked, not expired"
        );
        clear_rejected(&id);
        assert!(!needs_new_token(&account(now + 3600), now));
    }

    #[test]
    fn a_login_near_its_expiry_is_renewed_early_but_still_used() {
        let now = 1_000_000;
        let account = |expires_at: i64| -> AccountRecord {
            serde_json::from_value(serde_json::json!({
                "id": "claude-local-account-early", "label": "x", "provider": "claude",
                "source": "local_auto", "enabled": true,
                "credentials": {"access_token": "t", "expires_at": expires_at},
            }))
            .unwrap()
        };
        let soon = account(now + RENEW_BEFORE - 60);
        assert!(wants_new_token(&soon, now), "a newer token is looked for");
        assert!(!needs_new_token(&soon, now), "the current one still works");
        assert!(!wants_new_token(&account(now + RENEW_BEFORE + 60), now));
    }

    /// Tracking is about the quota: the account chosen to run on works without it.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_chosen_account_runs_while_it_is_not_tracked() {
        if crate::keep_awake::run_isolated() {
            return;
        }
        use crate::models::ProviderKind::Claude;
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::store::Store::load_from(dir.path()));
        super::init(dir.path(), &store, &reqwest::Client::new());
        let account: AccountRecord = serde_json::from_value(serde_json::json!({
            "id": "claude-untracked", "label": "x", "provider": "claude", "source": "o_auth",
            "enabled": false, "credentials": {"access_token": "fixture"},
        }))
        .unwrap();
        store.upsert_account(account).await.unwrap();
        super::choose(Claude, Some("claude-untracked"))
            .await
            .unwrap();
        let status = super::status(Claude, &store.snapshot().await.accounts).unwrap();
        assert_eq!(status["active"], "claude-untracked");
        let mut cmd = tokio::process::Command::new("unused");
        super::configure(&mut cmd, Claude).await.unwrap();
        let token = cmd
            .as_std()
            .get_envs()
            .find(|(k, _)| *k == "CLAUDE_CODE_OAUTH_TOKEN")
            .and_then(|(_, v)| v);
        assert_eq!(token, Some("fixture".as_ref()));
    }

    /// Signing in again to an account whose login SeeAgents keeps itself.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_sign_in_renews_a_refused_account_in_place() {
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        use crate::models::ProviderKind::Claude;
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::store::Store::load_from(dir.path()));
        super::init(dir.path(), &store, &reqwest::Client::new());
        let now = chrono::Utc::now().timestamp();
        // Each account is a person of its own; `extra` is what is known about its login.
        let kept = |id: &str, extra: serde_json::Value| -> AccountRecord {
            let mut account = json!({
                "id": id, "label": "Work", "provider": "claude", "source": "o_auth",
                "enabled": false, "email": format!("{id}@example.invalid"),
                "native_app_note": "my note", "billing": {"monthly_cost": 20.0},
                "credentials": {"access_token": "old", "refresh_token": "r",
                    "external_account_id": id, "expires_at": now + 3600},
            });
            for (key, value) in extra.as_object().unwrap() {
                account[key] = value.clone();
            }
            serde_json::from_value(account).unwrap()
        };
        let signed_in = |id: &str| -> AccountRecord {
            serde_json::from_value(json!({
                "id": format!("claude-local-account-{id}"), "label": "found", "provider": "claude",
                "source": "local_auto", "enabled": true, "email": format!("{id}@example.invalid"),
                "credentials": {"access_token": "new", "external_account_id": id,
                    "expires_at": now + 7200},
            }))
            .unwrap()
        };
        let saved = async |id: &str| {
            let accounts = store.snapshot().await.accounts;
            accounts.into_iter().find(|a| a.id == id).unwrap()
        };
        let token = |a: &AccountRecord| a.credentials.clone().unwrap().access_token.unwrap();

        let refused = json!({"last_error": "token refresh rejected (HTTP 401 Unauthorized)",
            "failed_sync_started_at": chrono::Utc::now()});
        let ended = json!({"credentials": {"access_token": "old", "expires_at": 1,
            "external_account_id": "ended"}});
        for (id, extra) in [
            ("refused", refused.clone()),
            ("borrowed", json!({"needs_reconnect": true})),
            ("ended", ended),
            ("rejected", json!({})),
        ] {
            let old = kept(id, extra);
            store.upsert_account(old.clone()).await.unwrap();
            if id == "rejected" {
                super::choose(Claude, Some(id)).await.unwrap();
                super::login_rejected(Claude);
            }
            // Not by a search, asked for or not.
            store.merge_found_account(signed_in(id)).await.unwrap();
            store.merge_discovered_account(signed_in(id)).await.unwrap();
            assert_eq!(token(&saved(id).await), "old", "{id}");

            let merged = store.merge_signed_in_account(signed_in(id)).await;
            assert_eq!(merged.unwrap(), Some(false), "{id}");
            let new = saved(id).await;
            assert_eq!(token(&new), "new", "{id}");
            assert!(new.last_error.is_none() && !new.needs_reconnect, "{id}");
            assert_eq!(
                (&new.label, &new.native_app_note, new.billing.monthly_cost),
                (&old.label, &old.native_app_note, Some(20.0))
            );
            assert!(!new.enabled, "{id}");
            // The same login found again is no other account.
            let again = store.merge_discovered_account(signed_in(id)).await;
            assert_eq!(again.unwrap(), None, "{id}");
        }
        assert_eq!(store.snapshot().await.accounts.len(), 4);

        // The choice in Account limits stays, and runs on the new login.
        assert_eq!(
            super::selection(Claude).unwrap().as_deref(),
            Some("rejected")
        );
        let mut cmd = tokio::process::Command::new("unused");
        super::configure(&mut cmd, Claude).await.unwrap();
        let used = cmd
            .as_std()
            .get_envs()
            .find(|(k, _)| *k == "CLAUDE_CODE_OAUTH_TOKEN");
        assert_eq!(used.and_then(|(_, v)| v), Some("new".as_ref()));

        // One that works, or only has to be refreshed, and a refused one of someone else.
        let busy = json!({"last_error": "Claude API HTTP 529"});
        store.upsert_account(kept("works", busy)).await.unwrap();
        let mut due = kept("due", json!({}));
        due.credentials.as_mut().unwrap().expires_at = Some(1);
        store.upsert_account(due).await.unwrap();
        for id in ["works", "due"] {
            let merged = store.merge_signed_in_account(signed_in(id)).await;
            assert_eq!(merged.unwrap(), None, "{id}");
            assert_eq!(token(&saved(id).await), "old", "{id}");
        }
        store.upsert_account(kept("else", refused)).await.unwrap();
        let mut namesake = signed_in("namesake");
        namesake.email = Some("else@example.invalid".into());
        namesake.label = "Work".into();
        let merged = store.merge_signed_in_account(namesake).await;
        assert_eq!(merged.unwrap(), Some(true));
        assert_eq!(token(&saved("else").await), "old");
        // A new login the provider refuses as well is no better.
        let mut bad = signed_in("else");
        bad.last_error = Some("Claude API HTTP 401 Unauthorized".into());
        store.merge_signed_in_account(bad).await.unwrap();
        assert_eq!(token(&saved("else").await), "old");
    }

    #[test]
    fn a_selected_agy_login_keeps_the_users_skills_mcp_and_rules() {
        let root = std::env::temp_dir().join(format!("seeagents-agy-{}", uuid::Uuid::new_v4()));
        let (native, gemini) = (root.join("native"), root.join("fake/.gemini"));
        fs::create_dir_all(native.join("config/skills/review")).unwrap();
        fs::write(native.join("config/mcp_config.json"), "{}").unwrap();
        fs::write(native.join("GEMINI.md"), "rules").unwrap();
        // agy made its own empty config in a home created before sharing.
        fs::create_dir_all(gemini.join("config")).unwrap();
        for _ in 0..2 {
            share_agy_config(&native, &gemini).unwrap();
        }
        assert!(gemini.join("config/skills/review").is_dir());
        assert!(gemini.join("config/mcp_config.json").is_file());
        assert_eq!(
            fs::read_to_string(gemini.join("GEMINI.md")).unwrap(),
            "rules"
        );
        assert!(!gemini.join("AGENTS.md").exists());
        // The earlier folder is set aside, not deleted.
        let aside = fs::read_dir(&gemini)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("config.local-"))
            .count();
        assert_eq!(aside, 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
