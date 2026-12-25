//! Cross-platform shims (Windows + macOS, best effort on Linux) for everything
//! nocap originally did through hard-coded macOS binaries (`/usr/bin/open`,
//! `pbcopy`, `/bin/kill`, Unix-only PATH handling).

use std::path::{Path, PathBuf};
use tokio::process::Command;

// ------------------------------------------------------------
// Background processes
// ------------------------------------------------------------

/// `CREATE_NO_WINDOW`. The desktop app has no console of its own, so on Windows
/// every console program it starts (git, netstat, taskkill, the agent CLIs, ...)
/// would otherwise get a console window that flashes up and closes again.
#[cfg(windows)]
pub const NO_WINDOW: u32 = 0x0800_0000;

/// Start a child process without a console window (Windows; a no-op elsewhere).
/// `creation_flags` replaces earlier flags: code that also needs another flag sets
/// both at once, `NO_WINDOW | ...`.
pub trait Hidden {
    fn hidden(&mut self) -> &mut Self;
}

impl Hidden for std::process::Command {
    fn hidden(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(NO_WINDOW);
        }
        self
    }
}

impl Hidden for Command {
    fn hidden(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(NO_WINDOW);
        self
    }
}

// ------------------------------------------------------------
// Opening URLs / apps
// ------------------------------------------------------------

/// Open a URL (http(s) or a custom scheme such as `claude://`) with the OS default handler.
/// The system's folder picker. `Ok(None)` when the user cancels. macOS only for now.
pub async fn pick_folder(prompt: &str) -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    {
        let quoted = prompt.replace(['\\', '"'], "");
        let script = format!(
            "POSIX path of (choose folder with prompt \"{quoted}\" default location (path to home folder))"
        );
        let out = tokio::process::Command::new("osascript")
            .args(["-e", &script])
            .output()
            .await
            .map_err(|e| format!("could not open the folder picker: {e}"))?;
        if !out.status.success() {
            // -128: the user cancelled.
            return Ok(None);
        }
        let path = String::from_utf8_lossy(&out.stdout)
            .trim()
            .trim_end_matches('/')
            .to_owned();
        Ok((!path.is_empty()).then_some(path))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = prompt;
        Err("the folder picker is only available on macOS".into())
    }
}

pub fn open_url(url: &str) -> Result<(), String> {
    open::that_detached(url).map_err(|e| format!("open failed: {e}"))
}

/// Open a URL in a specific browser. `browser` is "firefox" | "chrome" | anything else = default.
pub fn open_url_in_browser(url: &str, browser: &str) -> Result<(), String> {
    let app = match browser {
        "firefox" => Some(if cfg!(target_os = "macos") {
            "Firefox"
        } else {
            "firefox"
        }),
        "chrome" => Some(if cfg!(target_os = "macos") {
            "Google Chrome"
        } else if cfg!(windows) {
            "chrome"
        } else {
            "google-chrome"
        }),
        _ => None,
    };
    match app {
        Some(app) => open::with_detached(url, app)
            .or_else(|_| open::that_detached(url))
            .map_err(|e| format!("open failed: {e}")),
        None => open_url(url),
    }
}

/// Collect the launcher's exit in the background, so it does not stay a zombie.
#[cfg(unix)]
fn reaped(mut child: std::process::Child) -> bool {
    std::thread::spawn(move || child.wait());
    true
}

/// Open a visible terminal window that runs `command` (a PowerShell line on
/// Windows, a POSIX shell line elsewhere) and stays open afterwards, so the user
/// can follow an interactive sign-in. Returns false when no terminal could start.
pub fn open_terminal(command: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        std::process::Command::new("powershell")
            .args(["-NoExit", "-Command", command])
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        let quoted = command.replace('\\', "\\\\").replace('"', "\\\"");
        let script =
            format!("tell application \"Terminal\"\nactivate\ndo script \"{quoted}\"\nend tell");
        std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn()
            .is_ok_and(reaped)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let line = format!("{command}; exec \"${{SHELL:-sh}}\"");
        ["x-terminal-emulator", "gnome-terminal", "konsole", "xterm"]
            .iter()
            .any(|term| {
                let mut c = std::process::Command::new(term);
                if *term == "gnome-terminal" {
                    c.args(["--", "sh", "-c", &line]);
                } else {
                    c.args(["-e", "sh", "-c", &line]);
                }
                c.spawn().is_ok_and(reaped)
            })
    }
}

/// URL scheme that brings a known desktop app to the front on platforms
/// without `open -a <App>`.
#[cfg_attr(target_os = "macos", allow(dead_code))] // macOS uses `open -a`
fn app_scheme(app: &str) -> Option<&'static str> {
    match app.to_ascii_lowercase().as_str() {
        "claude" => Some("claude://"),
        "codex" | "chatgpt" => Some("codex://"),
        _ => None,
    }
}

/// Apps that host Antigravity conversations, in the order they are tried: the
/// stand-alone app, then Gemini for Mac (which bundles `agy` and its Code mode).
pub const ANTIGRAVITY_APPS: [&str; 2] = ["Antigravity", "Gemini"];

/// Bring a native desktop app to the front. Returns true when the launch request succeeded.
pub async fn open_app(app: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/open")
            .args(["-a", app])
            .status()
            .await
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(target_os = "macos"))]
    {
        // "Terminal" and other macOS-only app names have no portable equivalent.
        match app_scheme(app) {
            Some(scheme) => open_url(scheme).is_ok(),
            None => false,
        }
    }
}

/// Open a session deep link. On macOS Codex needs its bundle id so the URL
/// event reaches the right app copy.
pub async fn open_deep_link(url: &str, codex_bundle: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("/usr/bin/open");
        if codex_bundle {
            cmd.args(["-b", "com.openai.codex", url]);
        } else {
            cmd.arg(url);
        }
        cmd.status().await.is_ok_and(|s| s.success())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = codex_bundle;
        open_url(url).is_ok()
    }
}

// ------------------------------------------------------------
// Clipboard
// ------------------------------------------------------------

/// Copy UTF-8 text to the system clipboard. Returns true on success.
pub async fn copy_to_clipboard(text: &str) -> bool {
    use tokio::io::AsyncWriteExt;

    #[cfg(target_os = "macos")]
    let (program, args, bytes): (&str, Vec<&str>, Vec<u8>) =
        ("/usr/bin/pbcopy", vec![], text.as_bytes().to_vec());

    // clip.exe only keeps non-ASCII text intact when fed UTF-16LE with a BOM.
    #[cfg(windows)]
    let (program, args, bytes): (&str, Vec<&str>, Vec<u8>) = {
        let mut buf = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            buf.extend_from_slice(&unit.to_le_bytes());
        }
        ("clip.exe", vec![], buf)
    };

    #[cfg(all(not(target_os = "macos"), not(windows)))]
    let (program, args, bytes): (&str, Vec<&str>, Vec<u8>) =
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            ("wl-copy", vec![], text.as_bytes().to_vec())
        } else {
            (
                "xclip",
                vec!["-selection", "clipboard"],
                text.as_bytes().to_vec(),
            )
        };

    let spawned = Command::new(program)
        .hidden()
        .args(&args)
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&bytes).await;
    }
    child.wait().await.is_ok_and(|s| s.success())
}

// ------------------------------------------------------------
// CLI discovery
// ------------------------------------------------------------

/// Extra directories where `claude` / `codex` are commonly installed but that
/// a GUI-launched process does not have on PATH.
pub fn extra_bin_dirs() -> Vec<PathBuf> {
    let mut dirs_out = Vec::new();
    if let Some(home) = dirs::home_dir() {
        dirs_out.push(home.join(".local").join("bin"));
        dirs_out.push(home.join(".bun").join("bin"));
        dirs_out.push(home.join(".npm-global").join("bin"));
        dirs_out.push(home.join(".cargo").join("bin"));
        dirs_out.push(home.join(".claude").join("local"));
    }
    #[cfg(windows)]
    {
        if let Some(roaming) = dirs::config_dir() {
            dirs_out.push(roaming.join("npm"));
        }
        if let Some(local) = dirs::data_local_dir() {
            dirs_out.push(
                local
                    .join("Programs")
                    .join("OpenAI")
                    .join("Codex")
                    .join("bin"),
            );
            dirs_out.push(local.join("Microsoft").join("WinGet").join("Links"));
            dirs_out.push(local.join("pnpm"));
        }
    }
    #[cfg(not(windows))]
    {
        dirs_out.push(PathBuf::from("/opt/homebrew/bin"));
        dirs_out.push(PathBuf::from("/usr/local/bin"));
        dirs_out.push(PathBuf::from("/usr/bin"));
        dirs_out.push(PathBuf::from("/bin"));
    }
    dirs_out
}

/// File names to try for a bare command name, in preference order.
/// Real executables come before npm `.cmd` shims on Windows.
pub fn executable_names(name: &str, windows: bool) -> Vec<String> {
    if !windows {
        return vec![name.to_owned()];
    }
    let lower = name.to_ascii_lowercase();
    if [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        return vec![name.to_owned()];
    }
    vec![
        format!("{name}.exe"),
        format!("{name}.cmd"),
        format!("{name}.bat"),
        format!("{name}.com"),
    ]
}

fn is_cli_file(path: &Path, windows: bool) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    if !windows {
        // access(X_OK) also respects the caller's group and the file's ACL.
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        unsafe extern "C" {
            fn access(path: *const std::ffi::c_char, mode: std::ffi::c_int) -> std::ffi::c_int;
        }
        return CString::new(path.as_os_str().as_bytes())
            .is_ok_and(|path| unsafe { access(path.as_ptr(), 1) } == 0);
    }
    #[cfg(not(unix))]
    let _ = windows;
    true
}

/// Search `dirs` in order for `name` (with platform executable extensions).
pub fn find_in_dirs(name: &str, dirs: &[PathBuf], windows: bool) -> Option<PathBuf> {
    let names = executable_names(name, windows);
    for dir in dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for candidate in &names {
            let path = dir.join(candidate);
            if is_cli_file(&path, windows) {
                return Some(path);
            }
        }
    }
    None
}

/// Locate a CLI (`claude`, `codex`, `agy`) in the well-known install dirs, then PATH.
pub fn find_cli_binary(name: &str) -> Option<PathBuf> {
    let mut dirs_all = extra_bin_dirs();
    if let Some(path) = std::env::var_os("PATH") {
        dirs_all.extend(std::env::split_paths(&path));
    }
    find_in_dirs(name, &dirs_all, cfg!(windows)).or_else(|| {
        // On macOS `agy` ships inside the app bundle and is often not linked on PATH.
        (name == "agy" && cfg!(target_os = "macos"))
            .then(|| {
                let home_apps = dirs::home_dir().map(|h| h.join("Applications"));
                [Some(PathBuf::from("/Applications")), home_apps]
                    .into_iter()
                    .flatten()
                    .map(|apps| apps.join("Gemini.app/Contents/Helpers/agy"))
                    .find(|p| is_cli_file(p, cfg!(windows)))
            })
            .flatten()
    })
}

/// PATH for spawned CLIs: well-known install dirs + the inherited PATH,
/// joined with the platform separator.
pub fn enriched_path() -> String {
    let mut parts = extra_bin_dirs();
    parts.extend(inherited_path());
    join_dirs(parts)
}

/// The same folders with the inherited PATH first, so that the user's own choice of a
/// tool (`node` from nvm) wins.
pub fn inherited_path_first() -> String {
    let mut parts = inherited_path();
    parts.extend(extra_bin_dirs());
    join_dirs(parts)
}

fn inherited_path() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|p| !p.as_os_str().is_empty())
        .collect()
}

fn join_dirs(mut parts: Vec<PathBuf>) -> String {
    let mut seen = std::collections::HashSet::new();
    parts.retain(|p| seen.insert(p.clone()));
    std::env::join_paths(parts)
        .unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
        .to_string_lossy()
        .into_owned()
}

/// What an npm-generated `.cmd` shim ultimately runs, read from the shim text
/// (`"%dp0%\node_modules\...\cli.js"` or `...\bin\tool.exe`). The shim is only
/// read, never executed, to find this.
pub fn npm_shim_target(shim_text: &str, shim_dir: &Path) -> Option<PathBuf> {
    let marker = "%dp0%\\";
    let mut found = None;
    let mut rest = shim_text;
    while let Some(pos) = rest.find(marker) {
        let tail = &rest[pos + marker.len()..];
        let end = tail.find('"').unwrap_or(tail.len());
        let rel = tail[..end].trim();
        let lower = rel.to_ascii_lowercase();
        if [".js", ".mjs", ".cjs", ".exe"]
            .iter()
            .any(|ext| lower.ends_with(ext))
            && !rel.contains("..")
        {
            found = Some(shim_dir.join(rel.replace('\\', std::path::MAIN_SEPARATOR_STR)));
        }
        rest = &tail[end..];
    }
    found
}

/// Build a `Command` for a discovered CLI path.
///
/// On Windows an npm `.cmd` shim goes through `cmd.exe`, whose quoting rules
/// make arbitrary prompt text unsafe as an argument, so the shim is resolved
/// to the real executable (or `node <script>`) first whenever possible.
/// The command starts without a console window ([`Hidden`]).
pub fn cli_command(bin: &Path) -> Command {
    let mut cmd = cli_command_for(bin);
    cmd.hidden();
    cmd
}

fn cli_command_for(bin: &Path) -> Command {
    let ext = bin
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if cfg!(windows)
        && (ext == "cmd" || ext == "bat")
        && let (Ok(text), Some(dir)) = (std::fs::read_to_string(bin), bin.parent())
        && let Some(target) = npm_shim_target(&text, dir).filter(|t| t.is_file())
    {
        let is_exe = target
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
        if is_exe {
            return Command::new(target);
        }
        let node = find_cli_binary("node").unwrap_or_else(|| PathBuf::from("node"));
        let mut cmd = Command::new(node);
        cmd.arg(target);
        return cmd;
    }
    if let Some(native) = codex_native_binary(bin) {
        // The npm launcher only re-execs this binary; skipping it avoids depending
        // on whichever `node` comes first in PATH (some Node releases abort while
        // reading the launcher's package.json).
        let mut cmd = Command::new(&native.binary);
        cmd.env("CODEX_MANAGED_BY_NPM", "1")
            .env("CODEX_MANAGED_PACKAGE_ROOT", &native.package_root);
        return cmd;
    }
    Command::new(bin)
}

struct CodexNative {
    binary: PathBuf,
    package_root: PathBuf,
}

/// For an npm-installed `codex` (a symlink to `@openai/codex/bin/codex.js`), the
/// platform binary the launcher would run.
fn codex_native_binary(bin: &Path) -> Option<CodexNative> {
    if cfg!(windows) {
        return None;
    }
    let real = std::fs::canonicalize(bin).ok()?;
    if real.file_name()?.to_str()? != "codex.js" {
        return None;
    }
    let package_root = real.parent()?.parent()?.to_path_buf();
    let (triple, platform_pkg) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => ("aarch64-apple-darwin", "codex-darwin-arm64"),
        ("macos", "x86_64") => ("x86_64-apple-darwin", "codex-darwin-x64"),
        ("linux", "aarch64") => ("aarch64-unknown-linux-musl", "codex-linux-arm64"),
        ("linux", "x86_64") => ("x86_64-unknown-linux-musl", "codex-linux-x64"),
        _ => return None,
    };
    let vendor_roots = [
        package_root
            .join("node_modules/@openai")
            .join(platform_pkg)
            .join("vendor"),
        package_root.parent()?.join(platform_pkg).join("vendor"),
        package_root.join("vendor"),
    ];
    vendor_roots
        .iter()
        .map(|root| root.join(triple).join("bin").join("codex"))
        .find(|p| is_cli_file(p, cfg!(windows)))
        .map(|binary| CodexNative {
            binary,
            package_root,
        })
}

// ------------------------------------------------------------
// Processes
// ------------------------------------------------------------

/// Ask a process we spawned to stop. Windows has no SIGTERM, and a shim's
/// child would survive a plain kill, so the whole tree is terminated there.
pub async fn terminate_pid(pid: u32) -> bool {
    #[cfg(windows)]
    {
        Command::new("taskkill")
            .hidden()
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(windows))]
    {
        tokio::task::spawn_blocking(move || {
            use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};
            let mut sys = System::new();
            let target = Pid::from_u32(pid);
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[target]),
                true,
                ProcessRefreshKind::nothing(),
            );
            sys.process(target)
                .map(|p| p.kill_with(Signal::Term).unwrap_or_else(|| p.kill()))
                .unwrap_or(false)
        })
        .await
        .unwrap_or(false)
    }
}

// ------------------------------------------------------------
// Well-known data locations
// ------------------------------------------------------------

/// Directories that may hold Claude Desktop's `claude-code-sessions` index.
///
/// - macOS: `~/Library/Application Support/Claude/claude-code-sessions`
/// - Windows (classic installer): `%APPDATA%\Claude\claude-code-sessions`
/// - Windows (Store/MSIX build): `%LOCALAPPDATA%\Claude-Data\claude_<id>\claude-code-sessions`
pub fn claude_desktop_session_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(config) = dirs::config_dir() {
        roots.push(config.join("Claude").join("claude-code-sessions"));
    }
    #[cfg(windows)]
    if let Some(local) = dirs::data_local_dir()
        && let Ok(entries) = std::fs::read_dir(local.join("Claude-Data"))
    {
        for entry in entries.flatten() {
            roots.push(entry.path().join("claude-code-sessions"));
        }
    }
    roots.retain(|p| p.is_dir());
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_names_prefer_exe_then_shims() {
        assert_eq!(
            executable_names("claude", true),
            vec!["claude.exe", "claude.cmd", "claude.bat", "claude.com"]
        );
        assert_eq!(executable_names("claude.cmd", true), vec!["claude.cmd"]);
        assert_eq!(executable_names("claude", false), vec!["claude"]);
    }

    #[test]
    fn finds_cmd_shim_when_no_exe_exists() {
        let dir = std::env::temp_dir().join(format!("seeagents-cli-{}", uuid::Uuid::new_v4()));
        let a = dir.join("a");
        let b = dir.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("codex.cmd"), "@echo off").unwrap();
        std::fs::write(b.join("codex.exe"), "").unwrap();
        std::fs::write(b.join("codex"), "").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(a.join("codex"), "").unwrap();
            std::fs::set_permissions(a.join("codex"), std::fs::Permissions::from_mode(0o600))
                .unwrap();
            std::fs::set_permissions(b.join("codex"), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        // Directory order wins over extension order, like PATH lookup.
        let found = find_in_dirs("codex", &[a.clone(), b.clone()], true).unwrap();
        assert_eq!(found, a.join("codex.cmd"));
        let found = find_in_dirs("codex", &[b.clone(), a.clone()], true).unwrap();
        assert_eq!(found, b.join("codex.exe"));
        let found = find_in_dirs("codex", &[a.clone(), b.clone()], false).unwrap();
        assert_eq!(found, b.join("codex"));
        assert!(find_in_dirs("claude", &[a, b], true).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_npm_shim_targets() {
        let dir = Path::new("base");
        let exe_shim = "@ECHO off\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n";
        let target = npm_shim_target(exe_shim, dir).unwrap();
        assert!(target.ends_with(Path::new(
            "node_modules/@anthropic-ai/claude-code/bin/claude.exe"
        )));

        let js_shim = "IF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n)\r\n\"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        let target = npm_shim_target(js_shim, dir).unwrap();
        assert!(target.ends_with(Path::new("node_modules/@openai/codex/bin/codex.js")));

        assert!(npm_shim_target("@echo off\r\necho hi", dir).is_none());
        assert!(npm_shim_target("\"%dp0%\\..\\..\\evil.exe\" %*", dir).is_none());
    }

    #[test]
    fn enriched_path_round_trips_with_platform_separator() {
        let joined = enriched_path();
        let parts: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert!(parts.len() >= 2);
        if let Some(home) = dirs::home_dir() {
            assert!(parts.contains(&home.join(".local").join("bin")));
        }
    }
}
