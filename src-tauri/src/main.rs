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

mod dictation;
mod face;
mod login_item;
mod notify;
mod responsiveness;
mod serve;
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
fn apply_autostart(
    app: &AppHandle,
    wanted: bool,
    chosen: bool,
) -> Result<(), tauri_plugin_autostart::Error> {
    let autostart = app.autolaunch();
    // Either is empty when unknown (the app was moved while it runs): then no entry is
    // taken over, and the switch still works.
    let exe = login_item::running_exe().unwrap_or_default();
    let home = app.path().home_dir().unwrap_or_default();
    let entry = login_item::Entry {
        enabled: autostart.is_enabled()?,
        commands: login_item::recorded(&home, &app.package_info().name),
    };
    let installed = !cfg!(debug_assertions) && login_item::installed(&exe, &home);
    match login_item::step(wanted, chosen, installed, &entry, &exe) {
        login_item::Step::Keep => return Ok(()),
        login_item::Step::Enable => autostart.enable()?,
        login_item::Step::Disable => autostart.disable()?,
    }
    tracing::info!(enabled = wanted, "launch at login updated");
    Ok(())
}

#[derive(Default)]
struct AutostartState {
    seen: Option<bool>,
    /// The switch was changed since the app started.
    chosen: bool,
    applied: Option<bool>,
    failed: Option<(bool, Instant)>,
}

impl AutostartState {
    fn see(&mut self, wanted: bool) {
        self.chosen |= self.seen.replace(wanted).is_some_and(|was| was != wanted);
    }

    fn due(&self, wanted: bool, now: Instant) -> bool {
        self.applied != Some(wanted)
            && self.failed.is_none_or(|(value, at)| {
                value != wanted || now.duration_since(at) >= Duration::from_secs(60)
            })
    }

    fn record(&mut self, wanted: bool, success: bool, now: Instant) {
        self.applied = success.then_some(wanted);
        self.failed = (!success).then_some((wanted, now));
    }
}

/// Every two seconds: follow the settings (language, launch at login) and the agent
/// board (tray face, tooltip, notifications).
async fn follow(app: AppHandle) {
    let mut tracker = watch::Tracker::default();
    let mut lang = desktop::language();
    let mut autostart = AutostartState::default();
    let mut shown = None;
    let mut displays = None;
    let mut tooltip = String::new();
    let mut ticker = tokio::time::interval(POLL_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        ticker.tick().await;
        if app.state::<Shell>().is_quitting() {
            return;
        }
        if let Some(count) = shell::display_count(&app)
            && displays != Some(count)
        {
            displays = Some(count);
            for window in app.webview_windows().into_values() {
                shell::publish_display_count(&window, count);
            }
        }
        let settings = seeagents::settings::current();

        let wanted = settings.launch_at_login;
        let now = Instant::now();
        autostart.see(wanted);
        if autostart.due(wanted, now) {
            let result = apply_autostart(&app, wanted, autostart.chosen);
            if let Err(error) = &result {
                tracing::warn!(%error, enabled = wanted, "could not update launch at login");
                if autostart
                    .failed
                    .is_none_or(|(previous, _)| previous != wanted)
                {
                    notify::plain(
                        &app,
                        "SeeAgents",
                        strings::autostart_failed(desktop::language()),
                    );
                }
            }
            autostart.record(wanted, result.is_ok(), now);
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
            let visible = if settings.notifications.done
                && notices.iter().any(|n| n.kind == watch::NoticeKind::Done)
            {
                shell::visible_sessions(&app).await
            } else {
                Vec::new()
            };
            for notice in watch::to_show(notices, &settings, minute_of_day, &visible) {
                notify::session(&app, &notice, lang);
            }
        }

        let scale = tray::scale_factor(&app);
        let quota = desktop::tray_quota();
        let quota_text = tray::quota_text(quota.as_ref());
        let key = (
            (scale * 100.0).round() as u64,
            settings.tray_icon.clone(),
            quota_text.clone(),
        );
        if shown.as_ref() != Some(&key) {
            shown = Some(key);
            tray::set_display(
                &app,
                scale,
                &settings.tray_icon,
                quota.as_ref(),
                &quota_text,
            );
        }

        let board = desktop::listed(&board);
        let mut text = strings::tooltip(
            lang,
            board.count(desktop::SessionState::Running),
            board.count(desktop::SessionState::Needs),
            board.count(desktop::SessionState::Failed),
        );
        if let Some(q) = quota {
            text.push_str(&format!(" · {} {}", q.provider, quota_text));
        }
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

/// What a second launch asks of the running app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wake {
    Main,
    Popover,
}

impl Wake {
    fn from_args(args: &[String]) -> Option<Self> {
        if args.iter().any(|arg| arg == POPOVER_ARG) {
            Some(Self::Popover)
        } else if args.iter().any(|arg| arg == BACKGROUND_ARG) {
            None
        } else {
            Some(Self::Main)
        }
    }

    fn apply(self, app: &AppHandle) {
        match self {
            Self::Popover => tray::toggle_popover_from_icon(app),
            Self::Main => shell::show_main(app, None),
        }
    }
}

/// Second launches that arrive before `setup` has finished.
#[derive(Default)]
struct PendingWake(std::sync::Mutex<WakeSlot>);

#[derive(Default)]
struct WakeSlot {
    ready: bool,
    held: Option<Wake>,
}

impl PendingWake {
    /// `Some(wake)` when the app can act on it now; otherwise it is kept for
    /// [`Self::ready`] (a request for the main window wins over a popover toggle).
    fn hold_or_pass(&self, wake: Wake) -> Option<Wake> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.ready {
            return Some(wake);
        }
        if slot.held != Some(Wake::Main) {
            slot.held = Some(wake);
        }
        None
    }

    /// The start is done: from now on requests pass; returns the one kept meanwhile.
    fn ready(&self) -> Option<Wake> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.ready = true;
        slot.held.take()
    }
}

/// How long a start waits for the data directory while another process still holds it:
/// after an update the previous process may take up to `SHUTDOWN_WAIT` (10 s) to stop.
const DATA_DIR_WAIT: Duration = Duration::from_secs(15);

/// Start the embedded server, waiting while the data directory is still held by a
/// SeeAgents that is shutting down (an update restart). `seeagents::run` takes the
/// data-directory lock itself, which is the single "already running" check: a server
/// of another account or data directory on the port is no reason not to start.
fn start_server(static_dir: std::path::PathBuf) -> Result<seeagents::ServerHandle, StartError> {
    let deadline = Instant::now() + DATA_DIR_WAIT;
    loop {
        let started = tauri::async_runtime::block_on(seeagents::run(ServerOptions {
            static_dir: Some(static_dir.clone()),
            background_tasks: true,
            log_to_stdout: cfg!(debug_assertions),
            ..ServerOptions::default()
        }));
        match started {
            Ok(server) => return Ok(server),
            Err(seeagents::server::ServerError::DataDir(error))
                if error.kind() == std::io::ErrorKind::WouldBlock =>
            {
                if Instant::now() >= deadline {
                    return Err(StartError::DataDirInUse);
                }
            }
            Err(error) => return Err(StartError::Other(error.to_string())),
        }
    }
}

enum StartError {
    /// Another SeeAgents (a `seeagents serve`) keeps this data directory.
    DataDirInUse,
    Other(String),
}

/// Tauri panics when `setup` returns an error (and skips its clean-up), so a start
/// that cannot go on says why and asks the event loop to exit instead.
fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    if let Err(error) = start(app) {
        let lang = desktop::language();
        let text = match &error {
            StartError::DataDirInUse => {
                strings::already_running(lang, &seeagents::cli::server_url())
            }
            StartError::Other(message) => strings::could_not_start(lang, message),
        };
        let message = match &error {
            StartError::DataDirInUse => {
                "the data directory is in use by another SeeAgents".to_owned()
            }
            StartError::Other(message) => message.clone(),
        };
        tracing::error!(error = %message, "SeeAgents could not start");
        eprintln!("SeeAgents could not start: {message}");
        notify::plain(&handle, "SeeAgents", &text);
        // A moment for the notification to go out before the process ends.
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            handle.exit(1);
        });
    }
    Ok(())
}

fn start(app: &mut tauri::App) -> Result<(), StartError> {
    let handle = app.handle().clone();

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
    let static_dir = web_ui_dir(candidates)
        .ok_or_else(|| StartError::Other("the built web UI (web/) is missing".to_owned()))?;
    let server = start_server(static_dir)?;
    tracing::info!(
        port = server.port(),
        version = env!("CARGO_PKG_VERSION"),
        "desktop shell started"
    );
    app.manage(Shell::new(server));
    app.manage(updates::Pending::default());

    let lang: Lang = desktop::language();
    tray::create(&handle, lang).map_err(|e| StartError::Other(e.to_string()))?;
    shell::create_main(&handle, !started_in_background())
        .map_err(|e| StartError::Other(e.to_string()))?;

    responsiveness::start(&handle);
    tauri::async_runtime::spawn(follow(handle.clone()));
    tauri::async_runtime::spawn(updates::run(handle.clone()));
    // Settings are published by the embedded server after a successful save.
    // Do not wait for the slower board polling loop to update native chrome.
    let appearance = handle.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            desktop::theme_changed().await;
            if appearance.state::<Shell>().is_quitting() {
                break;
            }
            shell::sync_theme(&appearance);
        }
    });
    // The microphone button of a message box.
    let speech = handle.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let done = desktop::dictation_requested().await;
            let start = move || {
                let _ = done.send(dictation::toggle());
            };
            if let Err(error) = speech.run_on_main_thread(start) {
                tracing::warn!(%error, "could not start dictation");
            }
        }
    });
    // Sessions dragged out of the window (or "Open in new window") get their own window.
    let windows = handle.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let req = desktop::next_window_request().await;
            let app = windows.clone();
            if let Err(error) = tauri::async_runtime::spawn_blocking(move || {
                shell::open_session_window(&app, &req.session, req.at);
            })
            .await
            {
                tracing::error!(%error, "session window worker failed");
            }
        }
    });
    // Launches that arrived while this one was starting.
    if let Some(wake) = app.state::<PendingWake>().ready() {
        wake.apply(app.handle());
    }
    // "Restart to update" in the window: the tray icon may be out of sight.
    let updating = handle.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            desktop::update_requested().await;
            updates::install_pending(&updating, "window_update");
        }
    });
    // Tray popover "Quit" arrives through the local API.
    tauri::async_runtime::spawn(async move {
        desktop::quit_requested().await;
        shell::quit(&handle, "local_api");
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
    const STREAMS: [u32; 3] = [-10i32 as u32, -11i32 as u32, -12i32 as u32];
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn SetStdHandle(which: u32, handle: *mut c_void) -> i32;
        fn AttachConsole(process: u32) -> i32;
    }
    // SAFETY: plain Win32 calls; existing redirected handles are preserved.
    unsafe {
        let valid = |handle: *mut c_void| !handle.is_null() && handle as isize != -1;
        let before = STREAMS.map(|stream| GetStdHandle(stream));
        if before.iter().any(|&handle| !valid(handle)) && AttachConsole(ATTACH_PARENT_PROCESS) != 0
        {
            for (stream, handle) in STREAMS.into_iter().zip(before) {
                if valid(handle) {
                    SetStdHandle(stream, handle);
                }
            }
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

    if serve::requested(&args) {
        #[cfg(windows)]
        attach_parent_console();
        return tauri::async_runtime::block_on(serve::run(&args));
    }

    let app = tauri::Builder::default()
        // Must be first: a second launch only wakes the running app.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            let Some(wake) = Wake::from_args(&args) else {
                return;
            };
            // A launch while this one is still starting (a login-item start, say) is
            // kept and carried out once the window and the tray exist.
            if let Some(wake) = app.state::<PendingWake>().hold_or_pass(wake) {
                wake.apply(app);
            }
        }))
        .manage(PendingWake::default())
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
        RunEvent::Reopen { .. } if app.try_state::<Shell>().is_some() => {
            shell::show_main(app, None)
        }
        _ => {}
    });
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_at_login_retries_failed_values_and_applies_changed_values_immediately() {
        let mut state = AutostartState::default();
        let now = Instant::now();
        assert!(state.due(false, now));
        state.record(false, false, now);
        assert!(!state.due(false, now + Duration::from_secs(59)));
        assert!(state.due(false, now + Duration::from_secs(60)));
        assert!(state.due(true, now));
        state.record(true, true, now);
        assert!(!state.due(true, now + Duration::from_secs(60)));
        assert!(state.due(false, now));
    }

    #[test]
    fn the_setting_found_at_the_start_is_not_a_new_choice() {
        let mut state = AutostartState::default();
        state.see(true);
        state.see(true);
        assert!(!state.chosen);
        state.see(false);
        assert!(state.chosen);
        state.see(true);
        assert!(state.chosen);
    }

    #[test]
    fn launches_during_the_start_are_kept_until_it_is_done() {
        let args = |list: &[&str]| list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        assert_eq!(Wake::from_args(&args(&[])), Some(Wake::Main));
        assert_eq!(Wake::from_args(&args(&[POPOVER_ARG])), Some(Wake::Popover));
        assert_eq!(Wake::from_args(&args(&[BACKGROUND_ARG])), None);

        let pending = PendingWake::default();
        assert_eq!(pending.hold_or_pass(Wake::Popover), None);
        assert_eq!(pending.hold_or_pass(Wake::Main), None);
        // The main window wins over a later popover toggle.
        assert_eq!(pending.hold_or_pass(Wake::Popover), None);
        assert_eq!(pending.ready(), Some(Wake::Main));
        assert_eq!(pending.hold_or_pass(Wake::Popover), Some(Wake::Popover));
        assert_eq!(pending.ready(), None);
    }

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
