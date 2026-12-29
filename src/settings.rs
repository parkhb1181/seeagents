//! User settings (docs/DESIGN.md §6): the `Settings` object, its defaults,
//! validation, JSON merge for `PATCH /api/settings`, and the process-wide current
//! value the rest of the backend reads.
//!
//! Stored inside `store.json` as raw JSON so a newer or damaged settings block can
//! never make the account vault unreadable. Unknown top-level keys are kept
//! (forward compatibility); a stored value that no longer validates falls back to
//! its default, field group by field group.

use crate::models::ProviderKind;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    path::PathBuf,
    sync::{Arc, LazyLock, RwLock},
    time::Duration,
};

pub const LANGUAGES: [&str; 5] = ["system", "ko", "en", "ja", "zh-CN"];
pub const QUOTA_INTERVALS: [u64; 5] = [60, 120, 300, 900, 1800];
const MAX_ROOTS: usize = 16;
const MAX_PATH_CHARS: usize = 1024;
pub(crate) const MAX_PANES: usize = 16;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// `system` | `ko` | `en` | `ja` | `zh-CN`
    pub language: String,
    /// `system` | `light` | `dark`
    pub theme: String,
    pub launch_at_login: bool,
    /// `split` | `single` | `accounts`
    pub default_view: String,
    /// Message shortcut: `enter` | `shiftEnter` | `modEnter` (Cmd on macOS, Ctrl elsewhere).
    pub send_key: String,
    /// `faceAndPercent` | `face` | `percent`
    pub tray_icon: String,
    /// `24h` | `12h`
    pub clock: String,
    pub providers: ProviderToggles,
    /// Allow reading logins from the OS credential store (Windows Credential Manager / macOS Keychain).
    pub credential_vault: bool,
    /// Install the `seeagents-delegate` skill into Claude Code and Codex so they hand
    /// work to each other on their own (and remove it when turned off).
    pub auto_delegate: bool,
    /// Ask paired phones about Claude Code permission prompts while the user is away
    /// (installs a `PermissionRequest` hook into `~/.claude/settings.json`).
    pub phone_approvals: bool,
    /// What wakes a paired phone with a push.
    pub phone_notify: PhoneNotify,
    /// Also send notices to ntfy or a webhook (same kinds as `phone_notify`).
    pub external_notify: ExternalNotify,
    pub sessions: SessionSettings,
    pub layout: LayoutSettings,
    pub notifications: NotifySettings,
    pub refresh: RefreshSettings,
    pub privacy: PrivacySettings,
    pub updates: UpdateSettings,
    /// Features still being tried out, all off until asked for.
    pub labs: LabSettings,
    /// The user's API prices for the usage report (`$` per million tokens), by model
    /// prefix. They win over the built-in table.
    pub prices: Vec<PriceOverride>,
    /// `provider:id` of the sessions a paired phone may see while local session mode is
    /// on (`/phone` in a session). Ignored when the mode is off: phones see the board.
    pub phone_sessions: Vec<String>,
    /// Top-level keys this build does not know. Kept and returned untouched.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: "system".into(),
            theme: "system".into(),
            launch_at_login: false,
            default_view: "split".into(),
            send_key: "enter".into(),
            tray_icon: "faceAndPercent".into(),
            clock: "24h".into(),
            providers: ProviderToggles::default(),
            credential_vault: true,
            // Off until the user turns it on: it writes a skill into ~/.claude and ~/.codex.
            auto_delegate: false,
            phone_approvals: false,
            phone_notify: PhoneNotify::default(),
            external_notify: ExternalNotify::default(),
            sessions: SessionSettings::default(),
            layout: LayoutSettings::default(),
            notifications: NotifySettings::default(),
            refresh: RefreshSettings::default(),
            privacy: PrivacySettings::default(),
            updates: UpdateSettings::default(),
            labs: LabSettings::default(),
            prices: Vec::new(),
            phone_sessions: Vec::new(),
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderToggles {
    pub codex: bool,
    pub claude: bool,
    pub antigravity: bool,
}

impl Default for ProviderToggles {
    fn default() -> Self {
        Self {
            codex: true,
            claude: true,
            antigravity: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionSettings {
    /// Extra folders scanned like `~/.claude/projects` (a folder that contains
    /// `projects/` is also accepted).
    pub extra_claude_roots: Vec<String>,
    /// Extra folders scanned like `~/.codex/sessions`.
    pub extra_codex_roots: Vec<String>,
    /// Explicit `claude` CLI path; `null` = find it automatically.
    pub claude_path: Option<String>,
    pub codex_path: Option<String>,
    /// Quiet for longer than this with no owning process = stopped.
    pub stale_minutes: u32,
    /// Finished sessions leave the board after this long (`?all=1` still shows them).
    pub done_hide_minutes: u32,
    /// Sessions older than this are not listed at all.
    pub board_hours: u32,
    /// Look at the process table to tell running from stopped. Off = never report "stopped".
    pub process_probe: bool,
    pub keep_awake: bool,
    pub restore_layout: bool,
    /// Sessions SeeAgents runs itself are let go after this long without a message.
    pub owned_idle_minutes: u32,
    /// At most this many agent processes SeeAgents runs itself at once.
    pub owned_max: u32,
    /// Summarise (compact) a big conversation SeeAgents runs once it has been idle a
    /// while, like Claude Code's idle compaction.
    pub auto_compact: bool,
    /// Idle this long first.
    pub compact_idle_minutes: u32,
    /// And at least this much context in use (100k floor).
    pub compact_min_tokens: u32,
    /// A session SeeAgents runs that stops at a usage limit goes on by itself on the
    /// next account whose profile is ready (`handoff`). Off by default.
    pub auto_continue_other_account: bool,
    /// Ask Claude for a likely next message after each turn (shown above the message box).
    pub prompt_suggestions: bool,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            extra_claude_roots: Vec::new(),
            extra_codex_roots: Vec::new(),
            claude_path: None,
            codex_path: None,
            stale_minutes: 30,
            done_hide_minutes: 0,
            board_hours: 720,
            process_probe: true,
            keep_awake: false,
            restore_layout: true,
            owned_idle_minutes: 60,
            owned_max: 8,
            auto_compact: true,
            compact_idle_minutes: 54,
            compact_min_tokens: 200_000,
            auto_continue_other_account: false,
            prompt_suggestions: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneRef {
    pub provider: String,
    pub id: String,
    /// The folder of a terminal tab (`provider` = `terminal`); absent for sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LayoutSettings {
    /// `split` | `single`
    pub view: String,
    pub panes: Vec<PaneRef>,
    pub focus: u32,
    pub sidebar_open: bool,
    /// Pane width weights, one per pane (adding up to about 10000). Empty: equal widths.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sizes: Vec<u32>,
    /// Panes per column (panes are listed column by column). Empty: one pane per column.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<u32>,
    /// Height weights, one per pane. Empty: equal heights.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub heights: Vec<u32>,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            view: "split".into(),
            panes: Vec::new(),
            focus: 0,
            sidebar_open: true,
            sizes: Vec::new(),
            rows: Vec::new(),
            heights: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QuietHours {
    pub enabled: bool,
    /// Local time, `HH:MM`.
    pub start: String,
    pub end: String,
}

impl Default for QuietHours {
    fn default() -> Self {
        Self {
            enabled: false,
            start: "22:00".into(),
            end: "08:00".into(),
        }
    }
}

/// Notices to ntfy (`kind: ntfy`, a topic URL) or a webhook (`kind: webhook`, JSON POST).
/// https only (http only to localhost). Off by default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExternalNotify {
    /// `off` | `ntfy` | `webhook`
    pub kind: String,
    pub url: String,
}

impl ExternalNotify {
    /// Empty is permitted while configuring a destination in the UI.
    pub(crate) fn destination(&self) -> Option<url::Url> {
        let url = url::Url::parse(self.url.trim()).ok()?;
        let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
        (url.host_str().is_some()
            && (url.scheme() == "https" || (url.scheme() == "http" && local))
            && url.username().is_empty()
            && url.password().is_none())
        .then_some(url)
    }
}

impl Default for ExternalNotify {
    fn default() -> Self {
        Self {
            kind: "off".into(),
            url: String::new(),
        }
    }
}

/// Which events wake a paired phone with a push (the phone lists all of them anyway).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PhoneNotify {
    /// A session waits for the user.
    pub needs: bool,
    /// A permission prompt or question waits in SeeAgents.
    pub approvals: bool,
    pub failed: bool,
    pub done: bool,
    /// Also push while the user is at the computer (input within two minutes).
    pub when_active: bool,
    /// Phone pushes and ntfy / webhook notices keep the desktop's quiet hours too.
    pub quiet_hours: bool,
    /// Projects (folder names as the board shows them) that never push or notify.
    pub muted_projects: Vec<String>,
}

/// Most muted projects kept, and the longest name.
pub const MAX_MUTED_PROJECTS: usize = 50;
const MAX_PROJECT_NAME: usize = 120;

impl Default for PhoneNotify {
    fn default() -> Self {
        Self {
            needs: true,
            approvals: true,
            failed: true,
            done: false,
            when_active: false,
            quiet_hours: true,
            muted_projects: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NotifySettings {
    pub needs_input: bool,
    pub failed: bool,
    pub done: bool,
    pub limit_low: bool,
    /// % left at which `limit_low` warns (each level once per window), e.g. `[20, 10]`.
    pub limit_low_levels: Vec<u8>,
    pub banked_expiry: bool,
    /// The subscription renews within 3 days.
    pub renewal: bool,
    /// codex-reset.com puts a global Codex reset within 24 hours at 50% or more.
    pub codex_forecast: bool,
    /// A used-up 5h or weekly limit: 15, 5 and 1 minutes before it comes back, and when it
    /// does. Also a 5h limit read as recovered.
    pub reset_countdown: bool,
    /// Quota left unused shortly before its window resets.
    pub quota_evaporation: bool,
    pub quiet_hours: QuietHours,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self {
            needs_input: true,
            failed: true,
            done: false,
            limit_low: true,
            limit_low_levels: vec![20, 10],
            banked_expiry: true,
            renewal: true,
            codex_forecast: true,
            // Off until asked for: four countdown steps and the evaporation
            // reminders are the alerts people turn off first.
            reset_countdown: false,
            quota_evaporation: false,
            quiet_hours: QuietHours::default(),
        }
    }
}

/// `"adaptive"` or a fixed number of seconds (60, 120, 300, 900, 1800).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum QuotaRefresh {
    Mode(String),
    Seconds(u64),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RefreshSettings {
    pub quota: QuotaRefresh,
}

impl Default for RefreshSettings {
    fn default() -> Self {
        Self {
            quota: QuotaRefresh::Mode("adaptive".into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PrivacySettings {
    /// Keep SeeAgents sessions on this desktop for every provider.
    pub local_sessions_only: bool,
    /// Claude keeps the pages it makes (artifacts) as files here instead of publishing
    /// them to the account.
    pub artifacts_local: bool,
    /// Hide account emails and names in the UI (applied by the web UI).
    pub mask: bool,
    /// Mask secrets in everything read from transcripts.
    pub redact_secrets: bool,
    /// Ask codex-reset.com and Reddit for news about quota resets.
    pub reset_news: bool,
    /// Always false: SeeAgents sends no telemetry.
    pub telemetry: bool,
}

impl PrivacySettings {
    /// Local session mode publishes nothing either.
    pub fn keeps_artifacts(&self) -> bool {
        self.local_sessions_only || self.artifacts_local
    }
}

impl Default for PrivacySettings {
    fn default() -> Self {
        Self {
            local_sessions_only: false,
            artifacts_local: false,
            mask: false,
            redact_secrets: true,
            reset_news: true,
            telemetry: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LabSettings {
    /// Phone access: its page, its settings, and whether a phone may connect at all.
    /// `None`: never chosen, so off; a start that finds phone access in use turns it on.
    pub phone: Option<bool>,
}

impl LabSettings {
    pub fn phone_on(&self) -> bool {
        self.phone == Some(true)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateSettings {
    pub auto: bool,
    /// `stable` | `preview`
    pub channel: String,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto: true,
            channel: "stable".into(),
        }
    }
}

/// A model price set by the user, `$` per million tokens. `model` is a prefix of the
/// model name as the logs write it (`gpt-5.3-codex`, `gemini-4`); cache prices default
/// to the input price.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceOverride {
    pub model: String,
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    pub cache_write: Option<f64>,
    #[serde(default)]
    pub cache_read: Option<f64>,
}

const MAX_PRICES: usize = 40;
const MAX_PHONE_SESSIONS: usize = 50;

/// `claude|codex|antigravity:<id>`, the key `/phone` shares a session under.
pub fn phone_session_key(key: &str) -> bool {
    let Some((provider, id)) = key.split_once(':') else {
        return false;
    };
    matches!(provider, "claude" | "codex" | "antigravity")
        && !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A rejected value: `field` is the camelCase JSON path (`sessions.staleMinutes`),
/// `code` a stable machine-readable reason, `message` a short English explanation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldError {
    pub field: String,
    pub code: &'static str,
    pub message: String,
}

impl FieldError {
    fn new(field: impl Into<String>, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            code,
            message: message.into(),
        }
    }
}

fn one_of(field: &str, value: &str, allowed: &[&str]) -> Result<(), FieldError> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(FieldError::new(
            field,
            "not_allowed",
            format!("must be one of: {}", allowed.join(", ")),
        ))
    }
}

fn in_range(field: &str, value: u32, min: u32, max: u32) -> Result<(), FieldError> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(FieldError::new(
            field,
            "out_of_range",
            format!("must be between {min} and {max}"),
        ))
    }
}

fn is_absolute_or_home(path: &str) -> bool {
    let bytes = path.as_bytes();
    // A drive path counts on every OS so a settings file can move between machines.
    let drive = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    drive
        || home_suffix(path).is_some()
        || path.starts_with('/')
        || path.starts_with("\\\\")
        || std::path::Path::new(path).is_absolute()
}

fn valid_path(field: &str, path: &str) -> Result<(), FieldError> {
    if path.trim().is_empty() || path.chars().count() > MAX_PATH_CHARS || path.contains('\0') {
        return Err(FieldError::new(
            field,
            "invalid_path",
            format!("must be a non-empty path of at most {MAX_PATH_CHARS} characters"),
        ));
    }
    if !is_absolute_or_home(path.trim()) {
        return Err(FieldError::new(
            field,
            "invalid_path",
            "must be an absolute path (or start with ~)",
        ));
    }
    Ok(())
}

fn parse_hhmm(value: &str) -> Option<u32> {
    let (h, m) = value.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn home_suffix(raw: &str) -> Option<&str> {
    if raw == "~" {
        Some("")
    } else {
        raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
    }
}

/// `~` and `~/x` expanded against the home directory.
pub fn expand_home(raw: &str) -> PathBuf {
    let raw = raw.trim();
    if let Some(rest) = home_suffix(raw)
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

impl Settings {
    pub fn validate(&self) -> Result<(), FieldError> {
        one_of("language", &self.language, &LANGUAGES)?;
        one_of("theme", &self.theme, &["system", "light", "dark"])?;
        one_of(
            "defaultView",
            &self.default_view,
            &["split", "single", "accounts"],
        )?;
        one_of(
            "sendKey",
            &self.send_key,
            &["enter", "shiftEnter", "modEnter"],
        )?;
        one_of(
            "trayIcon",
            &self.tray_icon,
            &["faceAndPercent", "face", "percent"],
        )?;
        one_of("clock", &self.clock, &["24h", "12h"])?;

        let s = &self.sessions;
        for (field, roots) in [
            ("sessions.extraClaudeRoots", &s.extra_claude_roots),
            ("sessions.extraCodexRoots", &s.extra_codex_roots),
        ] {
            if roots.len() > MAX_ROOTS {
                return Err(FieldError::new(
                    field,
                    "too_many",
                    format!("at most {MAX_ROOTS} folders"),
                ));
            }
            for (i, root) in roots.iter().enumerate() {
                valid_path(&format!("{field}[{i}]"), root)?;
            }
        }
        if let Some(path) = &s.claude_path {
            valid_path("sessions.claudePath", path)?;
        }
        if let Some(path) = &s.codex_path {
            valid_path("sessions.codexPath", path)?;
        }
        in_range("sessions.staleMinutes", s.stale_minutes, 1, 1440)?;
        in_range("sessions.doneHideMinutes", s.done_hide_minutes, 0, 10080)?;
        in_range("sessions.boardHours", s.board_hours, 1, 720)?;
        in_range("sessions.ownedIdleMinutes", s.owned_idle_minutes, 5, 240)?;
        in_range("sessions.ownedMax", s.owned_max, 1, 32)?;
        in_range(
            "sessions.compactIdleMinutes",
            s.compact_idle_minutes,
            5,
            240,
        )?;
        // A session let go first is never summarised.
        if s.auto_compact && s.compact_idle_minutes >= s.owned_idle_minutes {
            return Err(FieldError::new(
                "sessions.compactIdleMinutes",
                "out_of_range",
                "must be shorter than sessions.ownedIdleMinutes",
            ));
        }
        in_range(
            "sessions.compactMinTokens",
            s.compact_min_tokens,
            100_000,
            2_000_000,
        )?;

        let l = &self.layout;
        one_of("layout.view", &l.view, &["split", "single"])?;
        if l.panes.len() > MAX_PANES {
            return Err(FieldError::new(
                "layout.panes",
                "too_many",
                format!("at most {MAX_PANES} panes"),
            ));
        }
        for (i, pane) in l.panes.iter().enumerate() {
            one_of(
                &format!("layout.panes[{i}].provider"),
                &pane.provider,
                &["claude", "codex", "antigravity", "terminal"],
            )?;
            let cwd_ok = match (&pane.cwd, pane.provider == "terminal") {
                (Some(c), true) => {
                    std::path::Path::new(c).is_absolute()
                        && c.len() <= 4096
                        && !c.chars().any(char::is_control)
                }
                (None, false) => true,
                _ => false,
            };
            if !cwd_ok {
                return Err(FieldError::new(
                    format!("layout.panes[{i}].cwd"),
                    "invalid_cwd",
                    "a terminal pane needs its folder; a session pane has none",
                ));
            }
            let id_ok = !pane.id.is_empty()
                && pane.id.chars().count() <= 200
                && !pane.id.chars().any(char::is_control)
                && (pane.provider != "terminal"
                    || (pane.id.starts_with("term-") && crate::terminal::valid_id(&pane.id)));
            if !id_ok {
                return Err(FieldError::new(
                    format!("layout.panes[{i}].id"),
                    "invalid_id",
                    "must be 1 to 200 characters",
                ));
            }
        }
        let rows_ok = l.rows.is_empty()
            || (l.rows.iter().all(|&n| n > 0)
                && l.rows.iter().map(|&n| n as usize).sum::<usize>() == l.panes.len());
        if !rows_ok {
            return Err(FieldError::new(
                "layout.rows",
                "invalid_rows",
                "panes per column, adding up to the number of panes",
            ));
        }
        let columns = if l.rows.is_empty() {
            l.panes.len()
        } else {
            l.rows.len()
        };
        let weights_ok = |list: &[u32], len: usize| {
            list.is_empty() || (list.len() == len && list.iter().all(|&n| n > 0 && n <= 10_000))
        };
        if !weights_ok(&l.sizes, columns) {
            return Err(FieldError::new(
                "layout.sizes",
                "invalid_sizes",
                "one width from 1 to 10000 per column, or none",
            ));
        }
        if !weights_ok(&l.heights, l.panes.len()) {
            return Err(FieldError::new(
                "layout.heights",
                "invalid_heights",
                "one height from 1 to 10000 per pane, or none",
            ));
        }
        if l.focus as usize >= l.panes.len().max(1) {
            return Err(FieldError::new(
                "layout.focus",
                "out_of_range",
                "must point at an open pane",
            ));
        }

        if self.prices.len() > MAX_PRICES {
            return Err(FieldError::new(
                "prices",
                "too_many",
                format!("at most {MAX_PRICES} prices"),
            ));
        }
        if self.phone_sessions.len() > MAX_PHONE_SESSIONS {
            return Err(FieldError::new(
                "phoneSessions",
                "too_many",
                format!("at most {MAX_PHONE_SESSIONS} sessions"),
            ));
        }
        for (i, key) in self.phone_sessions.iter().enumerate() {
            if !phone_session_key(key) {
                return Err(FieldError::new(
                    format!("phoneSessions[{i}]"),
                    "invalid",
                    "must be provider:session-id",
                ));
            }
        }
        for (i, p) in self.prices.iter().enumerate() {
            let model = p.model.trim();
            if model.is_empty() || model.chars().count() > 80 || model.chars().any(char::is_control)
            {
                return Err(FieldError::new(
                    format!("prices[{i}].model"),
                    "invalid_model",
                    "must be 1 to 80 characters",
                ));
            }
            for (name, value) in [
                ("input", Some(p.input)),
                ("output", Some(p.output)),
                ("cacheWrite", p.cache_write),
                ("cacheRead", p.cache_read),
            ] {
                if value.is_some_and(|v| !v.is_finite() || !(0.0..=10_000.0).contains(&v)) {
                    return Err(FieldError::new(
                        format!("prices[{i}].{name}"),
                        "out_of_range",
                        "must be between 0 and 10000 ($ per million tokens)",
                    ));
                }
            }
        }

        let levels = &self.notifications.limit_low_levels;
        if levels.len() > 4 {
            return Err(FieldError::new(
                "notifications.limitLowLevels",
                "too_many",
                "at most 4 levels",
            ));
        }
        for (i, level) in levels.iter().enumerate() {
            in_range(
                &format!("notifications.limitLowLevels[{i}]"),
                u32::from(*level),
                1,
                90,
            )?;
        }
        let muted = &self.phone_notify.muted_projects;
        if muted.len() > MAX_MUTED_PROJECTS
            || muted
                .iter()
                .any(|p| p.trim().is_empty() || p.chars().count() > MAX_PROJECT_NAME)
        {
            return Err(FieldError::new(
                "phoneNotify.mutedProjects",
                "invalid_list",
                "at most 50 non-empty project names of up to 120 characters",
            ));
        }

        one_of(
            "externalNotify.kind",
            &self.external_notify.kind,
            &["off", "ntfy", "webhook"],
        )?;
        if !self.external_notify.url.trim().is_empty()
            && self.external_notify.destination().is_none()
        {
            return Err(FieldError::new(
                "externalNotify.url",
                "invalid_url",
                "must be an HTTPS URL (HTTP only on localhost) without credentials",
            ));
        }

        let q = &self.notifications.quiet_hours;
        for (field, value) in [
            ("notifications.quietHours.start", &q.start),
            ("notifications.quietHours.end", &q.end),
        ] {
            if parse_hhmm(value).is_none() {
                return Err(FieldError::new(
                    field,
                    "invalid_time",
                    "must be a local time written as HH:MM",
                ));
            }
        }

        let quota_ok = match &self.refresh.quota {
            QuotaRefresh::Mode(mode) => mode == "adaptive",
            QuotaRefresh::Seconds(seconds) => QUOTA_INTERVALS.contains(seconds),
        };
        if !quota_ok {
            return Err(FieldError::new(
                "refresh.quota",
                "not_allowed",
                "must be \"adaptive\" or one of 60, 120, 300, 900, 1800",
            ));
        }
        if self.privacy.telemetry {
            return Err(FieldError::new(
                "privacy.telemetry",
                "not_allowed",
                "telemetry is not available and must stay false",
            ));
        }
        one_of(
            "updates.channel",
            &self.updates.channel,
            &["stable", "preview"],
        )?;
        Ok(())
    }

    pub fn provider_enabled(&self, provider: ProviderKind) -> bool {
        match provider {
            ProviderKind::Codex => self.providers.codex,
            ProviderKind::Claude => self.providers.claude,
            ProviderKind::Antigravity => self.providers.antigravity,
        }
    }

    /// Time between background quota refreshes. `adaptive`: every 3 minutes while
    /// somebody is looking at the app, every 15 minutes otherwise.
    pub fn quota_interval(&self, ui_active: bool) -> Duration {
        let seconds = match &self.refresh.quota {
            QuotaRefresh::Seconds(seconds) => *seconds,
            // Every 15 minutes, as other usage trackers do: these endpoints rate-limit
            // eagerly. A window open on screen gets 10.
            QuotaRefresh::Mode(_) if ui_active => 600,
            QuotaRefresh::Mode(_) => 900,
        };
        Duration::from_secs(seconds.clamp(60, 1800))
    }

    /// Is `minute_of_day` (local time, 0..1440) inside the quiet hours?
    pub fn in_quiet_hours(&self, minute_of_day: u32) -> bool {
        let q = &self.notifications.quiet_hours;
        if !q.enabled {
            return false;
        }
        let (Some(start), Some(end)) = (parse_hhmm(&q.start), parse_hhmm(&q.end)) else {
            return false;
        };
        if start <= end {
            (start..end).contains(&minute_of_day)
        } else {
            minute_of_day >= start || minute_of_day < end
        }
    }

    /// The explicit CLI path for `claude` / `codex`, when it is set and still exists.
    pub fn cli_override(&self, name: &str) -> Option<PathBuf> {
        let raw = match name {
            "claude" => self.sessions.claude_path.as_deref(),
            "codex" => self.sessions.codex_path.as_deref(),
            _ => None,
        }?;
        Some(expand_home(raw)).filter(|p| p.is_file())
    }

    /// The CLIs whose path set here is not there any more; the installed one is used then.
    pub fn missing_cli_paths(&self) -> Vec<&'static str> {
        [
            ("claude", &self.sessions.claude_path),
            ("codex", &self.sessions.codex_path),
        ]
        .into_iter()
        .filter(|(name, path)| path.is_some() && self.cli_override(name).is_none())
        .map(|(name, _)| name)
        .collect()
    }

    /// The one search for a provider's CLI: the path set here, else where it is installed.
    pub fn find_cli(&self, name: &str) -> Option<PathBuf> {
        self.cli_override(name)
            .or_else(|| crate::platform::find_cli_binary(name))
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

/// Per-session metadata is owned by independent panes/windows. Merge its keys
/// and fields instead of replacing the entire forward-compatible extension.
fn merge_session_meta(base: &mut Value, patch: &Value) {
    if let Some(patch) = patch.as_object() {
        if !base.is_object() {
            *base = Value::Object(Map::new());
        }
        let map = base.as_object_mut().expect("object ensured above");
        for (key, value) in patch {
            if value.is_null() {
                map.remove(key);
            } else {
                merge_session_meta(map.entry(key.clone()).or_insert(Value::Null), value);
            }
        }
    } else {
        *base = patch.clone();
    }
}

/// Merge `patch` into `base` (RFC 7396 style): objects merge key by key, everything
/// else replaces, and `null` resets a key to its default. Type mismatches against the
/// default shape are reported with the offending path before anything is applied.
fn merge(base: &mut Value, patch: &Value, defaults: &Value, path: &str) -> Result<(), FieldError> {
    let Some(patch_map) = patch.as_object() else {
        return Err(FieldError::new(
            path,
            "wrong_type",
            format!("expected object, got {}", type_name(patch)),
        ));
    };
    if !base.is_object() {
        *base = Value::Object(Map::new());
    }
    let base_map = base.as_object_mut().expect("object ensured above");
    for (key, value) in patch_map {
        let field = join(path, key);
        let default = defaults.get(key);
        match (value, default) {
            (Value::Null, Some(default)) => {
                base_map.insert(key.clone(), default.clone());
            }
            (Value::Null, None) => {
                base_map.remove(key);
            }
            (Value::Object(_), None)
                if matches!(
                    field.as_str(),
                    "sessionMeta" | "sidebarFolders" | "pinnedFolders" | "pinGroups"
                ) =>
            {
                merge_session_meta(base_map.entry(key.clone()).or_insert(Value::Null), value);
            }
            // Unknown key: kept as is at the top level (forward compatibility); serde
            // ignores it inside known groups.
            (_, None) => {
                base_map.insert(key.clone(), value.clone());
            }
            (Value::Object(_), Some(default @ Value::Object(_))) => {
                let slot = base_map.entry(key.clone()).or_insert(Value::Null);
                merge(slot, value, default, &field)?;
            }
            (_, Some(default)) => {
                let ok = match default {
                    // `refresh.quota` is a string mode or a number of seconds.
                    _ if field == "refresh.quota" => value.is_string() || value.is_u64(),
                    // On, off, or (null) never chosen.
                    _ if field == "labs.phone" => value.is_boolean(),
                    Value::Bool(_) => value.is_boolean(),
                    Value::Number(_) => value.is_u64(),
                    Value::String(_) => value.is_string(),
                    Value::Array(_) => value.is_array(),
                    Value::Object(_) => value.is_object(),
                    // Nullable strings (`sessions.claudePath`).
                    Value::Null => value.is_string(),
                };
                if !ok {
                    let expected = match default {
                        _ if field == "refresh.quota" => "string or whole number",
                        _ if field == "labs.phone" => "boolean or null",
                        Value::Null => "string or null",
                        Value::Number(_) => "whole number (0 or greater)",
                        other => type_name(other),
                    };
                    return Err(FieldError::new(
                        field,
                        "wrong_type",
                        format!("expected {expected}, got {}", type_name(value)),
                    ));
                }
                base_map.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(())
}

fn parse_validated(value: Value) -> Result<Settings, FieldError> {
    let settings: Settings =
        serde_json::from_value(value).map_err(|e| FieldError::new("", "invalid", e.to_string()))?;
    settings.validate()?;
    Ok(settings)
}

/// Apply a `PATCH /api/settings` body to `current`. Nothing changes unless the whole
/// result is valid.
pub fn apply_patch(current: &Settings, patch: &Value) -> Result<Settings, FieldError> {
    // Only a PATCH can request a membership change. A malformed stored
    // object must never be interpreted as permission to share a session.
    let Some(edit) = patch.get("phoneSessions").and_then(Value::as_object) else {
        return apply_fields(current, patch);
    };
    let Some((key, Value::Bool(shared))) = edit
        .iter()
        .next()
        .filter(|(key, _)| edit.len() == 1 && phone_session_key(key))
    else {
        return Err(FieldError::new(
            "phoneSessions",
            "invalid",
            "expected one provider:session-id and a boolean",
        ));
    };
    let mut list = current.phone_sessions.clone();
    if !shared {
        list.retain(|session| session != key);
    } else if !list.contains(key) {
        list.push(key.clone());
    }
    let mut patch = patch.clone();
    patch["phoneSessions"] = serde_json::json!(list);
    apply_fields(current, &patch)
}

fn apply_fields(current: &Settings, patch: &Value) -> Result<Settings, FieldError> {
    if !patch.is_object() {
        return Err(FieldError::new(
            "",
            "wrong_type",
            format!("expected a JSON object, got {}", type_name(patch)),
        ));
    }
    let defaults = Settings::default().to_value();
    let mut merged = current.to_value();
    merge(&mut merged, patch, &defaults, "")?;
    if patch.pointer("/sessions/ownedIdleMinutes").is_some()
        && merged
            .pointer("/sessions/ownedIdleMinutes")
            .and_then(Value::as_u64)
            == Some(5)
        && patch.pointer("/sessions/autoCompact").is_none()
    {
        merged["sessions"]["autoCompact"] = Value::Bool(false);
    }
    parse_validated(merged)
}

/// Read settings saved by any version of the app. Never fails: whatever cannot be
/// used falls back to its default, one top-level key at a time.
pub fn from_stored(stored: &Value) -> Settings {
    let defaults = Settings::default();
    // Older versions stored a shorter idle timeout before compaction was introduced.
    // Preserve that timeout and all other session preferences on the first load.
    let mut migrated;
    let stored = if let Some(sessions) = stored.get("sessions")
        && sessions
            .get("compactIdleMinutes")
            .is_none_or(Value::is_null)
        && let Some(idle) = sessions.get("ownedIdleMinutes").and_then(Value::as_u64)
        && (5..=u64::from(defaults.sessions.compact_idle_minutes)).contains(&idle)
    {
        migrated = stored.clone();
        if let Some(sessions) = migrated["sessions"].as_object_mut() {
            sessions.remove("compactIdleMinutes");
        }
        if idle == 5 {
            migrated["sessions"]["autoCompact"] = Value::Bool(false);
        } else {
            migrated["sessions"]["compactIdleMinutes"] = Value::from(idle - 1);
        }
        &migrated
    } else {
        stored
    };
    let mut normalized;
    let stored = if stored
        .pointer("/sessions/ownedIdleMinutes")
        .and_then(Value::as_u64)
        == Some(5)
    {
        normalized = stored.clone();
        normalized["sessions"]["autoCompact"] = Value::Bool(false);
        &normalized
    } else {
        stored
    };
    let Some(map) = stored.as_object() else {
        return defaults;
    };
    if let Ok(all) = apply_fields(&defaults, stored) {
        return all;
    }
    let mut current = defaults;
    for (key, value) in map {
        let mut single = Map::new();
        single.insert(key.clone(), value.clone());
        if let Ok(next) = apply_fields(&current, &Value::Object(single)) {
            current = next;
            continue;
        }
        // One damaged value must not take the rest of its group with it.
        for (field, value) in value.as_object().into_iter().flatten() {
            let single = serde_json::json!({ key.as_str(): { field.as_str(): value } });
            if let Ok(next) = apply_fields(&current, &single) {
                current = next;
            }
        }
    }
    current
}

static DEFAULT_SETTINGS: LazyLock<Arc<Settings>> = LazyLock::new(|| Arc::new(Settings::default()));
static CURRENT: RwLock<Option<Arc<Settings>>> = RwLock::new(None);

/// None in standalone clients that have not applied the user's settings.
pub(crate) fn applied() -> Option<Arc<Settings>> {
    CURRENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The settings in effect. Cheap: clones an `Arc`.
pub fn current() -> Arc<Settings> {
    applied().unwrap_or_else(|| DEFAULT_SETTINGS.clone())
}

/// Replace the settings snapshot, reporting an actual theme preference change.
fn replace_current(slot: &RwLock<Option<Arc<Settings>>>, settings: Settings) -> bool {
    let mut guard = slot.write().unwrap_or_else(|e| e.into_inner());
    let previous = guard.as_deref().unwrap_or(&DEFAULT_SETTINGS);
    let theme_changed = previous.theme != settings.theme;
    *guard = Some(Arc::new(settings));
    theme_changed
}

/// Publish new settings to the whole process and apply the ones that are plain switches.
pub fn set_current(settings: Settings) {
    crate::board::redact::set_enabled(settings.privacy.redact_secrets);
    if replace_current(&CURRENT, settings) {
        crate::desktop::notify_theme_changed();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sidebar_folder_choices_merge_and_restore_by_exact_path() {
        let a = apply_patch(
            &Settings::default(),
            &json!({"sidebarFolders":{"project:/a/web":"archived"}}),
        )
        .unwrap();
        let b = apply_patch(&a, &json!({"sidebarFolders":{"project:/b/web":"hidden"}})).unwrap();
        let c = apply_patch(&b, &json!({"sidebarFolders":{"project:/a/web":null}})).unwrap();
        assert_eq!(
            c.to_value()["sidebarFolders"],
            json!({"project:/b/web":"hidden"})
        );
    }

    #[test]
    fn folder_pins_merge_across_windows_and_survive_settings_round_trip() {
        let first = apply_patch(
            &Settings::default(),
            &json!({"pinnedFolders":{"project:/a/web":10}}),
        )
        .unwrap();
        let both = apply_patch(&first, &json!({"pinnedFolders":{"project:/b/web":20}})).unwrap();
        let loaded: Settings = serde_json::from_value(both.to_value()).unwrap();
        assert_eq!(
            loaded.to_value()["pinnedFolders"],
            json!({"project:/a/web":10,"project:/b/web":20})
        );
        let one = apply_patch(&loaded, &json!({"pinnedFolders":{"project:/a/web":null}})).unwrap();
        assert_eq!(
            one.to_value()["pinnedFolders"],
            json!({"project:/b/web":20})
        );
    }

    #[test]
    fn only_expandable_home_prefixes_are_valid() {
        for path in ["~", "~/bin", "~\\bin"] {
            assert!(super::valid_path("cli", path).is_ok());
        }
        assert!(super::valid_path("cli", "~name/bin").is_err());
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn publishing_settings_detects_only_theme_preference_changes() {
        let slot = RwLock::new(None);
        let defaults = Settings::default();
        assert!(!replace_current(&slot, defaults.clone()));
        let dark = apply_patch(&defaults, &json!({"theme": "dark"})).unwrap();
        assert!(replace_current(&slot, dark.clone()));
        assert_eq!(slot.read().unwrap().as_ref().unwrap().theme, "dark");
        let unrelated = apply_patch(&dark, &json!({"clock": "12h"})).unwrap();
        assert!(!replace_current(&slot, unrelated));
        let light = apply_patch(&dark, &json!({"theme": "light"})).unwrap();
        assert!(replace_current(&slot, light));
        assert!(replace_current(&slot, defaults.clone()));
        assert!(!replace_current(&slot, defaults));
    }

    #[test]
    fn quota_thresholds_and_price_overrides_are_validated() {
        let defaults = Settings::default();
        let valid = apply_patch(&defaults, &json!({"notifications":{"limitLowLevels":[30, 5]}, "prices":[{"model":"gpt-5","input":1.2,"output":5.0}]})).unwrap();
        assert_eq!(valid.notifications.limit_low_levels, vec![30, 5]);
        assert_eq!(valid.prices[0].cache_read, None);
        assert_eq!(
            apply_patch(&defaults, &json!({"notifications":{"limitLowLevels":[0]}}))
                .unwrap_err()
                .field,
            "notifications.limitLowLevels[0]"
        );
        assert_eq!(
            apply_patch(
                &defaults,
                &json!({"prices":[{"model":"gpt-5","input":-1,"output":5}]})
            )
            .unwrap_err()
            .field,
            "prices[0].input"
        );
    }

    #[test]
    fn notification_destination_is_validated_without_requiring_a_draft_url() {
        let defaults = Settings::default();
        for (kind, url) in [
            ("ntfy", ""),
            ("webhook", "https://example.com/hook"),
            ("ntfy", "http://127.0.0.1/topic"),
            ("off", ""),
        ] {
            assert!(
                apply_patch(
                    &defaults,
                    &json!({"externalNotify":{"kind":kind,"url":url}})
                )
                .is_ok()
            );
        }
        for (kind, url, field) in [
            ("unknown", "", "externalNotify.kind"),
            ("ntfy", "http://example.com/topic", "externalNotify.url"),
            ("webhook", "not a url", "externalNotify.url"),
        ] {
            assert_eq!(
                apply_patch(
                    &defaults,
                    &json!({"externalNotify":{"kind":kind,"url":url}})
                )
                .unwrap_err()
                .field,
                field
            );
        }
    }

    #[test]
    fn five_minute_idle_disables_compaction_without_losing_other_preferences() {
        let s = apply_patch(
            &Settings::default(),
            &json!({"sessions":{"ownedIdleMinutes":5}}),
        )
        .unwrap();
        assert_eq!(s.sessions.owned_idle_minutes, 5);
        assert!(!s.sessions.auto_compact);
        assert!(apply_patch(&s, &json!({"sessions":{"autoCompact":true}})).is_err());
        let restored = from_stored(
            &json!({"sessions":{"ownedIdleMinutes":5,"autoCompact":true,"compactIdleMinutes":10,"processProbe":false}}),
        );
        assert_eq!(restored.sessions.owned_idle_minutes, 5);
        assert!(!restored.sessions.auto_compact);
        assert!(!restored.sessions.process_probe);
    }

    #[test]
    fn legacy_idle_timeout_keeps_the_rest_of_the_sessions_group() {
        for idle in [5, 30] {
            let with_null = from_stored(&json!({"sessions": {
                "ownedIdleMinutes": idle, "compactIdleMinutes": null, "claudePath": "/old/cli"
            }}));
            assert_eq!(with_null.sessions.claude_path.as_deref(), Some("/old/cli"));
        }
        for idle in [5, 30, 54] {
            let saved = from_stored(&json!({"sessions": {
                "ownedIdleMinutes": idle, "extraCodexRoots": ["/old/root"], "claudePath": "/old/cli"
            }}));
            assert_eq!(saved.sessions.owned_idle_minutes, idle);
            assert_eq!(saved.sessions.extra_codex_roots, ["/old/root"]);
            assert_eq!(saved.sessions.claude_path.as_deref(), Some("/old/cli"));
            assert!(saved.validate().is_ok());
        }
    }

    #[test]
    fn default_json_matches_the_design_contract() {
        let value = Settings::default().to_value();
        assert_eq!(
            value,
            json!({
                "language": "system", "theme": "system", "launchAtLogin": false,
                "defaultView": "split", "sendKey": "enter", "trayIcon": "faceAndPercent", "clock": "24h",
                "providers": { "codex": true, "claude": true, "antigravity": true },
                "credentialVault": true, "autoDelegate": false, "phoneApprovals": false,
                "phoneNotify": { "needs": true, "approvals": true, "failed": true, "done": false, "whenActive": false, "quietHours": true, "mutedProjects": [] },
                "phoneSessions": [],
                "externalNotify": { "kind": "off", "url": "" },
                "sessions": {
                    "extraClaudeRoots": [], "extraCodexRoots": [], "claudePath": null, "codexPath": null,
                    "staleMinutes": 30, "doneHideMinutes": 0, "boardHours": 720,
                    "processProbe": true, "keepAwake": false, "restoreLayout": true,
                    "ownedIdleMinutes": 60, "ownedMax": 8,
                    "autoCompact": true, "compactIdleMinutes": 54, "compactMinTokens": 200000,
                    "autoContinueOtherAccount": false, "promptSuggestions": true
                },
                "layout": { "view": "split", "panes": [], "focus": 0, "sidebarOpen": true },
                "notifications": {
                    "needsInput": true, "failed": true, "done": false, "limitLow": true, "limitLowLevels": [20, 10], "bankedExpiry": true, "renewal": true, "codexForecast": true, "resetCountdown": false, "quotaEvaporation": false,
                    "quietHours": { "enabled": false, "start": "22:00", "end": "08:00" }
                },
                "refresh": { "quota": "adaptive" },
                "privacy": { "localSessionsOnly": false, "artifactsLocal": false, "mask": false, "redactSecrets": true, "resetNews": true, "telemetry": false },
                "updates": { "auto": true, "channel": "stable" },
                "labs": { "phone": null },
                "prices": []
            })
        );
        assert!(Settings::default().validate().is_ok());
    }

    #[test]
    fn keep_awake_is_opt_in() {
        let old = from_stored(&json!({"sessions": {"processProbe": false}}));
        assert!(!old.sessions.keep_awake);
        let enabled = apply_patch(&old, &json!({"sessions": {"keepAwake": true}})).unwrap();
        assert!(from_stored(&enabled.to_value()).sessions.keep_awake);
        assert_eq!(
            apply_patch(&enabled, &json!({"sessions": {"keepAwake": false}})).unwrap(),
            old
        );
    }

    #[test]
    fn send_key_round_trips_and_defaults_for_old_or_invalid_settings() {
        for key in ["enter", "shiftEnter", "modEnter"] {
            let s = apply_patch(&Settings::default(), &json!({"sendKey": key})).unwrap();
            assert_eq!(from_stored(&s.to_value()).send_key, key);
        }
        assert_eq!(from_stored(&json!({})).send_key, "enter");
        assert_eq!(from_stored(&json!({"sendKey": "tab"})).send_key, "enter");
    }

    #[test]
    fn patch_deep_merges_and_keeps_everything_else() {
        let base = Settings::default();
        let patched = apply_patch(
            &base,
            &json!({
                "theme": "dark",
                "sessions": { "staleMinutes": 45, "claudePath": "C:\\tools\\claude.exe" },
                "notifications": { "quietHours": { "enabled": true } },
                "refresh": { "quota": 300 },
                "layout": { "panes": [ { "provider": "claude", "id": "abc" }, { "provider": "codex", "id": "def" } ], "focus": 1 }
            }),
        )
        .unwrap();
        assert_eq!(patched.theme, "dark");
        assert_eq!(patched.sessions.stale_minutes, 45);
        assert_eq!(patched.sessions.done_hide_minutes, 0);
        assert_eq!(
            patched.sessions.claude_path.as_deref(),
            Some("C:\\tools\\claude.exe")
        );
        assert!(patched.notifications.quiet_hours.enabled);
        assert_eq!(patched.notifications.quiet_hours.start, "22:00");
        assert_eq!(patched.refresh.quota, QuotaRefresh::Seconds(300));
        assert_eq!((patched.layout.panes.len(), patched.layout.focus), (2, 1));

        // null resets to the default; arrays replace.
        let reset = apply_patch(
            &patched,
            &json!({ "theme": null, "sessions": { "claudePath": null, "staleMinutes": null }, "layout": { "panes": [], "focus": 0 } }),
        )
        .unwrap();
        assert_eq!(reset.theme, "system");
        assert_eq!(reset.sessions.claude_path, None);
        assert_eq!(reset.sessions.stale_minutes, 30);
        assert!(reset.layout.panes.is_empty());
        // An empty patch changes nothing.
        assert_eq!(apply_patch(&patched, &json!({})).unwrap(), patched);
    }

    #[test]
    fn layout_sizes_follow_the_panes() {
        let base = Settings::default();
        let two =
            json!([ { "provider": "claude", "id": "a" }, { "provider": "codex", "id": "b" } ]);
        let ok = apply_patch(
            &base,
            &json!({ "layout": { "panes": two, "sizes": [7000, 3000] } }),
        )
        .unwrap();
        assert_eq!(ok.layout.sizes, vec![7000, 3000]);
        let cleared = apply_patch(&ok, &json!({ "layout": { "sizes": [] } })).unwrap();
        assert!(cleared.layout.sizes.is_empty());
        let err = apply_patch(&ok, &json!({ "layout": { "sizes": [10000] } })).unwrap_err();
        assert_eq!(err.field, "layout.sizes");
        let err = apply_patch(&ok, &json!({ "layout": { "sizes": [0, 10000] } })).unwrap_err();
        assert_eq!(err.field, "layout.sizes");
        // One column of two stacked panes: one width (or none), two heights.
        let stacked = apply_patch(
            &ok,
            &json!({ "layout": { "rows": [2], "sizes": [], "heights": [6000, 4000] } }),
        )
        .unwrap();
        assert_eq!(
            (stacked.layout.rows.clone(), stacked.layout.heights.clone()),
            (vec![2], vec![6000, 4000])
        );
        let err = apply_patch(&ok, &json!({ "layout": { "rows": [3] } })).unwrap_err();
        assert_eq!(err.field, "layout.rows");
    }

    #[test]
    fn terminal_tabs_keep_their_folder() {
        let base = Settings::default();
        let cwd = std::env::temp_dir();
        let ok = apply_patch(
            &base,
            &json!({ "layout": { "panes": [ { "provider": "terminal", "id": "term-1", "cwd": cwd }, { "provider": "claude", "id": "a" } ] } }),
        )
        .unwrap();
        assert_eq!(ok.layout.panes[0].cwd.as_deref(), cwd.to_str());
        assert_eq!(ok.layout.panes[1].cwd, None);
        let saved = serde_json::to_value(&ok.layout.panes[1]).unwrap();
        assert!(saved.get("cwd").is_none(), "sessions are saved as before");
        for bad in [
            json!([ { "provider": "terminal", "id": "term-1" } ]),
            json!([ { "provider": "claude", "id": "a", "cwd": "/tmp" } ]),
            json!([ { "provider": "terminal", "id": "term-1", "cwd": "" } ]),
        ] {
            let err = apply_patch(&base, &json!({ "layout": { "panes": bad } })).unwrap_err();
            assert_eq!(err.field, "layout.panes[0].cwd");
        }
    }

    #[test]
    fn bad_values_are_rejected_with_the_field_path() {
        let base = Settings::default();
        let cases = [
            (json!({ "theme": "neon" }), "theme", "not_allowed"),
            (json!({ "sendKey": "tab" }), "sendKey", "not_allowed"),
            (json!({ "language": "fr" }), "language", "not_allowed"),
            (json!({ "theme": 3 }), "theme", "wrong_type"),
            (
                json!({ "launchAtLogin": "yes" }),
                "launchAtLogin",
                "wrong_type",
            ),
            (
                json!({ "sessions": { "staleMinutes": 0 } }),
                "sessions.staleMinutes",
                "out_of_range",
            ),
            (
                json!({ "sessions": { "staleMinutes": -5 } }),
                "sessions.staleMinutes",
                "wrong_type",
            ),
            (
                json!({ "sessions": { "staleMinutes": 2.5 } }),
                "sessions.staleMinutes",
                "wrong_type",
            ),
            (
                json!({ "sessions": { "ownedIdleMinutes": 4 } }),
                "sessions.ownedIdleMinutes",
                "out_of_range",
            ),
            (
                json!({ "sessions": { "ownedIdleMinutes": 241 } }),
                "sessions.ownedIdleMinutes",
                "out_of_range",
            ),
            (
                json!({ "sessions": { "ownedMax": 0 } }),
                "sessions.ownedMax",
                "out_of_range",
            ),
            (
                json!({ "sessions": { "boardHours": 100000 } }),
                "sessions.boardHours",
                "out_of_range",
            ),
            (json!({ "sessions": "all" }), "sessions", "wrong_type"),
            (
                json!({ "sessions": { "extraClaudeRoots": ["relative/dir"] } }),
                "sessions.extraClaudeRoots[0]",
                "invalid_path",
            ),
            (
                json!({ "sessions": { "extraCodexRoots": "C:\\x" } }),
                "sessions.extraCodexRoots",
                "wrong_type",
            ),
            (
                json!({ "sessions": { "claudePath": "" } }),
                "sessions.claudePath",
                "invalid_path",
            ),
            (
                json!({ "sessions": { "codexPath": 7 } }),
                "sessions.codexPath",
                "wrong_type",
            ),
            (
                json!({ "refresh": { "quota": 45 } }),
                "refresh.quota",
                "not_allowed",
            ),
            (
                json!({ "refresh": { "quota": "fast" } }),
                "refresh.quota",
                "not_allowed",
            ),
            (
                json!({ "refresh": { "quota": true } }),
                "refresh.quota",
                "wrong_type",
            ),
            (
                json!({ "privacy": { "telemetry": true } }),
                "privacy.telemetry",
                "not_allowed",
            ),
            (
                json!({ "updates": { "channel": "nightly" } }),
                "updates.channel",
                "not_allowed",
            ),
            (
                json!({ "notifications": { "quietHours": { "start": "25:00" } } }),
                "notifications.quietHours.start",
                "invalid_time",
            ),
            (
                json!({ "layout": { "focus": 2 } }),
                "layout.focus",
                "out_of_range",
            ),
            (
                json!({ "layout": { "panes": [ { "provider": "gpt", "id": "x" } ] } }),
                "layout.panes[0].provider",
                "not_allowed",
            ),
            (json!([1, 2]), "", "wrong_type"),
        ];
        for (patch, field, code) in cases {
            let err = apply_patch(&base, &patch).expect_err(&patch.to_string());
            assert_eq!((err.field.as_str(), err.code), (field, code), "{patch}");
        }
        let panes: Vec<Value> = (0..=MAX_PANES)
            .map(|i| json!({ "provider": "claude", "id": format!("s{i}") }))
            .collect();
        assert!(
            apply_patch(
                &base,
                &json!({ "layout": { "panes": &panes[..MAX_PANES] } })
            )
            .is_ok()
        );
        let err = apply_patch(&base, &json!({ "layout": { "panes": panes } })).unwrap_err();
        assert_eq!(err.field, "layout.panes");
    }

    #[test]
    fn independent_session_meta_patches_keep_other_sessions_and_fields() {
        let first = apply_patch(&Settings::default(), &json!({"sessionMeta":{"claude:a":{"title":"A","pinned":true},"codex:b":{"title":"B"}}})).unwrap();
        let next = apply_patch(
            &first,
            &json!({"sessionMeta":{"claude:a":{"unread":true},"codex:c":{"title":"C"}}}),
        )
        .unwrap();
        assert_eq!(
            next.to_value()["sessionMeta"],
            json!({"claude:a":{"title":"A","pinned":true,"unread":true},"codex:b":{"title":"B"},"codex:c":{"title":"C"}})
        );
        let next = apply_patch(
            &next,
            &json!({"sessionMeta":{"claude:a":{"title":null},"codex:b":null}}),
        )
        .unwrap();
        assert_eq!(
            next.to_value()["sessionMeta"],
            json!({"claude:a":{"pinned":true,"unread":true},"codex:c":{"title":"C"}})
        );
    }

    #[test]
    fn archive_and_restore_patches_preserve_existing_session_metadata() {
        let base = apply_patch(
            &Settings::default(),
            &json!({"sessionMeta": {
                "claude:a": {"title":"A","pinned":true,"chapters":{"1:0":"First"}},
                "codex:b": {"title":"B"}
            }}),
        )
        .unwrap();
        let archived = apply_patch(&base, &json!({"sessionMeta": {
            "claude:a": {"archived":true,"pinned":false,"archiveUpdatedAt":"2026-12-04T00:00:00Z"},
            "codex:b": {"archived":true,"pinned":false,"archiveUpdatedAt":"2026-12-04T00:00:01Z"}
        }})).unwrap();
        let loaded = from_stored(&archived.to_value());
        let restored = apply_patch(
            &loaded,
            &json!({"sessionMeta": {
                "claude:a": {"archived":false,"archiveRestoredAt":"2026-12-04T01:00:00Z"}
            }}),
        )
        .unwrap();
        let meta = restored.to_value()["sessionMeta"].clone();
        assert_eq!(meta["claude:a"]["archived"], false);
        assert_eq!(meta["claude:a"]["title"], "A");
        assert_eq!(meta["claude:a"]["chapters"]["1:0"], "First");
        assert_eq!(meta["codex:b"]["archived"], true);
        assert_eq!(meta["codex:b"]["title"], "B");
    }

    #[test]
    fn chapter_changes_merge_independently_and_remove_by_key() {
        let base = apply_patch(&Settings::default(), &json!({"sessionMeta":{"claude:a":{"pinned":true,"chapters":{"1:0":"First","2:0":"Second"}}}})).unwrap();
        let saved = apply_patch(&base, &json!({"sessionMeta":{"claude:a":{"chapters":{"1:0":"Renamed","3:0":"Third"}},"codex:b":{"chapters":{"4:0":"Other"}}}})).unwrap();
        let saved = apply_patch(
            &saved,
            &json!({"sessionMeta":{"claude:a":{"chapters":{"2:0":null}}}}),
        )
        .unwrap();
        assert_eq!(
            saved.to_value()["sessionMeta"],
            json!({"claude:a":{"pinned":true,"chapters":{"1:0":"Renamed","3:0":"Third"}},"codex:b":{"chapters":{"4:0":"Other"}}})
        );
    }

    #[test]
    fn stored_settings_are_read_leniently_and_unknown_keys_survive() {
        // Missing keys get defaults; an unknown top-level key is kept.
        let loaded = from_stored(
            &json!({ "theme": "dark", "futureFeature": { "x": 1 }, "sessions": { "boardHours": 48, "futureKnob": 9 } }),
        );
        assert_eq!(loaded.theme, "dark");
        assert_eq!(loaded.sessions.board_hours, 48);
        assert_eq!(loaded.sessions.stale_minutes, 30);
        assert_eq!(loaded.extra.get("futureFeature"), Some(&json!({ "x": 1 })));
        assert_eq!(loaded.to_value()["futureFeature"]["x"], 1);

        // One broken group does not take the others down.
        let loaded = from_stored(
            &json!({ "theme": "light", "sessions": { "staleMinutes": "soon" }, "clock": "12h", "language": "xx" }),
        );
        assert_eq!(
            (loaded.theme.as_str(), loaded.clock.as_str()),
            ("light", "12h")
        );
        assert_eq!(loaded.sessions, SessionSettings::default());
        assert_eq!(loaded.language, "system");

        for junk in [json!(null), json!("x"), json!([]), json!(7)] {
            assert_eq!(from_stored(&junk), Settings::default());
        }
    }

    #[test]
    fn phone_session_edits_touch_only_the_requested_key() {
        assert!(
            from_stored(&json!({"phoneSessions": {"claude:a": true}}))
                .phone_sessions
                .is_empty()
        );
        let initial = json!({"phoneSessions": ["claude:a", "codex:keep"]});
        let mut saved = apply_patch(&Settings::default(), &initial).unwrap();
        for _ in 0..2 {
            saved = apply_patch(&saved, &json!({"phoneSessions": {"claude:a": false}})).unwrap();
            saved = apply_patch(&saved, &json!({"phoneSessions": {"codex:b": true}})).unwrap();
        }
        assert_eq!(saved.phone_sessions, ["codex:keep", "codex:b"]);
        assert_eq!(
            apply_patch(&saved, &initial).unwrap().phone_sessions,
            ["claude:a", "codex:keep"]
        );
        for bad in [
            json!({"bad": false}),
            json!({"claude:a": 1}),
            json!({"claude:a": true, "codex:b": false}),
        ] {
            assert!(apply_patch(&saved, &json!({"phoneSessions": bad})).is_err());
        }
        saved.phone_sessions = (0..MAX_PHONE_SESSIONS)
            .map(|i| format!("codex:{i}"))
            .collect();
        assert!(apply_patch(&saved, &json!({"phoneSessions": {"claude:a": true}})).is_err());
    }

    #[test]
    fn phone_sessions_take_only_session_keys() {
        let s = Settings::default();
        let ok = apply_patch(
            &s,
            &json!({ "phoneSessions": ["claude:abc-1", "codex:x_2"] }),
        )
        .unwrap();
        assert_eq!(ok.phone_sessions, ["claude:abc-1", "codex:x_2"]);
        for bad in ["abc", "terminal:abc", "claude:", "claude:a/b", "claude:a b"] {
            assert!(
                apply_patch(&s, &json!({ "phoneSessions": [bad] })).is_err(),
                "{bad}"
            );
        }
        let many: Vec<String> = (0..51).map(|i| format!("claude:s{i}")).collect();
        assert!(apply_patch(&s, &json!({ "phoneSessions": many })).is_err());
    }

    #[test]
    fn muted_projects_are_checked() {
        let s = Settings::default();
        let ok = apply_patch(
            &s,
            &json!({ "phoneNotify": { "mutedProjects": ["a", "b"] } }),
        );
        assert_eq!(ok.unwrap().phone_notify.muted_projects, ["a", "b"]);
        assert!(apply_patch(&s, &json!({ "phoneNotify": { "mutedProjects": [" "] } })).is_err());
        let many: Vec<String> = (0..51).map(|i| format!("p{i}")).collect();
        assert!(apply_patch(&s, &json!({ "phoneNotify": { "mutedProjects": many } })).is_err());
    }

    #[test]
    fn quota_interval_and_quiet_hours() {
        let mut s = Settings::default();
        assert_eq!(s.quota_interval(true), Duration::from_secs(600));
        assert_eq!(s.quota_interval(false), Duration::from_secs(900));
        s.refresh.quota = QuotaRefresh::Seconds(60);
        assert_eq!(s.quota_interval(false), Duration::from_secs(60));

        assert!(!s.in_quiet_hours(23 * 60));
        s.notifications.quiet_hours.enabled = true;
        // 22:00 -> 08:00 wraps past midnight.
        assert!(s.in_quiet_hours(23 * 60));
        assert!(s.in_quiet_hours(7 * 60 + 59));
        assert!(!s.in_quiet_hours(8 * 60));
        assert!(!s.in_quiet_hours(12 * 60));
        s.notifications.quiet_hours.start = "09:00".into();
        s.notifications.quiet_hours.end = "17:00".into();
        assert!(s.in_quiet_hours(12 * 60));
        assert!(!s.in_quiet_hours(18 * 60));
    }

    #[test]
    fn provider_toggles_and_cli_override() {
        let mut s = Settings::default();
        assert!(s.provider_enabled(ProviderKind::Codex));
        s.providers.codex = false;
        assert!(!s.provider_enabled(ProviderKind::Codex));
        assert!(s.provider_enabled(ProviderKind::Claude));

        // A configured path that does not exist is ignored (auto-discovery takes over).
        s.sessions.claude_path = Some("/definitely/not/here/claude".into());
        assert_eq!(s.cli_override("claude"), None);
        let file = std::env::temp_dir().join(format!("seeagents-cli-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, "").unwrap();
        s.sessions.codex_path = Some(file.to_string_lossy().into_owned());
        assert_eq!(s.cli_override("codex"), Some(file.clone()));
        assert_eq!(s.missing_cli_paths(), ["claude"]);
        assert_eq!(s.cli_override("node"), None);
        let _ = std::fs::remove_file(file);
    }
}
