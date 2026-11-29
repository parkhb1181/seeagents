//! App updates from GitHub Releases (`latest.json`), through the Tauri updater.
//!
//! With `settings.updates.auto` on, a new version is downloaded and verified in the
//! background; it is installed when the user picks "Restart to update" in the tray
//! menu, never in the middle of their work. Endpoint and public key live in
//! `tauri.conf.json` (`plugins.updater`); see `docs/RELEASE.md`.

use crate::{notify, shell, strings, tray};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

/// Marker left in `tauri.conf.json` until a real signing key is configured.
pub const PUBKEY_PLACEHOLDER: &str = "REPLACE_WITH_TAURI_UPDATER_PUBLIC_KEY";

const FIRST_CHECK_AFTER: Duration = Duration::from_secs(30);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const POLL: Duration = Duration::from_secs(60);

/// A downloaded, signature-checked update waiting for a restart.
#[derive(Default)]
pub struct Pending(Mutex<Option<(Update, Vec<u8>)>>);

pub fn pending_version(app: &AppHandle) -> Option<String> {
    let pending = app.try_state::<Pending>()?;
    let slot = pending.0.lock().ok()?;
    slot.as_ref().map(|(update, _)| update.version.clone())
}

/// Is a real public key configured? Without one every update would be rejected, so
/// the app does not even ask.
pub fn is_configured(pubkey: Option<&str>) -> bool {
    pubkey.is_some_and(|key| {
        let key = key.trim();
        !key.is_empty() && !key.contains(PUBKEY_PLACEHOLDER)
    })
}

fn configured_pubkey(app: &AppHandle) -> Option<String> {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|updater| updater.get("pubkey"))
        .and_then(|key| key.as_str())
        .map(str::to_owned)
}

async fn check_and_download(app: &AppHandle) -> Result<(), tauri_plugin_updater::Error> {
    let for_exit = app.clone();
    let updater = app
        .updater_builder()
        // Windows: the installer is started and the process exits right after this hook.
        .on_before_exit(move || shell::stop_server_blocking(&for_exit))
        .build()?;
    let Some(update) = updater.check().await? else {
        return Ok(());
    };
    tracing::info!(version = %update.version, "update found; downloading");
    let bytes = update.download(|_, _| {}, || {}).await?;
    let version = update.version.clone();
    if let Ok(mut slot) = app.state::<Pending>().0.lock() {
        *slot = Some((update, bytes));
    }
    let lang = seeagents::desktop::language();
    tray::refresh_menu(app, lang);
    notify::plain(app, "SeeAgents", &strings::update_ready(lang, &version));
    Ok(())
}

/// Background loop: first check shortly after launch, then every six hours, only
/// while `settings.updates.auto` is on.
pub async fn run(app: AppHandle) {
    if !is_configured(configured_pubkey(&app).as_deref()) {
        tracing::info!("updater public key is not configured; update checks are off");
        return;
    }
    tokio::time::sleep(FIRST_CHECK_AFTER).await;
    let mut last_check: Option<Instant> = None;
    loop {
        let due = last_check.is_none_or(|at| at.elapsed() >= CHECK_EVERY);
        let auto = seeagents::settings::current().updates.auto;
        if due && auto && pending_version(&app).is_none() {
            last_check = Some(Instant::now());
            if let Err(error) = check_and_download(&app).await {
                tracing::warn!(%error, "update check failed");
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Tray menu "Restart to update": install what was downloaded and start the new version.
pub fn install_pending(app: &AppHandle) {
    let Some(pending) = app
        .state::<Pending>()
        .0
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    else {
        return;
    };
    let app = app.clone();
    // A plain thread: installing blocks, and the exit hook stops the server with `block_on`.
    std::thread::spawn(move || {
        let (update, bytes) = pending;
        match update.install(&bytes) {
            // Windows never gets here (the installer restarts the app). Elsewhere the
            // bundle was replaced in place: stop cleanly and start the new version.
            Ok(()) => {
                shell::stop_server_blocking(&app);
                app.request_restart();
            }
            Err(error) => {
                tracing::error!(%error, "installing the update failed");
                if let Ok(mut slot) = app.state::<Pending>().0.lock() {
                    *slot = Some((update, bytes));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_or_missing_key_turns_updates_off() {
        assert!(!is_configured(None));
        assert!(!is_configured(Some("")));
        assert!(!is_configured(Some("  ")));
        assert!(!is_configured(Some(PUBKEY_PLACEHOLDER)));
        assert!(is_configured(Some(
            "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk="
        )));
    }

    #[test]
    fn shipped_config_points_at_github_releases() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let updater = &config["plugins"]["updater"];
        assert_eq!(
            updater["endpoints"][0],
            "https://github.com/parkhb1181/seeagents/releases/latest/download/latest.json"
        );
        assert!(updater["pubkey"].is_string());
        assert_eq!(config["identifier"], "app.seeagents.desktop");
        assert_eq!(config["version"], env!("CARGO_PKG_VERSION"));
    }
}
