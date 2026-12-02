//! `POST /api/sessions/focus`: bring the terminal or app window that owns a session
//! to the front.
//!
//! 1. Find the owning process (Claude Code's pid registry, else an agent process in
//!    the session's working directory).
//! 2. Walk up its parent chain to the first process that has a visible top-level
//!    window (the terminal host, the IDE, the desktop app) and activate it
//!    (Windows), or activate the `.app` bundle that contains it (macOS).
//! 3. A session that lives in the desktop app, or that nothing is running, is opened
//!    through the app's own deep link instead.
//!
//! A session that a terminal process is running right now is never sent to the
//! desktop app by deep link when its window can not be found: that would resume the
//! same conversation in a second writer.
//!
//! Window titles and process names are only compared in memory; nothing is logged
//! or returned.

use crate::{board, models::ProviderKind, platform, sessions};
use serde::Serialize;
use std::collections::HashMap;

/// Answer of `POST /api/sessions/focus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FocusResult {
    pub ok: bool,
    /// `window` (brought to the front) | `flash` (the OS refused; its taskbar button
    /// flashes) | `deeplink` | `app` (the app was activated, not a specific session) | `none`
    pub method: &'static str,
    /// Why nothing was focused, when `ok` is false:
    /// `session_not_found` | `window_not_found` | `unsupported`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

impl FocusResult {
    fn done(method: &'static str) -> Self {
        Self {
            ok: true,
            method,
            reason: None,
        }
    }

    fn failed(reason: &'static str) -> Self {
        Self {
            ok: false,
            method: "none",
            reason: Some(reason),
        }
    }
}

/// One process of the table: its parent, executable name and path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcInfo {
    pub parent: Option<u32>,
    pub name: String,
    pub exe: String,
}

/// A visible top-level window.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))] // only Windows enumerates windows
pub struct TopWindow {
    pub handle: isize,
    pub pid: u32,
    pub title: String,
}

/// System processes that sit above every terminal: their windows (taskbar, desktop)
/// are never the answer, so the walk stops before them.
fn is_session_root(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    matches!(
        name,
        "explorer"
            | "svchost"
            | "services"
            | "wininit"
            | "winlogon"
            | "sihost"
            | "system"
            | "launchd"
            | "systemd"
            | "init"
            | "loginwindow"
    )
}

/// `pid`, its parent, grandparent, ... up to (not including) the session root.
/// Our own process is skipped: focusing ourselves is never what the user asked for.
pub fn ancestor_chain(pid: u32, table: &HashMap<u32, ProcInfo>, own_pid: u32) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut current = Some(pid);
    while let Some(id) = current {
        if id == 0 || chain.contains(&id) || chain.len() >= 24 {
            break;
        }
        let Some(info) = table.get(&id) else {
            // Unknown process: keep the pid itself (it may still own a window), stop climbing.
            if chain.is_empty() {
                chain.push(id);
            }
            break;
        };
        if is_session_root(&info.name) {
            break;
        }
        if id != own_pid {
            chain.push(id);
        }
        current = info.parent;
    }
    chain
}

/// The window to activate: the first process of the chain that has windows wins;
/// among its windows prefer one whose title mentions the session's folder, else the
/// first (windows are listed front to back).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn pick_window<'a>(
    chain: &[u32],
    windows: &'a [TopWindow],
    folder_hint: Option<&str>,
) -> Option<&'a TopWindow> {
    let hint = folder_hint.map(str::to_lowercase).filter(|h| !h.is_empty());
    chain.iter().find_map(|pid| {
        let mut owned = windows.iter().filter(|w| w.pid == *pid).peekable();
        owned.peek()?;
        let owned: Vec<&TopWindow> = owned.collect();
        hint.as_deref()
            .and_then(|h| {
                owned
                    .iter()
                    .find(|w| w.title.to_lowercase().contains(h))
                    .copied()
            })
            .or_else(|| owned.first().copied())
    })
}

/// `/Applications/iTerm.app/Contents/MacOS/iTerm2` -> `/Applications/iTerm.app`
pub fn app_bundle_of(exe: &str) -> Option<String> {
    let marker = ".app/Contents/MacOS/";
    let end = exe.find(marker)?;
    Some(exe[..end + ".app".len()].to_owned())
}

fn folder_of(cwd: &str) -> Option<String> {
    cwd.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn process_table() -> HashMap<u32, ProcInfo> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet),
    );
    system
        .processes()
        .iter()
        .map(|(pid, process)| {
            (
                pid.as_u32(),
                ProcInfo {
                    parent: process.parent().map(|p| p.as_u32()),
                    name: process.name().to_string_lossy().into_owned(),
                    exe: process
                        .exe()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                },
            )
        })
        .collect()
}

/// macOS: activate the application bundle that contains the owning process.
fn open_owning_app(chain: &[u32], table: &HashMap<u32, ProcInfo>) -> Option<&'static str> {
    let bundle = chain
        .iter()
        .filter_map(|pid| table.get(pid))
        .find_map(|info| app_bundle_of(&info.exe))?;
    std::process::Command::new("/usr/bin/open")
        .args(["-a", &bundle])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()
        .filter(|status| status.success())
        .map(|_| "app")
}

#[cfg(windows)]
mod win {
    use super::{TopWindow, pick_window};
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, EnumWindows, FLASHW_ALL,
        FLASHW_TIMERNOFG, FLASHWINFO, FlashWindowEx, GW_OWNER, GWL_EXSTYLE, GetForegroundWindow,
        GetWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
        IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow, WS_EX_TOOLWINDOW,
    };
    use windows_sys::core::BOOL;

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `&mut Vec<TopWindow>` passed to `EnumWindows` below,
        // which outlives the enumeration; the callback runs on the calling thread.
        let out = unsafe { &mut *(lparam as *mut Vec<TopWindow>) };
        // SAFETY: plain Win32 queries on a window handle supplied by the system.
        unsafe {
            if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
                return 1;
            }
            if (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW != 0 {
                return 1;
            }
            let length = GetWindowTextLengthW(hwnd);
            if length <= 0 {
                return 1;
            }
            let mut buffer = vec![0u16; length as usize + 1];
            let copied = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 {
                out.push(TopWindow {
                    handle: hwnd as isize,
                    pid,
                    title: String::from_utf16_lossy(&buffer[..copied.max(0) as usize]),
                });
            }
        }
        1
    }

    fn top_windows() -> Vec<TopWindow> {
        let mut windows: Vec<TopWindow> = Vec::new();
        // SAFETY: `collect` only dereferences `lparam` as the vector passed here.
        unsafe {
            EnumWindows(Some(collect), &mut windows as *mut Vec<TopWindow> as LPARAM);
        }
        windows
    }

    /// Activate the window. Windows only lets the foreground process hand focus away,
    /// so when a plain request is refused we attach to the foreground thread's input
    /// queue for the duration of the call; if that is refused too the taskbar button
    /// flashes instead.
    fn activate(handle: isize) -> &'static str {
        let hwnd = handle as HWND;
        // SAFETY: Win32 calls on a top-level window handle we just enumerated. A handle
        // that died in between makes the calls fail, which is handled below.
        unsafe {
            AllowSetForegroundWindow(ASFW_ANY);
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            let mut focused = SetForegroundWindow(hwnd) != 0 && GetForegroundWindow() == hwnd;
            if !focused {
                let foreground = GetForegroundWindow();
                let foreground_thread = if foreground.is_null() {
                    0
                } else {
                    GetWindowThreadProcessId(foreground, std::ptr::null_mut())
                };
                let this_thread = GetCurrentThreadId();
                let attached = foreground_thread != 0
                    && foreground_thread != this_thread
                    && AttachThreadInput(this_thread, foreground_thread, 1) != 0;
                BringWindowToTop(hwnd);
                SetForegroundWindow(hwnd);
                if attached {
                    AttachThreadInput(this_thread, foreground_thread, 0);
                }
                focused = GetForegroundWindow() == hwnd;
            }
            if focused {
                return "window";
            }
            let info = FLASHWINFO {
                cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                hwnd,
                dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
                uCount: 3,
                dwTimeout: 0,
            };
            FlashWindowEx(&info);
        }
        "flash"
    }

    pub fn focus(chain: &[u32], folder_hint: Option<&str>) -> Option<&'static str> {
        let windows = top_windows();
        pick_window(chain, &windows, folder_hint).map(|window| activate(window.handle))
    }
}

#[cfg(windows)]
fn focus_native_window(chain: &[u32], folder_hint: Option<&str>) -> Option<&'static str> {
    win::focus(chain, folder_hint)
}

#[cfg(not(windows))]
fn focus_native_window(_chain: &[u32], _folder_hint: Option<&str>) -> Option<&'static str> {
    None
}

/// Blocking: process table + window enumeration. Returns the method used.
fn focus_owner_window(pid: u32, folder_hint: Option<String>) -> Option<&'static str> {
    let table = process_table();
    let chain = ancestor_chain(pid, &table, std::process::id());
    if chain.is_empty() {
        return None;
    }
    if cfg!(target_os = "macos") {
        return open_owning_app(&chain, &table);
    }
    focus_native_window(&chain, folder_hint.as_deref())
}

fn provider_code(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Claude => "claude",
        ProviderKind::Codex => "codex",
        ProviderKind::Antigravity => "antigravity",
    }
}

async fn focus_window(pid: u32, cwd: Option<&str>) -> Option<&'static str> {
    let hint = cwd.and_then(folder_of);
    tokio::task::spawn_blocking(move || focus_owner_window(pid, hint))
        .await
        .ok()
        .flatten()
}

/// Focus the window that owns `id`, or open it in its native app.
pub async fn focus_session(provider: ProviderKind, id: &str) -> FocusResult {
    if provider == ProviderKind::Antigravity {
        // Antigravity has no per-conversation link and keeps no session logs we attribute:
        // open the app that hosts it (Antigravity, or Gemini where `agy` ships inside).
        for app in platform::ANTIGRAVITY_APPS {
            if platform::open_app(app).await {
                return FocusResult::done("app");
            }
        }
        return FocusResult::failed("unsupported");
    }
    let code = provider_code(provider);
    let lookup_id = id.to_owned();
    let owner = tokio::task::spawn_blocking(move || board::session_owner(code, &lookup_id))
        .await
        .unwrap_or_default();
    if !owner.found {
        return FocusResult::failed("session_not_found");
    }

    let terminal_owner = owner.pid.filter(|_| !owner.desktop_hosted);
    if let Some(pid) = terminal_owner {
        return match focus_window(pid, owner.cwd.as_deref()).await {
            Some(method) => FocusResult::done(method),
            // Deliberately no deep link: the desktop app would resume a conversation
            // that a terminal process is writing right now.
            None => FocusResult::failed("window_not_found"),
        };
    }

    // Building the link reads the desktop app's session index from disk.
    let (link_id, link_cwd) = (id.to_owned(), owner.cwd.clone());
    let deep_link = tokio::task::spawn_blocking(move || {
        sessions::build_session_deep_link(provider, Some(&link_id), link_cwd.as_deref())
    })
    .await
    .ok()
    .flatten();
    if let Some((url, _)) = deep_link
        && platform::open_deep_link(&url, provider == ProviderKind::Codex).await
    {
        return FocusResult::done("deeplink");
    }
    if let Some(pid) = owner.pid
        && let Some(method) = focus_window(pid, owner.cwd.as_deref()).await
    {
        return FocusResult::done(method);
    }
    let app = if provider == ProviderKind::Codex {
        "Codex"
    } else {
        "Claude"
    };
    if platform::open_app(app).await {
        return FocusResult::done("app");
    }
    FocusResult::failed("window_not_found")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[(u32, Option<u32>, &str)]) -> HashMap<u32, ProcInfo> {
        rows.iter()
            .map(|(pid, parent, name)| {
                (
                    *pid,
                    ProcInfo {
                        parent: *parent,
                        name: (*name).to_owned(),
                        exe: String::new(),
                    },
                )
            })
            .collect()
    }

    fn window(handle: isize, pid: u32, title: &str) -> TopWindow {
        TopWindow {
            handle,
            pid,
            title: title.to_owned(),
        }
    }

    #[test]
    fn chain_climbs_to_the_terminal_host_and_stops_at_the_session_root() {
        let procs = table(&[
            (50, Some(40), "claude.exe"),
            (40, Some(30), "node.exe"),
            (30, Some(20), "pwsh.exe"),
            (20, Some(10), "WindowsTerminal.exe"),
            (10, Some(4), "explorer.exe"),
            (4, None, "System"),
        ]);
        assert_eq!(ancestor_chain(50, &procs, 999), [50, 40, 30, 20]);
        // Our own process is never a candidate.
        assert_eq!(ancestor_chain(50, &procs, 30), [50, 40, 20]);
        // A pid that is gone still gets one try; cycles and pid 0 end the walk.
        assert_eq!(ancestor_chain(777, &procs, 999), [777]);
        let looped = table(&[(1, Some(2), "a"), (2, Some(1), "b")]);
        assert_eq!(ancestor_chain(1, &looped, 999), [1, 2]);
        assert!(ancestor_chain(0, &procs, 999).is_empty());
        assert!(ancestor_chain(10, &procs, 999).is_empty());
    }

    #[test]
    fn nearest_ancestor_with_a_window_wins_and_the_folder_breaks_ties() {
        let windows = [
            window(1, 20, "Windows PowerShell"),
            window(2, 20, "seeagents - build"),
            window(3, 99, "Unrelated"),
            window(4, 10, "Program Manager"),
        ];
        let chain = [50, 40, 30, 20];
        assert_eq!(pick_window(&chain, &windows, None).unwrap().handle, 1);
        assert_eq!(
            pick_window(&chain, &windows, Some("SeeAgents"))
                .unwrap()
                .handle,
            2
        );
        assert_eq!(
            pick_window(&chain, &windows, Some("no-such-folder"))
                .unwrap()
                .handle,
            1
        );
        // The process itself owning a window beats its ancestors.
        let own = [window(9, 50, "claude"), window(1, 20, "Terminal")];
        assert_eq!(pick_window(&chain, &own, None).unwrap().handle, 9);
        assert!(pick_window(&[50, 40], &windows, None).is_none());
        assert!(pick_window(&[], &windows, None).is_none());
    }

    #[test]
    fn finds_the_macos_bundle_of_an_executable() {
        assert_eq!(
            app_bundle_of("/Applications/iTerm.app/Contents/MacOS/iTerm2").as_deref(),
            Some("/Applications/iTerm.app")
        );
        assert_eq!(
            app_bundle_of("/Applications/Visual Studio Code.app/Contents/MacOS/Electron")
                .as_deref(),
            Some("/Applications/Visual Studio Code.app")
        );
        assert_eq!(app_bundle_of("/usr/local/bin/claude"), None);
        assert_eq!(
            folder_of("C:\\work\\seeagents\\").as_deref(),
            Some("seeagents")
        );
        assert_eq!(folder_of("/"), None);
    }

    #[test]
    fn result_serializes_to_the_documented_shape() {
        assert_eq!(
            serde_json::to_value(FocusResult::done("window")).unwrap(),
            serde_json::json!({ "ok": true, "method": "window" })
        );
        assert_eq!(
            serde_json::to_value(FocusResult::failed("session_not_found")).unwrap(),
            serde_json::json!({ "ok": false, "method": "none", "reason": "session_not_found" })
        );
    }
}
