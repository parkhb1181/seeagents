//! App updates from GitHub Releases (`latest.json`), through the Tauri updater.
//!
//! With `settings.updates.auto` on, a new version is downloaded and verified in the
//! background; it is installed when the user picks "Restart to update" in the window or
//! the tray menu, never in the middle of their work. Endpoint and public key live in
//! `tauri.conf.json` (`plugins.updater`); see `docs/RELEASE.md`.

use crate::{notify, shell, strings, tray};
use seeagents::desktop::{self, AppUpdate, UpdatePhase};
use std::{
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

/// Marker left in `tauri.conf.json` until a real signing key is configured.
pub const PUBKEY_PLACEHOLDER: &str = "REPLACE_WITH_TAURI_UPDATER_PUBLIC_KEY";

const FIRST_CHECK_AFTER: Duration = Duration::from_secs(30);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// A failed check (offline, GitHub unreachable) is tried again this much later.
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
/// The longest one check may take.
const CHECK_LIMIT: Duration = Duration::from_secs(30);
/// The longest one download may take.
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(30 * 60);
const POLL: Duration = Duration::from_secs(60);

/// A downloaded, signature-checked update waiting for a restart.
#[derive(Default)]
pub struct Pending(Mutex<Option<(Update, Vec<u8>)>>);

pub fn pending_version(app: &AppHandle) -> Option<String> {
    let pending = app.try_state::<Pending>()?;
    let slot = pending.0.lock().ok()?;
    slot.as_ref().map(|(update, _)| update.version.clone())
}

/// Let the windows know (`GET /api/app/update`).
fn announce(version: &str, phase: UpdatePhase) {
    desktop::set_app_update(Some(AppUpdate {
        version: version.to_owned(),
        phase,
    }));
}

/// Is a real public key configured? Without one every update would be rejected, so
/// the app does not even ask.
pub fn is_configured(pubkey: Option<&str>) -> bool {
    pubkey.is_some_and(|key| {
        let key = key.trim();
        !key.is_empty() && !key.contains(PUBKEY_PLACEHOLDER)
    })
}

/// Is `exe` the executable of a `<Name>.app` bundle (`<Name>.app/Contents/MacOS/<exe>`)?
pub fn is_bundle_executable(exe: &Path) -> bool {
    let Some(macos) = exe.parent() else {
        return false;
    };
    let Some(contents) = macos.parent() else {
        return false;
    };
    let Some(bundle) = contents.parent() else {
        return false;
    };
    macos.file_name().is_some_and(|name| name == "MacOS")
        && contents.file_name().is_some_and(|name| name == "Contents")
        && bundle.extension().is_some_and(|ext| ext == "app")
}

/// May an update replace this copy of the app? On macOS the updater swaps the folder
/// it derives from the executable path: the `.app` bundle when the executable sits in
/// `Contents/MacOS`, otherwise the executable's whole parent directory. A dev build or
/// a bare binary would take everything next to it down with it, so only a real bundle
/// is ever updated in place.
fn can_install_in_place() -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    tauri::utils::platform::current_exe().is_ok_and(|exe| is_bundle_executable(&exe))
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

async fn check_and_download(
    app: &AppHandle,
    mut asked: bool,
) -> Result<(), tauri_plugin_updater::Error> {
    let for_exit = app.clone();
    let updater = app
        .updater_builder()
        // Windows: the installer is started and the process exits right after this hook.
        .on_before_exit(move || {
            #[cfg(windows)]
            {
                use tauri_plugin_window_state::{AppHandleExt, StateFlags};
                if let Err(error) =
                    for_exit.save_window_state(StateFlags::all() - StateFlags::VISIBLE)
                {
                    tracing::warn!(%error, "could not save window state before updating");
                }
            }
            shell::stop_server_blocking(&for_exit);
        })
        .build()?;
    let Some(update) = tokio::time::timeout(CHECK_LIMIT, updater.check())
        .await
        .unwrap_or_else(|_| Err(tauri_plugin_updater::Error::Network("timed out".into())))?
    else {
        desktop::answer_update_check(&Ok(None));
        return Ok(());
    };
    tracing::info!(version = %update.version, "update found; downloading");
    let version = update.version.clone();
    let found = Ok(Some(version.clone()));
    asked |= desktop::answer_update_check(&found);
    let bytes = {
        let download = async {
            // A connection that stands still must not keep every later check waiting.
            tokio::time::timeout(DOWNLOAD_LIMIT, update.download(|_, _| {}, || {}))
                .await
                .unwrap_or_else(|_| Err(tauri_plugin_updater::Error::Network("timed out".into())))
        };
        tokio::pin!(download);
        loop {
            tokio::select! {
                bytes = &mut download => match bytes {
                    Ok(bytes) => break bytes,
                    Err(error) => {
                        // Settings has said that there is a new version.
                        if asked {
                            let lang = desktop::language();
                            notify::plain(app, "SeeAgents", strings::update_not_downloaded(lang));
                        }
                        return Err(error);
                    }
                },
                // Asked again meanwhile.
                () = desktop::update_check_requested() => {
                    asked = true;
                    desktop::answer_update_check(&found);
                }
            }
        }
    };
    if let Ok(mut slot) = app.state::<Pending>().0.lock() {
        *slot = Some((update, bytes));
    }
    announce(&version, UpdatePhase::Ready);
    let lang = desktop::language();
    tray::refresh_menu(app, lang);
    notify::plain(app, "SeeAgents", &strings::update_ready(lang, &version));
    Ok(())
}

/// Background loop: first check shortly after launch, then every six hours, only
/// while `settings.updates.auto` is on; and whenever Settings asks for one.
pub async fn run(app: AppHandle) {
    if !is_configured(configured_pubkey(&app).as_deref()) {
        tracing::info!("updater public key is not configured; update checks are off");
        return;
    }
    if !can_install_in_place() {
        tracing::info!("not running from an app bundle; update checks are off");
        return;
    }
    desktop::updates_can_be_checked();
    let mut next_check = Instant::now() + FIRST_CHECK_AFTER;
    let mut wait = FIRST_CHECK_AFTER;
    loop {
        let asked = tokio::select! {
            () = tokio::time::sleep(wait) => false,
            () = desktop::update_check_requested() => true,
        };
        wait = POLL;
        // None is downloaded over one that waits or is being installed.
        if let Some(version) = pending_version(&app).or_else(desktop::installing) {
            if asked {
                desktop::answer_update_check(&Ok(Some(version)));
            }
            continue;
        }
        let due = Instant::now() >= next_check && seeagents::settings::current().updates.auto;
        if asked || due {
            let started = Instant::now();
            let result = check_and_download(&app, asked).await;
            if let Err(error) = &result {
                tracing::warn!(%error, "update check failed");
                desktop::answer_update_check(&Err(error.to_string()));
            }
            next_check = started + check_delay(result.is_ok());
        }
    }
}

/// How long until the next check: the full interval after a good one, much sooner
/// after a failure, which would otherwise hide a release for six hours.
fn check_delay(ok: bool) -> Duration {
    if ok { CHECK_EVERY } else { RETRY_AFTER }
}

/// "Restart to update" in the window or the tray menu: install what was downloaded and start the new version.
pub fn install_pending(app: &AppHandle, source: &'static str) {
    let Some(pending) = app
        .state::<Pending>()
        .0
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
    else {
        return;
    };
    if !can_install_in_place() {
        tracing::warn!("not running from an app bundle; the update is not installed");
        desktop::set_app_update(None);
        return;
    }
    tracing::info!(source, "Desktop restart requested");
    announce(&pending.0.version, UpdatePhase::Installing);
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
            // Windows: the exit hook already stopped the server and the agents, then
            // the installer could not be started. Without a server the windows are dead,
            // so start this version again instead of leaving only the tray behind.
            Err(error) if !shell::server_running(&app) && !shell::is_quitting(&app) => {
                tracing::error!(%error, "installing the update failed after the server stopped; restarting");
                let lang = desktop::language();
                notify::plain(&app, "SeeAgents", strings::update_failed(lang));
                app.request_restart();
            }
            Err(error) => {
                tracing::error!(%error, "installing the update failed");
                let version = update.version.clone();
                if let Ok(mut slot) = app.state::<Pending>().0.lock() {
                    *slot = Some((update, bytes));
                }
                // Only now: a window may ask again as soon as it reads this.
                announce(&version, UpdatePhase::Failed);
                let lang = desktop::language();
                tray::refresh_menu(&app, lang);
                notify::plain(&app, "SeeAgents", strings::update_retry(lang));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_check_is_retried_sooner() {
        assert_eq!(check_delay(true), CHECK_EVERY);
        assert!(check_delay(false) < CHECK_EVERY);
    }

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
    fn only_an_app_bundle_executable_is_updated_in_place() {
        assert!(is_bundle_executable(Path::new(
            "/Applications/SeeAgents.app/Contents/MacOS/seeagents-desktop"
        )));
        assert!(is_bundle_executable(Path::new(
            "/Users/me/Downloads/SeeAgents 2.app/Contents/MacOS/seeagents-desktop"
        )));
        // `tauri dev` / `cargo run`: the parent is the whole target directory.
        assert!(!is_bundle_executable(Path::new(
            "/Users/me/seeagents/src-tauri/target/debug/seeagents-desktop"
        )));
        assert!(!is_bundle_executable(Path::new(
            "/Users/me/bin/seeagents-desktop"
        )));
        // Looks like a bundle but is not one.
        assert!(!is_bundle_executable(Path::new(
            "/Users/me/Contents/MacOS/seeagents-desktop"
        )));
        assert!(!is_bundle_executable(Path::new(
            "/Users/me/SeeAgents.app/Contents/MacOS/tools/seeagents-desktop"
        )));
        assert!(!is_bundle_executable(Path::new("seeagents-desktop")));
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
