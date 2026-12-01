//! SeeAgents desktop app.
//!
//! Starts the backend in this process (`seeagents::run`), shows its web UI in a
//! window, and adds what only a desktop app can do: a tray icon whose face is the most
//! urgent agent, a popover, notifications, launch at login, single instance, updates.
//!
//! The windows load `http://127.0.0.1:<port>/` from the embedded server. No Tauri
//! commands are exposed to that page (there are no capabilities), so the web UI has
//! exactly the powers it has in a browser; the shell and the UI talk through the
//! local API, the URL hash and `seeagents::desktop`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod face;
mod notify;
mod shell;
mod strings;
mod tray;
mod updates;
mod watch;

use chrono::Timelike;
use seeagents::{ServerOptions, desktop, i18n::Lang};
use shell::Shell;
use std::process::ExitCode;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_window_state::StateFlags;

/// Passed by the login item: start in the tray without opening the window.
const BACKGROUND_ARG: &str = "--background";
/// `SeeAgents --popover` while the app runs: toggle the tray popover (for a shortcut or hotkey tool).
const POPOVER_ARG: &str = "--popover";
const POLL_EVERY: Duration = Duration::from_secs(2);

fn started_in_background() -> bool {
    std::env::args().any(|arg| arg == BACKGROUND_ARG)
}

/// Make the OS login item match `settings.launchAtLogin`. The shell owns it: the
/// backend only stores the setting (see `seeagents::desktop::attach_shell`).
fn apply_autostart(app: &AppHandle, wanted: bool) {
    let autostart = app.autolaunch();
    let current = autostart.is_enabled().unwrap_or(false);
    if current == wanted {
        return;
    }
    let applied = if wanted {
        autostart.enable()
    } else {
        autostart.disable()
    };
    match applied {
        Ok(()) => tracing::info!(enabled = wanted, "launch at login updated"),
        Err(error) => tracing::warn!(%error, enabled = wanted, "could not update launch at login"),
    }
}

/// Every two seconds: follow the settings (language, launch at login) and the agent
/// board (tray face, tooltip, notifications).
async fn follow(app: AppHandle) {
    let mut tracker = watch::Tracker::default();
    let mut lang = desktop::language();
    let mut autostart: Option<bool> = None;
    let mut shown: Option<(face::Face, u64)> = None;
    let mut tooltip = String::new();
    let mut ticker = tokio::time::interval(POLL_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        ticker.tick().await;
        if app.state::<Shell>().is_quitting() {
            return;
        }
        let settings = seeagents::settings::current();

        if autostart != Some(settings.launch_at_login) {
            autostart = Some(settings.launch_at_login);
            apply_autostart(&app, settings.launch_at_login);
        }

        let now_lang = desktop::language();
        let lang_changed = now_lang != lang;
        if lang_changed {
            lang = now_lang;
            tray::refresh_menu(&app, lang);
        }

        // No board yet (first build still running): keep the idle face.
        let Some(board) = desktop::board().await else {
            continue;
        };
        let now = Instant::now();
        let notices = tracker.update(&board, now);
        if !notices.is_empty() {
            let local = chrono::Local::now();
            let minute_of_day = local.hour() * 60 + local.minute();
            let visible = if shell::main_in_view(&app) {
                desktop::open_panes()
            } else {
                Vec::new()
            };
            for notice in watch::to_show(notices, &settings, minute_of_day, &visible) {
                notify::session(&app, &notice, lang);
            }
        }

        let face = tracker.face(&board, now);
        let scale = tray::scale_factor(&app);
        // Redraw when the expression or the DPI changed.
        let key = (face, (scale * 100.0).round() as u64);
        if shown != Some(key) {
            shown = Some(key);
            tray::set_face(&app, face, scale);
        }

        let text = strings::tooltip(
            lang,
            board.count(desktop::SessionState::Running),
            board.count(desktop::SessionState::Needs),
            board.count(desktop::SessionState::Failed),
        );
        if text != tooltip {
            tray::set_tooltip(&app, &text);
            tooltip = text;
        }
    }
}

/// The first folder that holds a built web UI (`index.html`).
fn web_ui_dir(
    candidates: impl IntoIterator<Item = std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    candidates
        .into_iter()
        .find(|dir| dir.join("index.html").is_file())
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();

    // One server per data directory: a second one (next to a `seeagents serve` that
    // is already up) would keep its own copy of the store, and whichever saved last
    // would silently undo the other's changes. Same rule as `seeagents serve`.
    let existing = seeagents::cli::server_url();
    if tauri::async_runtime::block_on(seeagents::cli::is_running(&existing)) {
        notify::plain(
            &handle,
            "SeeAgents",
            &strings::already_running(desktop::language(), &existing),
        );
        return Err(format!(
            "another SeeAgents server is already running at {existing} for this data directory"
        )
        .into());
    }

    // From here on the backend leaves launch-at-login to us and forwards "Quit".
    desktop::attach_shell();

    // The built web UI ships as a bundle resource (`web/`); a dev build may also use
    // `web/dist` of its own checkout. Never the backend's own lookup: it would take a
    // `web/dist` from the current directory, and the windows hand the page the API token.
    let mut candidates: Vec<std::path::PathBuf> = app
        .path()
        .resource_dir()
        .ok()
        .map(|dir| dir.join("web"))
        .into_iter()
        .collect();
    if cfg!(debug_assertions) {
        candidates.push(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/dist"));
    }
    let static_dir = Some(web_ui_dir(candidates).ok_or("the built web UI (web/) is missing")?);
    let server = tauri::async_runtime::block_on(seeagents::run(ServerOptions {
        static_dir,
        background_tasks: true,
        log_to_stdout: cfg!(debug_assertions),
        ..ServerOptions::default()
    }))?;
    tracing::info!(
        port = server.port(),
        version = env!("CARGO_PKG_VERSION"),
        "desktop shell started"
    );
    app.manage(Shell::new(server));
    app.manage(updates::Pending::default());

    let lang: Lang = desktop::language();
    tray::create(&handle, lang)?;
    shell::create_main(&handle, !started_in_background())?;

    tauri::async_runtime::spawn(follow(handle.clone()));
    tauri::async_runtime::spawn(updates::run(handle.clone()));
    // Sessions dragged out of the window (or "Open in new window") get their own window.
    let windows = handle.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let req = desktop::next_window_request().await;
            let app = windows.clone();
            let _ = windows.run_on_main_thread(move || {
                shell::open_session_window(&app, &req.session, req.at);
            });
        }
    });
    // Tray popover "Quit" arrives through the local API.
    tauri::async_runtime::spawn(async move {
        desktop::quit_requested().await;
        shell::quit(&handle);
    });
    Ok(())
}

fn on_window_event(window: &tauri::Window, event: &WindowEvent) {
    let app = window.app_handle();
    let quitting = app
        .try_state::<Shell>()
        .is_none_or(|shell| shell.is_quitting());
    match (window.label(), event) {
        // Closing the main window keeps the agents in view from the tray.
        (shell::MAIN, WindowEvent::CloseRequested { api, .. }) if !quitting => {
            api.prevent_close();
            shell::hide_main_to_tray(app, window);
        }
        (shell::POPOVER, WindowEvent::CloseRequested { api, .. }) if !quitting => {
            api.prevent_close();
            let _ = window.hide();
            shell::note_popover_hidden(app);
        }
        // The popover goes away as soon as the user clicks elsewhere.
        (shell::POPOVER, WindowEvent::Focused(false)) if window.is_visible().unwrap_or(false) => {
            let _ = window.hide();
            shell::note_popover_hidden(app);
        }
        _ => {}
    }
}

/// A release build uses the Windows GUI subsystem, so a CLI command typed in a console
/// starts without standard streams: borrow the parent console's. Streams an agent
/// redirected (pipes) are already there and are kept.
#[cfg(windows)]
fn attach_parent_console() {
    use std::ffi::c_void;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn AttachConsole(process: u32) -> i32;
    }
    // SAFETY: plain Win32 calls with constant arguments; no pointers are dereferenced.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out as isize == -1 {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() -> ExitCode {
    // The `seeagents` link the app installs (setup::install_cli_and_skills) points at
    // this executable, so it answers every CLI command exactly like the standalone
    // binary (`cook`, `status`, `--help`, `delegate`, `--mcp`, ...). Dispatch before
    // the single-instance plugin: otherwise the call is forwarded to the running app
    // and this process exits without printing anything.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(command) = seeagents::cli::Command::parse(&args) {
        #[cfg(windows)]
        attach_parent_console();
        return tauri::async_runtime::block_on(command.run());
    }

    let app = tauri::Builder::default()
        // Must be first: a second launch only wakes the running app.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // A launch while this one is still starting: its own window is on the way.
            if app.try_state::<Shell>().is_none() {
                return;
            }
            if args.iter().any(|arg| arg == POPOVER_ARG) {
                tray::toggle_popover_from_icon(app);
            } else if !args.iter().any(|arg| arg == BACKGROUND_ARG) {
                shell::show_main(app, None);
            }
        }))
        .plugin(
            tauri_plugin_window_state::Builder::default()
                // We decide when the window shows (tray start, hide on close).
                .with_state_flags(StateFlags::all() - StateFlags::VISIBLE)
                // Only the main window: the popover is placed at the tray icon, and
                // session windows (`session-<n>`, numbered anew each run) open where
                // the session was dropped.
                .with_filter(|label| label == shell::MAIN)
                .build(),
        )
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![BACKGROUND_ARG]),
        ))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(setup)
        .on_window_event(on_window_event)
        .build(tauri::generate_context!());

    let app = match app {
        Ok(app) => app,
        Err(error) => {
            // No console in a release build: leave a trace in the log file too.
            tracing::error!(%error, "SeeAgents could not start");
            eprintln!("SeeAgents could not start: {error}");
            return ExitCode::FAILURE;
        }
    };

    app.run(|app, event| match event {
        // Hidden windows are not "no windows": only an explicit quit ends the app.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => api.prevent_exit(),
        RunEvent::Exit => shell::stop_server_blocking(app),
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            // Dock click, or a click on one of our notifications.
            let Some(shell) = app.try_state::<Shell>() else {
                return;
            };
            let recent = shell
                .last_notified
                .lock()
                .ok()
                .and_then(|mut last| last.take())
                .filter(|(at, _)| at.elapsed() < Duration::from_secs(20));
            match recent {
                Some((_, key)) => shell::open_session(app, &key),
                None => shell::show_main(app, None),
            }
        }
        _ => {}
    });
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_ui_is_only_taken_from_the_given_folders() {
        let root = std::env::temp_dir().join(format!("seeagents-webui-{}", std::process::id()));
        let empty = root.join("empty");
        let built = root.join("built");
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&built).unwrap();
        std::fs::write(built.join("index.html"), "<!doctype html>").unwrap();

        assert_eq!(
            web_ui_dir([empty.clone(), built.clone()]),
            Some(built.clone())
        );
        assert_eq!(web_ui_dir([empty.clone(), root.join("missing")]), None);
        assert_eq!(web_ui_dir(Vec::new()), None);

        let _ = std::fs::remove_dir_all(&root);
    }
}
