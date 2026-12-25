use crate::models::PersistedStore;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
#[cfg(target_os = "macos")]
use tokio::process::Command;

static PARENT_APP_AX_TRUSTED: AtomicBool = AtomicBool::new(false);

pub fn set_parent_app_accessibility(trusted: bool) {
    PARENT_APP_AX_TRUSTED.store(trusted, Ordering::Relaxed);
}

#[cfg(target_os = "macos")]
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

pub fn is_accessibility_trusted() -> bool {
    #[cfg(target_os = "macos")]
    {
        if PARENT_APP_AX_TRUSTED.load(Ordering::Relaxed) {
            return true;
        }
        if std::env::var("SEEAGENTS_PARENT_AX").as_deref() == Ok("1") {
            return true;
        }
        unsafe { AXIsProcessTrusted() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupStatus {
    pub is_macos: bool,
    pub accessibility_granted: bool,
    pub accounts_count: usize,
    pub cli_installed: bool,
    pub cli_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli_path_hint: Option<String>,
    pub skills_installed: Vec<String>,
    pub notifications_enabled: bool,
    pub launch_at_login: bool,
    pub ready_count: usize,
    pub total_steps: usize,
}

#[derive(Debug, Deserialize)]
pub struct OpenSettingsReq {
    pub pane: String, // "accessibility" | "notifications"
}

#[derive(Debug, Deserialize)]
pub struct LaunchAtLoginReq {
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct ParentAxReq {
    pub trusted: bool,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn launch_agent_plist_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join("Library/LaunchAgents/com.seeagents.app.plist"))
}

pub fn is_launch_at_login_enabled() -> bool {
    #[cfg(target_os = "macos")]
    {
        launch_agent_plist_path().is_some_and(|p| p.exists())
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn resolve_app_bundle_for_autostart() -> Option<PathBuf> {
    let applications = PathBuf::from("/Applications/seeagents.app");
    if applications.is_dir() {
        return Some(applications);
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            if anc
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
            {
                return Some(anc.to_path_buf());
            }
        }
        // Fallback: check sibling seeagents.app next to target/release/seeagents
        if let Some(root) = exe
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
        {
            let local_app = root.join("seeagents.app");
            if local_app.is_dir() {
                return Some(local_app);
            }
        }
        return Some(exe);
    }
    None
}

pub fn set_launch_at_login(enabled: bool) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        let plist_path =
            launch_agent_plist_path().ok_or_else(|| "cannot resolve home directory".to_owned())?;
        if !enabled {
            if plist_path.exists() {
                std::fs::remove_file(&plist_path).map_err(|e| e.to_string())?;
            }
            return Ok(false);
        }

        let target = resolve_app_bundle_for_autostart()
            .ok_or_else(|| "cannot resolve seeagents.app path".to_owned())?;
        let target_str = target
            .display()
            .to_string()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");

        let program_args = if target
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        {
            let bin = target.join("Contents/MacOS/seeagents");
            let bin_str = bin
                .display()
                .to_string()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            format!("        <string>{bin_str}</string>\n        <string>--background</string>")
        } else {
            format!("        <string>{target_str}</string>")
        };

        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.seeagents.app</string>
    <key>ProgramArguments</key>
    <array>
{program_args}
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
</dict>
</plist>
"#
        );

        if let Some(parent) = plist_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&plist_path, plist).map_err(|e| e.to_string())?;
        Ok(true)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = enabled;
        Ok(false)
    }
}

const EMBEDDED_SKILL_MD: &str = include_str!("../skills/seeagents/SKILL.md");
const EMBEDDED_DELEGATE_SKILL_MD: &str = include_str!("../skills/seeagents-delegate/SKILL.md");

/// Skill folders of the agents that can call each other (only for agents installed here).
fn delegate_skill_targets() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    [home.join(".claude"), home.join(".codex")]
        .into_iter()
        .filter(|root| root.is_dir())
        .map(|root| root.join("skills/seeagents-delegate/SKILL.md"))
        .collect()
}

/// Recognize the bundled file and previously shipped revisions without taking
/// ownership of a user's edited copy. Add the outgoing digest when updating the bundle.
fn bundled_delegate_skill(bytes: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    bytes == EMBEDDED_DELEGATE_SKILL_MD.as_bytes()
        || matches!(
            format!("{:x}", Sha256::digest(bytes)).as_str(),
            "3eeeef341c85057422e4d89e6aab0a487ea4f207c8a67c5af4e43ad64e8b41bd"
                | "93101a76c80de8fe1bc758b138d914ed1eb6c424c5b32a638a5cb5bcb1520cec"
                // Before SeeAgents-specific routing (LF and CRLF).
                | "e4ea432ecef04a496eb4c7e4401b20c9ec96248ded63206689a6ef8655eb5300"
                | "f102c474e696a98255c3c111b4a7af2d02811f93b047adde3aa0e8be1db414c7"
                // Before the timeout advice (LF, and CRLF as built from a Windows checkout).
                | "01bb8c5eed8ce0f5c2e676ceb7262a5a5712f9c4b803c108d1962d4a5b779c9a"
                | "85a4647483694f47de985701fbbf42ff662ec6192fd0489a6e0a844c7a2fe3bc"
                // 1.1.0, before the routing and `status` corrections (LF and CRLF).
                | "cebd81e648d0426864d46282be0e35912d60c510cb8ec02731a2040354ee3bdc"
                | "a73512f900aa7aabe20bbca6c8a10de33f81866d125042c6a61a90b4724cc0c1"
                // 1.2.0, before the note on runs side by side (LF and CRLF).
                | "8513b44a8500ff5221aff7040d7f13f8fa34f457efe6e8b8847c4fa2e4cb8754"
                | "b71fac2c5e208d26cb54f53eed67ba4a338e97d33bb4427b198ea2131f5257f9"
        )
}

fn sync_delegate_file(dest: &Path, enabled: bool) -> Result<bool, String> {
    use std::io::ErrorKind;
    // The agent root, skills folder, skill directory or leaf may link into dotfiles.
    for path in dest.ancestors().take(4) {
        match std::fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_symlink() => return Ok(false),
            Ok(m) if path == dest && !m.is_file() => return Ok(false),
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
    }
    let parent = dest.parent().ok_or("bad skill path")?;
    match std::fs::read(dest) {
        Ok(bytes) if !bundled_delegate_skill(&bytes) => return Ok(false),
        Ok(bytes) if enabled && bytes == EMBEDDED_DELEGATE_SKILL_MD.as_bytes() => return Ok(false),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if !enabled {
                return Ok(false);
            }
        }
        Err(e) => return Err(e.to_string()),
    }
    if enabled {
        write_atomic_target(dest, EMBEDDED_DELEGATE_SKILL_MD)?;
    } else {
        std::fs::remove_file(dest).map_err(|e| e.to_string())?;
        // Leave a nonempty directory and any other user files in place.
        let _ = std::fs::remove_dir(parent);
    }
    Ok(true)
}

/// Install, update or remove only unmodified copies of the delegate skill.
pub fn sync_delegate_skill(enabled: bool) -> Result<Vec<String>, String> {
    static SYNC: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = SYNC.lock().unwrap_or_else(|e| e.into_inner());
    let mut changed = Vec::new();
    for dest in delegate_skill_targets() {
        if sync_delegate_file(&dest, enabled)? {
            changed.push(dest.display().to_string());
        }
    }
    if enabled && detect_cli_path().is_none() {
        // The skill runs `seeagents delegate`; make sure that name resolves.
        if let (Ok(exe), Some(home)) = (cli_target(), dirs::home_dir()) {
            let local_bin = home.join(".local/bin");
            if std::fs::create_dir_all(&local_bin).is_ok() {
                replace_symlink(&exe, &local_bin.join(CLI_NAME))?;
                changed.push(local_bin.join(CLI_NAME).display().to_string());
            }
        }
    } else if cfg!(windows)
        && enabled
        && let (Ok(exe), Some(home)) = (cli_target(), dirs::home_dir())
    {
        // Best effort: a copy in use by a running command cannot be replaced now.
        let copy = home.join(".local/bin").join(CLI_NAME);
        if refresh_cli_copy(&exe, &copy).unwrap_or(false) {
            changed.push(copy.display().to_string());
        }
    }
    Ok(changed)
}

/// On Windows `~/.local/bin/seeagents.exe` is a copy, not a link, so an app update
/// leaves the old build behind. Replace a copy older than `exe`: `fs::copy` keeps the
/// source's modification time, so a current copy has the same time and is left alone,
/// and a newer build placed there is never downgraded.
#[cfg_attr(not(windows), allow(dead_code))]
fn refresh_cli_copy(exe: &Path, copy: &Path) -> Result<bool, String> {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified());
    let (Ok(copied), Ok(current)) = (modified(copy), modified(exe)) else {
        return Ok(false);
    };
    if copied >= current {
        return Ok(false);
    }
    replace_symlink(exe, copy)?;
    Ok(true)
}

/// File name of the installed command: Windows only runs `seeagents` from a shell
/// when the file carries an executable extension.
const CLI_NAME: &str = if cfg!(windows) {
    "seeagents.exe"
} else {
    "seeagents"
};

/// The executable the CLI link should point at: this process, with symlinks resolved,
/// so a run through the link itself never makes the link point at itself. On Windows
/// the link is a copy and `current_exe` is already absolute: no `canonicalize`, whose
/// `\\?\` verbatim form ends up in the hook command and fails as a shell command.
fn cli_target() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot resolve executable: {e}"))?;
    #[cfg(unix)]
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    Ok(exe)
}

fn detect_cli_path() -> Option<String> {
    let mut candidates = vec![PathBuf::from("/opt/homebrew/bin").join(CLI_NAME)];
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".local/bin").join(CLI_NAME));
    }
    candidates.push(PathBuf::from("/usr/local/bin").join(CLI_NAME));

    for p in candidates {
        if p.exists() {
            return Some(p.display().to_string());
        }
    }
    None
}

/// Do not edit the Windows user PATH silently. Explain the remaining setup step
/// when the installed executable is not discoverable by a new command shell.
fn cli_path_hint(path: Option<&str>) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let folder = Path::new(path?).parent()?;
    let on_path = std::env::var_os("PATH").is_some_and(|value| {
        std::env::split_paths(&value).any(|p| {
            p.to_string_lossy()
                .eq_ignore_ascii_case(&folder.to_string_lossy())
                || std::fs::canonicalize(&p)
                    .ok()
                    .zip(std::fs::canonicalize(folder).ok())
                    .is_some_and(|(a, b)| a == b)
        })
    });
    (!on_path).then(|| {
        format!(
            "Add {} to your user PATH, then reopen your terminal.",
            folder.display()
        )
    })
}

fn detect_installed_skills() -> Vec<String> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let checks = [
        (
            "Claude Code",
            home.join(".claude/skills/seeagents/SKILL.md"),
        ),
        (
            "OpenAI Codex",
            home.join(".codex/skills/seeagents/SKILL.md"),
        ),
        (
            "Antigravity",
            home.join(".gemini/config/skills/seeagents/SKILL.md"),
        ),
    ];
    checks
        .into_iter()
        .filter(|(_, p)| p.exists())
        .map(|(name, _)| name.to_owned())
        .collect()
}

pub fn build_setup_status(store: &PersistedStore) -> SetupStatus {
    let accessibility_granted = is_accessibility_trusted();
    let accounts_count = store.accounts.iter().filter(|a| a.enabled).count();
    let cli_path = detect_cli_path();
    let cli_path_hint = cli_path_hint(cli_path.as_deref());
    let cli_installed = cli_path.is_some() && cli_path_hint.is_none();
    let skills_installed = detect_installed_skills();
    let notifications_enabled = store.notifications.enabled;

    let mut ready_count = 0usize;
    if accounts_count > 0 {
        ready_count += 1;
    }
    if accessibility_granted {
        ready_count += 1;
    }
    if cli_installed && !skills_installed.is_empty() {
        ready_count += 1;
    }
    if notifications_enabled {
        ready_count += 1;
    }

    SetupStatus {
        is_macos: cfg!(target_os = "macos"),
        accessibility_granted,
        accounts_count,
        cli_installed,
        cli_path,
        cli_path_hint,
        skills_installed,
        notifications_enabled,
        launch_at_login: is_launch_at_login_enabled(),
        ready_count,
        total_steps: 4,
    }
}

pub async fn open_macos_settings(pane: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let url = match pane {
            "accessibility" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            "notifications" => "x-apple.systempreferences:com.apple.preference.notifications",
            _ => "x-apple.systempreferences:com.apple.preference.security",
        };
        let status = Command::new("/usr/bin/open")
            .arg(url)
            .status()
            .await
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err("Failed to open System Settings".into())
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pane;
        Ok(())
    }
}

pub fn install_cli_and_skills() -> Result<(String, Vec<String>), String> {
    // The desktop app's own executable answers every CLI command too (`cli::Command`).
    let exe = cli_target()?;
    let home = dirs::home_dir().ok_or_else(|| "cannot resolve home directory".to_owned())?;

    // 1. Symlink CLI to ~/.local/bin/seeagents and /opt/homebrew/bin/seeagents (if writable)
    let local_bin = home.join(".local/bin");
    std::fs::create_dir_all(&local_bin).map_err(|e| e.to_string())?;
    let local_link = local_bin.join(CLI_NAME);
    replace_symlink(&exe, &local_link)?;

    let mut primary_link = local_link.display().to_string();
    let brew_bin = Path::new("/opt/homebrew/bin");
    if brew_bin.is_dir() {
        let brew_link = brew_bin.join(CLI_NAME);
        if replace_symlink(&exe, &brew_link).is_ok() {
            primary_link = brew_link.display().to_string();
        }
    }

    // 2. Install thin SKILL.md for detected coding agents
    let targets = [
        (
            "Claude Code",
            home.join(".claude"),
            home.join(".claude/skills/seeagents/SKILL.md"),
        ),
        (
            "OpenAI Codex",
            home.join(".codex"),
            home.join(".codex/skills/seeagents/SKILL.md"),
        ),
        (
            "Antigravity",
            home.join(".gemini/config/skills"),
            home.join(".gemini/config/skills/seeagents/SKILL.md"),
        ),
    ];

    let mut installed = Vec::new();
    for (name, root, dest) in targets {
        if root.exists()
            && let Some(parent) = dest.parent()
            && std::fs::create_dir_all(parent).is_ok()
            && std::fs::write(&dest, EMBEDDED_SKILL_MD).is_ok()
        {
            installed.push(name.to_owned());
        }
    }

    if crate::settings::current().auto_delegate {
        let _ = sync_delegate_skill(true);
    }
    Ok((primary_link, installed))
}

/// Point `link` at `target`. Nothing changes when it already resolves to `target`
/// (including when `link` *is* the running executable), and the new link replaces the
/// old one in a single rename, so `link` never disappears or points at itself.
fn replace_symlink(target: &Path, link: &Path) -> Result<(), String> {
    let target = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    if std::fs::canonicalize(link).is_ok_and(|current| current == target) {
        return Ok(());
    }
    let name = link.file_name().ok_or("bad link path")?.to_string_lossy();
    let temp = link.with_file_name(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&target, &temp);
    #[cfg(not(unix))]
    let made = std::fs::copy(&target, &temp).map(|_| ());
    made.map_err(|e| e.to_string())?;
    std::fs::rename(&temp, link).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        e.to_string()
    })
}

/// The command Claude Code runs for permission prompts when `phoneApprovals` is on.
fn approval_hook_command() -> Option<String> {
    let exe = cli_target().ok()?;
    hook_command_for(&exe)
}

fn hook_command_for(exe: &Path) -> Option<String> {
    let path = exe.to_str()?;
    #[cfg(unix)]
    let quoted = format!("'{}'", path.replace('\'', "'\\''"));
    #[cfg(windows)]
    let quoted = {
        // Expansion in a quoted path differs between Windows command shells.
        // Decline ambiguous paths instead of persisting an executable command.
        if path.contains(['%', '!', '$', '`', '"', '\r', '\n']) {
            return None;
        }
        format!("\"{path}\"")
    };
    Some(format!("{quoted} approve-hook"))
}

/// Is this hook command the one SeeAgents writes (`"<…/seeagents>" approve-hook`)?
/// Identified by the executable and the argument, not by a substring, so another
/// tool's hook that merely mentions `approve-hook` is left alone.
fn is_our_hook_command(command: &str) -> bool {
    let Some(exe) = command
        .trim()
        .strip_suffix(" approve-hook")
        .map(|exe| exe.trim().trim_matches(['"', '\'']))
    else {
        return false;
    };
    // Either separator: the settings file may come from the other platform.
    let name = exe
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(exe)
        .to_ascii_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    stem == "seeagents" || stem == "seeagents-desktop"
}

fn is_our_hook(hook: &serde_json::Value) -> bool {
    hook.get("command")
        .and_then(|c| c.as_str())
        .is_some_and(is_our_hook_command)
}

/// Take SeeAgents' hooks out of a matcher group, keeping the other hooks in it.
/// Returns whether anything was removed; a group left with no hooks is dropped.
fn remove_our_hooks(list: &mut Vec<serde_json::Value>) -> bool {
    let mut removed = false;
    list.retain_mut(|group| {
        let Some(hooks) = group.get_mut("hooks").and_then(|h| h.as_array_mut()) else {
            return true;
        };
        let before = hooks.len();
        hooks.retain(|h| !is_our_hook(h));
        if hooks.len() == before {
            return true;
        }
        removed = true;
        !hooks.is_empty()
    });
    removed
}

/// The file a write to `file` lands in: symlinks followed (also one whose target does
/// not exist yet, so a dotfile link is kept rather than replaced by a plain file).
fn write_target(file: &Path) -> PathBuf {
    let mut path = file.to_path_buf();
    for _ in 0..16 {
        let is_link = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink());
        if !is_link {
            break;
        }
        let Ok(next) = std::fs::read_link(&path) else {
            break;
        };
        path = match path.parent() {
            Some(dir) if next.is_relative() => dir.join(next),
            _ => next,
        };
    }
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// Replace `file` in one rename (through symlinks, keeping its permissions), so a
/// failed write never leaves a truncated settings file behind. The temporary file is
/// created with its final mode (a new file: owner only), so the settings (which may
/// hold secrets in `env`) are never readable by others in between, and a read-only
/// file is left alone.
fn write_atomically(file: &Path, text: &str) -> Result<(), String> {
    write_atomic_target(&write_target(file), text)
}

fn write_atomic_target(file: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("cannot write {}: {e}", file.display());
    let existing = match std::fs::metadata(file) {
        Ok(meta) => Some(meta.permissions()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(fail(e)),
    };
    if existing.as_ref().is_some_and(|p| p.readonly()) {
        return Err(format!("{} is read-only", file.display()));
    }
    let dir = file.parent().ok_or("bad settings path")?;
    std::fs::create_dir_all(dir).map_err(fail)?;
    let temp = dir.join(format!(".settings.{}.tmp", uuid::Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(existing.as_ref().map_or(0o600, |p| p.mode() & 0o7777));
    }
    let result = options.open(&temp).and_then(|mut out| {
        out.write_all(text.as_bytes())?;
        // The creation mode is filtered by the umask: set the exact one.
        if let Some(permissions) = existing {
            out.set_permissions(permissions)?;
        }
        out.sync_all()
    });
    let result = result.and_then(|()| std::fs::rename(&temp, file));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(fail)
}

/// One settings-file update at a time: two quick `phoneApprovals` toggles must not
/// each read the file before the other wrote it.
static SETTINGS_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Add (or remove) SeeAgents' `PermissionRequest` hook in `~/.claude/settings.json`,
/// leaving every other setting and hook as it was.
pub fn sync_approval_hook(enabled: bool) -> Result<bool, String> {
    let home = dirs::home_dir().ok_or("no home directory")?;
    let root = home.join(".claude");
    if !root.is_dir() {
        return Ok(false);
    }
    sync_approval_hook_in(
        &root.join("settings.json"),
        enabled,
        approval_hook_command(),
    )
}

pub(crate) fn sync_approval_hook_in(
    file: &Path,
    enabled: bool,
    command: Option<String>,
) -> Result<bool, String> {
    let _one_at_a_time = SETTINGS_FILE.lock().unwrap_or_else(|e| e.into_inner());
    // Only a missing or empty file starts from `{}`: a file that cannot be read (no
    // permission, not UTF-8) is never replaced by a fresh one.
    let mut doc: serde_json::Value = match std::fs::read_to_string(file) {
        Ok(text) if !text.trim().is_empty() => serde_json::from_str(&text)
            .map_err(|e| format!("{} is not valid JSON: {e}", file.display()))?,
        Ok(_) => serde_json::json!({}),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    let obj = doc
        .as_object_mut()
        .ok_or("settings.json is not an object")?;
    let hooks = obj
        .entry("hooks")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or("hooks is not an object")?;
    let mut changed = false;
    // Permission prompts, and multiple-choice questions (answered before the tool runs).
    for (event, matcher) in [
        ("PermissionRequest", "*"),
        ("PreToolUse", crate::approvals::ASK_TOOL),
    ] {
        let list = hooks
            .entry(event)
            .or_insert_with(|| serde_json::json!([]))
            .as_array_mut()
            .ok_or_else(|| format!("{event} is not a list"))?;
        let wanted = if enabled {
            let command = command.clone().ok_or("seeagents command not found")?;
            Some(serde_json::json!({
                "matcher": matcher,
                "hooks": [{ "type": "command", "command": command, "timeout": 660 }]
            }))
        } else {
            None
        };
        // Already exactly as wanted (same executable path): leave the file alone.
        let ours: Vec<_> = list
            .iter()
            .filter(|group| {
                group
                    .get("hooks")
                    .and_then(|h| h.as_array())
                    .is_some_and(|h| h.iter().any(is_our_hook))
            })
            .collect();
        if wanted.as_ref().is_some_and(|w| ours == [w]) {
            continue;
        }
        changed |= remove_our_hooks(list);
        if let Some(group) = wanted {
            list.push(group);
            changed = true;
        }
        if list.is_empty() {
            hooks.remove(event);
        }
    }
    if hooks.is_empty() {
        obj.remove("hooks");
    }
    if changed {
        let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
        write_atomically(file, &(text + "\n"))?;
    }
    Ok(changed)
}

#[cfg(test)]
mod approval_hook_tests {
    use super::*;

    #[test]
    fn adds_and_removes_only_our_hook() {
        let dir = std::env::temp_dir().join(format!("seeagents-hook-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(
            &file,
            r#"{"model":"opus","hooks":{"PermissionRequest":[{"matcher":"Bash","hooks":[{"type":"command","command":"other"}]}],"Stop":[]}}"#,
        )
        .unwrap();
        assert!(
            sync_approval_hook_in(&file, true, Some("\"/x/seeagents\" approve-hook".into()))
                .unwrap()
        );
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["model"], "opus");
        assert_eq!(v["hooks"]["PermissionRequest"].as_array().unwrap().len(), 2);
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "AskUserQuestion");
        // Turning on twice keeps one copy and does not rewrite the file.
        let before = std::fs::read_to_string(&file).unwrap();
        assert!(
            !sync_approval_hook_in(&file, true, Some("\"/x/seeagents\" approve-hook".into()))
                .unwrap()
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        // A moved executable is written over the old path.
        assert!(
            sync_approval_hook_in(&file, true, Some("\"/y/seeagents\" approve-hook".into()))
                .unwrap()
        );
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["hooks"]["PermissionRequest"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["hooks"]["PermissionRequest"][1]["hooks"][0]["command"],
            "\"/y/seeagents\" approve-hook"
        );
        assert!(sync_approval_hook_in(&file, false, None).unwrap());
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            v["hooks"]["PermissionRequest"][0]["hooks"][0]["command"],
            "other"
        );
        assert!(v["hooks"]["Stop"].is_array());
        assert!(
            v["hooks"].get("PreToolUse").is_none(),
            "question hook removed too"
        );
        // A file that is not UTF-8 is never replaced by a new document.
        std::fs::write(&file, b"{\"model\":\"\xff\"}").unwrap();
        assert!(sync_approval_hook_in(&file, true, Some("x approve-hook".into())).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{\"model\":\"\xff\"}");
        // Broken JSON is never overwritten.
        std::fs::write(&file, "{ not json").unwrap();
        assert!(sync_approval_hook_in(&file, true, Some("x approve-hook".into())).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn keeps_other_hooks_that_share_a_group_with_ours() {
        let dir = std::env::temp_dir().join(format!("seeagents-hook-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(
            &file,
            r#"{"hooks":{"PermissionRequest":[
                {"matcher":"*","hooks":[
                    {"type":"command","command":"\"/Applications/SeeAgents.app/Contents/MacOS/SeeAgents\" approve-hook"},
                    {"type":"command","command":"audit-log"}]},
                {"matcher":"Bash","hooks":[{"type":"command","command":"my-tool approve-hook"}]}]}}"#,
        )
        .unwrap();
        assert!(sync_approval_hook_in(&file, false, None).unwrap());
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let groups = v["hooks"]["PermissionRequest"].as_array().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0]["hooks"].as_array().unwrap().len(), 1);
        assert_eq!(groups[0]["hooks"][0]["command"], "audit-log");
        assert_eq!(groups[1]["hooks"][0]["command"], "my-tool approve-hook");
        // Nothing of ours left: a second pass changes nothing.
        assert!(!sync_approval_hook_in(&file, false, None).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_older_cli_copy_is_replaced_and_a_current_one_kept() {
        let dir = std::env::temp_dir().join(format!("seeagents-copy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("app.exe");
        let copy = dir.join("seeagents.exe");
        let at = |p: &Path, secs: u64| {
            std::fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                .unwrap()
        };
        std::fs::write(&exe, b"new build").unwrap();
        std::fs::write(&copy, b"old build").unwrap();
        at(&exe, 2_000_000_000);
        at(&copy, 1_900_000_000);
        assert!(refresh_cli_copy(&exe, &copy).unwrap());
        assert_eq!(std::fs::read(&copy).unwrap(), b"new build");
        // The copy keeps the source's time, so the next start does not copy again.
        assert!(!refresh_cli_copy(&exe, &copy).unwrap());
        // Same time (a fresh copy) or newer: left alone.
        std::fs::remove_file(&copy).unwrap();
        std::fs::write(&copy, b"newer build").unwrap();
        at(&copy, 2_100_000_000);
        assert!(!refresh_cli_copy(&exe, &copy).unwrap());
        assert_eq!(std::fs::read(&copy).unwrap(), b"newer build");
        assert!(!refresh_cli_copy(&exe, &dir.join("missing.exe")).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn delegate_sync_preserves_custom_files_and_links() {
        let root = std::env::temp_dir().join(format!("seeagents-skill-{}", uuid::Uuid::new_v4()));
        let dest = root.join("skills/seeagents-delegate/SKILL.md");
        assert!(sync_delegate_file(&dest, true).unwrap());
        assert!(!sync_delegate_file(&dest, true).unwrap());
        assert!(sync_delegate_file(&dest, false).unwrap());
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, "my skill").unwrap();
        for enabled in [true, false] {
            assert!(!sync_delegate_file(&dest, enabled).unwrap());
            assert_eq!(std::fs::read_to_string(&dest).unwrap(), "my skill");
        }
        #[cfg(unix)]
        {
            let original = root.join("dotfiles");
            std::fs::rename(&dest, &original).unwrap();
            std::os::unix::fs::symlink(&original, &dest).unwrap();
            for enabled in [true, false] {
                assert!(!sync_delegate_file(&dest, enabled).unwrap());
                assert!(dest.is_symlink());
                assert_eq!(std::fs::read_to_string(&original).unwrap(), "my skill");
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn hook_quotes_the_current_executable_as_one_shell_word() {
        let path = Path::new("/some user's/$tools/seeagents");
        let command = hook_command_for(path).unwrap();
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("set -- {command}; printf '%s\\n' \"$@\"")])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "/some user's/$tools/seeagents\napprove-hook\n"
        );
        assert!(is_our_hook_command(&command));
        assert_eq!(
            approval_hook_command(),
            hook_command_for(&cli_target().unwrap())
        );
    }

    #[test]
    fn recognizes_only_seeagents_hook_commands() {
        for ours in [
            "\"/x/seeagents\" approve-hook",
            "\"/Applications/SeeAgents.app/Contents/MacOS/SeeAgents\" approve-hook",
            "\"C:\\Users\\a\\.local\\bin\\seeagents.exe\" approve-hook",
        ] {
            assert!(is_our_hook_command(ours), "{ours}");
        }
        for other in [
            "my-tool approve-hook",
            "\"/x/seeagents\" approve-hook --other",
            "\"/x/seeagents\" delegate",
        ] {
            assert!(!is_our_hook_command(other), "{other}");
        }
    }
}

#[cfg(all(test, unix))]
mod cli_link_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn settings_writes_keep_the_mode_links_and_read_only_files() {
        let dir = std::env::temp_dir().join(format!("seeagents-atomic-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;

        // A new file is owner-only; an existing one keeps its mode.
        let fresh = dir.join("fresh.json");
        write_atomically(&fresh, "{}").unwrap();
        assert_eq!(mode(&fresh), 0o600);
        let shared = dir.join("shared.json");
        std::fs::write(&shared, "{}").unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_atomically(&shared, "{\"a\":1}").unwrap();
        assert_eq!(mode(&shared), 0o640);
        assert_eq!(std::fs::read_to_string(&shared).unwrap(), "{\"a\":1}");

        // A read-only file is not replaced.
        let locked = dir.join("locked.json");
        std::fs::write(&locked, "{}").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o444)).unwrap();
        assert!(write_atomically(&locked, "{\"a\":1}").is_err());
        assert_eq!(std::fs::read_to_string(&locked).unwrap(), "{}");

        // A dotfile link whose target does not exist yet stays a link.
        let link = dir.join("settings.json");
        std::os::unix::fs::symlink("dotfiles/settings.json", &link).unwrap();
        std::fs::create_dir_all(dir.join("dotfiles")).unwrap();
        std::fs::remove_dir(dir.join("dotfiles")).unwrap();
        write_atomically(&link, "{}").unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("dotfiles/settings.json")).unwrap(),
            "{}"
        );

        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(leftovers, 0);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn relinking_through_the_link_itself_keeps_the_executable() {
        let dir = std::env::temp_dir().join(format!("seeagents-link-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("seeagents-real");
        std::fs::write(&exe, b"binary").unwrap();
        let link = dir.join("seeagents");
        replace_symlink(&exe, &link).unwrap();
        assert_eq!(std::fs::read(&link).unwrap(), b"binary");
        // Run through the link: current_exe may name the link, not the file.
        replace_symlink(&link, &link).unwrap();
        assert_eq!(std::fs::read(&link).unwrap(), b"binary");
        // An installed file at the link path is the target itself: left untouched.
        std::fs::remove_file(&link).unwrap();
        std::fs::write(&link, b"standalone").unwrap();
        replace_symlink(&link, &link).unwrap();
        assert_eq!(std::fs::read(&link).unwrap(), b"standalone");
        // A different target replaces the old link.
        let other = dir.join("seeagents-new");
        std::fs::write(&other, b"new").unwrap();
        replace_symlink(&other, &link).unwrap();
        assert_eq!(std::fs::read(&link).unwrap(), b"new");
        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(leftovers, 0);
        std::fs::remove_dir_all(&dir).ok();
    }
}
