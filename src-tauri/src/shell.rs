//! Shared state, the two windows (main + tray popover), navigation policy and quit.

use crate::strings;
use seeagents::ServerHandle;
use std::{
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Manager, PhysicalPosition, PhysicalSize, Theme, Url, WebviewUrl, WebviewWindow,
    webview::{NewWindowResponse, PageLoadEvent, WebviewWindowBuilder},
    window::Color,
};

pub const MAIN: &str = "main";
pub const POPOVER: &str = "tray";

const MAIN_SIZE: (f64, f64) = (1440.0, 900.0);
const MAIN_MIN: (f64, f64) = (960.0, 640.0);
pub const POPOVER_SIZE: (f64, f64) = (380.0, 600.0);
/// Gap between the popover and the tray icon / screen edge, in logical px.
const POPOVER_MARGIN: f64 = 8.0;
/// A click on the tray icon first blurs the popover (which hides it); that same
/// click must not open it again.
const POPOVER_REOPEN_GUARD: Duration = Duration::from_millis(300);

pub struct Shell {
    pub port: u16,
    /// The local API token; windows sign in with it (`?token=`, see `seeagents::security`).
    api_token: String,
    pub data_dir: PathBuf,
    server: Mutex<Option<ServerHandle>>,
    /// Set once the server taken out of `server` has finished stopping (or was given up on).
    stopped: Arc<Stopped>,
    quitting: AtomicBool,
    popover_hidden_at: Mutex<Option<Instant>>,
}

impl Shell {
    pub fn new(server: ServerHandle) -> Self {
        Self {
            port: server.port(),
            api_token: server.api_token().to_owned(),
            data_dir: server.data_dir().to_path_buf(),
            server: Mutex::new(Some(server)),
            stopped: Arc::default(),
            quitting: AtomicBool::new(false),
            popover_hidden_at: Mutex::new(None),
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// A page of our UI (`hash` = `#/…`) that signs itself in to the local API.
    pub fn ui_url(&self, hash: &str) -> String {
        format!("{}/?token={}{hash}", self.base_url(), self.api_token)
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::Relaxed)
    }

    fn take_server(&self) -> Option<ServerHandle> {
        self.server.lock().ok().and_then(|mut slot| slot.take())
    }
}

/// "The server has stopped", for every path that quits: the one that takes the
/// server stops it, the others wait here for it to finish instead of returning at once.
#[derive(Default)]
struct Stopped {
    done: Mutex<bool>,
    changed: Condvar,
}

impl Stopped {
    fn mark(&self) {
        if let Ok(mut done) = self.done.lock() {
            *done = true;
        }
        self.changed.notify_all();
    }

    /// `false` when `timeout` passed first.
    fn wait(&self, timeout: Duration) -> bool {
        let Ok(done) = self.done.lock() else {
            return true;
        };
        self.changed
            .wait_timeout_while(done, timeout, |done| !*done)
            .map(|(done, _)| *done)
            .unwrap_or(true)
    }
}

/// Is `url` a page of our own embedded server?
pub fn is_own_url(url: &Url, port: u16) -> bool {
    matches!(url.scheme(), "http")
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        && url.port_or_known_default() == Some(port)
}

/// Hand a link to the default browser. Only web links leave the app.
pub fn open_external(url: &Url) {
    if matches!(url.scheme(), "http" | "https" | "mailto")
        && let Err(error) = open::that_detached(url.as_str())
    {
        tracing::warn!(kind = ?error.kind(), "could not open a link in the default browser");
    }
}

/// `#/…` of a link to our own UI, defaulting to the workspace.
fn hash_of(url: &Url) -> String {
    match url.fragment() {
        Some(fragment) if fragment.starts_with('/') => format!("#{fragment}"),
        _ => "#/".to_owned(),
    }
}

/// Keep "system" as an unset override so the native window follows OS changes.
fn native_theme(preference: &str) -> Option<Theme> {
    match preference {
        "dark" => Some(Theme::Dark),
        "light" => Some(Theme::Light),
        _ => None,
    }
}

fn current_theme() -> Option<Theme> {
    native_theme(&seeagents::settings::current().theme)
}

/// Apply the saved preference to every window, including hidden ones. Read it
/// on the main thread so a queued update cannot restore an older preference.
pub fn sync_theme(app: &AppHandle) {
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        let theme = current_theme();
        for window in handle.webview_windows().into_values() {
            if let Err(error) = window.set_theme(theme) {
                tracing::warn!(%error, window = window.label(), "could not update window theme");
            }
        }
    }) {
        tracing::warn!(%error, "could not schedule window theme update");
    }
}

/// The native shell can count displays without asking for browser permissions.
pub fn display_count(app: &AppHandle) -> Option<usize> {
    app.available_monitors()
        .ok()
        .map(|monitors| monitors.len())
        .filter(|&n| n > 0)
}

pub fn publish_display_count(window: &WebviewWindow, count: usize) {
    let _ = window.eval(format!(
        "window.__seeagentsDisplayCount = {count}; window.dispatchEvent(new Event('seeagents-displays'));"
    ));
}

/// All desktop windows start with the saved theme before their first frame.
fn build_window(
    builder: WebviewWindowBuilder<'_, tauri::Wry, AppHandle>,
    app: &AppHandle,
    port: u16,
    label: &str,
) -> tauri::Result<WebviewWindow> {
    let theme = current_theme();
    let window = guard_navigation(builder.theme(theme), app, port, label)
        .on_page_load(|window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                crate::responsiveness::page_loaded(window.app_handle(), window.label());
                if let Some(count) = display_count(window.app_handle()) {
                    publish_display_count(&window, count);
                }
            }
        })
        .build()?;
    // A settings change may have arrived while the window was being created,
    // before it was registered for sync_theme's iteration.
    if current_theme() != theme {
        sync_theme(app);
    }
    Ok(window)
}

/// Windows only ever show our own server. Anything else opens in the default browser.
fn guard_navigation<'a>(
    builder: WebviewWindowBuilder<'a, tauri::Wry, AppHandle>,
    app: &AppHandle,
    port: u16,
    label: &str,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    let for_new_window = app.clone();
    let for_sign_in = app.clone();
    let label = label.to_owned();
    builder
        .initialization_script("window.__seeagentsNativeSignIn = true;")
        .initialization_script(if cfg!(any(target_os = "macos", windows)) {
            "window.__seeagentsDictation = true;"
        } else {
            ""
        })
        // Match the web app's initial dark palette before its theme preference loads.
        .background_color(Color(0x26, 0x26, 0x24, 0xff))
        // Let the page see dropped files as HTML drop events (image attachments):
        // on Windows the native handler would swallow them. No Tauri drop events are used.
        .disable_drag_drop_handler()
        .on_navigation(move |url| {
            // Re-open only this trusted WebView, using the same sign-in path as
            // launch. The destination always comes from our own Shell.
            if is_own_url(url, port) && url.path() == "/__seeagents/reauth" {
                let app = for_sign_in.clone();
                let label = label.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(window) = app.get_webview_window(&label)
                        && let Ok(current) = window.url()
                        && is_own_url(&current, port)
                        && let Ok(destination) =
                            app.state::<Shell>().ui_url(&hash_of(&current)).parse()
                    {
                        let _ = window.navigate(destination);
                    }
                });
                return false;
            }
            if is_own_url(url, port) || url.as_str() == "about:blank" {
                return true;
            }
            open_external(url);
            false
        })
        .on_new_window(move |url, _features| {
            if is_own_url(&url, port) {
                // A link from the tray popover (or `target="_blank"` to ourselves):
                // show it in the main window instead of a second one.
                let app = for_new_window.clone();
                let hash = hash_of(&url);
                if hash == "#/temporary" {
                    tauri::async_runtime::spawn_blocking(move || {
                        build_session_window(&app, "#/temporary", None);
                    });
                } else {
                    tauri::async_runtime::spawn(async move {
                        hide_popover(&app);
                        show_main(&app, Some(&hash));
                    });
                }
            } else {
                open_external(&url);
            }
            NewWindowResponse::Deny
        })
}

/// Default size, shrunk to fit a small screen.
fn main_sizes(work: Option<(f64, f64)>) -> ((f64, f64), (f64, f64)) {
    let (max_w, max_h) = work.map_or(MAIN_SIZE, |(w, h)| {
        ((w - 32.0).max(1.0), (h - 64.0).max(1.0))
    });
    (
        (MAIN_SIZE.0.min(max_w), MAIN_SIZE.1.min(max_h)),
        (MAIN_MIN.0.min(max_w), MAIN_MIN.1.min(max_h)),
    )
}

pub fn create_main(app: &AppHandle, show: bool) -> tauri::Result<WebviewWindow> {
    let shell = app.state::<Shell>();
    let url: Url = shell.ui_url("").parse().expect("loopback url");
    let work = app.primary_monitor().ok().flatten().map(|monitor| {
        let size = monitor
            .work_area()
            .size
            .to_logical::<f64>(monitor.scale_factor());
        (size.width, size.height)
    });
    let ((width, height), (min_w, min_h)) = main_sizes(work);
    let builder = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::External(url))
        .title("SeeAgents")
        .inner_size(width, height)
        .min_inner_size(min_w, min_h)
        .center()
        .visible(false);
    // The window-state plugin restores the saved size and position while the window is
    // still hidden, so it never jumps.
    let window = build_window(builder, app, shell.port, MAIN)?;
    if show {
        window.show()?;
        let _ = window.set_focus();
    }
    Ok(window)
}

/// Bring the main window to the front, optionally on a route (`#/settings`,
/// `#/?open=<provider>:<id>`).
pub fn show_main(app: &AppHandle, hash: Option<&str>) {
    let window = match app.get_webview_window(MAIN) {
        Some(window) => window,
        None => match create_main(app, false) {
            Ok(window) => window,
            Err(error) => {
                tracing::error!(%error, "could not create the main window");
                return;
            }
        },
    };
    if let Some(hash) = hash {
        // JSON string literal = safely quoted for JS.
        let literal = serde_json::Value::String(hash.to_owned()).to_string();
        // Also when that is the address already: Settings may show another tab by now.
        let _ = window.eval(format!(
            "if (window.location.hash === {literal}) window.dispatchEvent(new HashChangeEvent('hashchange')); else window.location.hash = {literal};"
        ));
    }
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

fn drop_position((x, y): (f64, f64), width: f64, work: (f64, f64, f64, f64)) -> (f64, f64) {
    let (left, top, w, h) = work;
    (
        (x - width / 2.0).clamp(left, left + (w - width).max(0.0)),
        (y - 20.0).clamp(top, top + (h - 40.0).max(0.0)),
    )
}

/// A window that shows one session (dragged out of the main window). Each gets its
/// own label; its layout is never saved, so it cannot disturb the main window's.
pub fn open_session_window(app: &AppHandle, session: &str, at: Option<(f64, f64)>) {
    let encoded: String = url::form_urlencoded::byte_serialize(session.as_bytes()).collect();
    build_session_window(app, &format!("#/?solo={encoded}"), at);
}

fn build_session_window(app: &AppHandle, hash: &str, at: Option<(f64, f64)>) {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let label = format!("session-{n}");
    let shell = app.state::<Shell>();
    let Ok(url) = shell.ui_url(hash).parse::<Url>() else {
        return;
    };
    let (width, height) = (900.0, 720.0);
    let mut builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url))
        .title("SeeAgents")
        .inner_size(width, height)
        .min_inner_size(520.0, 420.0);
    builder = match at {
        // Centre the top bar under the pointer, where the session was dropped.
        Some((x, y)) => {
            let position = app
                .available_monitors()
                .unwrap_or_default()
                .iter()
                .find_map(|m| {
                    let scale = m.scale_factor();
                    let origin = m.position().to_logical::<f64>(scale);
                    let size = m.size().to_logical::<f64>(scale);
                    if !(origin.x..origin.x + size.width).contains(&x)
                        || !(origin.y..origin.y + size.height).contains(&y)
                    {
                        return None;
                    }
                    let area = m.work_area();
                    let p = area.position.to_logical::<f64>(scale);
                    let size = area.size.to_logical::<f64>(scale);
                    Some(drop_position(
                        (x, y),
                        width,
                        (p.x, p.y, size.width, size.height),
                    ))
                })
                .unwrap_or((x - width / 2.0, y - 20.0));
            builder.position(position.0, position.1)
        }
        None => builder.center(),
    };
    match build_window(builder, app, shell.port, &label) {
        Ok(window) => {
            let _ = window.set_focus();
        }
        Err(error) => tracing::error!(%error, "could not open a session window"),
    }
}

/// Open one session in the focused pane of the main window.
#[cfg(any(windows, target_os = "macos"))]
pub fn open_session(app: &AppHandle, key: &str) {
    let encoded: String = url::form_urlencoded::byte_serialize(key.as_bytes()).collect();
    show_main(app, Some(&format!("#/?open={encoded}")));
}

/// Suppress completion notices only for the session being read. The saved
/// layout may lag behind a pane switch or belong to another window.
pub async fn visible_sessions(app: &AppHandle) -> Vec<String> {
    let Some(window) = app.webview_windows().into_values().find(|w| {
        (w.label() == MAIN || w.label().starts_with("session-"))
            && w.is_visible().unwrap_or(false)
            && w.is_focused().unwrap_or(false)
            && !w.is_minimized().unwrap_or(true)
    }) else {
        return Vec::new();
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let script = r#"document.hidden || !document.hasFocus() ? [] :
        [...document.querySelectorAll('.panes-wrap:not([inert]) .panes .focused[data-pane-key]')]
            .filter(p => {
                const r = p.getBoundingClientRect();
                const view = p.closest('.panes').getBoundingClientRect();
                return Math.min(r.right, view.right, innerWidth) > Math.max(r.left, view.left, 0)
                    && Math.min(r.bottom, view.bottom, innerHeight) > Math.max(r.top, view.top, 0);
            })
            .map(p => p.dataset.paneKey)"#;
    if window
        .eval_with_callback(script, move |json| {
            let _ = tx.try_send(json);
        })
        .is_err()
    {
        return Vec::new();
    }
    let Ok(Some(json)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await else {
        return Vec::new();
    };
    serde_json::from_str(&json).unwrap_or_default()
}

/// Closing the main window keeps the app in the tray; say so once.
pub fn hide_main_to_tray(app: &AppHandle, window: &tauri::Window) {
    let _ = window.hide();
    let shell = app.state::<Shell>();
    let flag = shell.data_dir.join("shell.json");
    let seen = std::fs::read_to_string(&flag)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|doc| doc.get("closeHintShown").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    if seen {
        return;
    }
    let _ = std::fs::write(
        &flag,
        serde_json::json!({ "closeHintShown": true }).to_string(),
    );
    let lang = seeagents::desktop::language();
    crate::notify::plain(app, "SeeAgents", strings::close_hint(lang));
}

// ---------------------------------------------------------------- tray popover

/// Where to put a popover of `size` for a tray icon at `icon` (x, y, w, h) inside the
/// monitor work area `work` (x, y, w, h); everything in physical px. Above the icon
/// when the icon is in the lower half of the screen (Windows taskbar), below it
/// otherwise (macOS menu bar), always fully inside the work area.
pub fn popover_position(
    icon: (f64, f64, f64, f64),
    work: (f64, f64, f64, f64),
    size: (f64, f64),
    margin: f64,
) -> (i32, i32) {
    let icon_center_x = icon.0 + icon.2 / 2.0;
    let icon_center_y = icon.1 + icon.3 / 2.0;
    let below = icon_center_y < work.1 + work.3 / 2.0;
    let x = icon_center_x - size.0 / 2.0;
    let y = if below {
        icon.1 + icon.3 + margin
    } else {
        icon.1 - size.1 - margin
    };
    let clamp = |value: f64, low: f64, high: f64| {
        if high < low {
            low
        } else {
            value.clamp(low, high)
        }
    };
    let x = clamp(x, work.0 + margin, work.0 + work.2 - size.0 - margin);
    let y = clamp(y, work.1 + margin, work.1 + work.3 - size.1 - margin);
    (x.round() as i32, y.round() as i32)
}

fn create_popover(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let shell = app.state::<Shell>();
    let url: Url = shell.ui_url("#/tray").parse().expect("loopback url");
    let builder = WebviewWindowBuilder::new(app, POPOVER, WebviewUrl::External(url))
        .title("SeeAgents")
        .inner_size(POPOVER_SIZE.0, POPOVER_SIZE.1)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(true)
        .visible(false);
    build_window(builder, app, shell.port, POPOVER)
}

pub fn hide_popover(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(POPOVER)
        && window.is_visible().unwrap_or(false)
    {
        let _ = window.hide();
        tracing::info!("tray popover hidden");
        note_popover_hidden(app);
    }
}

pub fn note_popover_hidden(app: &AppHandle) {
    if let Ok(mut at) = app.state::<Shell>().popover_hidden_at.lock() {
        *at = Some(Instant::now());
    }
}

/// Left click on the tray icon. `icon` is the icon's rectangle in physical px.
/// Must not run on the main thread (it may create a window).
pub fn toggle_popover(app: &AppHandle, icon: (f64, f64, f64, f64)) {
    let shell = app.state::<Shell>();
    if let Some(window) = app.get_webview_window(POPOVER)
        && window.is_visible().unwrap_or(false)
    {
        hide_popover(app);
        return;
    }
    let just_hidden = shell
        .popover_hidden_at
        .lock()
        .ok()
        .and_then(|at| *at)
        .is_some_and(|at| at.elapsed() < POPOVER_REOPEN_GUARD);
    if just_hidden {
        return;
    }
    let window = match app.get_webview_window(POPOVER) {
        Some(window) => window,
        None => match create_popover(app) {
            Ok(window) => window,
            Err(error) => {
                tracing::error!(%error, "could not create the tray popover");
                return;
            }
        },
    };

    let monitor = app
        .monitor_from_point(icon.0 + icon.2 / 2.0, icon.1 + icon.3 / 2.0)
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten());
    if let Some(monitor) = monitor {
        let scale = monitor.scale_factor().max(0.5);
        let work = monitor.work_area();
        let size = (POPOVER_SIZE.0 * scale, POPOVER_SIZE.1 * scale);
        let (x, y) = popover_position(
            icon,
            (
                f64::from(work.position.x),
                f64::from(work.position.y),
                f64::from(work.size.width),
                f64::from(work.size.height),
            ),
            size,
            POPOVER_MARGIN * scale,
        );
        // Move first (the window may change monitor and DPI), then size, then settle.
        let _ = window.set_position(PhysicalPosition::new(x, y));
        let _ = window.set_size(PhysicalSize::new(
            size.0.round() as u32,
            size.1.round() as u32,
        ));
        let _ = window.set_position(PhysicalPosition::new(x, y));
        tracing::info!(icon = ?icon, x, y, "tray popover shown");
    }
    let _ = window.show();
    let _ = window.set_focus();
}

// ---------------------------------------------------------------- quit

/// The longest a quit waits for the server to stop.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(10);

/// Stop the embedded server (waits for in-flight requests, removes `server.json`).
/// Safe to call more than once. Must not be called from an async task.
pub fn stop_server_blocking(app: &AppHandle) {
    let Some(shell) = app.try_state::<Shell>() else {
        return;
    };
    if let Some(server) = shell.take_server() {
        // The app must quit even if a part of the clean-up never returns: the
        // shutdown runs on the async runtime and the main thread waits for it at
        // most SHUTDOWN_WAIT.
        let stopped = Arc::clone(&shell.stopped);
        tauri::async_runtime::spawn(async move {
            server.shutdown().await;
            stopped.mark();
        });
    }
    // Whoever took the server (this call, the tray's Quit, the update hook) is stopping
    // it: wait for that to finish, at most 10 s, so the process does not end mid-way.
    let mut stopped = shell.stopped.wait(SHUTDOWN_WAIT);
    // A rewind has moved files aside: ending now would leave them missing. Each step
    // of it has a time limit of its own.
    while !stopped && seeagents::desktop::restoring_files() {
        stopped = shell.stopped.wait(Duration::from_secs(1));
        if !seeagents::desktop::restoring_files() {
            stopped = shell.stopped.wait(SHUTDOWN_WAIT);
        }
    }
    if !stopped {
        tracing::warn!("desktop exit timed out waiting for server shutdown");
        eprintln!("SeeAgents: server shutdown did not finish in time; quitting anyway");
        shell.stopped.mark();
    }
}

/// Is the embedded server still up (not yet stopped for a quit or an update)?
pub fn server_running(app: &AppHandle) -> bool {
    app.try_state::<Shell>()
        .is_some_and(|shell| shell.server.lock().is_ok_and(|slot| slot.is_some()))
}

/// Has a quit begun?
pub fn is_quitting(app: &AppHandle) -> bool {
    app.try_state::<Shell>()
        .is_some_and(|shell| shell.is_quitting())
}

/// Quit for good: tray menu, tray popover button, or an update that needs a restart.
pub fn quit(app: &AppHandle, source: &'static str) {
    let shell = app.state::<Shell>();
    if shell.quitting.swap(true, Ordering::SeqCst) {
        return;
    }
    tracing::info!(source, "Desktop quit requested");
    let server = shell.take_server();
    let stopped = Arc::clone(&shell.stopped);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(server) = server {
            // Never let a stuck clean-up keep the app from quitting.
            let mut shutdown = tauri::async_runtime::spawn(server.shutdown());
            let mut done = tokio::time::timeout(SHUTDOWN_WAIT, &mut shutdown)
                .await
                .is_ok();
            // A rewind has moved files aside: ending now would leave them missing. Each step
            // of it has a time limit of its own.
            while !done && seeagents::desktop::restoring_files() {
                done = tokio::time::timeout(Duration::from_secs(1), &mut shutdown)
                    .await
                    .is_ok();
                if !done && !seeagents::desktop::restoring_files() {
                    done = tokio::time::timeout(SHUTDOWN_WAIT, &mut shutdown)
                        .await
                        .is_ok();
                }
            }
            if !done {
                tracing::warn!("tray quit timed out waiting for server shutdown");
            }
            stopped.mark();
        }
        app.exit(0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_theme_preserves_explicit_preferences_and_system_following() {
        assert_eq!(native_theme("dark"), Some(Theme::Dark));
        assert_eq!(native_theme("light"), Some(Theme::Light));
        assert_eq!(native_theme("system"), None);
        assert_eq!(native_theme("unknown"), None);
        assert_eq!(native_theme(&seeagents::Settings::default().theme), None);
    }

    #[test]
    fn small_work_area_caps_default_and_minimum() {
        assert_eq!(
            main_sizes(Some((1024.0, 550.0))),
            ((992.0, 486.0), (960.0, 486.0))
        );
        assert_eq!(main_sizes(None), (MAIN_SIZE, MAIN_MIN));
    }

    #[test]
    fn drop_stays_on_monitor_above_primary() {
        let work = (-100.0, -1080.0, 1920.0, 1040.0);
        assert_eq!(drop_position((650.0, -500.0), 900.0, work), (200.0, -520.0));
        assert_eq!(
            drop_position((-50.0, -1075.0), 900.0, work),
            (-100.0, -1080.0)
        );
    }

    #[test]
    fn a_second_quit_waits_for_the_first_one_to_finish() {
        let stopped = Arc::new(Stopped::default());
        assert!(
            !stopped.wait(Duration::from_millis(20)),
            "nothing stopped yet"
        );

        let by_first = Arc::clone(&stopped);
        let first = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            by_first.mark();
        });
        let started = Instant::now();
        assert!(stopped.wait(Duration::from_secs(5)));
        assert!(started.elapsed() >= Duration::from_millis(90));
        first.join().unwrap();
        // Later calls return at once.
        assert!(stopped.wait(Duration::ZERO));
    }

    #[test]
    fn only_the_embedded_server_counts_as_our_own_page() {
        let own = |raw: &str| is_own_url(&raw.parse().unwrap(), 4747);
        assert!(own("http://127.0.0.1:4747/"));
        assert!(own("http://127.0.0.1:4747/#/settings"));
        assert!(own("http://localhost:4747/api/health"));
        assert!(!own("http://127.0.0.1:4748/"));
        assert!(!own("https://127.0.0.1:4747/"));
        assert!(!own("http://127.0.0.1.example.com:4747/"));
        assert!(!own("http://example.com/"));
        assert!(!own("https://github.com/parkhb1181/seeagents"));
        assert!(!own("file:///C:/Windows/win.ini"));
    }

    #[test]
    fn links_to_ourselves_keep_their_route() {
        let hash = |raw: &str| hash_of(&raw.parse().unwrap());
        assert_eq!(hash("http://127.0.0.1:4747/#/settings"), "#/settings");
        assert_eq!(
            hash("http://127.0.0.1:4747/#/?open=claude%3Aabc"),
            "#/?open=claude%3Aabc"
        );
        assert_eq!(hash("http://127.0.0.1:4747/"), "#/");
        assert_eq!(hash("http://127.0.0.1:4747/#main"), "#/");
    }

    #[test]
    fn popover_sits_above_a_bottom_taskbar_icon() {
        // 1920×1080 screen, 48 px taskbar at the bottom, icon near the right end.
        let work = (0.0, 0.0, 1920.0, 1032.0);
        let icon = (1700.0, 1044.0, 24.0, 24.0);
        let (x, y) = popover_position(icon, work, (380.0, 600.0), 8.0);
        assert_eq!(x, 1712 - 190);
        assert_eq!(y, 1032 - 600 - 8, "kept inside the work area");
    }

    #[test]
    fn popover_never_leaves_the_screen() {
        let work = (0.0, 0.0, 1920.0, 1032.0);
        // Icon at the far right edge.
        let (x, _) = popover_position((1900.0, 1044.0, 16.0, 16.0), work, (380.0, 600.0), 8.0);
        assert_eq!(x, 1920 - 380 - 8);
        // Taskbar on the left: icon outside the work area on the left.
        let work_left = (48.0, 0.0, 1872.0, 1080.0);
        let (x, y) = popover_position((12.0, 1000.0, 24.0, 24.0), work_left, (380.0, 600.0), 8.0);
        assert_eq!(x, 56);
        assert_eq!(y, 1000 - 600 - 8);
        // A second monitor left of the primary one (negative coordinates).
        let work_neg = (-1920.0, 0.0, 1920.0, 1040.0);
        let (x, y) = popover_position((-100.0, 1050.0, 24.0, 24.0), work_neg, (380.0, 600.0), 8.0);
        assert!((-1920 + 8..=-380 - 8).contains(&x));
        assert_eq!(y, 1040 - 600 - 8);
    }

    #[test]
    fn popover_drops_below_a_menu_bar_icon() {
        // macOS: menu bar at the top, work area starts below it.
        let work = (0.0, 25.0, 1440.0, 875.0);
        let (x, y) = popover_position((1200.0, 0.0, 30.0, 24.0), work, (380.0, 600.0), 8.0);
        assert_eq!(x, 1215 - 190);
        assert_eq!(y, 33, "clamped under the menu bar");
    }

    #[test]
    fn popover_on_a_tiny_screen_stays_at_the_top_left_margin() {
        let (x, y) = popover_position(
            (300.0, 500.0, 16.0, 16.0),
            (0.0, 0.0, 320.0, 480.0),
            (380.0, 600.0),
            8.0,
        );
        assert_eq!((x, y), (8, 8));
    }
}
