use crate::models::{AccountRecord, NotificationSettings, PersistedStore, PromoEvent};
use crate::settings::{self, FieldError, Settings};
use std::path::{Path, PathBuf};
use tokio::sync::RwLock;

pub struct Store {
    path: PathBuf,
    data: RwLock<PersistedStore>,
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
    if target.exists() {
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
fn read_store(path: &Path) -> PersistedStore {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return PersistedStore::default();
    };
    match serde_json::from_str::<PersistedStore>(&raw) {
        Ok(data) => data,
        Err(_) => {
            let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
            let backup = path.with_extension(format!("json.corrupt-{stamp}"));
            let kept = write_private(&backup, raw.as_bytes()).is_ok();
            tracing::warn!(
                backup_written = kept,
                "store.json could not be parsed; starting with an empty store"
            );
            PersistedStore::default()
        }
    }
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
        f.write_all(bytes)?;
        f.sync_all()
    });
    let result = written.and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// `create_dir_all`, then owner-only (0700) on Unix. A failure to restrict is an error.
pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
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
        let data = read_store(&path);
        Self {
            path,
            data: RwLock::new(data),
        }
    }

    #[cfg(test)]
    pub fn store_path(&self) -> &PathBuf {
        &self.path
    }

    /// Serialize under the lock, write on the blocking pool (atomic rename).
    async fn persist_locked(path: &Path, data: &PersistedStore) -> Result<(), String> {
        let json = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || write_store(&path, &json))
            .await
            .map_err(|e| e.to_string())?
    }

    pub async fn snapshot(&self) -> PersistedStore {
        self.data.read().await.clone()
    }

    pub async fn upsert_account(&self, account: AccountRecord) -> Result<AccountRecord, String> {
        let mut guard = self.data.write().await;
        if let Some(existing) = guard.accounts.iter_mut().find(|a| a.id == account.id) {
            *existing = account.clone();
        } else {
            guard.accounts.push(account.clone());
        }
        Self::persist_locked(&self.path, &guard).await?;
        Ok(account)
    }

    pub async fn update_account<F>(&self, id: &str, f: F) -> Result<Option<AccountRecord>, String>
    where
        F: FnOnce(&mut AccountRecord),
    {
        let mut guard = self.data.write().await;
        let updated = if let Some(acc) = guard.accounts.iter_mut().find(|a| a.id == id) {
            f(acc);
            Some(acc.clone())
        } else {
            None
        };
        if updated.is_some() {
            Self::persist_locked(&self.path, &guard).await?;
        }
        Ok(updated)
    }

    pub async fn delete_account(&self, id: &str) -> Result<bool, String> {
        let mut guard = self.data.write().await;
        let before = guard.accounts.len();
        guard.accounts.retain(|a| a.id != id);
        let removed = guard.accounts.len() < before;
        if removed {
            Self::persist_locked(&self.path, &guard).await?;
        }
        Ok(removed)
    }

    pub async fn add_promo_event(&self, event: PromoEvent) -> Result<PromoEvent, String> {
        let mut guard = self.data.write().await;
        guard.promo_events.push(event.clone());
        Self::persist_locked(&self.path, &guard).await?;
        Ok(event)
    }

    pub async fn delete_promo_event(&self, id: &str) -> Result<bool, String> {
        let mut guard = self.data.write().await;
        let before = guard.promo_events.len();
        guard.promo_events.retain(|e| e.id != id);
        let removed = guard.promo_events.len() < before;
        if removed {
            Self::persist_locked(&self.path, &guard).await?;
        }
        Ok(removed)
    }

    pub async fn update_notifications(
        &self,
        settings: NotificationSettings,
    ) -> Result<NotificationSettings, String> {
        let mut guard = self.data.write().await;
        guard.notifications = settings.clone();
        Self::persist_locked(&self.path, &guard).await?;
        Ok(settings)
    }

    /// The saved settings with defaults filled in (never fails).
    pub async fn settings(&self) -> Settings {
        settings::from_stored(&self.data.read().await.settings)
    }

    /// Deep-merge `patch` into the saved settings, validate, save. All or nothing.
    pub async fn update_settings(
        &self,
        patch: &serde_json::Value,
    ) -> Result<Settings, SettingsUpdateError> {
        let mut guard = self.data.write().await;
        let current = settings::from_stored(&guard.settings);
        let next = settings::apply_patch(&current, patch).map_err(SettingsUpdateError::Invalid)?;
        let previous = std::mem::replace(&mut guard.settings, next.to_value());
        if let Err(e) = Self::persist_locked(&self.path, &guard).await {
            guard.settings = previous;
            return Err(SettingsUpdateError::Storage(e));
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("seeagents-store-{tag}-{}", uuid::Uuid::new_v4()))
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

    #[test]
    fn missing_or_corrupt_store_never_panics_and_keeps_a_backup() {
        let dir = temp_dir("corrupt");
        // Missing directory and file.
        let store = Store::load_from(&dir.join("deep/er"));
        assert!(store.store_path().ends_with("store.json"));

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("store.json"), "{ this is not json").unwrap();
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
