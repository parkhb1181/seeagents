use crate::models::{AccountRecord, NotificationSettings, PersistedStore, PromoEvent};
use crate::settings::{self, FieldError, Settings};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{OwnedRwLockWriteGuard, RwLock};

pub struct Store {
    path: PathBuf,
    data: Arc<RwLock<PersistedStore>>,
    load_error: Option<String>,
    server_lease: Option<Arc<crate::server::DataDirLease>>,
}

/// A failed, skipped or superseded search cannot date or replace cached limits.
fn keep_last_reading(account: &mut AccountRecord, known: &AccountRecord) {
    let stale = account.older_quota_than(known);
    account.last_synced_at = known.last_synced_at;
    if stale || account.last_error.is_none() {
        account.last_error.clone_from(&known.last_error);
        account.failed_sync_started_at = known.failed_sync_started_at;
    }
    account.windows.clone_from(&known.windows);
    if stale || account.extra_credits_balance.is_none() {
        account.extra_credits_balance = known.extra_credits_balance;
    }
    if stale || account.api_banked_resets.is_empty() {
        account
            .api_banked_resets
            .clone_from(&known.api_banked_resets);
    }
    if stale || account.profile_stats.is_none() {
        account.profile_stats.clone_from(&known.profile_stats);
    }
}

fn preserve_discovered_fields(account: &mut AccountRecord, previous: &AccountRecord) {
    account.enabled = previous.enabled;
    account.billing = previous.billing.clone();
    account.manual_banked_resets = previous.manual_banked_resets.clone();
    // Tags and a plan the user set (PATCH) outlive the defaults a rediscovery brings;
    // a plan the provider reports still wins.
    account.task_tags = previous.task_tags.clone();
    if account.plan.is_none() {
        account.plan = previous.plan.clone();
    }
    if !previous.label.is_empty() && !crate::providers::is_placeholder_label(&previous.label) {
        account.label = previous.label.clone();
    }
    if previous.native_app_note.is_some() {
        account.native_app_note = previous.native_app_note.clone();
    }
    let stale = account.older_quota_than(previous);
    keep_longer_login(account, previous, stale);
    if account.last_error.is_some()
        || account.last_synced_at.is_none()
        || account.last_synced_at < previous.last_synced_at
    {
        keep_last_reading(account, previous);
    } else if previous.failed_sync_started_at > account.last_synced_at
        && !other_email(account, previous)
    {
        account.last_error.clone_from(&previous.last_error);
        account.failed_sync_started_at = previous.failed_sync_started_at;
    }
}

/// `agy` always has the same id, whoever is signed in.
fn other_email(a: &AccountRecord, b: &AccountRecord) -> bool {
    matches!((&a.email, &b.email), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b))
}

/// A late search can still carry the login used before. Only readings tell which came
/// first: the saved login keeps failing once someone else signs in.
fn late_other_login(account: &AccountRecord, saved: &AccountRecord) -> bool {
    other_email(account, saved) && account.last_synced_at < saved.last_synced_at
}

/// A late search needs evidence of a longer-lived login to replace the saved one.
/// Otherwise only Claude is compared: another folder can hold an older token of the same
/// login, while the other providers have one place that always holds the current one.
fn keep_longer_login(account: &mut AccountRecord, previous: &AccountRecord, stale: bool) {
    let expires = |a: &AccountRecord| a.credentials.as_ref().and_then(|c| c.expires_at);
    let keep = if stale {
        previous.credentials.is_some() && expires(account) <= expires(previous)
    } else {
        // A token with no expiry can replace an expired one.
        account.provider == crate::models::ProviderKind::Claude
            && expires(previous).is_some_and(|old| {
                old > expires(account).unwrap_or_else(|| chrono::Utc::now().timestamp())
            })
    };
    if keep {
        account.credentials.clone_from(&previous.credentials);
    }
}

fn legacy_local_login(old: &AccountRecord, new: &AccountRecord) -> bool {
    use crate::models::{AccountSource, ProviderKind};
    if old.source != AccountSource::LocalAuto
        || new.source != old.source
        || old.provider != new.provider
    {
        return false;
    }
    match new.provider {
        ProviderKind::Claude
            if old.id.starts_with("claude-local-")
                && !old.id.starts_with("claude-local-account-")
                && new.id.starts_with("claude-local-account-") =>
        {
            old.credentials
                .as_ref()
                .and_then(|c| c.external_account_id.as_deref())
                .zip(
                    new.credentials
                        .as_ref()
                        .and_then(|c| c.external_account_id.as_deref()),
                )
                .is_some_and(|(a, b)| !a.is_empty() && a == b)
        }
        ProviderKind::Antigravity
            if old.id.starts_with("antigravity-local-")
                && new.id.starts_with("antigravity-rpc-") =>
        {
            old.email
                .as_deref()
                .zip(new.email.as_deref())
                .is_some_and(|(a, b)| {
                    !a.trim().is_empty() && a.trim().eq_ignore_ascii_case(b.trim())
                })
        }
        _ => false,
    }
}

/// Only the fields supplied in a notifications PATCH are changed.
#[derive(serde::Deserialize)]
pub struct NotificationPatch {
    enabled: Option<bool>,
    banked_expiry_24h: Option<bool>,
    renewal_d3: Option<bool>,
    codex_reset_signal: Option<bool>,
    session_recovery: Option<bool>,
}

impl NotificationPatch {
    fn apply(self, settings: &mut NotificationSettings) {
        if let Some(value) = self.enabled {
            settings.enabled = value;
        }
        if let Some(value) = self.banked_expiry_24h {
            settings.banked_expiry_24h = value;
        }
        if let Some(value) = self.renewal_d3 {
            settings.renewal_d3 = value;
        }
        if let Some(value) = self.codex_reset_signal {
            settings.codex_reset_signal = value;
        }
        if let Some(value) = self.session_recovery {
            settings.session_recovery = value;
        }
    }
}

/// Why a settings update was not applied.
#[derive(Debug)]
pub enum SettingsUpdateError {
    /// The patch is not acceptable (HTTP 400).
    Invalid(FieldError),
    /// The patch was fine but could not be saved (HTTP 500).
    Storage(String),
}

/// Where SeeAgents keeps its data: `SEEAGENTS_DATA_DIR` when set, otherwise
/// `<OS config dir>/seeagents` (`%APPDATA%\seeagents`, `~/Library/Application Support/seeagents`).
pub fn default_data_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("SEEAGENTS_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("seeagents")
}

/// One-time migration from the stores of the projects SeeAgents grew out of
/// (nocap, and nocap's own predecessor token-radar). The old file is copied, never
/// moved or modified, and an existing SeeAgents store is never overwritten.
fn migrate_legacy_store(config_base: &std::path::Path, target: &std::path::Path) -> bool {
    if !matches!(std::fs::symlink_metadata(target), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        return false;
    }
    for legacy_dir in ["nocap", "token-radar"] {
        let legacy = config_base.join(legacy_dir).join("store.json");
        // Read and re-create owner-only (a plain copy would keep the old file's mode).
        if let Ok(bytes) = std::fs::read(&legacy)
            && write_private(target, &bytes).is_ok()
        {
            return true;
        }
    }
    false
}

/// Read `store.json`. A file that exists but cannot be parsed is copied aside first,
/// so the next save can not silently destroy the accounts it held.
fn read_store(path: &Path) -> io::Result<PersistedStore> {
    let Some(raw) = read_optional(path)? else {
        return Ok(PersistedStore {
            sync_times_corrected: true,
            ..Default::default()
        });
    };
    let mut store = match serde_json::from_slice(&raw) {
        Ok(data) => data,
        Err(_) => {
            back_up_corrupt(path, &raw)?;
            salvage_store(&raw)
        }
    };
    keep_phones_out(&mut store.settings);
    // Older versions dated cached readings with the latest failed attempt.
    // Persist this correction with the next ordinary save.
    if !store.sync_times_corrected {
        for account in &mut store.accounts {
            if account.last_error.is_some() {
                account.last_synced_at = None;
            }
        }
        store.sync_times_corrected = true;
    }
    Ok(store)
}

/// Settings that could not be read. Local session mode may have been on, and paired
/// phones are remembered elsewhere: they must not see more than before.
fn unread_settings() -> serde_json::Value {
    serde_json::json!({ "privacy": { "localSessionsOnly": true } })
}

/// The same for settings of which only the privacy part is damaged.
fn keep_phones_out(settings: &mut serde_json::Value) {
    let damaged = match settings {
        serde_json::Value::Null => false,
        serde_json::Value::Object(map) => match map.get("privacy") {
            None => false,
            Some(serde_json::Value::Object(privacy)) => privacy
                .get("localSessionsOnly")
                .is_some_and(|v| !v.is_boolean()),
            Some(_) => true,
        },
        _ => true,
    };
    if !damaged {
        return;
    }
    if let Some(privacy) = settings
        .get_mut("privacy")
        .and_then(serde_json::Value::as_object_mut)
    {
        privacy.insert("localSessionsOnly".into(), true.into());
    } else if let Some(map) = settings.as_object_mut() {
        map.insert("privacy".into(), unread_settings()["privacy"].take());
    } else {
        *settings = unread_settings();
    }
}

/// Keep every part of a damaged store that still parses: one malformed account (or
/// field) must not reset the others to defaults on the next save.
fn salvage_store(raw: &[u8]) -> PersistedStore {
    let mut store = PersistedStore::default();
    let Ok(serde_json::Value::Object(map)) = serde_json::from_slice(raw) else {
        store.settings = unread_settings();
        return store;
    };
    for (key, value) in map {
        match key.as_str() {
            "accounts" => {
                store.accounts = readable_items(value, "accounts");
                continue;
            }
            "removed_logins" => {
                store.removed_logins = readable_items(value, "removed logins");
                continue;
            }
            _ => {}
        }
        let Ok(part) = serde_json::from_value::<PersistedStore>(serde_json::json!({ &key: value }))
        else {
            continue;
        };
        match key.as_str() {
            "sync_times_corrected" => store.sync_times_corrected = part.sync_times_corrected,
            "account_profiles" => store.account_profiles = part.account_profiles,
            "promo_events" => store.promo_events = part.promo_events,
            "notifications" => store.notifications = part.notifications,
            "settings" => store.settings = part.settings,
            _ => {}
        }
    }
    store
}

/// The items of a damaged list that still parse.
fn readable_items<T: serde::de::DeserializeOwned>(
    value: serde_json::Value,
    what: &'static str,
) -> Vec<T> {
    let serde_json::Value::Array(items) = value else {
        return Vec::new();
    };
    let total = items.len();
    let kept: Vec<T> = items
        .into_iter()
        .filter_map(|item| serde_json::from_value(item).ok())
        .collect();
    if kept.len() < total {
        tracing::warn!(
            what,
            skipped = total - kept.len(),
            "unreadable stored items skipped"
        );
    }
    kept
}

pub(crate) fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The backup is named after its content: loading the same damaged file again (a
/// read-only command run many times) keeps one copy, not one per run.
pub(crate) fn back_up_corrupt(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use sha2::{Digest, Sha256};
    let digest: String = Sha256::digest(bytes)
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect();
    let backup = path.with_extension(format!("json.corrupt-{digest}"));
    if std::fs::symlink_metadata(&backup).is_ok_and(|m| m.is_file()) {
        return Ok(());
    }
    write_private(&backup, bytes)?;
    tracing::warn!("invalid stored JSON preserved in a private backup");
    Ok(())
}

/// Write `bytes` to `path` atomically, readable by the owner only from the first byte:
/// a fresh, unpredictable temporary file is created exclusively with mode 0600
/// (never an existing file or symlink), written, synced and renamed over `path`.
/// The data directory itself is kept at 0700. Errors are returned, never ignored.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_private_dir(parent)?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = options.open(&tmp).and_then(|mut f| {
        #[cfg(windows)]
        crate::security::restrict_windows_acl(&tmp, false)?;
        f.write_all(bytes)?;
        f.sync_all()
    });
    let result = written.and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Delete the copy of a login made for sessions; none is fine.
pub(crate) fn remove_login_copy(path: &Path) {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(kind = ?e.kind(), "the login copy of a deleted account is still there");
        }
        _ => {}
    }
}

#[cfg(test)]
#[test]
fn a_login_copy_is_removed_once() {
    let file = std::env::temp_dir().join(format!("seeagents-copy-{}", uuid::Uuid::new_v4()));
    std::fs::write(&file, "x").unwrap();
    remove_login_copy(&file);
    remove_login_copy(&file);
    assert!(!file.exists());
}

/// `create_dir_all`, then owner-only (0700) on Unix. A failure to restrict is an error.
pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(windows)]
    crate::security::restrict_windows_acl(dir, true)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir)?.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

fn write_store(path: &Path, json: &str) -> Result<(), String> {
    write_private(path, json.as_bytes()).map_err(|e| e.to_string())
}

impl Store {
    /// The store in the default data directory (with the one-time legacy migration).
    pub fn load() -> Self {
        let dir = default_data_dir();
        let _ = create_private_dir(&dir);
        let path = dir.join("store.json");
        // Only the default location inherits a nocap store; an explicit data directory
        // (tests, portable installs) starts empty.
        let explicit = std::env::var_os("SEEAGENTS_DATA_DIR").is_some_and(|v| !v.is_empty());
        if !explicit && let Some(base) = dirs::config_dir() {
            migrate_legacy_store(&base, &path);
        }
        Self::open(path)
    }

    /// The store in an explicit directory (the desktop shell, tests). No legacy migration.
    pub fn load_from(dir: &Path) -> Self {
        let _ = create_private_dir(dir);
        Self::open(dir.join("store.json"))
    }

    fn open(path: PathBuf) -> Self {
        let read = || {
            #[cfg(windows)]
            if path.exists() {
                crate::security::restrict_windows_acl(&path, false)?;
            }
            read_store(&path)
        };
        let (data, load_error) = match read() {
            Ok(data) => (data, None),
            Err(error) => {
                tracing::error!(%error, "cannot safely load account store; writes are disabled");
                let store = PersistedStore {
                    settings: unread_settings(),
                    ..Default::default()
                };
                (store, Some(error.to_string()))
            }
        };
        Self {
            path,
            data: Arc::new(RwLock::new(data)),
            load_error,
            server_lease: None,
        }
    }

    pub(crate) fn with_server_lease(mut self, lease: Arc<crate::server::DataDirLease>) -> Self {
        self.server_lease = Some(lease);
        self
    }

    #[cfg(test)]
    pub fn store_path(&self) -> &PathBuf {
        &self.path
    }

    /// Keep the write lock through both the rename and the in-memory commit, even if
    /// the request awaiting this blocking job disconnects.
    async fn commit(
        &self,
        guard: OwnedRwLockWriteGuard<PersistedStore>,
        next: PersistedStore,
    ) -> Result<(), String> {
        self.commit_then(guard, next, || {}).await
    }

    /// `commit`, running `after` once the save landed and before the lock is released.
    async fn commit_then(
        &self,
        mut guard: OwnedRwLockWriteGuard<PersistedStore>,
        next: PersistedStore,
        after: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
        if let Some(error) = &self.load_error {
            return Err(error.clone());
        }
        let path = self.path.clone();
        let lease = self.server_lease.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            let json = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
            write_store(&path, &json)?;
            *guard = next;
            after();
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub async fn snapshot(&self) -> PersistedStore {
        self.data.read().await.clone()
    }

    pub async fn upsert_account(&self, account: AccountRecord) -> Result<AccountRecord, String> {
        self.merge_account(account, false, false)
            .await
            .map(|result| result.expect("ordinary upsert cannot skip an account").0)
    }

    /// Return whether a discovered account was inserted, or None for a duplicate login.
    pub async fn merge_discovered_account(
        &self,
        account: AccountRecord,
    ) -> Result<Option<bool>, String> {
        self.merge_account(account, true, false)
            .await
            .map(|result| result.map(|(_, added)| added))
    }

    /// `merge_discovered_account` for the login of a sign-in the user just finished. A
    /// Claude account with the same login that SeeAgents kept itself, and that is refused by
    /// now, goes on with the new one, which is Claude Code's to renew (`reread_local`).
    pub async fn merge_signed_in_account(
        &self,
        account: AccountRecord,
    ) -> Result<Option<bool>, String> {
        use crate::models::{AccountSource, ProviderKind, same_login};
        use crate::provider_login::{clear_rejected, login_refused};
        let works = !account.needs_reconnect
            && !account
                .last_error
                .as_deref()
                .is_some_and(crate::providers::auth_failure);
        let guard = self.data.clone().write_owned().await;
        let mut staged = guard.clone();
        let mut renewed = Vec::new();
        for old in staged.accounts.iter_mut().filter(|old| {
            works
                && old.provider == ProviderKind::Claude
                && old.source != AccountSource::Manual
                && !old.found_claude_login()
                && same_login(old, &account)
                && login_refused(old)
        }) {
            // Nothing of the refused login is kept.
            old.credentials = None;
            old.last_error = None;
            old.failed_sync_started_at = None;
            let mut new = account.clone();
            new.id.clone_from(&old.id);
            preserve_discovered_fields(&mut new, old);
            *old = new;
            renewed.push(old.id.clone());
        }
        if renewed.is_empty() {
            drop(guard);
            return self.merge_discovered_account(account).await;
        }
        staged.removed_logins.retain(|r| !r.matches(&account));
        self.commit_then(guard, staged, move || {
            renewed.iter().for_each(|id| clear_rejected(id));
        })
        .await?;
        Ok(Some(false))
    }

    /// `merge_discovered_account` for a search nobody asked for: an account the user
    /// removed, even while the search ran, stays removed (`None`).
    pub async fn merge_found_account(
        &self,
        account: AccountRecord,
    ) -> Result<Option<bool>, String> {
        self.merge_account(account, true, true)
            .await
            .map(|result| result.map(|(_, added)| added))
    }

    async fn merge_account(
        &self,
        mut account: AccountRecord,
        discovery: bool,
        unasked: bool,
    ) -> Result<Option<(AccountRecord, bool)>, String> {
        let guard = self.data.clone().write_owned().await;
        let mut staged = guard.clone();
        if discovery && account.provider == crate::models::ProviderKind::Codex {
            crate::providers::codex::resolve_account_id(&mut account, &staged.accounts);
        }
        // Before the ids are compared: another login of the same app may have this one's.
        if unasked && staged.removed_logins.iter().any(|r| r.matches(&account)) {
            return Ok(None);
        }
        let added;
        if let Some(existing) = staged.accounts.iter_mut().find(|a| a.id == account.id) {
            added = false;
            if discovery {
                if late_other_login(&account, existing) {
                    return Ok(None);
                }
                preserve_discovered_fields(&mut account, existing);
            } else if account.last_error.is_some() {
                keep_last_reading(&mut account, existing);
            }
            *existing = account.clone();
        } else if discovery && crate::models::is_duplicate_login(&account, &staged.accounts) {
            return Ok(None);
        } else if let Some(previous) = staged
            .accounts
            .iter_mut()
            .find(|old| legacy_local_login(old, &account))
        {
            // Retain the legacy id: profiles and existing sessions reference it.
            account.id = previous.id.clone();
            added = false;
            preserve_discovered_fields(&mut account, previous);
            *previous = account.clone();
        } else {
            added = true;
            staged.accounts.push(account.clone());
        }
        if !unasked {
            staged.removed_logins.retain(|r| !r.matches(&account));
        }
        self.commit(guard, staged).await?;
        Ok(Some((account, added)))
    }

    pub async fn update_account<F>(&self, id: &str, f: F) -> Result<Option<AccountRecord>, String>
    where
        F: FnOnce(&mut AccountRecord),
    {
        let guard = self.data.clone().write_owned().await;
        let mut staged = guard.clone();
        let updated = if let Some(acc) = staged.accounts.iter_mut().find(|a| a.id == id) {
            f(acc);
            Some(acc.clone())
        } else {
            None
        };
        if updated.is_some() {
            self.commit(guard, staged).await?;
        }
        Ok(updated)
    }

    /// `in_use`: accounts new sessions run on. One of those only goes when it is `id` itself.
    /// Returns every account that went, none when there is no `id`.
    pub async fn delete_account(&self, id: &str, in_use: &[String]) -> Result<Vec<String>, String> {
        let guard = self.data.clone().write_owned().await;
        let mut staged = guard.clone();
        let mut removed = Vec::new();
        if staged.accounts.iter().any(|a| a.id == id) {
            use crate::models::{RemovedLogin, is_duplicate_login, same_login};
            let shown = guard.accounts.iter().find(|a| a.id == id);
            staged.accounts.retain(|a| a.id != id);
            // The same login found on this computer was hidden behind this account: it goes
            // too, or it would take its place in the list at once. Only when it is known to be
            // the same one: an account that never told who it is may be another.
            let left = staged.accounts.clone();
            let hidden: Vec<_> = left
                .iter()
                .filter(|a| {
                    !is_duplicate_login(a, &left)
                        && is_duplicate_login(a, &guard.accounts)
                        && shown.is_some_and(|gone| same_login(a, gone))
                })
                .collect();
            // Two workspaces of one address: nothing says which of them this account was.
            let one = hidden
                .iter()
                .all(|a| hidden.iter().all(|b| a.id == b.id || same_login(a, b)));
            staged
                .accounts
                .retain(|a| !one || in_use.contains(&a.id) || !hidden.iter().any(|h| h.id == a.id));
            for gone in &guard.accounts {
                if staged.accounts.iter().any(|a| a.id == gone.id) {
                    continue;
                }
                let login = RemovedLogin::of(gone);
                staged.removed_logins.retain(|r| *r != login);
                staged.removed_logins.push(login);
                staged.account_profiles.remove(&gone.id);
                removed.push(gone.id.clone());
            }
            self.commit(guard, staged).await?;
        }
        Ok(removed)
    }

    /// Record only profile metadata; the CLI owns its login credentials.
    pub async fn set_account_profile(&self, id: &str, folder: String) -> Result<(), String> {
        let guard = self.data.clone().write_owned().await;
        let mut staged = guard.clone();
        if !staged.accounts.iter().any(|a| a.id == id) {
            return Err("Unknown account".into());
        }
        staged.account_profiles.insert(id.to_owned(), folder);
        self.commit(guard, staged).await
    }

    pub async fn add_promo_event(&self, event: PromoEvent) -> Result<PromoEvent, String> {
        let guard = self.data.clone().write_owned().await;
        let mut staged = guard.clone();
        staged.promo_events.push(event.clone());
        self.commit(guard, staged).await?;
        Ok(event)
    }

    pub async fn delete_promo_event(&self, id: &str) -> Result<bool, String> {
        let guard = self.data.clone().write_owned().await;
        let mut staged = guard.clone();
        let before = staged.promo_events.len();
        staged.promo_events.retain(|e| e.id != id);
        let removed = staged.promo_events.len() < before;
        if removed {
            self.commit(guard, staged).await?;
        }
        Ok(removed)
    }

    pub async fn update_notifications(
        &self,
        patch: NotificationPatch,
    ) -> Result<NotificationSettings, String> {
        let guard = self.data.clone().write_owned().await;
        let mut staged = guard.clone();
        patch.apply(&mut staged.notifications);
        let settings = staged.notifications.clone();
        self.commit(guard, staged).await?;
        Ok(settings)
    }

    /// The saved settings with defaults filled in (never fails).
    pub async fn settings(&self) -> Settings {
        settings::from_stored(&self.data.read().await.settings)
    }

    /// Whether the store says what phones may see; not in a new one, or one that lost it.
    pub async fn phone_scope_known(&self) -> bool {
        self.data
            .read()
            .await
            .settings
            .pointer("/privacy/localSessionsOnly")
            .is_some_and(serde_json::Value::is_boolean)
    }

    /// Deep-merge `patch` into the saved settings, validate, save. All or nothing.
    #[cfg(test)]
    pub async fn update_settings(
        &self,
        patch: &serde_json::Value,
    ) -> Result<Settings, SettingsUpdateError> {
        self.update_settings_then(patch, |_, _| {})
            .await
            .map(|(_, next)| next)
    }

    /// Go on with these settings though they could not be saved: the next save has them.
    pub async fn assume_settings(&self, settings: &Settings) {
        self.data.write().await.settings = settings.to_value();
    }

    /// Go on with the credentials a refresh of `before` brought though they could not be
    /// saved: the next save has them. An account that is gone, or has another login by
    /// now, stays as it is.
    pub(crate) async fn assume_credentials(
        &self,
        before: &AccountRecord,
        refreshed: AccountRecord,
    ) {
        let mut data = self.data.write().await;
        if let Some(account) = data.accounts.iter_mut().find(|a| a.id == before.id)
            && account.credentials == before.credentials
        {
            account.credentials = refreshed.credentials;
        }
    }

    /// `update_settings`, returning the settings it replaced and handing those and the saved
    /// ones to `apply` under the store lock, so concurrent patches apply in save order.
    pub async fn update_settings_then(
        &self,
        patch: &serde_json::Value,
        apply: impl FnOnce(&Settings, Settings) + Send + 'static,
    ) -> Result<(Settings, Settings), SettingsUpdateError> {
        let guard = self.data.clone().write_owned().await;
        let mut staged = guard.clone();
        let current = settings::from_stored(&guard.settings);
        let next = settings::apply_patch(&current, patch).map_err(SettingsUpdateError::Invalid)?;
        staged.settings = next.to_value();
        let (before, applied) = (current.clone(), next.clone());
        self.commit_then(guard, staged, move || apply(&before, applied))
            .await
            .map_err(SettingsUpdateError::Storage)?;
        Ok((current, next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("seeagents-store-{tag}-{}", uuid::Uuid::new_v4()))
    }

    #[tokio::test]
    async fn settings_that_could_not_be_saved_come_with_the_next_change() {
        let dir = temp_dir("assumed");
        let store = Store::load_from(&dir);
        let mut limited = store.settings().await;
        limited.privacy.local_sessions_only = true;
        store.assume_settings(&limited).await;
        store
            .update_settings(&json!({"phoneSessions": ["claude:a"]}))
            .await
            .unwrap();
        let saved = Store::load_from(&dir).settings().await;
        assert!(saved.privacy.local_sessions_only);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn rediscovery_preserves_only_a_verified_legacy_login() {
        let dir = temp_dir("account-identity");
        let store = Store::load_from(&dir);
        let make = |id: &str, uuid: &str, label: &str| {
            serde_json::from_value(json!({
                "id": id, "provider": "claude", "source": "local_auto", "label": label, "enabled": true,
                "credentials": {"external_account_id":uuid}
            }))
            .unwrap()
        };
        store
            .upsert_account(make("claude-local-default", "a", "Custom A"))
            .await
            .unwrap();
        let separate = store
            .upsert_account(make("claude-local-account-b", "b", "B"))
            .await
            .unwrap();
        assert_eq!(separate.label, "B");
        assert_eq!(
            store
                .merge_discovered_account(make("claude-local-account-a", "a", "A"))
                .await
                .unwrap(),
            Some(false)
        );
        assert_eq!(
            store
                .merge_discovered_account(make("claude-local-account-c", "c", "C"))
                .await
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            store
                .merge_discovered_account(make("claude-local-account-c", "c", "C"))
                .await
                .unwrap(),
            Some(false)
        );
        let same = store
            .snapshot()
            .await
            .accounts
            .into_iter()
            .find(|a| a.id == "claude-local-default")
            .unwrap();
        assert_eq!(
            (same.id.as_str(), same.label.as_str()),
            ("claude-local-default", "Custom A")
        );
        assert_eq!(store.snapshot().await.accounts.len(), 3);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn failed_sync_times_are_corrected_once_even_when_salvaged() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::load_from(dir.path());
        assert!(store.snapshot().await.sync_times_corrected);
        let path = store.store_path();
        assert!(!path.exists());
        let old = json!({"accounts": [
            {"id": "failed", "provider": "codex", "source": "o_auth", "label": "F",
             "enabled": true, "last_synced_at": "2026-12-09T10:00:00Z", "last_error": "HTTP 401"},
            {"id": "good", "provider": "codex", "source": "o_auth", "label": "G",
             "enabled": true, "last_synced_at": "2026-12-09T10:00:00Z"}
        ]});
        std::fs::write(path, old.to_string()).unwrap();
        let loaded = Store::load_from(dir.path());
        let data = loaded.snapshot().await;
        assert!(data.accounts[0].last_synced_at.is_none());
        assert!(data.accounts[0].last_error.is_some());
        let confirmed = data.accounts[1].last_synced_at;
        assert!(confirmed.is_some());
        assert_eq!(std::fs::read_to_string(path).unwrap(), old.to_string());

        loaded
            .update_account("failed", |a| a.last_synced_at = confirmed)
            .await
            .unwrap();
        let saved = Store::load_from(dir.path()).snapshot().await;
        assert_eq!(saved.accounts[0].last_synced_at, confirmed);
        for (mut damaged, expected) in [(old, None), (json!(saved), confirmed)] {
            damaged["notifications"] = json!("junk");
            std::fs::write(path, damaged.to_string()).unwrap();
            let salvaged = Store::load_from(dir.path()).snapshot().await;
            assert_eq!(salvaged.accounts[0].last_synced_at, expected);
        }
    }

    #[tokio::test]
    async fn quota_reading_offline_refreshes_keep_the_later_result_in_either_order() {
        let before: AccountRecord = serde_json::from_value(json!({
            "id": "fixture", "provider": "codex", "source": "o_auth", "label": "test", "enabled": true,
            "last_synced_at": "2026-12-09T10:00:00Z",
            "windows": [{"id": "w", "label": "Weekly", "remaining_percent": 80.0}]
        })).unwrap();
        let t1 = before.last_synced_at.unwrap() + chrono::Duration::minutes(1);
        let t2 = t1 + chrono::Duration::minutes(1);
        let mut early = before.clone();
        early.last_synced_at = Some(t1); // Same percentage as before.
        let mut failed = before.clone();
        failed.failed_sync_started_at = Some(t1);
        failed.last_error = Some("first".into());
        let mut late = before.clone();
        late.last_synced_at = Some(t2);
        late.windows[0].remaining_percent = Some(60.0);
        let mut later_failure = failed.clone();
        later_failure.failed_sync_started_at = Some(t2);
        later_failure.last_error = Some("second".into());

        // Read with another login, then with its own again; or the other way round.
        let mut borrowed = early.clone();
        borrowed.needs_reconnect = true;
        let mut late_borrowed = late.clone();
        late_borrowed.needs_reconnect = true;

        // Offline processes read the same base, then each reopens the file to save.
        for (older, newer) in [
            (&early, &late),
            (&failed, &late),
            (&failed, &later_failure),
            (&borrowed, &late),
            (&early, &late_borrowed),
            (&failed, &late_borrowed),
        ] {
            for order in [[older, newer], [newer, older]] {
                let dir = tempfile::tempdir().unwrap();
                let open = || Store::open(dir.path().join("fixture.json"));
                open().upsert_account(before.clone()).await.unwrap();
                for result in order {
                    crate::server::save_account_refresh(&open(), &before, result.clone())
                        .await
                        .unwrap();
                }
                let saved = open().snapshot().await.accounts.remove(0);
                assert_eq!(saved.last_synced_at, newer.last_synced_at);
                assert_eq!(
                    saved.windows[0].remaining_percent,
                    newer.windows[0].remaining_percent
                );
                assert_eq!(saved.last_error, newer.last_error);
                assert_eq!(saved.failed_sync_started_at, newer.failed_sync_started_at);
                assert_eq!(saved.needs_reconnect, newer.needs_reconnect);
            }
        }
    }

    #[tokio::test]
    async fn quota_reading_survives_a_later_failure_and_a_clock_set_back() {
        let before: AccountRecord = serde_json::from_value(json!({
            "id": "fixture", "provider": "codex", "source": "local_auto", "label": "test",
            "enabled": true, "email": "new@example.com", "last_synced_at": "2026-12-09T10:00:00Z",
            "windows": [{"id": "w", "label": "Weekly", "remaining_percent": 80.0}]
        }))
        .unwrap();
        let at = |minutes| {
            before
                .last_synced_at
                .map(|t| t + chrono::Duration::minutes(minutes))
        };
        let read = |minutes, left| {
            let mut a = before.clone();
            a.last_synced_at = at(minutes);
            a.windows[0].remaining_percent = Some(left);
            a
        };
        let failed = |minutes| {
            let mut a = before.clone();
            a.failed_sync_started_at = at(minutes);
            a.last_error = Some("failed".into());
            a
        };
        let dir = tempfile::tempdir().unwrap();
        // The account after `saves` were stored in that order, all begun from `before`.
        let after = async |saves: &[AccountRecord], discovered: Option<AccountRecord>| {
            let store = Store::open(dir.path().join(format!("{}.json", uuid::Uuid::new_v4())));
            store.upsert_account(before.clone()).await.unwrap();
            for result in saves {
                crate::server::save_account_refresh(&store, &before, result.clone())
                    .await
                    .unwrap();
            }
            if let Some(found) = discovered {
                store.merge_discovered_account(found).await.unwrap();
            }
            store.snapshot().await.accounts.remove(0)
        };
        let left = |a: &AccountRecord| a.windows[0].remaining_percent;

        // A reading at 1 and a failure at 2 both count, whichever is saved first.
        for saved in [
            after(&[read(1, 60.0), failed(2)], None).await,
            after(&[failed(2), read(1, 60.0)], None).await,
            after(&[failed(2)], Some(read(1, 60.0))).await,
        ] {
            assert_eq!((left(&saved), saved.last_synced_at), (Some(60.0), at(1)));
            assert_eq!(saved.last_error.as_deref(), Some("failed"));
            assert_eq!(saved.failed_sync_started_at, at(2));
        }
        // The clock was set back: the only refresh still counts.
        let saved = after(&[read(-60, 50.0)], None).await;
        assert_eq!((left(&saved), saved.last_synced_at), (Some(50.0), at(-60)));
        let saved = after(&[failed(-60)], None).await;
        assert_eq!(saved.last_error.as_deref(), Some("failed"));
        // A refresh that asked nothing leaves a reading saved meanwhile alone.
        let saved = after(&[read(-60, 50.0), before.clone()], None).await;
        assert_eq!(left(&saved), Some(50.0));
        // An older version saves a failure without its time.
        let mut untimed = before.clone();
        untimed.last_error = Some("older version".into());
        let store = Store::open(dir.path().join("older.json"));
        store.upsert_account(untimed).await.unwrap();
        crate::server::save_account_refresh(&store, &before, read(1, 60.0))
            .await
            .unwrap();
        let saved = store.snapshot().await.accounts.remove(0);
        assert_eq!(left(&saved), Some(60.0));
        assert_eq!(saved.last_error.as_deref(), Some("older version"));
        // A late search still holding the login used before changes nothing.
        let mut other = read(-1, 10.0);
        other.email = Some("old@example.com".into());
        let saved = after(&[], Some(other)).await;
        assert_eq!(saved.email.as_deref(), Some("new@example.com"));
        assert_eq!(left(&saved), Some(80.0));
        // The saved login failing because someone else signed in does not keep them out.
        let mut switched = read(1, 10.0);
        switched.email = Some("next@example.com".into());
        let saved = after(&[failed(2)], Some(switched)).await;
        assert_eq!(saved.email.as_deref(), Some("next@example.com"));
        assert_eq!((left(&saved), saved.last_error), (Some(10.0), None));
    }

    #[tokio::test]
    async fn quota_reading_late_discovery_keeps_newer_limits_and_login() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("fixture.json"));
        let saved: AccountRecord = serde_json::from_value(json!({
            "id":"test", "provider":"codex", "source":"local_auto", "label":"Codex local account",
            "enabled":true, "last_synced_at":"2026-12-09T12:00:00Z",
            "windows":[{"id":"w", "label":"Weekly", "remaining_percent":60.0}],
            "credentials":{"access_token":"current"}
        }))
        .unwrap();
        store.upsert_account(saved.clone()).await.unwrap();
        let mut early = saved.clone();
        early.last_synced_at = Some(saved.last_synced_at.unwrap() - chrono::Duration::hours(1));
        early.windows[0].remaining_percent = Some(80.0);
        early.label = "found".into();
        early.plan = Some("plus".into());
        for (expires, expected) in [(None, "current"), (Some(30), "new"), (Some(10), "new")] {
            let creds = early.credentials.as_mut().unwrap();
            creds.expires_at = expires;
            creds.access_token = Some(if expires == Some(30) { "new" } else { "old" }.into());
            store.merge_discovered_account(early.clone()).await.unwrap();
            let current = store.snapshot().await.accounts.remove(0);
            assert_eq!(current.last_synced_at, saved.last_synced_at);
            assert_eq!(current.windows[0].remaining_percent, Some(60.0));
            assert_eq!(current.label, "found");
            assert_eq!(current.plan, early.plan);
            assert_eq!(
                current.credentials.unwrap().access_token.as_deref(),
                Some(expected)
            );
        }
        // A search that is not late takes the login it found, however long that lasts.
        let mut relogin = early.clone();
        relogin.last_synced_at = Some(saved.last_synced_at.unwrap() + chrono::Duration::hours(1));
        let creds = relogin.credentials.as_mut().unwrap();
        (creds.access_token, creds.expires_at) = (Some("relogin".into()), None);
        let other = Store::open(dir.path().join("other.json"));
        let mut lasting = saved.clone();
        lasting.credentials.as_mut().unwrap().expires_at = Some(i64::MAX);
        other.upsert_account(lasting).await.unwrap();
        other.merge_discovered_account(relogin).await.unwrap();
        let current = other.snapshot().await.accounts.remove(0);
        assert_eq!(
            current.credentials.unwrap().access_token.as_deref(),
            Some("relogin")
        );

        early.failed_sync_started_at = early.last_synced_at.take();
        early.last_error = Some("late failure".into());
        store.merge_discovered_account(early).await.unwrap();
        let current = store.snapshot().await.accounts.remove(0);
        assert!(current.last_error.is_none());
        assert_eq!(current.last_synced_at, saved.last_synced_at);
    }

    #[tokio::test]
    async fn failed_rediscovery_keeps_limits_and_user_edits() {
        let dir = temp_dir("rediscovery-keeps");
        let store = Store::load_from(&dir);
        let saved: AccountRecord = serde_json::from_value(json!({
            "id": "claude-local-account-a", "provider": "claude", "source": "local_auto",
            "label": "A", "enabled": true, "plan": "Max", "task_tags": ["mine"],
            "last_synced_at": "2026-12-09T10:00:00Z",
            "windows": [{"id": "w", "label": "Weekly", "remaining_percent": 40.0}],
            "api_banked_resets": [{"id": "b", "label": "Banked", "source": "claude_api"}]
        }))
        .unwrap();
        let previous = saved.last_synced_at;
        store.upsert_account(saved).await.unwrap();
        let fresh: AccountRecord = serde_json::from_value(json!({
            "id": "claude-local-account-a", "provider": "claude", "source": "local_auto",
            "label": "A", "enabled": true, "task_tags": ["default"],
            "last_error": "HTTP 500"
        }))
        .unwrap();
        assert_eq!(
            store.merge_discovered_account(fresh).await.unwrap(),
            Some(false)
        );
        let current = store.snapshot().await.accounts.remove(0);
        assert_eq!(current.last_synced_at, previous);
        assert_eq!(current.last_error.as_deref(), Some("HTTP 500"));
        assert_eq!(current.windows.len(), 1);
        assert_eq!(current.api_banked_resets.len(), 1);
        assert_eq!(current.task_tags, ["mine"]);
        assert_eq!(current.plan.as_deref(), Some("Max"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn unsynced_rediscovery_keeps_the_last_reading() {
        let dir = temp_dir("rediscovery-unsynced");
        let store = Store::load_from(&dir);
        let saved: AccountRecord = serde_json::from_value(json!({
            "id": "claude-local-account-a", "provider": "claude", "source": "local_auto",
            "label": "A", "enabled": true, "last_synced_at": "2026-12-09T10:00:00Z",
            "last_error": "Claude API HTTP 401 Unauthorized",
            "windows": [{"id": "w", "label": "Weekly", "remaining_percent": 40.0}]
        }))
        .unwrap();
        store.upsert_account(saved).await.unwrap();
        // Background discovery: a fresh token, no quota reading.
        let fresh: AccountRecord = serde_json::from_value(json!({
            "id": "claude-local-account-a", "provider": "claude", "source": "local_auto",
            "label": "A", "enabled": true, "credentials": {"access_token": "new"}
        }))
        .unwrap();
        store.merge_discovered_account(fresh).await.unwrap();
        let current = store.snapshot().await.accounts.remove(0);
        assert_eq!(current.windows.len(), 1);
        assert!(current.last_synced_at.is_some());
        assert!(current.last_error.is_some());
        assert_eq!(
            current.credentials.and_then(|c| c.access_token).as_deref(),
            Some("new")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_unreadable_account_does_not_reset_the_store() {
        let dir = temp_dir("salvage");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("store.json"),
            json!({
                "accounts": [
                    {"id": "good", "provider": "codex", "source": "manual", "label": "G", "enabled": true},
                    {"id": "bad", "provider": "nope"}
                ],
                "account_profiles": {"good": "p"},
                "removed_logins": [{"id": "gone", "provider": "claude"}, {"provider": 1}],
                "notifications": "junk",
                "settings": {"theme": "dark"}
            })
            .to_string(),
        )
        .unwrap();
        let store = Store::load_from(&dir);
        let data = store.data.try_read().unwrap().clone();
        assert_eq!(data.accounts.len(), 1);
        assert_eq!(data.accounts[0].id, "good");
        assert_eq!(data.removed_logins.len(), 1);
        assert_eq!(data.removed_logins[0].id, "gone");
        assert_eq!(
            data.account_profiles.get("good").map(String::as_str),
            Some("p")
        );
        assert_eq!(data.settings, json!({"theme": "dark"}));
        assert!(store.load_error.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn settings_update_hands_over_old_and_new_under_the_lock() {
        let dir = temp_dir("settings-then");
        let store = Store::load_from(&dir);
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let (old, new) = store
            .update_settings_then(&json!({"theme": "dark"}), move |_, s| {
                seen_tx.send(s.theme).unwrap();
            })
            .await
            .unwrap();
        assert_eq!((old.theme.as_str(), new.theme.as_str()), ("system", "dark"));
        assert_eq!(seen_rx.try_recv().unwrap(), "dark");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn deleting_a_manual_account_keeps_two_workspaces_of_its_address() {
        let dir = temp_dir("workspaces");
        let store = Store::load_from(&dir);
        let add = |id: &str, source: &str, workspace: Option<&str>| {
            serde_json::from_value::<AccountRecord>(json!({
                "id": id, "provider": "codex", "source": source, "label": id,
                "email": "one@example.invalid", "enabled": true,
                "credentials": workspace.map(|w| json!({ "external_account_id": w }))
            }))
            .unwrap()
        };
        for account in [
            add("a", "local_auto", Some("a")),
            add("b", "local_auto", Some("b")),
        ] {
            store.upsert_account(account).await.unwrap();
        }
        // Also when sessions run on one of them.
        for in_use in [vec![], vec!["a".to_owned()]] {
            let by_hand = add("by-hand", "manual", None);
            store.upsert_account(by_hand).await.unwrap();
            assert!(
                !store
                    .delete_account("by-hand", &in_use)
                    .await
                    .unwrap()
                    .is_empty()
            );
            let left = store.snapshot().await.accounts;
            let ids: Vec<_> = left.iter().map(|a| a.id.as_str()).collect();
            assert_eq!(ids, ["a", "b"]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn account_profile_link_persists_and_is_forgotten_on_account_delete() {
        let dir = temp_dir("profile-link");
        let store = Store::load_from(&dir);
        let account = serde_json::from_value(json!({
            "id": "test-profile", "provider": "claude", "source": "manual",
            "label": "Test", "email": "test@example.invalid", "enabled": true
        }))
        .unwrap();
        store.upsert_account(account).await.unwrap();
        store
            .set_account_profile("test-profile", "test-profile".into())
            .await
            .unwrap();
        let reopened = Store::load_from(&dir);
        assert_eq!(
            reopened
                .snapshot()
                .await
                .account_profiles
                .get("test-profile")
                .map(String::as_str),
            Some("test-profile")
        );
        assert!(
            !reopened
                .delete_account("test-profile", &[])
                .await
                .unwrap()
                .is_empty()
        );
        // A search on its own must not bring the login back; connecting it again does.
        let found = |email: &str| {
            serde_json::from_value::<AccountRecord>(json!({
                "id": "claude-local-account-x", "provider": "claude", "source": "local_auto",
                "label": "Test", "email": email, "enabled": true
            }))
            .unwrap()
        };
        let removed = Store::load_from(&dir).snapshot().await.removed_logins;
        assert!(
            removed
                .iter()
                .any(|r| r.matches(&found("Test@example.invalid")))
        );
        assert!(
            !removed
                .iter()
                .any(|r| r.matches(&found("other@example.invalid")))
        );
        // Removed while a search that had already found it was still running.
        let late = reopened
            .merge_found_account(found("test@example.invalid"))
            .await;
        assert_eq!(late.unwrap(), None);
        assert!(reopened.snapshot().await.accounts.is_empty());
        assert_eq!(reopened.snapshot().await.removed_logins.len(), 1);
        reopened
            .merge_discovered_account(found("test@example.invalid"))
            .await
            .unwrap();
        assert!(reopened.snapshot().await.removed_logins.is_empty());
        assert!(
            Store::load_from(&dir)
                .snapshot()
                .await
                .account_profiles
                .is_empty()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_search_never_replaces_a_login_by_an_older_or_a_removed_one() {
        let dir = temp_dir("older-login");
        let store = Store::open(dir.join("store.json"));
        let login = |provider: &str, id: &str, email: &str, expires: i64| -> AccountRecord {
            serde_json::from_value(serde_json::json!({
                "id": id, "label": id, "provider": provider, "source": "local_auto",
                "enabled": true, "email": email,
                "credentials": { "access_token": format!("t{expires}"), "expires_at": expires },
            }))
            .unwrap()
        };
        let token = async |id: &str| {
            let accounts = store.snapshot().await.accounts;
            let account = accounts.into_iter().find(|a| a.id == id).unwrap();
            (account.email, account.credentials.unwrap().expires_at)
        };
        let claude = |expires| login("claude", "c", "c@example.invalid", expires);
        for expires in [20, 10] {
            store.merge_found_account(claude(expires)).await.unwrap();
            assert_eq!(token("c").await.1, Some(20));
        }
        store.merge_found_account(claude(30)).await.unwrap();
        assert_eq!(token("c").await.1, Some(30));
        // One that does not say how long it lasts replaces an expired login only.
        let mut open_ended = claude(1);
        open_ended.credentials.as_mut().unwrap().expires_at = None;
        store.merge_found_account(open_ended.clone()).await.unwrap();
        assert_eq!(token("c").await.1, None);
        let later = chrono::Utc::now().timestamp() + 3600;
        store.merge_found_account(claude(later)).await.unwrap();
        store.merge_found_account(open_ended).await.unwrap();
        assert_eq!(token("c").await.1, Some(later));

        // Also when an entry with an id of an earlier version is taken over.
        let local = |id: &str, expires| {
            let mut found = login("claude", id, "old@example.invalid", expires);
            found.credentials.as_mut().unwrap().external_account_id = Some("acct".into());
            found
        };
        store
            .merge_found_account(local("claude-local-1", 20))
            .await
            .unwrap();
        store
            .merge_found_account(local("claude-local-account-1", 10))
            .await
            .unwrap();
        assert_eq!(token("claude-local-1").await.1, Some(20));

        // Found on this computer first, then added by hand: removed together.
        let mut manual = login("claude", "by-hand", "c@example.invalid", 1);
        manual.source = crate::models::AccountSource::Manual;
        let by_hand = manual.clone();
        // Sessions run on the one found here: it stays, and shows again.
        store.upsert_account(manual).await.unwrap();
        let in_use = ["c".to_owned()];
        assert!(
            !store
                .delete_account("by-hand", &in_use)
                .await
                .unwrap()
                .is_empty()
        );
        let left = store.snapshot().await.accounts;
        assert!(left.iter().any(|a| a.id == "c") && left.iter().all(|a| a.id != "by-hand"));
        store.upsert_account(by_hand).await.unwrap();
        let mut gone = store.delete_account("by-hand", &[]).await.unwrap();
        gone.sort();
        assert_eq!(gone, ["by-hand", "c"]);
        let left = store.snapshot().await.accounts;
        assert!(left.iter().all(|a| a.id != "c" && a.id != "by-hand"));
        assert!(left.iter().any(|a| a.id == "claude-local-1"));
        let found = store.merge_found_account(claude(later)).await;
        assert_eq!(found.unwrap(), None);

        // Both logins of the app are found under one id.
        let app = |email| login("antigravity", "app", email, 1);
        store
            .upsert_account(app("a@example.invalid"))
            .await
            .unwrap();
        store.delete_account("app", &[]).await.unwrap();
        let other = store.merge_found_account(app("b@example.invalid")).await;
        assert_eq!(other.unwrap(), Some(true));
        let removed = store.merge_found_account(app("a@example.invalid")).await;
        assert_eq!(removed.unwrap(), None);
        let kept = Some("b@example.invalid".to_owned());
        assert_eq!(token("app").await.0, kept);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn an_account_that_never_said_who_it_is_stays_when_another_is_removed() {
        let dir = temp_dir("unknown-login");
        std::fs::create_dir_all(&dir).unwrap();
        let account = |id: &str, email: Option<&str>| {
            json!({ "id": id, "provider": "antigravity", "source": "local_auto",
                "label": "Test", "email": email, "enabled": true })
        };
        let agy = crate::providers::antigravity::AGY_ACCOUNT_ID;
        let store = json!({ "accounts": [
            account(agy, Some("a@example.invalid")),
            account("keychain", None),
            account("same", Some("A@example.invalid")),
        ] });
        std::fs::write(dir.join("store.json"), store.to_string()).unwrap();
        let store = Store::load_from(&dir);
        assert!(!store.delete_account(agy, &[]).await.unwrap().is_empty());
        let left = store.snapshot().await.accounts;
        assert_eq!(
            left.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["keychain"]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unreadable_settings_never_open_sessions_to_phones() {
        let dir = temp_dir("lost-settings");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("store.json");
        let local = |settings: &serde_json::Value| {
            settings::from_stored(settings).privacy.local_sessions_only
        };
        let read = |raw: &str| {
            std::fs::write(&file, raw).unwrap();
            local(&read_store(&file).unwrap().settings)
        };
        assert!(read(r#"{"accounts":[],"settings":{"privacy":{"localSessi"#));
        assert!(read(r#"{"settings":[1]}"#));
        assert!(read(r#"{"settings":{"privacy":7}}"#));
        assert!(read(
            r#"{"settings":{"privacy":{"localSessionsOnly":"x"}}}"#
        ));
        assert!(read(
            r#"{"settings":{"privacy":{"localSessionsOnly":true,"mask":"x"}}}"#
        ));
        // Readable settings are taken as they are.
        assert!(!read(r#"{"accounts":5,"settings":{"theme":"dark"}}"#));
        assert!(!read(
            r#"{"settings":{"privacy":{"localSessionsOnly":false}}}"#
        ));
        // The file cannot be read at all.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let store = Store::open(file.clone());
        assert!(local(&store.data.try_read().unwrap().settings));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrates_nocap_store_once_and_never_overwrites() {
        let base = temp_dir("migrate");
        let target_dir = base.join("seeagents");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::create_dir_all(base.join("nocap")).unwrap();
        std::fs::create_dir_all(base.join("token-radar")).unwrap();
        std::fs::write(base.join("nocap/store.json"), "{\"accounts\":[]}").unwrap();
        std::fs::write(base.join("token-radar/store.json"), "{\"older\":true}").unwrap();
        let target = target_dir.join("store.json");

        assert!(migrate_legacy_store(&base, &target));
        // nocap wins over the older token-radar store, and the source stays in place.
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "{\"accounts\":[]}"
        );
        assert!(base.join("nocap/store.json").exists());

        std::fs::write(&target, "{\"mine\":1}").unwrap();
        assert!(!migrate_legacy_store(&base, &target));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"mine\":1}");

        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(!migrate_legacy_store(&empty, &empty.join("store.json")));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn credentials_are_owner_only_from_the_first_byte() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("perms");
        let store = Store::load_from(&dir);
        store
            .update_settings(&json!({ "theme": "dark" }))
            .await
            .unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(store.store_path()), 0o600);
        assert_eq!(mode(&dir), 0o700);
        // No temporary file is left behind, and a planted symlink at the old fixed
        // temporary name is never written through.
        let decoy = dir.join("decoy");
        std::fs::write(&decoy, "x").unwrap();
        std::os::unix::fs::symlink(&decoy, dir.join("store.json.tmp")).unwrap();
        store
            .update_settings(&json!({ "theme": "light" }))
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&decoy).unwrap(), "x");
        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name().to_string_lossy().ends_with(".tmp")
                    && e.file_name() != "store.json.tmp"
            })
            .count();
        assert_eq!(leftovers, 0);
        // Migrated and backup copies are owner-only too.
        let base = temp_dir("perms-migrate");
        std::fs::create_dir_all(base.join("nocap")).unwrap();
        std::fs::write(base.join("nocap/store.json"), "{}").unwrap();
        std::fs::set_permissions(
            base.join("nocap/store.json"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let target = base.join("seeagents/store.json");
        assert!(migrate_legacy_store(&base, &target));
        assert_eq!(mode(&target), 0o600);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn settings_persist_across_restart_and_bad_patches_change_nothing() {
        let dir = temp_dir("settings");
        let store = Store::load_from(&dir);
        assert_eq!(store.settings().await, Settings::default());

        let saved = store
            .update_settings(&json!({ "theme": "dark", "sessions": { "boardHours": 72 } }))
            .await
            .unwrap();
        assert_eq!(
            (saved.theme.as_str(), saved.sessions.board_hours),
            ("dark", 72)
        );

        let rejected = store
            .update_settings(&json!({ "theme": "light", "sessions": { "boardHours": 0 } }))
            .await;
        match rejected {
            Err(SettingsUpdateError::Invalid(e)) => assert_eq!(e.field, "sessions.boardHours"),
            other => panic!("expected a validation error, got {other:?}"),
        }
        // The rejected patch left the earlier values alone, also on disk.
        let reopened = Store::load_from(&dir);
        let settings = reopened.settings().await;
        assert_eq!(
            (settings.theme.as_str(), settings.sessions.board_hours),
            ("dark", 72)
        );
        // An older store without a settings block still loads its accounts.
        assert!(reopened.snapshot().await.accounts.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unreadable_store_blocks_later_writes_and_invalid_utf8_is_preserved() {
        let dir = temp_dir("unreadable");
        let path = dir.join("store.json");
        std::fs::create_dir_all(&path).unwrap();
        let store = Store::load_from(&dir);
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, [0xff]).unwrap();
        assert!(matches!(
            store.update_settings(&json!({"theme":"dark"})).await,
            Err(SettingsUpdateError::Storage(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), [0xff]);
        let restored = Store::load_from(&dir);
        restored
            .update_settings(&json!({"theme":"dark"}))
            .await
            .unwrap();
        let backup = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .find(|e| e.path() != path)
            .unwrap();
        assert_eq!(std::fs::read(backup.path()).unwrap(), [0xff]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn failed_account_delete_does_not_leak_into_next_save() {
        let dir = temp_dir("failed-delete");
        let path = dir.join("store.json");
        let store = Store::load_from(&dir);
        let account = serde_json::from_value(json!({
            "id":"test", "label":"test", "provider":"codex", "source":"manual", "enabled":true
        }))
        .unwrap();
        store.upsert_account(account).await.unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(store.delete_account("test", &[]).await.is_err());
        assert_eq!(store.snapshot().await.accounts.len(), 1);
        std::fs::remove_dir(&path).unwrap();
        store
            .update_settings(&json!({"theme":"dark"}))
            .await
            .unwrap();
        assert_eq!(Store::load_from(&dir).snapshot().await.accounts.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_or_corrupt_store_never_panics_and_keeps_a_backup() {
        let dir = temp_dir("corrupt");
        // Missing directory and file.
        let store = Store::load_from(&dir.join("deep/er"));
        assert!(store.store_path().ends_with("store.json"));

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("store.json"), "{ this is not json").unwrap();
        let _ = Store::load_from(&dir);
        // Loading the same damaged file again keeps the one backup.
        let _ = Store::load_from(&dir);
        let backups = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("corrupt-"))
            .count();
        assert_eq!(backups, 1);
        // Old stores without `settings` (or with junk in it) still parse.
        std::fs::write(
            dir.join("store.json"),
            "{\"accounts\":[],\"promo_events\":[],\"settings\":\"junk\"}",
        )
        .unwrap();
        let _ = Store::load_from(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
