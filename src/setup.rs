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

/// `autoDelegate`: put the delegate skill (and the `seeagents` link it calls) in
/// place, or take the skill away. Files are only written when they differ.
pub fn sync_delegate_skill(enabled: bool) -> Result<Vec<String>, String> {
    let mut changed = Vec::new();
    for dest in delegate_skill_targets() {
        if enabled {
            if std::fs::read_to_string(&dest).ok().as_deref() == Some(EMBEDDED_DELEGATE_SKILL_MD) {
                continue;
            }
            let parent = dest.parent().ok_or("bad skill path")?;
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            std::fs::write(&dest, EMBEDDED_DELEGATE_SKILL_MD).map_err(|e| e.to_string())?;
            changed.push(dest.display().to_string());
        } else if dest.exists() {
            let _ = std::fs::remove_file(&dest);
            if let Some(parent) = dest.parent() {
                let _ = std::fs::remove_dir(parent);
            }
            changed.push(dest.display().to_string());
        }
    }
    if enabled && detect_cli_path().is_none() {
        // The skill runs `seeagents delegate`; make sure that name resolves.
        if let (Ok(exe), Some(home)) = (std::env::current_exe(), dirs::home_dir()) {
            let local_bin = home.join(".local/bin");
            if std::fs::create_dir_all(&local_bin).is_ok() {
                replace_symlink(&exe, &local_bin.join("seeagents"))?;
                changed.push(local_bin.join("seeagents").display().to_string());
            }
        }
    }
    Ok(changed)
}

fn detect_cli_path() -> Option<String> {
    let mut candidates = vec![PathBuf::from("/opt/homebrew/bin/seeagents")];
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".local/bin/seeagents"));
    }
    candidates.push(PathBuf::from("/usr/local/bin/seeagents"));

    for p in candidates {
        if p.exists() {
            return Some(p.display().to_string());
        }
    }
    None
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
    let cli_installed = cli_path.is_some();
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
    let exe = std::env::current_exe().map_err(|e| format!("cannot resolve executable: {e}"))?;
    let home = dirs::home_dir().ok_or_else(|| "cannot resolve home directory".to_owned())?;

    // 1. Symlink CLI to ~/.local/bin/seeagents and /opt/homebrew/bin/seeagents (if writable)
    let local_bin = home.join(".local/bin");
    std::fs::create_dir_all(&local_bin).map_err(|e| e.to_string())?;
    let local_link = local_bin.join("seeagents");
    replace_symlink(&exe, &local_link)?;

    let mut primary_link = local_link.display().to_string();
    let brew_bin = Path::new("/opt/homebrew/bin");
    if brew_bin.is_dir() {
        let brew_link = brew_bin.join("seeagents");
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

fn replace_symlink(target: &Path, link: &Path) -> Result<(), String> {
    if link.exists() || link.symlink_metadata().is_ok() {
        let _ = std::fs::remove_file(link);
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        std::fs::copy(target, link)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// The command Claude Code runs for permission prompts when `phoneApprovals` is on.
fn approval_hook_command() -> Option<String> {
    let exe = detect_cli_path().or_else(|| {
        std::env::current_exe()
            .ok()
            .map(|p| p.display().to_string())
    })?;
    Some(format!("\"{exe}\" approve-hook"))
}

fn is_our_hook(entry: &serde_json::Value) -> bool {
    entry
        .get("hooks")
        .and_then(|h| h.as_array())
        .is_some_and(|hooks| {
            hooks.iter().any(|h| {
                h.get("command")
                    .and_then(|c| c.as_str())
                    .is_some_and(|c| c.contains("approve-hook"))
            })
        })
}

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
    let mut doc: serde_json::Value = match std::fs::read_to_string(file) {
        Ok(text) if !text.trim().is_empty() => serde_json::from_str(&text)
            .map_err(|e| format!("{} is not valid JSON: {e}", file.display()))?,
        _ => serde_json::json!({}),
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
        let before = list.len();
        list.retain(|e| !is_our_hook(e));
        changed |= list.len() != before;
        if enabled {
            let command = command.clone().ok_or("seeagents command not found")?;
            list.push(serde_json::json!({
                "matcher": matcher,
                "hooks": [{ "type": "command", "command": command, "timeout": 660 }]
            }));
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
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
        std::fs::write(file, text + "\n").map_err(|e| e.to_string())?;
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
        // Turning on twice keeps one copy.
        sync_approval_hook_in(&file, true, Some("\"/x/seeagents\" approve-hook".into())).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["hooks"]["PermissionRequest"].as_array().unwrap().len(), 2);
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
        // Broken JSON is never overwritten.
        std::fs::write(&file, "{ not json").unwrap();
        assert!(sync_approval_hook_in(&file, true, Some("x approve-hook".into())).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
        std::fs::remove_dir_all(&dir).ok();
    }
}
