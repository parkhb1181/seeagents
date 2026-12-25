use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Antigravity,
    Codex,
    Claude,
}

impl ProviderKind {
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Antigravity => "Antigravity",
            Self::Codex => "OpenAI Codex",
            Self::Claude => "Claude",
        }
    }

    pub fn default_native_app(&self) -> &'static str {
        match self {
            Self::Antigravity => "Antigravity App (Gemini / Claude)",
            Self::Codex => "Codex App / CLI",
            Self::Claude => "Claude Code / Web",
        }
    }

    pub fn default_task_tags(&self) -> Vec<String> {
        match self {
            Self::Antigravity => vec!["coding".into(), "agent".into()],
            Self::Codex => vec!["coding".into(), "refactoring".into()],
            Self::Claude => vec!["reasoning".into(), "writing".into(), "coding".into()],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountSource {
    LocalAuto,
    OAuth,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountCredentials {
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub external_account_id: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BankedResetCredit {
    pub id: String,
    pub label: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub source: String, // "codex_api" | "claude_api" | "manual"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub id: String,
    pub label: String,
    pub remaining_percent: Option<f64>,
    pub used_percent: Option<f64>,
    pub window_seconds: Option<u64>,
    pub resets_at: Option<DateTime<Utc>>,
    pub extra_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyTokenBucket {
    pub date: String, // YYYY-MM-DD
    pub tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UsageProfileStats {
    pub current_window_tokens: Option<u64>,
    pub last_7d_tokens: Option<u64>,
    pub peak_daily_tokens: Option<u64>,
    pub calibrated_weekly_capacity: Option<u64>,
    #[serde(default)]
    pub daily_tokens_7d: Vec<DailyTokenBucket>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BillingInfo {
    pub renewal_day: Option<u8>,
    pub next_renewal_date: Option<String>,
    pub monthly_cost: Option<f64>,
    pub currency: Option<String>,
    pub plan_name: Option<String>,
    #[serde(default)]
    pub custom_weekly_tokens: Option<u64>,
    #[serde(default = "default_true")]
    pub auto_renew: bool,
}

/// Same defaults as deserializing `{}`: a plan renews unless the user says it does not.
impl Default for BillingInfo {
    fn default() -> Self {
        Self {
            renewal_day: None,
            next_renewal_date: None,
            monthly_cost: None,
            currency: None,
            plan_name: None,
            custom_weekly_tokens: None,
            auto_renew: true,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub banked_expiry_24h: bool,
    #[serde(default = "default_true")]
    pub renewal_d3: bool,
    #[serde(default = "default_true")]
    pub codex_reset_signal: bool,
    #[serde(default = "default_true")]
    pub session_recovery: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            banked_expiry_24h: true,
            renewal_d3: true,
            codex_reset_signal: true,
            session_recovery: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountRecord {
    pub id: String,
    pub provider: ProviderKind,
    pub source: AccountSource,
    pub label: String,
    pub email: Option<String>,
    pub plan: Option<String>,
    pub native_app_note: Option<String>,
    #[serde(default)]
    pub task_tags: Vec<String>,
    #[serde(default)]
    pub billing: BillingInfo,
    #[serde(default)]
    pub manual_banked_resets: Vec<BankedResetCredit>,
    #[serde(default)]
    pub api_banked_resets: Vec<BankedResetCredit>,
    #[serde(default)]
    pub windows: Vec<QuotaWindow>,
    #[serde(default)]
    pub extra_credits_balance: Option<f64>,
    #[serde(default)]
    pub profile_stats: Option<UsageProfileStats>,
    /// When quota was last read successfully, even if a later refresh failed.
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    /// Failures have no reading time. Order them by request start, even across processes.
    #[serde(default)]
    pub failed_sync_started_at: Option<DateTime<Utc>>,
    /// The saved login was refused and quota was read with another one: sessions cannot
    /// start on it until its own login works again.
    #[serde(default)]
    pub needs_reconnect: bool,
    pub enabled: bool,
    #[serde(default)]
    pub credentials: Option<AccountCredentials>,
}

impl AccountRecord {
    /// Added as a Claude Code login found on this computer.
    pub(crate) fn found_claude_login(&self) -> bool {
        self.provider == ProviderKind::Claude && self.id.starts_with("claude-local-")
    }

    pub fn quota_attempt_at(&self) -> Option<DateTime<Utc>> {
        self.last_synced_at.max(self.failed_sync_started_at)
    }

    pub fn older_quota_than(&self, saved: &Self) -> bool {
        self.quota_attempt_at()
            .is_some_and(|at| Some(at) < saved.quota_attempt_at())
    }

    /// Take the later reading and the later failure, each ordered against its own kind:
    /// a failure must not discard the reading before it. It shows only after that reading.
    pub fn merge_quota(&mut self, new: &Self) {
        if new.last_error.is_none() && new.last_synced_at > self.last_synced_at {
            self.windows.clone_from(&new.windows);
            self.last_synced_at = new.last_synced_at;
            self.needs_reconnect = new.needs_reconnect;
            if self.failed_sync_started_at.is_none() {
                self.last_error = None;
            }
        }
        if new.last_error.is_some() && new.failed_sync_started_at > self.failed_sync_started_at {
            self.last_error.clone_from(&new.last_error);
            self.failed_sync_started_at = new.failed_sync_started_at;
        }
        if self.failed_sync_started_at.is_some()
            && self.failed_sync_started_at <= self.last_synced_at
        {
            self.last_error = None;
            self.failed_sync_started_at = None;
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BurnPace {
    /// Average daily tokens burned over the last 7 days
    pub avg_daily_tokens: u64,
    /// Daily tokens required to finish current weekly window before reset
    pub required_daily_tokens: u64,
    /// Tokens projected to evaporate unused at weekly reset if current pace continues
    pub projected_waste_tokens: u64,
    /// Days until hitting 0% at current pace (if over-burning)
    pub projected_days_to_empty: Option<f64>,
    /// "under_burning" | "on_track" | "over_burning"
    pub status: String,
    /// Last 7 days daily token buckets for sparkline
    pub daily_history: Vec<DailyTokenBucket>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenEstimate {
    pub tier_label: String,
    pub effective_monthly_usd: f64,
    pub price_inferred: bool,
    pub weekly_capacity_tokens: u64,
    pub remaining_weekly_tokens: Option<u64>,
    pub banked_reset_tokens: u64,
    pub total_available_tokens: Option<u64>,
    pub remaining_weekly_value_usd: Option<f64>,
    pub banked_reset_value_usd: f64,
    pub total_available_value_usd: Option<f64>,
    pub expiring_banked_7d_count: usize,
    pub expiring_banked_7d_tokens: u64,
    pub expiring_banked_7d_value_usd: f64,
    pub daily_burn_target_usd: Option<f64>,
    pub actual_7d_tokens: Option<u64>,
    pub estimation_source: String,
    pub burn_pace: Option<BurnPace>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicAccount {
    pub id: String,
    pub provider: ProviderKind,
    pub provider_name: String,
    pub source: AccountSource,
    pub label: String,
    pub email: Option<String>,
    pub plan: Option<String>,
    pub native_app_note: String,
    pub task_tags: Vec<String>,
    pub billing: BillingInfo,
    pub next_renewal_iso: Option<String>,
    pub renewal_days_left: Option<i64>,
    pub banked_resets: Vec<BankedResetCredit>,
    pub earliest_banked_expiry_hours: Option<f64>,
    pub windows: Vec<QuotaWindow>,
    pub extra_credits_balance: Option<f64>,
    /// Burn pace of each timed window (5h, weekly, per-model weekly).
    pub window_paces: Vec<crate::pace::WindowPace>,
    pub token_estimate: TokenEstimate,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub has_credentials: bool,
    pub enabled: bool,
    /// Its provider is on in Settings. An account of one that is off is only listed.
    pub provider_enabled: bool,
    pub quota_eligible: bool,
    pub needs_reconnect: bool,
    pub burn_score: f64,
    pub burn_reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimelineEvent {
    pub id: String,
    pub kind: String, // "banked_expiry" | "weekly_reset" | "renewal" | "promo_expiry"
    pub at: DateTime<Utc>,
    pub days_from_now: f64,
    pub provider: Option<ProviderKind>,
    pub account_id: Option<String>,
    pub account_label: String,
    pub title: String,
    pub detail: String,
    pub urgent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromoEvent {
    pub id: String,
    pub provider: Option<ProviderKind>,
    pub title: String,
    pub description: String,
    pub event_type: String,
    pub starts_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub url: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexResetForecast {
    pub updated_at: Option<String>,
    pub prob_24h: Option<i64>,
    pub prob_48h: Option<i64>,
    pub last_reset_at: Option<String>,
    pub age_days: Option<f64>,
    pub recent_median_days: Option<f64>,
    pub accelerating: Option<bool>,
    pub state: Option<String>,
    pub time_window_label: Option<String>,
    pub context_summary: Option<String>,
    pub official_signal: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewsFeedItem {
    pub id: String,
    pub source: String,
    pub provider: Option<ProviderKind>,
    pub author: String,
    pub title: String,
    pub text: String,
    pub url: Option<String>,
    pub published_at: Option<String>,
    pub kind: String,
    pub is_reset_signal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NewsSnapshot {
    pub fetched_at: Option<DateTime<Utc>>,
    pub codex_forecast: Option<CodexResetForecast>,
    pub feed_items: Vec<NewsFeedItem>,
    pub fetch_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BurnRecommendation {
    pub rank: usize,
    pub account_id: String,
    pub provider: ProviderKind,
    pub provider_name: String,
    pub label: String,
    pub email: Option<String>,
    pub tier_label: String,
    pub native_app_note: String,
    pub task_tags: Vec<String>,
    pub score: f64,
    pub urgency: String,
    pub headline: String,
    pub action_tip: String,
    pub reasons: Vec<String>,
    pub session_remaining: Option<f64>,
    pub weekly_remaining: Option<f64>,
    pub remaining_weekly_tokens: Option<u64>,
    pub total_available_tokens: Option<u64>,
    pub remaining_weekly_value_usd: Option<f64>,
    pub total_available_value_usd: Option<f64>,
    pub banked_count: usize,
    pub earliest_banked_expiry_hours: Option<f64>,
    pub renewal_days_left: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DashboardSummary {
    pub total_accounts: usize,
    pub total_banked_resets: usize,
    pub expiring_banked_resets_72h: usize,
    pub expiring_banked_resets_7d: usize,
    pub upcoming_renewals_7d: usize,
    pub total_remaining_tokens: u64,
    pub total_banked_tokens: u64,
    pub total_available_tokens: u64,
    pub total_remaining_weekly_value_usd: f64,
    pub total_available_value_usd: f64,
    pub monthly_cost_krw: f64,
    pub monthly_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DashboardResponse {
    pub generated_at: DateTime<Utc>,
    pub summary: DashboardSummary,
    pub recommendations: Vec<BurnRecommendation>,
    pub timeline: Vec<TimelineEvent>,
    pub accounts: Vec<PublicAccount>,
    pub news: NewsSnapshot,
    pub promo_events: Vec<PromoEvent>,
    pub notifications: NotificationSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PersistedStore {
    pub accounts: Vec<AccountRecord>,
    #[serde(default)]
    pub sync_times_corrected: bool,
    /// Account id to private CLI profile folder name (not credentials).
    pub account_profiles: std::collections::BTreeMap<String, String>,
    pub promo_events: Vec<PromoEvent>,
    pub notifications: NotificationSettings,
    /// The `Settings` object (see `settings.rs`), kept as raw JSON so a newer or
    /// damaged settings block can never make the account vault unreadable.
    pub settings: serde_json::Value,
    /// Accounts the user removed: the background search for local logins leaves them out
    /// until the user connects them again.
    pub removed_logins: Vec<RemovedLogin>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemovedLogin {
    pub id: String,
    pub provider: ProviderKind,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub external_account_id: Option<String>,
    // The original ID token is gone after deletion. Email alone may be shared or absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_user_id: Option<String>,
}

impl RemovedLogin {
    pub fn of(account: &AccountRecord) -> Self {
        Self {
            id: account.id.clone(),
            provider: account.provider,
            email: account.email.clone().filter(|e| e.contains('@')),
            codex_user_id: crate::providers::codex::user_id(account),
            external_account_id: account
                .credentials
                .as_ref()
                .and_then(|c| c.external_account_id.clone())
                .filter(|id| !id.is_empty()),
        }
    }

    /// The same login, by the strongest name both have (an id can be reused by another
    /// login of the same app).
    pub fn matches(&self, account: &AccountRecord) -> bool {
        let other = Self::of(account);
        if self.provider != other.provider {
            return false;
        }
        if let (Some(a), Some(b)) = (&self.external_account_id, &other.external_account_id) {
            return a == b
                && (self.provider != ProviderKind::Codex
                    || crate::providers::codex::person_matches(
                        account,
                        self.codex_user_id.as_deref(),
                        self.email.as_deref(),
                    ) != Some(false));
        }
        if let (Some(a), Some(b)) = (&self.email, &other.email) {
            return a.trim().to_lowercase() == b.trim().to_lowercase();
        }
        self.id == other.id
    }

    /// `matches` by more than an id another login of the same app may have by now: when
    /// not, the account has to be identified first.
    pub fn surely_matches(&self, account: &AccountRecord) -> bool {
        let other = Self::of(account);
        let unnamed = self.email.is_none() && self.external_account_id.is_none();
        self.matches(account)
            && (unnamed
                || self.email.is_some() && other.email.is_some()
                || self.external_account_id.is_some() && other.external_account_id.is_some())
    }
}

pub(crate) fn same_login(a: &AccountRecord, b: &AccountRecord) -> bool {
    if a.provider != b.provider {
        return false;
    }

    fn external_id(account: &AccountRecord) -> Option<&str> {
        account
            .credentials
            .as_ref()?
            .external_account_id
            .as_deref()
            .filter(|s| !s.is_empty())
    }
    if let (Some(left), Some(right)) = (external_id(a), external_id(b)) {
        return left == right
            && (a.provider != ProviderKind::Codex
                || crate::providers::codex::person_matches(
                    a,
                    crate::providers::codex::user_id(b).as_deref(),
                    b.email.as_deref(),
                ) != Some(false));
    }

    a.email
        .as_deref()
        .zip(b.email.as_deref())
        .is_some_and(|(left, right)| {
            left.contains('@') && left.trim().to_lowercase() == right.trim().to_lowercase()
        })
}

/// Whether a locally discovered login is also present as an OAuth or manual account, or
/// as one that was one and has the CLI's login since (`Store::merge_signed_in_account`).
/// An older local Antigravity login (desktop RPC / Keychain) also counts as one while
/// the official `agy` CLI account reads the quota.
pub fn is_duplicate_login(acc: &AccountRecord, all: &[AccountRecord]) -> bool {
    acc.source == AccountSource::LocalAuto
        && all.iter().any(|other| {
            other.id != acc.id
                && ((other.source != AccountSource::LocalAuto
                    || acc.found_claude_login()
                        && other.provider == ProviderKind::Claude
                        && !other.found_claude_login())
                    && same_login(acc, other)
                    || superseded_by_agy(acc, other))
        })
}

fn superseded_by_agy(acc: &AccountRecord, agy: &AccountRecord) -> bool {
    use crate::providers::antigravity::AGY_ACCOUNT_ID;
    acc.provider == ProviderKind::Antigravity
        && acc.id != AGY_ACCOUNT_ID
        && agy.id == AGY_ACCOUNT_ID
        && agy.enabled
        && agy.last_error.is_none()
        && (!has_login_identity(acc) || same_login(acc, agy))
}

fn has_login_identity(account: &AccountRecord) -> bool {
    account.email.as_deref().is_some_and(|s| s.contains('@'))
        || account
            .credentials
            .as_ref()
            .and_then(|c| c.external_account_id.as_deref())
            .is_some_and(|s| !s.trim().is_empty())
}

/// An anonymous agy usage report is a fallback when this device has no identified
/// Gemini login. Keep it in the store for native execution and later discovery.
pub(crate) fn listed_login(acc: &AccountRecord, all: &[AccountRecord]) -> bool {
    let anonymous_agy = acc.provider == ProviderKind::Antigravity
        && acc.id == crate::providers::antigravity::AGY_ACCOUNT_ID
        && !has_login_identity(acc);
    !is_duplicate_login(acc, all)
        && !(anonymous_agy
            && all.iter().any(|other| {
                other.provider == ProviderKind::Antigravity
                    && other.enabled
                    && other.source != AccountSource::Manual
                    && has_login_identity(other)
            }))
}
