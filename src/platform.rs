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
    // A test never opens a window, nor starts a real sign-in in one.
    if cfg!(test) {
        return false;
    }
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

/// Locate a CLI (`claude`, `codex`, `agy`) in the well-known install dirs, then PATH,
/// then where Node version managers keep theirs. The path set in Settings comes before
/// all of these: `Settings::find_cli`.
pub fn find_cli_binary(name: &str) -> Option<PathBuf> {
    let mut dirs_all = extra_bin_dirs();
    if let Some(path) = std::env::var_os("PATH") {
        dirs_all.extend(std::env::split_paths(&path));
    }
    find_in_dirs(name, &dirs_all, cfg!(windows))
        .or_else(|| {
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
        .or_else(|| find_in_dirs(name, &manager_bin_dirs(), cfg!(windows)))
        .or_else(|| {
            // Codex's Windows app keeps its CLI to itself: nothing puts it on PATH.
            let local = (name == "codex" && cfg!(windows)).then(dirs::data_local_dir)??;
            find_in_dirs(name, &codex_app_dirs(&local), true)
        })
}

/// Where the Codex app for Windows puts its programs: a folder per version under
/// `OpenAI\Codex\bin`, named by a hash. The one with the newest `codex.exe` first; one that
/// an interrupted update left incomplete is passed over.
fn codex_app_dirs(local: &Path) -> Vec<PathBuf> {
    let bin = local.join("OpenAI").join("Codex").join("bin");
    let mut found: Vec<_> = std::fs::read_dir(bin)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let cli = e.path().join("codex.exe");
            let modified = cli.metadata().ok()?.modified().ok()?;
            is_whole_exe(&cli).then(|| (modified, e.path()))
        })
        .collect();
    found.sort();
    found.into_iter().rev().map(|(_, dir)| dir).collect()
}

/// Whether a Windows program is all there: its headers are, it is as long as they say, and
/// its signature, which comes last, is not the zeros of a copy that stopped half way.
fn is_whole_exe(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    fn check(path: &Path) -> Option<bool> {
        let mut file = std::fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        let mut head = Vec::new();
        file.by_ref().take(8192).read_to_end(&mut head).ok()?;
        let u16_at = |at: usize| Some(u16::from_le_bytes(head.get(at..at + 2)?.try_into().ok()?));
        let u32_at = |at: usize| Some(u32::from_le_bytes(head.get(at..at + 4)?.try_into().ok()?));
        // The offset of the headers is the file's own word: keep it inside what was read.
        let pe = u32_at(0x3c).filter(|&at| at < 4096)? as usize;
        if !head.starts_with(b"MZ") || head.get(pe..pe + 4)? != b"PE\0\0" {
            return Some(false);
        }
        let sections = u16_at(pe + 6).filter(|&n| n > 0)? as usize;
        let optional = pe + 24;
        let kind = u16_at(optional).filter(|kind| [0x10b, 0x20b].contains(kind))?;
        let table = optional + u16_at(pe + 20)? as usize;
        for section in (0..sections).map(|i| table + i * 40) {
            let end = u64::from(u32_at(section + 16)?) + u64::from(u32_at(section + 20)?);
            if end > len {
                return Some(false);
            }
        }
        // The fifth data directory: where the signature is in the file, and its size.
        let directories = optional + if kind == 0x20b { 112 } else { 96 };
        let (at, size) = (u32_at(directories + 32)?, u32_at(directories + 36)?);
        if size == 0 {
            return Some(true);
        }
        if u64::from(at) + u64::from(size) > len {
            return Some(false);
        }
        let mut signature = [0; 4];
        file.seek(SeekFrom::Start(at.into())).ok()?;
        file.read_exact(&mut signature).ok()?;
        Some(signature != [0; 4])
    }
    check(path).unwrap_or(false)
}

/// Where Node version managers put commands. They add these folders to the PATH in the
/// shell's startup files, which an app opened from the Dock never sees.
fn manager_bin_dirs() -> Vec<PathBuf> {
    let var = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if cfg!(windows) {
        let volta = dirs::data_local_dir().map(|d| d.join("Volta"));
        return [var("VOLTA_HOME"), volta]
            .into_iter()
            .flatten()
            .map(|volta| volta.join("bin"))
            // nvm-windows: the link to the version in use.
            .chain(var("NVM_SYMLINK"))
            .collect();
    }
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let data = var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    let mut found = Vec::new();
    for nvm in [
        var("NVM_DIR"),
        Some(home.join(".nvm")),
        Some(home.join(".config/nvm")),
    ]
    .into_iter()
    .flatten()
    {
        let versions = nvm.join("versions/node");
        let mut names = node_versions(&versions);
        if let Some(default) = nvm_default(&nvm.join("alias"), &names) {
            names[..=default].rotate_right(1);
        }
        found.extend(names.iter().map(|(_, v)| versions.join(v).join("bin")));
    }
    for fnm in [
        var("FNM_DIR"),
        Some(home.join("Library/Application Support/fnm")),
        Some(data.join("fnm")),
        Some(home.join(".fnm")),
    ]
    .into_iter()
    .flatten()
    {
        found.push(fnm.join("aliases/default/bin"));
        let versions = fnm.join("node-versions");
        let names = node_versions(&versions);
        found.extend(
            names
                .iter()
                .map(|(_, v)| versions.join(v).join("installation/bin")),
        );
    }
    found.push(var("VOLTA_HOME").unwrap_or_else(|| home.join(".volta")));
    if let Some(volta) = found.last_mut() {
        volta.push("bin");
    }
    let asdf = var("ASDF_DATA_DIR").unwrap_or_else(|| home.join(".asdf"));
    let mise = var("MISE_DATA_DIR").unwrap_or_else(|| data.join("mise"));
    found.extend([asdf.join("shims"), mise.join("shims")]);
    for pnpm in [
        var("PNPM_HOME"),
        Some(home.join("Library/pnpm")),
        Some(data.join("pnpm")),
    ]
    .into_iter()
    .flatten()
    {
        found.push(pnpm.join("bin"));
        found.push(pnpm);
    }
    found
}

/// The `v1.2.3` folders in `dir`, the newest first.
fn node_versions(dir: &Path) -> Vec<([u32; 3], String)> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let version = version_parts(&name)?.try_into().ok()?;
            Some((version, name))
        })
        .collect();
    found.sort_unstable_by(|a, b| b.cmp(a));
    found
}

fn version_parts(name: &str) -> Option<Vec<u32>> {
    let name = name.strip_prefix('v').unwrap_or(name);
    name.split('.').map(|part| part.parse().ok()).collect()
}

/// Which of `versions` nvm's `default` alias names. It may name another alias (`lts/*`),
/// or only the start of a version (`24`), which stands for the newest such one.
fn nvm_default(aliases: &Path, versions: &[([u32; 3], String)]) -> Option<usize> {
    let mut name = "default".to_owned();
    for _ in 0..8 {
        let inside = Path::new(&name)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)));
        match std::fs::read_to_string(aliases.join(&name)) {
            Ok(to) if inside => name = to.trim().to_owned(),
            _ => break,
        }
    }
    let wanted = version_parts(&name)?;
    versions
        .iter()
        .position(|(version, _)| version.starts_with(&wanted))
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
/// The command starts without a console window ([`Hidden`]), with a PATH on which it finds
/// what it needs ([`path_for`]). `agy` starts without its updater; so does one that the
/// CLI starts itself, where that matters ([`agy_no_update`]).
pub fn cli_command(bin: &Path) -> Command {
    let mut cmd = cli_command_for(bin);
    cmd.hidden().env("PATH", path_for(bin));
    if bin.file_stem().is_some_and(|name| name == "agy") {
        cmd.env(AGY_NO_UPDATE.0, AGY_NO_UPDATE.1);
    } else {
        cmd.envs(agy_no_update());
    }
    cmd
}

/// On macOS `agy` lives inside `Gemini.app` and its updater overwrites it there. macOS
/// asks for the App Management permission each time, in the name of the app that started
/// `agy`. Gemini brings its own updates.
const AGY_NO_UPDATE: (&str, &str) = ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

/// [`AGY_NO_UPDATE`] for a shell or another agent, which may start `agy`: only when the
/// `agy` here is the one inside an app. One installed on its own keeps updating itself.
pub(crate) fn agy_no_update() -> Option<(&'static str, &'static str)> {
    let agy = cfg!(target_os = "macos")
        .then(|| crate::settings::current().find_cli("agy"))
        .flatten()?;
    is_inside_app(&agy).then_some(AGY_NO_UPDATE)
}

/// Also when `path` is a link to a program in an app.
fn is_inside_app(path: &Path) -> bool {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .ancestors()
        .skip(1)
        .any(|dir| dir.extension().is_some_and(|ext| ext == "app"))
}

/// `path` and, last, the folders of the CLIs that SeeAgents finds but a shell with this
/// PATH does not: Codex's in its Windows app, `agy` in Gemini.app. `find` is the search.
pub(crate) fn path_with_clis(
    path: &std::ffi::OsStr,
    find: impl Fn(&str) -> Option<PathBuf>,
) -> std::ffi::OsString {
    let mut parts: Vec<_> = std::env::split_paths(path).collect();
    for name in ["claude", "codex", "agy"] {
        if find_in_dirs(name, &parts, cfg!(windows)).is_none()
            && let Some(dir) = find(name).as_deref().and_then(Path::parent)
        {
            parts.push(dir.to_path_buf());
        }
    }
    std::env::join_paths(parts).unwrap_or_else(|_| path.to_owned())
}

/// [`enriched_path`] and, last, the folder of `bin`: a script from a Node version manager
/// needs the `node` there. Last, so that every tool the CLI starts stays the same one.
fn path_for(bin: &Path) -> String {
    let mut parts = extra_bin_dirs();
    parts.extend(inherited_path());
    let folder = bin.parent().filter(|dir| dir.is_absolute());
    // One with a separator in its name cannot be on a PATH.
    let folder = folder.filter(|dir| std::env::join_paths([dir]).is_ok());
    parts.extend(folder.map(Path::to_path_buf));
    // pnpm's commands are scripts too, but there is no `node` beside them.
    if find_in_dirs("node", &parts, cfg!(windows)).is_none()
        && let Some(node) = find_in_dirs("node", &manager_bin_dirs(), cfg!(windows))
    {
        parts.extend(node.parent().map(Path::to_path_buf));
    }
    join_dirs(parts)
}

/// The `node` beside a script that asks for one, when its folder is not on the PATH
/// anyway: an older one that comes first there may not run it.
fn own_node(bin: &Path) -> Option<PathBuf> {
    use std::io::Read;
    const ASKS: &[u8] = b"#!/usr/bin/env node\n";
    let folder = bin.parent()?;
    let node = folder.join("node");
    let mut start = [0; ASKS.len()];
    let asks = !cfg!(windows)
        && is_cli_file(&node, false)
        && !extra_bin_dirs()
            .into_iter()
            .chain(inherited_path())
            .any(|dir| dir == folder)
        && std::fs::File::open(bin).is_ok_and(|mut f| f.read_exact(&mut start).is_ok())
        && start == ASKS;
    asks.then_some(node)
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
        // As the shim itself: the `node.exe` beside it comes first.
        let node = Some(dir.join("node.exe"))
            .filter(|node| node.is_file())
            .or_else(|| find_cli_binary("node"))
            .unwrap_or_else(|| PathBuf::from("node"));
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
    if let Some(node) = own_node(bin) {
        let mut cmd = Command::new(node);
        cmd.arg(bin);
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
    fn agy_does_not_replace_itself_inside_an_app() {
        let sets = |bin: &str| {
            cli_command(Path::new(bin))
                .as_std()
                .get_envs()
                .any(|(k, v)| k == AGY_NO_UPDATE.0 && v.is_some_and(|v| v == AGY_NO_UPDATE.1))
        };
        assert!(sets("agy"));
        assert_eq!(sets("claude"), agy_no_update().is_some());

        let dir = tempfile::tempdir().unwrap();
        let helpers = dir.path().join("Gemini.app/Contents/Helpers");
        std::fs::create_dir_all(&helpers).unwrap();
        for file in [helpers.join("agy"), dir.path().join("agy")] {
            std::fs::write(file, "").unwrap();
        }
        assert!(is_inside_app(&helpers.join("agy")));
        assert!(!is_inside_app(&dir.path().join("agy")));
        #[cfg(unix)]
        {
            let link = dir.path().join("linked");
            std::os::unix::fs::symlink(helpers.join("agy"), &link).unwrap();
            assert!(is_inside_app(&link));
        }
    }

    #[test]
    fn a_shell_finds_the_clis_that_seeagents_finds() {
        let dir = tempfile::tempdir().unwrap();
        let make = |folder: &str, name: &str| {
            let folder = dir.path().join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            let file = folder.join(&executable_names(name, cfg!(windows))[0]);
            std::fs::write(&file, "").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            file
        };
        make("own", "claude");
        let codex = make("app", "codex");
        let own = dir.path().join("own");
        let path = path_with_clis(own.as_os_str(), |name| match name {
            // On the PATH already: what the search would say does not matter.
            "claude" => Some(dir.path().join("other").join("claude")),
            "codex" => Some(codex.clone()),
            _ => None,
        });
        let parts: Vec<_> = std::env::split_paths(&path).collect();
        assert_eq!(parts, [own, dir.path().join("app")]);
    }

    /// The headers of a program with one section, and a signature at its end.
    fn tiny_exe() -> Vec<u8> {
        let mut exe = vec![0; 1024];
        let mut put = |at: usize, bytes: &[u8]| exe[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"MZ");
        put(0x3c, &64u32.to_le_bytes());
        put(64, b"PE\0\0");
        put(64 + 6, &1u16.to_le_bytes());
        put(64 + 20, &240u16.to_le_bytes());
        put(88, &0x20bu16.to_le_bytes());
        put(88 + 112 + 32, &1000u32.to_le_bytes());
        put(88 + 112 + 36, &24u32.to_le_bytes());
        put(88 + 240 + 16, &488u32.to_le_bytes());
        put(88 + 240 + 20, &512u32.to_le_bytes());
        put(1000, &24u32.to_le_bytes());
        exe
    }

    #[test]
    fn an_incomplete_program_is_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let whole = |bytes: &[u8]| {
            let file = dir.path().join("codex.exe");
            std::fs::write(&file, bytes).unwrap();
            is_whole_exe(&file)
        };
        let exe = tiny_exe();
        assert!(whole(&exe));
        for cut in [0, 1, 70, 300, 600, 1010] {
            assert!(!whole(&exe[..cut]), "{cut}");
            // Windows gives a copy its full length before it writes the content.
            let mut zeros = exe[..cut.min(1000)].to_vec();
            zeros.resize(exe.len(), 0);
            assert!(!whole(&zeros), "{cut} and zeros");
        }
        assert!(!whole(&[0xff; 9000]));
        assert!(!is_whole_exe(&dir.path().join("none.exe")));
    }

    #[test]
    fn finds_the_cli_of_the_codex_app_for_windows() {
        let local = tempfile::tempdir().unwrap();
        assert!(codex_app_dirs(local.path()).is_empty());
        let bin = local.path().join("OpenAI/Codex/bin");
        for (dir, file, age) in [
            ("a1", "codex.exe", 300),
            ("b2", "codex.exe", 200),
            ("c3", "rg.exe", 100),
            ("d4", "codex.exe", 50),
        ] {
            let dir = bin.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            // The newest is one that an update did not finish.
            let content = tiny_exe();
            let content = &content[..if age == 50 { 600 } else { content.len() }];
            std::fs::write(dir.join(file), content).unwrap();
            let file = std::fs::File::options()
                .write(true)
                .open(dir.join(file))
                .unwrap();
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            file.set_modified(at).unwrap();
        }
        let found = find_in_dirs("codex", &codex_app_dirs(local.path()), true).unwrap();
        assert_eq!(found, bin.join("b2").join("codex.exe"));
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

    #[cfg(unix)]
    fn tool(path: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_cli_from_a_node_version_manager_is_found_and_runs() {
        if crate::keep_awake::run_in_empty_home() {
            return;
        }
        let home = dirs::home_dir().unwrap();
        let bin = |version: &str| home.join(".nvm/versions/node").join(version).join("bin");
        for version in ["v9.9.0", "v24.1.0", "v24.10.0"] {
            tool(&bin(version).join("sa-all"), "#!/usr/bin/env node\n");
        }
        tool(&bin("v9.9.0").join("sa-both"), "");
        tool(&bin("v24.10.0").join("sa-both"), "");
        tool(&bin("v9.9.0").join("sa-old"), "");
        // No default: the newest that has it, by number and not by text.
        assert_eq!(
            find_cli_binary("sa-all"),
            Some(bin("v24.10.0").join("sa-all"))
        );
        // The default as `nvm alias default 'lts/*'` leaves it, through other aliases.
        for (alias, to) in [
            ("default", "lts/*"),
            ("lts/*", "lts/krypton"),
            ("lts/krypton", "v24.1.0"),
        ] {
            let alias = home.join(".nvm/alias").join(alias);
            std::fs::create_dir_all(alias.parent().unwrap()).unwrap();
            std::fs::write(alias, format!("{to}\n")).unwrap();
        }
        let found = find_cli_binary("sa-all").unwrap();
        assert_eq!(found, bin("v24.1.0").join("sa-all"));
        assert_eq!(
            find_cli_binary("sa-both"),
            Some(bin("v24.10.0").join("sa-both"))
        );
        assert_eq!(
            find_cli_binary("sa-old"),
            Some(bin("v9.9.0").join("sa-old"))
        );
        // A default that names only the start of a version, or itself.
        for (named, version) in [("9", "v9.9.0"), ("24", "v24.10.0"), ("default", "v24.10.0")] {
            std::fs::write(home.join(".nvm/alias/default"), named).unwrap();
            assert_eq!(
                find_cli_binary("sa-all"),
                Some(bin(version).join("sa-all")),
                "{named}"
            );
        }

        // The script runs on the `node` beside it, whichever is first on the PATH.
        tool(
            &bin("v24.1.0").join("node"),
            "#!/bin/sh\necho mine \"$@\"\n",
        );
        let run = |bin: &Path| {
            let out = cli_command(bin).arg("x").as_std_mut().output().unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        assert_eq!(run(&found), format!("mine {} x", found.display()));
        // Its folder is on the PATH, after every other: the tools of the user stay first.
        let shows = bin("v24.1.0").join("sa-path");
        tool(&shows, "#!/bin/sh\nprintf %s \"$PATH\"\n");
        let folder = bin("v24.1.0").display().to_string();
        assert_eq!(run(&shows), format!("{}:{folder}", enriched_path()));

        // The other managers.
        for folder in [
            ".local/share/fnm/aliases/default/bin",
            ".fnm/node-versions/v22.0.0/installation/bin",
            ".volta/bin",
            ".asdf/shims",
            ".local/share/mise/shims",
            "Library/pnpm",
            ".local/share/pnpm",
        ] {
            let name = format!("sa{}", folder.replace(['/', '.'], "-"));
            assert_eq!(find_cli_binary(&name), None);
            tool(&home.join(folder).join(&name), "");
            assert_eq!(
                find_cli_binary(&name),
                Some(home.join(folder).join(&name)),
                "{folder}"
            );
            // What was found before is still found there first.
            tool(&home.join(".local/bin").join(&name), "");
            assert_eq!(
                find_cli_binary(&name),
                Some(home.join(".local/bin").join(&name))
            );
        }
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
