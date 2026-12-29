export type ProviderKind = 'antigravity' | 'codex' | 'claude';
export type AccountSource = 'local_auto' | 'oauth' | 'manual';

export interface BankedResetCredit {
  id: string;
  label: string;
  expires_at: string | null;
  source: string;
}

export interface QuotaWindow {
  id: string;
  label: string;
  remaining_percent: number | null;
  used_percent: number | null;
  window_seconds: number | null;
  resets_at: string | null;
  extra_note: string | null;
}

export interface BillingInfo {
  renewal_day: number | null;
  next_renewal_date: string | null;
  monthly_cost: number | null;
  currency: string | null;
  plan_name: string | null;
  custom_weekly_tokens?: number | null;
  auto_renew: boolean;
}

export interface DailyTokenBucket {
  date: string;
  tokens: number;
}

export interface BurnPace {
  avg_daily_tokens: number;
  required_daily_tokens: number;
  projected_waste_tokens: number;
  projected_days_to_empty: number | null;
  status: 'under_burning' | 'on_track' | 'over_burning' | string;
  daily_history: DailyTokenBucket[];
}

export interface NotificationSettings {
  enabled: boolean;
  banked_expiry_24h: boolean;
  renewal_d3: boolean;
  codex_reset_signal: boolean;
  session_recovery: boolean;
}

export interface TimelineEvent {
  id: string;
  kind: 'banked_expiry' | 'weekly_reset' | 'renewal' | 'promo_expiry' | string;
  at: string;
  days_from_now: number;
  provider: ProviderKind | null;
  account_id: string | null;
  account_label: string;
  title: string;
  detail: string;
  urgent: boolean;
}

export interface TokenEstimate {
  tier_label: string;
  effective_monthly_usd: number;
  price_inferred: boolean;
  weekly_capacity_tokens: number;
  remaining_weekly_tokens: number | null;
  banked_reset_tokens: number;
  total_available_tokens: number | null;
  remaining_weekly_value_usd: number | null;
  banked_reset_value_usd: number;
  total_available_value_usd: number | null;
  expiring_banked_7d_count: number;
  expiring_banked_7d_tokens: number;
  expiring_banked_7d_value_usd: number;
  daily_burn_target_usd: number | null;
  actual_7d_tokens: number | null;
  estimation_source: 'calibrated' | 'custom' | 'tier_baseline' | string;
  burn_pace: BurnPace | null;
}

export interface WindowPace {
  window_id: string; label: string; kind: "five" | "week" | "other";
  remaining_percent: number; window_seconds: number; started_at: string; resets_at: string;
  pct_per_hour: number | null; even_pct_per_hour: number; empty_at: string | null;
  status: string; basis: "recent" | "window"; samples: { at: string; remaining: number }[];
}

export interface PublicAccount {
  id: string;
  provider: ProviderKind;
  provider_name: string;
  source: AccountSource;
  label: string;
  email: string | null;
  plan: string | null;
  native_app_note: string;
  task_tags: string[];
  billing: BillingInfo;
  next_renewal_iso: string | null;
  renewal_days_left: number | null;
  banked_resets: BankedResetCredit[];
  earliest_banked_expiry_hours: number | null;
  windows: QuotaWindow[];
  extra_credits_balance: number | null;
  window_paces?: WindowPace[];
  token_estimate: TokenEstimate;
  last_synced_at: string | null;
  last_error: string | null;
  /** Its provider is on in Settings; one that is off is shown only where accounts are managed. */
  provider_enabled?: boolean;
  quota_eligible?: boolean;
  /** Quota was read with another login; sessions cannot start on the saved one. */
  needs_reconnect?: boolean;
  has_credentials: boolean;
  enabled: boolean;
  burn_score: number;
  burn_reasons: string[];
}

export interface PromoEvent {
  id: string;
  provider: ProviderKind | null;
  title: string;
  description: string;
  event_type: string;
  starts_at: string | null;
  expires_at: string | null;
  url: string | null;
  active: boolean;
}

export interface CodexResetForecast {
  updated_at: string | null;
  prob_24h: number | null;
  prob_48h: number | null;
  last_reset_at: string | null;
  age_days: number | null;
  recent_median_days: number | null;
  accelerating: boolean | null;
  state: string | null;
  time_window_label: string | null;
  context_summary: string | null;
  official_signal: string | null;
}

export interface NewsFeedItem {
  id: string;
  source: string;
  provider: ProviderKind | null;
  author: string;
  title: string;
  text: string;
  url: string | null;
  published_at: string | null;
  kind: string;
  is_reset_signal: boolean;
}

export interface NewsSnapshot {
  fetched_at: string | null;
  codex_forecast: CodexResetForecast | null;
  feed_items: NewsFeedItem[];
  fetch_error: string | null;
}

export interface BurnRecommendation {
  rank: number;
  account_id: string;
  provider: ProviderKind;
  provider_name: string;
  label: string;
  email: string | null;
  tier_label: string;
  native_app_note: string;
  task_tags: string[];
  score: number;
  urgency: 'critical' | 'high' | 'medium' | 'low';
  headline: string;
  action_tip: string;
  reasons: string[];
  session_remaining: number | null;
  weekly_remaining: number | null;
  remaining_weekly_tokens: number | null;
  total_available_tokens: number | null;
  remaining_weekly_value_usd: number | null;
  total_available_value_usd: number | null;
  banked_count: number;
  earliest_banked_expiry_hours: number | null;
  renewal_days_left: number | null;
}

export interface DashboardSummary {
  total_accounts: number;
  total_banked_resets: number;
  expiring_banked_resets_72h: number;
  expiring_banked_resets_7d: number;
  upcoming_renewals_7d: number;
  total_remaining_tokens: number;
  total_banked_tokens: number;
  total_available_tokens: number;
  total_remaining_weekly_value_usd: number;
  total_available_value_usd: number;
  monthly_cost_krw: number;
  monthly_cost_usd: number;
}

export interface DashboardResponse {
  generated_at: string;
  summary: DashboardSummary;
  recommendations: BurnRecommendation[];
  timeline: TimelineEvent[];
  accounts: PublicAccount[];
  news: NewsSnapshot;
  promo_events: PromoEvent[];
  notifications: NotificationSettings;
}

export interface OAuthSessionView {
  id: string;
  provider: ProviderKind;
  workflow: 'browser_callback' | 'manual_code';
  auth_url: string;
  status: 'waiting' | 'completed' | 'failed';
  account_id: string | null;
  error: string | null;
}

export interface SessionSummary {
  id: string;
  resume_id: string | null;
  provider: ProviderKind;
  provider_name: string;
  title: string;
  project: string | null;
  cwd: string | null;
  last_user_message: string | null;
  last_assistant_message: string | null;
  updated_at: string;
  status: 'active' | 'recent' | 'idle';
  message_count: number;
  model: string | null;
  native_app: string;
}

export interface SessionMessage {
  role: 'user' | 'assistant';
  text: string;
  timestamp: string | null;
  model: string | null;
}

export interface SessionDetail {
  summary: SessionSummary;
  messages: SessionMessage[];
  active_run: boolean;
  last_run_error: string | null;
}

export interface SendSessionPromptResp {
  ok: boolean;
  /** `live_queued` / `live_pasted`: handed to the program that has the session open. */
  mode: 'native_cli' | 'native_cli_queued' | 'native_app' | 'live_queued' | 'live_pasted' | 'owned';
  target: string;
  auto_sent: boolean;
  hint: string | null;
  /** A conversation brought over as a new branch: the id to follow. */
  session_id?: string;
}

export interface OpenNativeAppResp {
  ok: boolean;
  app_opened: string;
  deep_linked?: boolean;
  copied_prompt: boolean;
  auto_pasted: boolean;
  auto_sent: boolean;
  paste_hint: string | null;
}

export interface SetupStatus {
  is_macos: boolean;
  accessibility_granted: boolean;
  accounts_count: number;
  cli_installed: boolean;
  cli_path: string | null;
  skills_installed: string[];
  notifications_enabled: boolean;
  launch_at_login: boolean;
  ready_count: number;
  total_steps: number;
}

export interface AppUpdate {
  version: string;
  phase: 'ready' | 'installing' | 'failed';
  /** What a restart stops: sessions at work in this app, and open terminals. */
  sessions: number;
  terminals: number;
}

export interface UpdateStatus {
  current_version: string;
  current_commit: string;
  latest_version: string | null;
  latest_commit: string | null;
  update_available: boolean;
  update_kind: 'release' | 'commit' | null;
  release_notes: string | null;
  release_url: string | null;
  download_url: string | null;
  install_mode: 'app_bundle' | 'git_repo' | 'binary';
  can_self_update: boolean;
  repo_dir: string | null;
  prefs: {
    auto_check: boolean;
    auto_install_releases: boolean;
  };
  updating: boolean;
  progress: string | null;
  last_error: string | null;
  checked_at: string | null;
}

export * from './board-types';

// ── phone access (GET /api/remote, POST /api/remote/pair) ──
export interface PhoneDevice {
  id: string;
  name: string;
  paired_at: string;
  last_seen: string | null;
}

/** Phones reach this computer directly through Tailscale (src/direct.rs). */
export interface DirectAccessStatus {
  on: boolean;
  url: string | null;
  state: 'off' | 'starting' | 'not_installed' | 'not_running' | 'needs_approval' | 'port_busy' | 'failed' | 'opening' | 'ready';
  /** `ready`: false when this network did not let SeeAgents see it from the internet. */
  confirmed?: boolean;
  /** `needs_approval`: Tailscale's page to allow it. */
  approve_url?: string;
  /** `failed`: what the Tailscale command said last. */
  detail?: string;
}

export interface RemoteStatus {
  enabled: boolean;
  error?: string;
  address: string | null;
  /** Relay that lets the phone reach this computer away from home. */
  relay_url: string | null;
  relay_connected: boolean;
  direct: DirectAccessStatus;
  /** Phones may pair and connect on the local network over plain HTTP (opt-in). */
  lan_http: boolean;
  offer_expires_at: string | null;
  devices: PhoneDevice[];
  max_devices: number;
}

export interface PairingOffer {
  url: string;
  qr_svg: string;
  address: string;
  expires_at: string;
  /** Where the QR points: the local network or the relay. */
  via: 'lan' | 'relay';
}

// ── dev servers on a paired phone (src/previews.rs) ──
export interface PreviewAddress {
  kind: 'tailnet' | 'lan';
  /** `ip:port` of the preview, not of the dev server. */
  address: string;
}

export interface Preview {
  port: number;
  ends_at: string;
  addresses: PreviewAddress[];
}

/** For a phone: opens one page of this port, once and within a minute. */
export interface PreviewTicket extends Preview { ticket: string }

export interface PreviewOverview {
  phone_access: boolean;
  phones: number;
  /** How phones could reach this computer now. */
  kinds: PreviewAddress['kind'][];
  lan_blocked: boolean;
  max: number;
  previews: Preview[];
}

// ── worktrees (src/worktree_manage.rs) ──
export interface WorktreeEntry {
  path: string;
  branch: string | null;
  head: string;
  main: boolean;
  locked: string | null;
  prunable: string | null;
  ahead: number | null;
  behind: number | null;
  changed: number | null;
  unpushed: number | null;
  merged: boolean;
  /** Unix ms. */
  last_activity: number | null;
  subject: string | null;
}
export interface WorktreeSetupPlan {
  sources: string[];
  copy: string[];
  run: string[];
  trusted: boolean;
  error: string | null;
}
export interface WorktreeListing {
  root: string;
  base: string | null;
  branches: string[];
  worktrees: WorktreeEntry[];
  setup: WorktreeSetupPlan;
}
export interface WorktreeCreated {
  setup_job?: WorktreeSetupJob | null;
  path: string;
  /** The folder in it to start in: the one it was made from, or its top. */
  cwd?: string;
  /** That folder's path in the repository when it is not in the new worktree. */
  folder_missing?: string | null;
  branch: string;
  copied: string[];
  skipped: { path: string; reason: string }[];
  setup: WorktreeSetupPlan;
}
export interface WorktreeSetupJob {
  id: string;
  path: string;
  commands: string[];
  step: number;
  done: boolean;
  ok: boolean | null;
  output: string;
}
/** An account's own CLI home (`GET /api/profiles`). */
export interface AccountProfile {
  account_id: string;
  provider: ProviderKind;
  state: 'unsupported' | 'none' | 'needs_login' | 'ready' | 'mismatch' | 'credential_vault_disabled';
  dir: string | null;
  login_command: string | null;
  logout_command: string | null;
  login_email: string | null;
  /** A session on this profile would run on the account's saved login (Account limits). */
  uses_saved_login?: boolean;
}

/** `GET /api/sessions/{provider}/{id}/login`: the login the session's next turn runs on. */
export type SessionLogin =
  | { login: 'default' | 'local' | 'saved' }
  | { login: 'profile'; login_command: string };

export interface HandoffResp {
  ok: boolean;
  session_id: string | null;
  account_id: string;
  account_label: string;
  cwd: string;
}

/** `POST /api/claude-login`: a terminal running `claude auth login` was opened (or not). */
export interface ClaudeLoginStart {
  id: string;
  command: string;
  cli_found: boolean;
  opened: boolean;
}

/** `GET /api/claude-login/{id}`. */
export interface ClaudeLoginState {
  /** `by_hand`: an account entered by hand already stands for this login. */
  status: 'waiting' | 'completed' | 'by_hand';
  email?: string;
  added?: number;
}
