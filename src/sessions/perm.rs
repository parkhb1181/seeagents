//! Permission modes of the sessions SeeAgents runs itself (`owned`).
//!
//! Every mode each CLI offers, as checked against the CLIs themselves:
//! - Claude Code 2.1.x: `--permission-mode` takes `manual` (Claude's `default`),
//!   `acceptEdits`, `plan`, `auto`, `dontAsk`, `bypassPermissions`. A running
//!   stream-json process switches with the control request `set_permission_mode`
//!   (Claude's own name for `manual` there is `default`); `bypassPermissions` is
//!   refused by a process that was not launched with it, so that one restarts it.
//! - Codex app-server: `approvalPolicy` `untrusted` / `on-request` / `never`, the
//!   `approvalsReviewer` `auto_review` (`--approve-for-me`), and the sandbox
//!   `read-only` / `workspace-write` / `danger-full-access`, on `thread/start`,
//!   `thread/resume` and `turn/start` (where it holds for the turns after it too).
//! - Antigravity (`agy`): `default`, `accept-edits`, `auto`, `plan` (`--mode`, the
//!   ACP session's `mode` config option), and `--dangerously-skip-permissions`, a
//!   flag of the process.
//!
//! Picks are stored as per-session metadata in SeeAgents' data directory.

use crate::models::ProviderKind;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// Axis id → option id. An axis left out runs as the CLI does without a choice.
pub type Picks = BTreeMap<String, String>;

/// How much an option lets the agent do without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Safe,
    Caution,
    Danger,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModeOption {
    pub id: &'static str,
    /// English name; the page uses its own translation when it has one.
    pub label: &'static str,
    pub description: &'static str,
    pub level: Level,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModeAxis {
    pub id: &'static str,
    pub label: &'static str,
    /// What runs when nothing is picked (`None`: the CLI's own configuration).
    pub default: Option<&'static str>,
    pub options: Vec<ModeOption>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PermissionModes {
    pub claude: Vec<ModeAxis>,
    pub codex: Vec<ModeAxis>,
    pub antigravity: Vec<ModeAxis>,
}

const fn opt(
    id: &'static str,
    label: &'static str,
    description: &'static str,
    level: Level,
) -> ModeOption {
    ModeOption {
        id,
        label,
        description,
        level,
    }
}

pub const CLAUDE_BYPASS: &str = "bypassPermissions";
pub const AGY_BYPASS: &str = "bypass";

/// The axes `provider` offers, least to most access.
pub fn axes(provider: ProviderKind) -> Vec<ModeAxis> {
    use Level::*;
    match provider {
        ProviderKind::Claude => vec![ModeAxis {
            id: "mode",
            label: "Permission mode",
            // No `--permission-mode` (the settings' default mode, normally this one).
            default: Some("manual"),
            options: vec![
                opt("manual", "Ask", "Asks before edits and commands", Safe),
                opt(
                    "acceptEdits",
                    "Accept edits",
                    "Edits files without asking; asks before other commands",
                    Caution,
                ),
                opt(
                    "plan",
                    "Plan",
                    "Reads and plans only; changes nothing",
                    Safe,
                ),
                opt(
                    "auto",
                    "Auto",
                    "A classifier approves safe actions and asks about the rest",
                    Caution,
                ),
                opt(
                    "dontAsk",
                    "Don't ask",
                    "Never asks: what would need approval is denied",
                    Safe,
                ),
                opt(
                    CLAUDE_BYPASS,
                    "Bypass",
                    "Runs tools without asking and immediately allows pending tool requests in this session. Use only in an isolated environment.",
                    Danger,
                ),
            ],
        }],
        ProviderKind::Codex => vec![
            ModeAxis {
                id: "approval",
                label: "Approval",
                default: Some("on-request"),
                options: vec![
                    opt(
                        "untrusted",
                        "Untrusted",
                        "Asks before any command that is not known to be safe",
                        Safe,
                    ),
                    opt(
                        "on-request",
                        "On request",
                        "The model asks when it needs to",
                        Safe,
                    ),
                    opt(
                        "auto-review",
                        "Auto review",
                        "A reviewer agent answers the approval requests",
                        Caution,
                    ),
                    opt(
                        "never",
                        "Never",
                        "Immediately allows pending tool requests in this session. Codex then runs commands under the selected sandbox policy without asking.",
                        Danger,
                    ),
                ],
            },
            ModeAxis {
                id: "sandbox",
                label: "Sandbox",
                // `config.toml` decides until one is picked.
                default: None,
                options: vec![
                    opt(
                        "read-only",
                        "Read only",
                        "Commands can read files but not change them",
                        Safe,
                    ),
                    opt(
                        "workspace-write",
                        "Workspace write",
                        "Commands can change files in the project folder",
                        Caution,
                    ),
                    opt(
                        "danger-full-access",
                        "Full access",
                        "No sandbox: commands can change anything and use the network",
                        Danger,
                    ),
                ],
            },
        ],
        ProviderKind::Antigravity => vec![ModeAxis {
            id: "mode",
            label: "Mode",
            default: Some("default"),
            options: vec![
                opt("default", "Ask", "Asks before edits and commands", Safe),
                opt(
                    "accept-edits",
                    "Accept edits",
                    "Edits files without asking",
                    Caution,
                ),
                opt(
                    "plan",
                    "Plan",
                    "Plans first; changes nothing until the plan is handed off",
                    Safe,
                ),
                opt(
                    "auto",
                    "Auto",
                    "Edits in the workspace and runs commands in the terminal sandbox",
                    Caution,
                ),
                opt(
                    AGY_BYPASS,
                    "Skip permissions",
                    "Runs tools without asking and immediately allows pending tool requests in this session.",
                    Danger,
                ),
            ],
        }],
    }
}

/// `GET /api/permission-modes`.
pub fn catalog() -> PermissionModes {
    PermissionModes {
        claude: axes(ProviderKind::Claude),
        codex: axes(ProviderKind::Codex),
        antigravity: axes(ProviderKind::Antigravity),
    }
}

/// Only axes and options `provider` offers; anything else is an error (never passed on).
pub fn clean(provider: ProviderKind, raw: &Picks) -> Result<Picks, String> {
    let axes = axes(provider);
    let mut out = Picks::new();
    for (axis, value) in raw {
        let known = axes
            .iter()
            .find(|a| a.id == axis)
            .is_some_and(|a| a.options.iter().any(|o| o.id == value));
        if !known {
            return Err(format!("Unknown permission mode {axis}={value}"));
        }
        out.insert(axis.clone(), value.clone());
    }
    Ok(out)
}

fn key(provider: ProviderKind, id: &str) -> String {
    format!("{provider:?}:{id}")
}

static PICKS: LazyLock<Mutex<HashMap<String, Picks>>> = LazyLock::new(Default::default);

fn picks() -> std::sync::MutexGuard<'static, HashMap<String, Picks>> {
    PICKS.lock().unwrap_or_else(|e| e.into_inner())
}

fn meta_path(dir: &Path, provider: ProviderKind, id: &str) -> Option<PathBuf> {
    if !super::is_session_id(id) {
        return None;
    }
    Some(
        dir.join("session-permissions")
            .join(format!("{provider:?}-{id}.json")),
    )
}

fn load(path: &Path, provider: ProviderKind) -> Picks {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Picks>(&bytes).ok())
        .and_then(|p| clean(provider, &p).ok())
        .unwrap_or_default()
}

fn save(path: &Path, p: &Picks) -> Result<(), String> {
    std::fs::create_dir_all(path.parent().ok_or("Missing metadata directory")?)
        .map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(p).map_err(|e| e.to_string())?;
    crate::store::write_private(path, &bytes).map_err(|e| e.to_string())
}

/// Whether the user picked, for this session, the mode in which the agent asks
/// nothing (Claude `bypassPermissions`, Codex approval `never`, Antigravity skip).
/// SeeAgents then answers that session's permission asks itself until the CLI runs
/// with the mode (a restart waits for an idle moment).
pub fn skips(provider: ProviderKind, id: &str) -> bool {
    let p = get(provider, id);
    match provider {
        ProviderKind::Claude => p.get("mode").is_some_and(|m| m == CLAUDE_BYPASS),
        ProviderKind::Codex => p.get("approval").is_some_and(|m| m == "never"),
        ProviderKind::Antigravity => p.get("mode").is_some_and(|m| m == AGY_BYPASS),
    }
}

/// What was picked for a session (empty: nothing).
pub fn get(provider: ProviderKind, id: &str) -> Picks {
    let mut g = picks();
    g.entry(key(provider, id))
        .or_insert_with(|| {
            super::owned::registry::data_dir()
                .and_then(|d| meta_path(&d, provider, id))
                .map(|path| load(&path, provider))
                .unwrap_or_default()
        })
        .clone()
}

/// Pick `new` (already `clean`ed) for a session; other axes keep their pick.
/// Publish only once saved, so a failed write is not reported as a durable change.
pub fn set(provider: ProviderKind, id: &str, new: Picks) -> Result<Picks, String> {
    let mut g = picks();
    let path = super::owned::registry::data_dir().and_then(|d| meta_path(&d, provider, id));
    let mut entry = g
        .get(&key(provider, id))
        .cloned()
        .unwrap_or_else(|| path.as_ref().map(|p| load(p, provider)).unwrap_or_default());
    entry.extend(new);
    if let Some(path) = path {
        save(&path, &entry)?;
    }
    g.insert(key(provider, id), entry.clone());
    drop(g);
    if skips(provider, id) {
        crate::approvals::auto_allow_session(provider_slug(provider), id);
    }
    Ok(entry)
}

fn provider_slug(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::Claude => "claude",
        ProviderKind::Codex => "codex",
        ProviderKind::Antigravity => "antigravity",
    }
}

/// Store choices after a new conversation has already been sent. A metadata
/// write failure cannot undo the delivered message, so report it in the log.
pub async fn remember(provider: ProviderKind, id: &str, p: Picks) {
    if p.is_empty() {
        return;
    }
    let id = id.to_owned();
    match tokio::task::spawn_blocking(move || set(provider, &id, p)).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::warn!(error = %e, "could not save session permission metadata"),
        Err(e) => tracing::warn!(error = %e, "could not save session permission metadata"),
    }
}

// ---- what each CLI is given ----

/// Claude's `--permission-mode` value, when one was picked.
pub fn claude_mode(p: &Picks) -> Option<&str> {
    p.get("mode").map(String::as_str)
}

/// The mode as `set_permission_mode` names it (`manual` is `default` there).
pub fn claude_control_mode(mode: &str) -> &str {
    if mode == "manual" { "default" } else { mode }
}

/// Codex policy for `thread/*` and `turn/start`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct CodexPolicy {
    pub approval: Option<String>,
    pub reviewer: Option<String>,
    pub sandbox: Option<String>,
}

pub fn codex_policy(p: &Picks) -> CodexPolicy {
    let (approval, reviewer) = match p.get("approval").map(String::as_str) {
        Some("auto-review") => (Some("on-request"), Some("auto_review")),
        // Said every time, so a reviewer picked before does not stay.
        Some(a) => (Some(a), Some("user")),
        None => (None, None),
    };
    CodexPolicy {
        approval: approval.map(str::to_owned),
        reviewer: reviewer.map(str::to_owned),
        sandbox: p.get("sandbox").cloned(),
    }
}

/// Antigravity: the ACP / `--mode` mode, and whether permissions are skipped.
pub fn agy_mode(p: &Picks) -> (Option<String>, bool) {
    match p.get("mode").map(String::as_str) {
        // Skipping asks for nothing: the mode itself goes back to the default.
        Some(AGY_BYPASS) => (Some("default".into()), true),
        Some(m) => (Some(m.to_owned()), false),
        None => (None, false),
    }
}

/// Arguments for a CLI run (Claude stream-json, `agy` stream-json, `codex exec`).
/// Claude's is one `--permission-mode=X` argument, so a running process can tell it
/// apart from the model flags.
pub fn cli_args(provider: ProviderKind, p: &Picks) -> Vec<String> {
    match provider {
        ProviderKind::Claude => claude_mode(p)
            .map(|m| vec![format!("{CLAUDE_MODE_ARG}{m}")])
            .unwrap_or_default(),
        ProviderKind::Antigravity => {
            let (mode, skip) = agy_mode(p);
            let mut out = Vec::new();
            if skip {
                out.push("--dangerously-skip-permissions".to_owned());
            }
            // `--mode` has no `default`: none is the default.
            if let Some(m) = mode.filter(|m| m != "default") {
                out.push(format!("--mode={m}"));
            }
            out
        }
        ProviderKind::Codex => {
            let c = codex_policy(p);
            let mut out = Vec::new();
            if let Some(s) = c.sandbox {
                out.extend(["-s".to_owned(), s]);
            }
            if let Some(a) = c.approval {
                out.extend(["-c".to_owned(), format!("approval_policy=\"{a}\"")]);
            }
            if let Some(r) = c.reviewer {
                out.extend(["-c".to_owned(), format!("approvals_reviewer=\"{r}\"")]);
            }
            out
        }
    }
}

pub const CLAUDE_MODE_ARG: &str = "--permission-mode=";

/// The mode a Claude argument list launches with.
pub fn claude_mode_in(args: &[String]) -> Option<&str> {
    args.iter().find_map(|a| a.strip_prefix(CLAUDE_MODE_ARG))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pairs: &[(&str, &str)]) -> Picks {
        pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn every_axis_has_its_default_among_its_options() {
        for provider in [
            ProviderKind::Claude,
            ProviderKind::Codex,
            ProviderKind::Antigravity,
        ] {
            for axis in axes(provider) {
                if let Some(d) = axis.default {
                    assert!(axis.options.iter().any(|o| o.id == d), "{d}");
                }
                assert!(axis.options.iter().any(|o| o.level == Level::Danger));
            }
        }
    }

    #[test]
    fn only_offered_modes_pass() {
        let ok = clean(ProviderKind::Claude, &p(&[("mode", "plan")])).unwrap();
        assert_eq!(ok, p(&[("mode", "plan")]));
        assert!(clean(ProviderKind::Claude, &p(&[("mode", "--yolo")])).is_err());
        assert!(clean(ProviderKind::Claude, &p(&[("sandbox", "read-only")])).is_err());
        assert!(clean(ProviderKind::Codex, &p(&[("approval", "on-failure")])).is_err());
        assert!(clean(ProviderKind::Antigravity, &p(&[("mode", "bypass")])).is_ok());
    }

    #[test]
    fn claude_modes_become_one_argument_and_a_control_name() {
        assert!(cli_args(ProviderKind::Claude, &Picks::new()).is_empty());
        let args = cli_args(ProviderKind::Claude, &p(&[("mode", "acceptEdits")]));
        assert_eq!(args, ["--permission-mode=acceptEdits"]);
        assert_eq!(claude_mode_in(&args), Some("acceptEdits"));
        assert_eq!(claude_control_mode("manual"), "default");
        assert_eq!(claude_control_mode(CLAUDE_BYPASS), "bypassPermissions");
    }

    #[test]
    fn codex_picks_become_policy() {
        assert_eq!(codex_policy(&Picks::new()), CodexPolicy::default());
        let c = codex_policy(&p(&[
            ("approval", "auto-review"),
            ("sandbox", "workspace-write"),
        ]));
        assert_eq!(c.approval.as_deref(), Some("on-request"));
        assert_eq!(c.reviewer.as_deref(), Some("auto_review"));
        assert_eq!(c.sandbox.as_deref(), Some("workspace-write"));
        let c = codex_policy(&p(&[("approval", "never")]));
        assert_eq!(c.reviewer.as_deref(), Some("user"));
        assert_eq!(
            cli_args(
                ProviderKind::Codex,
                &p(&[("approval", "never"), ("sandbox", "danger-full-access")])
            ),
            [
                "-s",
                "danger-full-access",
                "-c",
                "approval_policy=\"never\"",
                "-c",
                "approvals_reviewer=\"user\""
            ]
        );
    }

    #[test]
    fn agy_modes_become_flags() {
        assert!(cli_args(ProviderKind::Antigravity, &p(&[("mode", "default")])).is_empty());
        assert_eq!(
            cli_args(ProviderKind::Antigravity, &p(&[("mode", "accept-edits")])),
            ["--mode=accept-edits"]
        );
        assert_eq!(
            cli_args(ProviderKind::Antigravity, &p(&[("mode", "bypass")])),
            ["--dangerously-skip-permissions"]
        );
        assert_eq!(
            agy_mode(&p(&[("mode", "plan")])),
            (Some("plan".into()), false)
        );
        assert_eq!(
            agy_mode(&p(&[("mode", "bypass")])),
            (Some("default".into()), true)
        );
    }

    #[test]
    fn permission_metadata_survives_reload_and_rejects_invalid_values() {
        let dir =
            std::env::temp_dir().join(format!("seeagents-permission-{}", uuid::Uuid::new_v4()));
        let path = meta_path(&dir, ProviderKind::Codex, "thread-1").unwrap();
        let picks = p(&[("approval", "untrusted"), ("sandbox", "read-only")]);
        save(&path, &picks).unwrap();
        assert_eq!(load(&path, ProviderKind::Codex), picks);
        assert!(load(&path, ProviderKind::Claude).is_empty());
        assert!(meta_path(&dir, ProviderKind::Codex, "../other").is_none());
        std::fs::write(&path, b"invalid").unwrap();
        assert!(load(&path, ProviderKind::Codex).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn picks_are_kept_per_session_and_merged() {
        let id = format!("t-{}", uuid::Uuid::new_v4());
        assert!(get(ProviderKind::Codex, &id).is_empty());
        set(ProviderKind::Codex, &id, p(&[("approval", "never")])).unwrap();
        let all = set(ProviderKind::Codex, &id, p(&[("sandbox", "read-only")])).unwrap();
        assert_eq!(all, p(&[("approval", "never"), ("sandbox", "read-only")]));
        // Another provider's session with the same id is another session.
        assert!(get(ProviderKind::Claude, &id).is_empty());
    }
}
