use crate::advisor_text::Text;
use crate::models::*;
use chrono::{Datelike, Local, NaiveDate, TimeZone, Utc};

const KRW_PER_USD: f64 = 1400.0;

/// Whether the last reading still counts. After a failed check only a temporary failure
/// or a sleeping local login can use it. Unknown errors fail closed.
pub(crate) fn quota_eligible(a: &AccountRecord, now: chrono::DateTime<Utc>) -> bool {
    a.enabled
        && (a.last_error.is_none()
            || a.last_synced_at.is_some_and(|at| at <= now)
                && last_reading_until(a).is_some_and(|until| now < until))
}

/// Until when the last reading of an account whose check failed counts.
pub(crate) fn last_reading_until(a: &AccountRecord) -> Option<chrono::DateTime<Utc>> {
    let error = a.last_error.as_deref()?;
    let grace = a.last_synced_at? + QUOTA_GRACE;
    if crate::providers::asleep_app(error).is_some() {
        // Nobody used it, so the reading holds until the window it speaks for resets.
        let (session, weekly) = find_primary_windows(&a.windows);
        let window = weekly
            .filter(|w| remaining(w).is_some())
            .or(session)
            .or_else(|| {
                a.windows
                    .iter()
                    .filter(|w| remaining(w).is_some())
                    .max_by(|x, y| remaining(x).partial_cmp(&remaining(y)).unwrap())
            });
        return Some(window.and_then(|w| w.resets_at).unwrap_or(grace));
    }
    (!crate::providers::auth_failure(error) && crate::providers::temporary_failure(error))
        .then_some(grace)
}

/// Longer than the refresh interval (up to 15 minutes) plus the longest back-off (2 hours).
const QUOTA_GRACE: chrono::Duration = chrono::Duration::hours(3);

fn compute_next_renewal(billing: &BillingInfo, today: NaiveDate) -> (Option<String>, Option<i64>) {
    if !billing.auto_renew {
        return (None, None);
    }

    if let Some(ref raw) = billing.next_renewal_date
        && let Ok(date) = NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
    {
        let days = (date - today).num_days();
        if days >= 0 {
            return (Some(date.format("%Y-%m-%d").to_string()), Some(days));
        }
    }

    let Some(day) = billing.renewal_day else {
        return (None, None);
    };
    let day = day.clamp(1, 31) as u32;

    let candidate_this_month = clamp_day(today.year(), today.month(), day);
    let next = if candidate_this_month >= today {
        candidate_this_month
    } else {
        let (next_y, next_m) = if today.month() == 12 {
            (today.year() + 1, 1)
        } else {
            (today.year(), today.month() + 1)
        };
        clamp_day(next_y, next_m, day)
    };

    let days = (next - today).num_days();
    (Some(next.format("%Y-%m-%d").to_string()), Some(days))
}

fn clamp_day(year: i32, month: u32, day: u32) -> NaiveDate {
    let mut d = day;
    loop {
        if let Some(date) = NaiveDate::from_ymd_opt(year, month, d) {
            return date;
        }
        d -= 1;
        if d == 0 {
            return NaiveDate::from_ymd_opt(year, month, 1).unwrap();
        }
    }
}

/// Not the limit of a single model.
pub(crate) fn primary_window(w: &QuotaWindow) -> bool {
    !["agy-m-", "codex-add-", "claude-limit-", "seven_day_"]
        .iter()
        .any(|p| w.id.starts_with(p))
}

fn remaining(w: &QuotaWindow) -> Option<f64> {
    w.remaining_percent.filter(|p| (0.0..=100.0).contains(p))
}

/// Antigravity reports separate model pools (`agy-<pool>-<bucket>-…`: Gemini, Claude/GPT),
/// each with its own limits. An exhausted pool must not make the account look empty
/// while another still works: keep the windows of the pool with the most left in its
/// tightest window. Other accounts keep every window.
pub(crate) fn usable_pool(windows: &[QuotaWindow]) -> Vec<&QuotaWindow> {
    fn pool(w: &QuotaWindow) -> Option<&str> {
        // The `agy` CLI names its buckets `agy-cli-<pool>-weekly` / `-5h`.
        if let Some(raw) = w.id.strip_prefix("agy-cli-") {
            return raw
                .strip_suffix("-weekly")
                .or_else(|| raw.strip_suffix("-5h"))
                .filter(|g| !g.is_empty());
        }
        let rest = w.id.strip_prefix("agy-")?;
        let (group, rest) = rest.split_once('-')?;
        (group.bytes().all(|b| b.is_ascii_digit())
            && rest
                .split('-')
                .next()
                .is_some_and(|b| b.bytes().all(|c| c.is_ascii_digit())))
        .then_some(group)
    }
    let mut groups: Vec<&str> = windows.iter().filter_map(pool).collect();
    groups.dedup();
    groups.sort_unstable();
    groups.dedup();
    if groups.len() < 2 {
        return windows.iter().collect();
    }
    let tightest = |g: &str| {
        windows
            .iter()
            .filter(|w| pool(w) == Some(g))
            .filter_map(remaining)
            .min_by(f64::total_cmp)
            // Nothing measured: behind every pool with a reading.
            .unwrap_or(-1.0)
    };
    let best = groups
        .iter()
        .copied()
        .max_by(|a, b| tightest(a).total_cmp(&tightest(b)))
        .unwrap_or(groups[0]);
    windows
        .iter()
        .filter(|w| pool(w).is_none_or(|g| g == best))
        .collect()
}

fn find_primary_windows(windows: &[QuotaWindow]) -> (Option<&QuotaWindow>, Option<&QuotaWindow>) {
    let windows = usable_pool(windows);
    let session = windows
        .iter()
        .copied()
        .filter(|w| primary_window(w))
        .find(|w| {
            let l = w.label.to_lowercase();
            l == "session"
                || l.contains("5h")
                || l.contains("session")
                || w.window_seconds == Some(18000)
        });
    let weekly = windows
        .iter()
        .copied()
        .filter(|w| primary_window(w))
        .find(|w| {
            let l = w.label.to_lowercase();
            l == "weekly"
                || l.contains("weekly")
                || l.contains("7d")
                || w.window_seconds == Some(604800)
        });
    (session, weekly)
}

/// Returns (human_tier_name, default_monthly_usd, baseline_weekly_tokens)
fn infer_tier_baseline(provider: ProviderKind, raw_plan: Option<&str>) -> (&'static str, f64, u64) {
    let p = raw_plan.unwrap_or("").trim().to_ascii_lowercase();
    match provider {
        ProviderKind::Codex => {
            if p.contains("promax")
                || p.contains("pro_max")
                || p.contains("500")
                || p.contains("20x")
            {
                ("Pro Max", 500.0, 18_000_000_000) // ~18B tok/wk baseline ($500)
            } else if p == "pro" || p.contains("pro") || p.contains("200") {
                ("Pro", 200.0, 7_000_000_000) // ~7B tok/wk baseline ($200)
            } else if p.contains("team") || p.contains("business") {
                ("Business", 30.0, 1_200_000_000)
            } else if p.contains("plus") || p.contains("20") {
                ("Plus", 20.0, 700_000_000)
            } else if p.contains("free") {
                ("Free", 0.0, 100_000_000)
            } else {
                ("Plus/Pro", 20.0, 700_000_000)
            }
        }
        ProviderKind::Claude => {
            if p.contains("20x") || p.contains("200") {
                ("Max 20x", 200.0, 4_000_000_000)
            } else if p.contains("5x") || p.contains("100") {
                ("Max 5x", 100.0, 1_200_000_000)
            } else if p.contains("max") {
                ("Max", 100.0, 1_200_000_000)
            } else if p.contains("team") {
                ("Team", 30.0, 400_000_000)
            } else {
                // "pro" and unknown plans share the Pro baseline.
                ("Pro", 20.0, 250_000_000)
            }
        }
        ProviderKind::Antigravity => {
            if p.contains("ultra") || p.contains("250") {
                ("AI Ultra", 250.0, 6_000_000_000)
            } else if p.contains("enterprise") {
                ("Enterprise", 45.0, 1_500_000_000)
            } else {
                // "pro" / "one" / "standard" and unknown plans share the AI Pro baseline.
                ("AI Pro", 20.0, 800_000_000)
            }
        }
    }
}

fn format_tokens_short(tokens: u64) -> String {
    if tokens >= 1_000_000_000 {
        format!("{:.1}B", tokens as f64 / 1_000_000_000.0)
    } else if tokens >= 1_000_000 {
        format!("{:.0}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.0}K", tokens as f64 / 1_000.0)
    } else {
        format!("{tokens}")
    }
}

fn build_token_estimate(
    acc: &AccountRecord,
    weekly_win: Option<&QuotaWindow>,
    banked: &[BankedResetCredit],
    now: chrono::DateTime<Utc>,
) -> TokenEstimate {
    let raw_plan = acc
        .billing
        .plan_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or(acc.plan.as_deref());

    let (tier_name, default_usd, base_weekly_tokens) = infer_tier_baseline(acc.provider, raw_plan);

    let (effective_monthly_usd, price_inferred) = if let Some(cost) = acc.billing.monthly_cost {
        let usd = match acc.billing.currency.as_deref().unwrap_or("USD") {
            "KRW" | "₩" => cost / KRW_PER_USD,
            _ => cost,
        };
        (usd, false)
    } else {
        (default_usd, true)
    };

    let price_scaled_baseline =
        if !price_inferred && default_usd > 0.0 && effective_monthly_usd > 0.0 {
            let ratio = (effective_monthly_usd / default_usd).clamp(0.1, 25.0);
            (base_weekly_tokens as f64 * ratio).round() as u64
        } else {
            base_weekly_tokens
        };

    let (weekly_capacity_tokens, estimation_source) =
        if let Some(custom) = acc.billing.custom_weekly_tokens {
            (custom, "custom".to_owned())
        } else if let Some(cal) = acc
            .profile_stats
            .as_ref()
            .and_then(|s| s.calibrated_weekly_capacity)
        {
            let min_bound = (price_scaled_baseline as f64 * 0.45) as u64;
            let max_bound = (price_scaled_baseline as f64 * 2.4) as u64;
            (cal.clamp(min_bound, max_bound), "calibrated".to_owned())
        } else {
            (price_scaled_baseline, "tier_baseline".to_owned())
        };

    let rem_pct = weekly_win.and_then(remaining);

    let remaining_weekly_tokens =
        rem_pct.map(|p| ((weekly_capacity_tokens as f64) * (p / 100.0)).round() as u64);

    let banked_count = banked.len() as u64;
    let banked_reset_tokens = weekly_capacity_tokens.saturating_mul(banked_count);
    let total_available_tokens = match remaining_weekly_tokens {
        Some(rem) => Some(rem.saturating_add(banked_reset_tokens)),
        None if banked_reset_tokens > 0 => Some(banked_reset_tokens),
        None => None,
    };

    let weekly_value_usd = effective_monthly_usd / 4.33;
    let remaining_weekly_value_usd =
        rem_pct.map(|p| ((weekly_value_usd * (p / 100.0)) * 10.0).round() / 10.0);
    let banked_reset_value_usd = ((weekly_value_usd * banked_count as f64) * 10.0).round() / 10.0;
    let total_available_value_usd = match remaining_weekly_value_usd {
        Some(rem) => Some(((rem + banked_reset_value_usd) * 10.0).round() / 10.0),
        None if banked_reset_value_usd > 0.0 => Some(banked_reset_value_usd),
        None => None,
    };

    let expiring_banked_7d_count = banked
        .iter()
        .filter(|b| {
            b.expires_at
                .is_some_and(|exp| exp <= now + chrono::Duration::days(7))
        })
        .count();
    let expiring_banked_7d_tokens =
        weekly_capacity_tokens.saturating_mul(expiring_banked_7d_count as u64);
    let expiring_banked_7d_value_usd =
        ((weekly_value_usd * expiring_banked_7d_count as f64) * 10.0).round() / 10.0;

    let daily_burn_target_usd = match (
        remaining_weekly_value_usd,
        weekly_win.and_then(|w| w.resets_at),
    ) {
        (Some(val), Some(reset_at)) if val > 0.0 => {
            let days_left = ((reset_at - now).num_minutes() as f64 / 1440.0).max(0.5);
            Some((((val + expiring_banked_7d_value_usd) / days_left) * 10.0).round() / 10.0)
        }
        (Some(val), None) if val > 0.0 => Some(((val / 7.0) * 10.0).round() / 10.0),
        _ => None,
    };

    let tier_label = if effective_monthly_usd >= 1.0 {
        format!("{tier_name} · ${:.0}", effective_monthly_usd.round())
    } else {
        tier_name.to_owned()
    };

    let actual_7d_tokens = acc.profile_stats.as_ref().and_then(|s| s.last_7d_tokens);

    // Compute Burn Pace forecast when we have real 7-day daily history + weekly window
    let burn_pace = acc.profile_stats.as_ref().and_then(|ps| {
        if ps.daily_tokens_7d.is_empty() {
            return None;
        }
        let days_recorded = ps.daily_tokens_7d.len().max(1) as f64;
        let total_hist: u64 = ps.daily_tokens_7d.iter().map(|b| b.tokens).sum();
        let avg_daily = (total_hist as f64 / days_recorded).round() as u64;
        let rem_tok = remaining_weekly_tokens?;
        let days_left = weekly_win
            .and_then(|w| w.resets_at)
            .map(|r| ((r - now).num_minutes() as f64 / 1440.0).max(0.25))
            .unwrap_or(7.0);
        let required_daily = (rem_tok as f64 / days_left).round() as u64;
        let projected_use = (avg_daily as f64 * days_left).round() as u64;
        let projected_waste = rem_tok.saturating_sub(projected_use);
        let projected_days_to_empty = if avg_daily > 0 {
            Some(((rem_tok as f64 / avg_daily as f64) * 10.0).round() / 10.0)
        } else {
            None
        };
        let status = if projected_waste > (weekly_capacity_tokens / 10) {
            "under_burning"
        } else if projected_days_to_empty.is_some_and(|d| d < days_left * 0.75) {
            "over_burning"
        } else {
            "on_track"
        };
        Some(BurnPace {
            avg_daily_tokens: avg_daily,
            required_daily_tokens: required_daily,
            projected_waste_tokens: projected_waste,
            projected_days_to_empty,
            status: status.to_owned(),
            daily_history: ps.daily_tokens_7d.clone(),
        })
    });

    TokenEstimate {
        tier_label,
        effective_monthly_usd: (effective_monthly_usd * 10.0).round() / 10.0,
        price_inferred,
        weekly_capacity_tokens,
        remaining_weekly_tokens,
        banked_reset_tokens,
        total_available_tokens,
        remaining_weekly_value_usd,
        banked_reset_value_usd,
        total_available_value_usd,
        expiring_banked_7d_count,
        expiring_banked_7d_tokens,
        expiring_banked_7d_value_usd,
        daily_burn_target_usd,
        actual_7d_tokens,
        estimation_source,
        burn_pace,
    }
}

/// Build the dashboard. `lang` is `ko` | `en` | `ja` | `zh-CN` (case-insensitive);
/// anything else gets English. Only the advisor sentences depend on it.
pub fn build_dashboard(
    store: &PersistedStore,
    news: NewsSnapshot,
    lang: &str,
) -> DashboardResponse {
    let text = Text::new(lang);
    let now = Utc::now();
    let settings = crate::settings::from_stored(&store.settings);
    let mut public_accounts = Vec::new();
    let mut recommendations = Vec::new();
    let mut timeline: Vec<TimelineEvent> = Vec::new();

    let mut total_banked_resets = 0usize;
    let mut expiring_banked_resets_72h = 0usize;
    let mut expiring_banked_resets_7d = 0usize;
    let mut upcoming_renewals_7d = 0usize;
    let mut total_remaining_tokens = 0u64;
    let mut total_banked_tokens = 0u64;
    let mut total_available_tokens = 0u64;
    let mut total_remaining_weekly_value_usd = 0.0f64;
    let mut total_available_value_usd = 0.0f64;
    let mut monthly_cost_krw = 0.0f64;
    let mut monthly_cost_usd = 0.0f64;

    let codex_prob_24h = news
        .codex_forecast
        .as_ref()
        .and_then(|f| f.prob_24h)
        .unwrap_or(0);
    let codex_prob_48h = news
        .codex_forecast
        .as_ref()
        .and_then(|f| f.prob_48h)
        .unwrap_or(0);
    let has_recent_codex_banked_news = news
        .feed_items
        .iter()
        .take(4)
        .any(|item| item.provider == Some(ProviderKind::Codex) && item.is_reset_signal);

    for acc in store
        .accounts
        .iter()
        .filter(|a| listed_login(a, &store.accounts))
    {
        let mut banked: Vec<BankedResetCredit> = acc
            .api_banked_resets
            .iter()
            .chain(acc.manual_banked_resets.iter())
            .filter(|b| b.expires_at.is_none_or(|exp| exp > now))
            .cloned()
            .collect();
        banked.sort_by_key(|b| b.expires_at);

        // Accounts of a provider that is off in Settings are listed, but count nowhere.
        let provider_enabled = settings.provider_enabled(acc.provider);
        let counted = acc.enabled && provider_enabled;
        let eligible = provider_enabled && quota_eligible(acc, now);
        let earliest_banked_hours = banked
            .iter()
            .filter_map(|b| b.expires_at)
            .map(|exp| (exp - now).num_minutes() as f64 / 60.0)
            .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        for b in &banked {
            if counted && let Some(exp) = b.expires_at {
                let hrs = (exp - now).num_minutes() as f64 / 60.0;
                if hrs <= 72.0 {
                    expiring_banked_resets_72h += 1;
                }
                if hrs <= 168.0 {
                    expiring_banked_resets_7d += 1;
                }
            }
        }

        let (next_renewal_iso, renewal_days_left) =
            compute_next_renewal(&acc.billing, now.with_timezone(&Local).date_naive());
        if counted
            && let Some(days) = renewal_days_left
            && days <= 7
        {
            upcoming_renewals_7d += 1;
        }

        let (session_win, weekly_win) = find_primary_windows(&acc.windows);
        // A 5-hour window that reset since an old reading no longer says anything.
        let session_win = session_win
            .filter(|w| acc.last_error.is_none() || w.resets_at.is_none_or(|at| at > now));
        let session_rem = session_win.and_then(remaining);
        let weekly_rem = weekly_win.and_then(remaining);

        let token_est = build_token_estimate(acc, weekly_win, &banked, now);

        if counted {
            total_banked_resets += banked.len();
            if let Some(cost) = acc.billing.monthly_cost {
                match acc.billing.currency.as_deref().unwrap_or("USD") {
                    "KRW" | "₩" => monthly_cost_krw += cost,
                    _ => monthly_cost_usd += cost,
                }
            } else if token_est.effective_monthly_usd > 0.0 {
                monthly_cost_usd += token_est.effective_monthly_usd;
            }
        }
        if eligible {
            if let Some(rem_tok) = token_est.remaining_weekly_tokens {
                total_remaining_tokens = total_remaining_tokens.saturating_add(rem_tok);
            }
            total_banked_tokens = total_banked_tokens.saturating_add(token_est.banked_reset_tokens);
            if let Some(tot_tok) = token_est.total_available_tokens {
                total_available_tokens = total_available_tokens.saturating_add(tot_tok);
            }
            if let Some(rem_val) = token_est.remaining_weekly_value_usd {
                total_remaining_weekly_value_usd += rem_val;
            }
            if let Some(tot_val) = token_est.total_available_value_usd {
                total_available_value_usd += tot_val;
            }
        }

        // Value multiplier: $500 plan = ~1.55x urgency boost over $200, $200 = ~1.25x over $20
        let tier_weight =
            (1.0 + (token_est.effective_monthly_usd / 200.0).ln_1p() * 0.45).clamp(0.85, 1.75);

        let mut score = 0.0f64;
        let mut reasons: Vec<String> = Vec::new();
        let mut primary_action: Option<(String, String)> = None;

        let is_session_empty = session_rem.is_some_and(|r| r <= 1.0);
        let is_weekly_empty = weekly_rem.is_some_and(|r| r <= 1.0);
        // Fallback Antigravity responses report independent per-model buckets.
        // A single usable model is sufficient. Missing measurements stay unknown.
        let model_only = acc.provider == ProviderKind::Antigravity
            && session_win.is_none()
            && weekly_win.is_none();
        let model_remaining = acc.windows.iter().filter_map(remaining).reduce(f64::max);
        let observed = weekly_rem
            .or(session_rem)
            .or(model_remaining.filter(|_| model_only));
        let has_usable_quota =
            !is_session_empty && !is_weekly_empty && observed.is_some_and(|r| r > 1.0);
        let quota_unknown = observed.is_none()
            || (model_only
                && !has_usable_quota
                && acc.windows.iter().any(|w| remaining(w).is_none()));

        if !counted {
            reasons.push(text.disabled());
        } else if !eligible {
            reasons.push(text.quota_unknown());
        } else {
            // 1. Value-weighted remaining capacity / daily burn pressure
            if let (Some(rem_val), Some(rem_tok)) = (
                token_est.remaining_weekly_value_usd,
                token_est.remaining_weekly_tokens,
            ) && rem_val > 1.0
                && has_usable_quota
            {
                let daily_usd = token_est.daily_burn_target_usd.unwrap_or(rem_val / 7.0);
                let value_pts = (daily_usd * 1.1).min(30.0);
                score += value_pts;
                reasons.push(text.remaining(
                    &token_est.tier_label,
                    &format_tokens_short(rem_tok),
                    rem_val,
                    daily_usd,
                ));
            }

            // 2. Banked Reset expiration & tier-weighted value
            if !banked.is_empty() {
                if let Some(hrs) = earliest_banked_hours {
                    if hrs <= 24.0 {
                        score += 42.0 * tier_weight.min(1.3);
                        let exp_tok = format_tokens_short(token_est.expiring_banked_7d_tokens);
                        reasons.push(text.banked_expiring_soon(
                            token_est.expiring_banked_7d_count,
                            hrs.max(0.5),
                            &exp_tok,
                            token_est.expiring_banked_7d_value_usd,
                        ));
                        primary_action = Some(
                            text.banked_expiring_soon_action(&token_est.tier_label, hrs.max(1.0)),
                        );
                    } else if hrs <= 120.0 {
                        let days = (hrs / 24.0).ceil();
                        let risk_bonus = (token_est.expiring_banked_7d_value_usd * 0.12).min(18.0);
                        score += (18.0 + risk_bonus) * tier_weight.min(1.25);
                        let expiring = format_tokens_short(token_est.expiring_banked_7d_tokens);
                        let rem_str = token_est
                            .remaining_weekly_tokens
                            .map(format_tokens_short)
                            .unwrap_or_else(|| "?".into());
                        reasons.push(text.banked_expiring_week(
                            token_est.expiring_banked_7d_count,
                            days,
                            &expiring,
                            token_est.expiring_banked_7d_value_usd,
                        ));
                        primary_action = Some(text.banked_expiring_week_action(
                            &token_est.tier_label,
                            token_est.expiring_banked_7d_count,
                            days,
                            &expiring,
                            &rem_str,
                            token_est.expiring_banked_7d_value_usd,
                        ));
                    } else if hrs <= 168.0 {
                        score += (12.0 + banked.len().min(3) as f64 * 2.5) * tier_weight.min(1.25);
                        let days = (hrs / 24.0).floor();
                        reasons.push(text.banked_with_days(
                            banked.len(),
                            &format_tokens_short(token_est.banked_reset_tokens),
                            days,
                        ));
                    } else {
                        // A week or more away: it keeps, so it must not outrank a weekly
                        // quota that is about to reset unused.
                        score += (5.0 + banked.len().min(3) as f64 * 1.5) * tier_weight.min(1.15);
                        let days = (hrs / 24.0).floor();
                        reasons.push(text.banked_with_days(
                            banked.len(),
                            &format_tokens_short(token_est.banked_reset_tokens),
                            days,
                        ));
                    }
                } else {
                    score += 14.0 * tier_weight.min(1.25);
                    reasons.push(text.banked(
                        banked.len(),
                        &format_tokens_short(token_est.banked_reset_tokens),
                    ));
                }
            }

            // 3. Weekly reset imminent
            if let (Some(w), Some(rem)) = (weekly_win, weekly_rem)
                && rem > 5.0
                && let Some(reset_at) = w.resets_at
            {
                let hrs_left = (reset_at - now).num_minutes() as f64 / 60.0;
                let rem_tok_str = token_est
                    .remaining_weekly_tokens
                    .map(|t| format!("~{} tok", format_tokens_short(t)))
                    .unwrap_or_else(|| format!("{:.0}%", rem));
                if hrs_left > 0.0 && hrs_left <= 24.0 {
                    let pts = (rem / 100.0) * 38.0 * tier_weight.min(1.35);
                    score += pts;
                    reasons.push(text.weekly_reset_hours(hrs_left, &rem_tok_str));
                    if primary_action.is_none() {
                        primary_action = Some(text.weekly_reset_hours_action(
                            &token_est.tier_label,
                            &rem_tok_str,
                            hrs_left,
                        ));
                    }
                } else if hrs_left > 24.0 && hrs_left <= 48.0 && rem >= 20.0 {
                    // About to evaporate: ahead of a fresher account and of a banked reset
                    // that is still days away.
                    let urgency = 28.0 + ((48.0 - hrs_left) / 24.0) * 14.0;
                    score += (rem / 100.0) * urgency * tier_weight.min(1.3);
                    reasons.push(text.weekly_reset_soon(hrs_left / 24.0, &rem_tok_str));
                    if primary_action.is_none() {
                        primary_action = Some(text.weekly_reset_soon_action(
                            &token_est.tier_label,
                            &rem_tok_str,
                            hrs_left / 24.0,
                        ));
                    }
                } else if hrs_left > 48.0 && hrs_left <= 72.0 && rem >= 35.0 {
                    let urgency = 14.0 + ((72.0 - hrs_left) / 24.0) * 12.0;
                    score += (rem / 100.0) * urgency * tier_weight.min(1.25);
                    reasons.push(text.weekly_reset_days(hrs_left / 24.0, &rem_tok_str));
                }
            }

            // 4. Session (5h) rolling window active
            if let (Some(s), Some(rem)) = (session_win, session_rem)
                && rem > 5.0
                && rem < 99.0
                && let Some(reset_at) = s.resets_at
            {
                let hrs_left = (reset_at - now).num_minutes() as f64 / 60.0;
                if hrs_left > 0.0 && hrs_left <= 2.5 {
                    score += (rem / 100.0) * 20.0;
                    reasons.push(text.session_window(hrs_left, rem));
                    if primary_action.is_none() {
                        primary_action = Some(text.session_window_action(rem));
                    }
                } else if hrs_left > 2.5 {
                    score += 8.0;
                    reasons.push(text.session_active(rem));
                }
            }

            // 5. Billing renewal date approaching
            if let (Some(days), Some(effective_rem)) = (renewal_days_left, observed)
                && has_usable_quota
            {
                if days <= 3 && effective_rem >= 20.0 {
                    score += 20.0 * tier_weight.min(1.3);
                    reasons.push(text.renewal_burn(days));
                    if primary_action.is_none() {
                        primary_action = Some(text.renewal_burn_action(days));
                    }
                } else if days <= 7 && effective_rem >= 40.0 {
                    score += 10.0;
                    reasons.push(text.renewal_soon(days));
                }
            }

            // 6. Global Reset News / Promo Events boost
            if acc.provider == ProviderKind::Codex {
                if codex_prob_24h >= 40 {
                    score += 20.0;
                    reasons.push(text.codex_odds(24, codex_prob_24h));
                    if primary_action.is_none() && has_usable_quota {
                        primary_action = Some(text.codex_odds_action(codex_prob_24h));
                    }
                } else if codex_prob_48h >= 55 {
                    score += 10.0;
                    reasons.push(text.codex_odds(48, codex_prob_48h));
                } else if has_recent_codex_banked_news && !banked.is_empty() {
                    score += 4.0;
                }
            }

            for promo in &store.promo_events {
                if !promo.active
                    || promo.starts_at.is_some_and(|start| start > now)
                    || promo.expires_at.is_some_and(|exp| exp <= now)
                {
                    continue;
                }
                if promo.provider.is_none() || promo.provider == Some(acc.provider) {
                    score += 18.0;
                    reasons.push(text.event(&promo.title));
                    if primary_action.is_none() && has_usable_quota {
                        primary_action =
                            Some((text.promo(&promo.title), promo.description.clone()));
                    }
                }
            }

            // Exhausted handling
            if quota_unknown {
                reasons.insert(0, text.quota_unknown());
            } else if !has_usable_quota && banked.is_empty() {
                score = (score * 0.1).min(5.0);
                reasons.insert(0, text.exhausted());
            } else if !has_usable_quota && !banked.is_empty() {
                score += 15.0 * tier_weight.min(1.3);
                reasons.insert(0, text.exhausted_banked_ready(banked.len()));
            }

            if score == 0.0
                && has_usable_quota
                && let Some(rem) = observed
            {
                score = (rem * 0.15 * tier_weight).clamp(5.0, 25.0);
            }
        }

        score = score.clamp(0.0, 100.0);

        let native_app_note = match acc.native_app_note.as_deref().map(str::trim) {
            None
            | Some("")
            | Some("Codex 앱 / CLI")
            | Some("Antigravity 앱 (Neon / Claude)")
            | Some("Claude Code / 웹") => acc.provider.default_native_app().to_owned(),
            Some(custom) => custom.to_owned(),
        };

        let (headline, action_tip) = primary_action.unwrap_or_else(|| {
            if quota_unknown {
                (text.quota_unknown(), reasons.join(" · "))
            } else if !has_usable_quota && !banked.is_empty() {
                text.banked_ready_action(
                    &token_est.tier_label,
                    banked.len(),
                    acc.provider.display_name(),
                )
            } else if !has_usable_quota {
                text.waiting_action()
            } else if let (Some(rem_tok), Some(rem_val)) = (
                token_est.remaining_weekly_tokens,
                token_est.remaining_weekly_value_usd,
            ) {
                text.remaining_action(
                    &token_est.tier_label,
                    &format_tokens_short(rem_tok),
                    rem_val,
                    &native_app_note,
                )
            } else {
                text.fresh_action(&token_est.tier_label, &native_app_note)
            }
        });

        let urgency = if score >= 65.0 {
            "critical"
        } else if score >= 40.0 {
            "high"
        } else if score >= 20.0 {
            "medium"
        } else {
            "low"
        };

        let task_tags = if acc.task_tags.is_empty() {
            acc.provider.default_task_tags()
        } else {
            acc.task_tags.clone()
        };

        // Collect 14-day timeline events for the accounts that count
        if counted {
            let weekly_val_usd = token_est.effective_monthly_usd / 4.33;
            for b in &banked {
                if let Some(exp) = b.expires_at {
                    let days = (exp - now).num_minutes() as f64 / 1440.0;
                    if (0.0..=14.5).contains(&days) {
                        timeline.push(TimelineEvent {
                            id: format!("tl-br-{}-{}", acc.id, b.id),
                            kind: "banked_expiry".into(),
                            at: exp,
                            days_from_now: (days * 10.0).round() / 10.0,
                            provider: Some(acc.provider),
                            account_id: Some(acc.id.clone()),
                            account_label: acc.label.clone(),
                            title: text.expires(&b.label),
                            detail: format!(
                                "~{} tok · ≈ ${:.0}",
                                format_tokens_short(token_est.weekly_capacity_tokens),
                                weekly_val_usd
                            ),
                            urgent: days <= 5.0,
                        });
                    }
                }
            }
            if let Some(w) = weekly_win
                && let Some(resets_at) = w.resets_at
            {
                let days = (resets_at - now).num_minutes() as f64 / 1440.0;
                if (0.0..=14.5).contains(&days) {
                    let rem_str = token_est
                        .remaining_weekly_tokens
                        .map(|t| text.tokens_left(&format_tokens_short(t)))
                        .unwrap_or_else(|| text.percent_left(w.remaining_percent.unwrap_or(0.0)));
                    let detail = if eligible {
                        rem_str
                    } else {
                        text.quota_unknown()
                    };
                    timeline.push(TimelineEvent {
                        id: format!("tl-wk-{}", acc.id),
                        kind: "weekly_reset".into(),
                        at: resets_at,
                        days_from_now: (days * 10.0).round() / 10.0,
                        provider: Some(acc.provider),
                        account_id: Some(acc.id.clone()),
                        account_label: acc.label.clone(),
                        title: text.weekly_quota_reset(),
                        detail,
                        urgent: eligible
                            && days <= 1.5
                            && w.remaining_percent.unwrap_or(0.0) >= 25.0,
                    });
                }
            }
            if let (Some(iso), Some(days)) = (&next_renewal_iso, renewal_days_left)
                && (0..=14).contains(&days)
                && let Ok(nd) = NaiveDate::parse_from_str(iso, "%Y-%m-%d")
                && let Some(at) = Local
                    .from_local_datetime(&nd.and_time(chrono::NaiveTime::MIN))
                    .earliest()
            {
                timeline.push(TimelineEvent {
                    id: format!("tl-ren-{}", acc.id),
                    kind: "renewal".into(),
                    at: at.with_timezone(&Utc),
                    days_from_now: days as f64,
                    provider: Some(acc.provider),
                    account_id: Some(acc.id.clone()),
                    account_label: acc.label.clone(),
                    title: text.subscription_renewal(),
                    detail: token_est.tier_label.clone(),
                    urgent: days <= 3,
                });
            }
        }

        if eligible && (has_usable_quota || !banked.is_empty()) {
            recommendations.push(BurnRecommendation {
                rank: 0,
                account_id: acc.id.clone(),
                provider: acc.provider,
                provider_name: acc.provider.display_name().to_owned(),
                label: acc.label.clone(),
                email: acc.email.clone(),
                tier_label: token_est.tier_label.clone(),
                native_app_note: native_app_note.clone(),
                task_tags: task_tags.clone(),
                score: (score * 10.0).round() / 10.0,
                urgency: urgency.to_owned(),
                headline,
                action_tip,
                reasons: reasons.clone(),
                session_remaining: session_rem,
                weekly_remaining: weekly_rem,
                remaining_weekly_tokens: token_est.remaining_weekly_tokens,
                total_available_tokens: token_est.total_available_tokens,
                remaining_weekly_value_usd: token_est.remaining_weekly_value_usd,
                total_available_value_usd: token_est.total_available_value_usd,
                banked_count: banked.len(),
                earliest_banked_expiry_hours: earliest_banked_hours,
                renewal_days_left,
            });
        }

        public_accounts.push(PublicAccount {
            id: acc.id.clone(),
            provider: acc.provider,
            provider_name: acc.provider.display_name().to_owned(),
            source: acc.source,
            label: acc.label.clone(),
            email: acc.email.clone(),
            plan: acc.plan.clone().or_else(|| acc.billing.plan_name.clone()),
            native_app_note,
            task_tags,
            billing: acc.billing.clone(),
            next_renewal_iso,
            renewal_days_left,
            banked_resets: banked,
            earliest_banked_expiry_hours: earliest_banked_hours,
            windows: acc.windows.clone(),
            extra_credits_balance: acc.extra_credits_balance,
            window_paces: {
                crate::pace::observe(acc);
                crate::pace::paces(acc, now)
            },
            token_estimate: token_est,
            last_synced_at: acc.last_synced_at,
            last_error: acc
                .last_error
                .as_deref()
                .map(crate::board::redact::redact_always),
            has_credentials: acc.credentials.is_some(),
            enabled: acc.enabled,
            provider_enabled,
            quota_eligible: eligible,
            needs_reconnect: acc.needs_reconnect,
            burn_score: (score * 10.0).round() / 10.0,
            burn_reasons: reasons,
        });
    }

    recommendations.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for (i, rec) in recommendations.iter_mut().enumerate() {
        rec.rank = i + 1;
    }

    public_accounts.sort_by(|a, b| {
        b.burn_score
            .partial_cmp(&a.burn_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    // Add promo expiry events to 14-day timeline
    for promo in &store.promo_events {
        if !promo.active {
            continue;
        }
        if let Some(exp) = promo.expires_at {
            let days = (exp - now).num_minutes() as f64 / 1440.0;
            if (0.0..=14.5).contains(&days) {
                timeline.push(TimelineEvent {
                    id: format!("tl-promo-{}", promo.id),
                    kind: "promo_expiry".into(),
                    at: exp,
                    days_from_now: (days * 10.0).round() / 10.0,
                    provider: promo.provider,
                    account_id: None,
                    account_label: promo
                        .provider
                        .map(|p| p.display_name().to_owned())
                        .unwrap_or_else(|| "All".into()),
                    title: promo.title.clone(),
                    detail: promo.description.clone(),
                    urgent: days <= 2.0,
                });
            }
        }
    }

    timeline.sort_by_key(|e| e.at);

    DashboardResponse {
        generated_at: now,
        summary: DashboardSummary {
            total_accounts: public_accounts
                .iter()
                .filter(|a| a.provider_enabled)
                .count(),
            total_banked_resets,
            expiring_banked_resets_72h,
            expiring_banked_resets_7d,
            upcoming_renewals_7d,
            total_remaining_tokens,
            total_banked_tokens,
            total_available_tokens,
            total_remaining_weekly_value_usd: (total_remaining_weekly_value_usd * 10.0).round()
                / 10.0,
            total_available_value_usd: (total_available_value_usd * 10.0).round() / 10.0,
            monthly_cost_krw,
            monthly_cost_usd: (monthly_cost_usd * 10.0).round() / 10.0,
        },
        recommendations,
        timeline,
        accounts: public_accounts,
        news,
        promo_events: store.promo_events.clone(),
        notifications: store.notifications.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn account(id: &str, weekly_left: f64, weekly_reset_h: i64, banked_h: &[i64]) -> AccountRecord {
        let now = Utc::now();
        AccountRecord {
            id: id.into(),
            provider: ProviderKind::Claude,
            source: AccountSource::OAuth,
            label: id.into(),
            email: None,
            plan: Some("max".into()),
            native_app_note: None,
            task_tags: vec![],
            billing: BillingInfo::default(),
            manual_banked_resets: vec![],
            api_banked_resets: banked_h
                .iter()
                .enumerate()
                .map(|(i, h)| BankedResetCredit {
                    id: format!("{id}-br-{i}"),
                    label: "Banked Reset".into(),
                    expires_at: Some(now + Duration::hours(*h)),
                    source: "claude_api".into(),
                })
                .collect(),
            windows: vec![QuotaWindow {
                id: "seven_day".into(),
                label: "Weekly".into(),
                remaining_percent: Some(weekly_left),
                used_percent: Some(100.0 - weekly_left),
                window_seconds: Some(7 * 24 * 3600),
                resets_at: Some(now + Duration::hours(weekly_reset_h)),
                extra_note: None,
            }],
            extra_credits_balance: None,
            profile_stats: None,
            last_synced_at: Some(now),
            last_error: None,
            failed_sync_started_at: None,
            needs_reconnect: false,
            enabled: true,
            credentials: None,
        }
    }

    #[test]
    fn failed_quota_is_history_only_unless_a_transient_error_is_recent() {
        let mut store = PersistedStore::default();
        let mut a = account("former-first", 95., 4, &[1]);
        for (error, minutes, eligible) in [
            (
                "Codex token refresh rejected (HTTP 401 Unauthorized)",
                0,
                false,
            ),
            ("Claude API HTTP 403 Forbidden", 1, false),
            ("No refresh token: sign in again", 0, false),
            ("invalid response", 0, false),
            ("HTTP 401, local HTTP 429", 1, false),
            ("Codex usage request failed: operation timed out", 5, true),
            // The window can be closed (a check every 15 minutes) and back-off lasts up to 2 hours.
            ("Claude API HTTP 429 Too Many Requests", 175, true),
            ("Claude API HTTP 429 Too Many Requests", 180, false),
            ("HTTP 503", 20, true),
            ("Claude API HTTP 529 <unknown status code>", 20, true),
            ("Codex API HTTP 522 <unknown status code>", 20, true),
            ("Codex API HTTP 404 Not Found", 1, false),
        ] {
            a.last_error = Some(error.into());
            a.last_synced_at = Some(Utc::now() - Duration::minutes(minutes));
            store.accounts = vec![a.clone()];
            let d = build_dashboard(&store, NewsSnapshot::default(), "en");
            assert_eq!(d.accounts[0].windows[0].remaining_percent, Some(95.));
            assert_eq!(d.accounts[0].last_synced_at, a.last_synced_at);
            assert_eq!(d.accounts[0].quota_eligible, eligible);
            assert_eq!(!d.recommendations.is_empty(), eligible, "{error}");
            assert_eq!(d.summary.total_available_tokens > 0, eligible);
            assert_eq!(d.summary.total_banked_resets, 1);
            if !eligible {
                assert_eq!(d.accounts[0].burn_score, 0.);
                assert!(crate::mcp::format_cook_order_text(&d, None, "en").contains("All"));
            }
        }
        store.accounts.push(account("live", 21., 96, &[]));
        let d = build_dashboard(&store, NewsSnapshot::default(), "en");
        assert_eq!(d.recommendations.len(), 1);
        assert_eq!(d.recommendations[0].account_id, "live");
        let cook = crate::mcp::quota_json(&d, None, false);
        assert_eq!(cook["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(cook["accounts"][0]["id"], "live");
    }

    #[test]
    fn accounts_of_a_provider_that_is_off_count_nowhere_but_stay_listed() {
        let mut off = account("off", 95., 4, &[1]);
        off.provider = ProviderKind::Codex;
        off.billing.monthly_cost = Some(200.0);
        off.billing.auto_renew = true;
        off.billing.next_renewal_date = Some(
            (Local::now().date_naive() + Duration::days(2))
                .format("%Y-%m-%d")
                .to_string(),
        );
        let mut store = PersistedStore {
            accounts: vec![account("on", 21., 96, &[]), off],
            ..Default::default()
        };
        let all = build_dashboard(&store, NewsSnapshot::default(), "en");
        assert_eq!(all.recommendations[0].account_id, "off");

        store.settings = serde_json::json!({"providers": {"codex": false}});
        let d = build_dashboard(&store, NewsSnapshot::default(), "en");
        assert_eq!(d.accounts.len(), 2, "still there to be seen and deleted");
        assert_eq!(d.recommendations.len(), 1);
        assert_eq!(d.recommendations[0].account_id, "on");
        assert!(
            d.timeline
                .iter()
                .all(|e| e.account_id.as_deref() == Some("on"))
        );
        let on_only = PersistedStore {
            accounts: vec![store.accounts[0].clone()],
            ..Default::default()
        };
        let alone = build_dashboard(&on_only, NewsSnapshot::default(), "en").summary;
        assert_eq!(serde_json::json!(d.summary), serde_json::json!(alone));

        // Both the text and the JSON of `cook`, `status` and the MCP tools.
        let status = crate::mcp::format_full_status_text(&d, None, "en");
        assert!(
            status.contains("• on ") && !status.contains("• off "),
            "{status}"
        );
        let json = crate::mcp::quota_json(&d, None, true);
        assert_eq!(json["accounts"].as_array().unwrap().len(), 1);

        // On again: everything is back.
        store.settings = serde_json::json!({});
        let back = build_dashboard(&store, NewsSnapshot::default(), "en");
        assert_eq!(back.recommendations[0].account_id, "off");
        assert_eq!(
            back.summary.total_banked_resets,
            all.summary.total_banked_resets
        );
    }

    #[test]
    fn a_failed_check_of_a_provider_that_is_off_is_not_reported() {
        let mut off = account("off", 95., 4, &[]);
        off.provider = ProviderKind::Codex;
        off.last_error = Some("HTTP 401".into());
        let store = PersistedStore {
            accounts: vec![off],
            settings: serde_json::json!({"providers": {"codex": false}}),
            ..Default::default()
        };
        let d = build_dashboard(&store, NewsSnapshot::default(), "en");
        let cook = crate::mcp::format_cook_order_text(&d, None, "en");
        assert!(
            !cook.contains("refresh error") && !cook.contains("checks failed"),
            "{cook}"
        );
        assert!(
            !cook.contains("No accounts connected") && cook.contains("Settings"),
            "{cook}"
        );
    }

    #[test]
    fn a_sleeping_login_is_recommended_until_its_window_resets() {
        // The 5 hours were used up, but that window has reset since.
        let mut a = account("asleep", 95., 48, &[]);
        a.last_synced_at = Some(Utc::now() - Duration::hours(20));
        a.last_error = Some(crate::providers::asleep_error(ProviderKind::Claude));
        let mut session = a.windows[0].clone();
        session.id = "five_hour".into();
        session.label = "Session (5h)".into();
        session.window_seconds = Some(18_000);
        session.remaining_percent = Some(0.0);
        session.resets_at = Some(Utc::now() - Duration::hours(16));
        a.windows.push(session);
        let mut store = PersistedStore {
            accounts: vec![a],
            ..Default::default()
        };
        let d = build_dashboard(&store, NewsSnapshot::default(), "en");
        assert_eq!(d.recommendations[0].weekly_remaining, Some(95.0));
        assert_eq!(d.recommendations[0].session_remaining, None);
        let shown = d.accounts[0].last_error.as_deref().unwrap();
        assert_eq!(crate::providers::asleep_app(shown), Some("Claude Code"));

        // A pool of models with no weekly limit speaks for the one with the most left.
        let a = &mut store.accounts[0];
        a.provider = ProviderKind::Antigravity;
        a.windows = [(80.0, 3), (10.0, 30)]
            .map(|(left, hours)| QuotaWindow {
                id: format!("agy-m-{left}"),
                label: "Model".into(),
                remaining_percent: Some(left),
                used_percent: None,
                window_seconds: None,
                resets_at: Some(Utc::now() + Duration::hours(hours)),
                extra_note: None,
            })
            .to_vec();
        assert!(quota_eligible(a, Utc::now()));
        assert!(!quota_eligible(a, Utc::now() + Duration::hours(4)));
    }

    #[test]
    fn a_failed_check_keeps_dates_and_money_but_not_quota() {
        let mut a = account("refused", 95., 20, &[5]);
        a.billing.monthly_cost = Some(100.0);
        a.billing.next_renewal_date = Some(
            (Local::now().date_naive() + Duration::days(2))
                .format("%Y-%m-%d")
                .to_string(),
        );
        a.last_error = Some("Claude API HTTP 401 Unauthorized".into());
        let mut store = PersistedStore {
            accounts: vec![a],
            ..Default::default()
        };
        let d = build_dashboard(&store, NewsSnapshot::default(), "en");
        let s = &d.summary;
        assert_eq!(
            (
                s.total_banked_resets,
                s.expiring_banked_resets_72h,
                s.expiring_banked_resets_7d,
                s.upcoming_renewals_7d,
                s.monthly_cost_usd,
            ),
            (1, 1, 1, 1, 100.0)
        );
        assert_eq!(s.total_available_tokens, 0);
        let kinds: Vec<_> = d.timeline.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds.len(), 3, "{kinds:?}");
        // The date of the weekly reset stays, without the old amount or a warning about it.
        let weekly = d
            .timeline
            .iter()
            .find(|e| e.kind == "weekly_reset")
            .unwrap();
        assert_eq!(weekly.detail, Text::new("en").quota_unknown());
        assert!(!weekly.urgent);

        store.accounts[0].enabled = false;
        let d = build_dashboard(&store, NewsSnapshot::default(), "en");
        assert!(d.timeline.is_empty() && d.summary.monthly_cost_usd == 0.0);
        assert_eq!(d.summary.total_banked_resets, 0);
    }

    #[test]
    fn an_exhausted_antigravity_pool_does_not_hide_the_working_one() {
        let w = |id: &str, secs: u64, left: f64| QuotaWindow {
            id: id.into(),
            label: id.into(),
            remaining_percent: Some(left),
            used_percent: Some(100.0 - left),
            window_seconds: Some(secs),
            resets_at: None,
            extra_note: None,
        };
        let windows = vec![
            w("agy-0-0-gemini-weekly", 604800, 34.0),
            w("agy-0-1-gemini-5h", 18000, 100.0),
            w("agy-1-0-3p-weekly", 604800, 0.0),
        ];
        let (session, weekly) = find_primary_windows(&windows);
        assert_eq!(session.map(|w| w.id.as_str()), Some("agy-0-1-gemini-5h"));
        assert_eq!(weekly.map(|w| w.id.as_str()), Some("agy-0-0-gemini-weekly"));
        // Only one pool, or a non-pooled account: every window counts as before.
        let claude = vec![w("five_hour", 18000, 10.0), w("seven_day", 604800, 0.0)];
        assert_eq!(usable_pool(&claude).len(), 2);
        assert_eq!(usable_pool(&windows[..2]).len(), 2);
    }

    #[test]
    fn a_working_pool_is_found_in_cli_readings_and_beside_an_unmeasured_one() {
        let w = |id: &str, left: Option<f64>| QuotaWindow {
            id: id.into(),
            label: id.into(),
            remaining_percent: left,
            used_percent: None,
            window_seconds: Some(604800),
            resets_at: None,
            extra_note: None,
        };
        let only = |windows: &[QuotaWindow]| {
            let kept = usable_pool(windows);
            assert_eq!(kept.len(), 1, "{kept:?}");
            kept[0].id.clone()
        };
        let cli = [
            w("agy-cli-gemini-weekly", Some(0.0)),
            w("agy-cli-3p-weekly", Some(80.0)),
        ];
        assert_eq!(only(&cli), "agy-cli-3p-weekly");
        let unmeasured = [w("agy-0-0-a", None), w("agy-1-0-b", Some(80.0))];
        assert_eq!(only(&unmeasured), "agy-1-0-b");
    }

    #[test]
    fn a_login_added_twice_is_ranked_once() {
        let mut local = account("claude-local", 50.0, 100, &[]);
        local.source = AccountSource::LocalAuto;
        local.email = Some("Me@Example.com".into());
        let mut oauth = account("claude-oauth", 50.0, 100, &[]);
        oauth.email = Some("me@example.com".into());
        let mut other = account("other-local", 50.0, 100, &[]);
        other.source = AccountSource::LocalAuto;
        other.email = Some("someone@example.com".into());
        let store = PersistedStore {
            accounts: vec![local, oauth, other],
            ..PersistedStore::default()
        };
        let dash = build_dashboard(&store, NewsSnapshot::default(), "en");
        let ids: Vec<&str> = dash.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["claude-oauth", "other-local"]);
        assert_eq!(dash.recommendations.len(), 2);
    }

    #[test]
    fn unidentified_agy_usage_only_counts_without_an_identified_gemini_login() {
        let mut cli = account(crate::providers::antigravity::AGY_ACCOUNT_ID, 50.0, 80, &[]);
        cli.provider = ProviderKind::Antigravity;
        cli.source = AccountSource::LocalAuto;
        let mut first = cli.clone();
        first.id = "gemini-oauth".into();
        first.source = AccountSource::OAuth;
        first.email = Some("first@example.org".into());
        let mut local = first.clone();
        local.id = "gemini-local".into();
        local.source = AccountSource::LocalAuto;
        let mut store = PersistedStore {
            accounts: vec![cli, first, local],
            ..Default::default()
        };
        let ids = |s: &PersistedStore| {
            let dashboard = build_dashboard(s, NewsSnapshot::default(), "en");
            assert_eq!(dashboard.summary.total_accounts, dashboard.accounts.len());
            assert_eq!(dashboard.recommendations.len(), dashboard.accounts.len());
            dashboard
                .accounts
                .into_iter()
                .map(|a| a.id)
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(ids(&store), ["gemini-oauth".to_owned()].into());
        store.accounts[2].email = Some("second@example.org".into());
        assert_eq!(
            ids(&store),
            ["gemini-oauth".to_owned(), "gemini-local".to_owned()].into()
        );
        store.accounts[0].email = Some("third@example.org".into());
        assert_eq!(ids(&store).len(), 3);
        store.accounts[0].email = None;
        store.accounts.truncate(1);
        assert_eq!(ids(&store).len(), 1);
    }

    #[test]
    fn codex_workspace_ids_override_shared_login_address() {
        let mut local = account("local", 50.0, 80, &[]);
        local.provider = ProviderKind::Codex;
        local.source = AccountSource::LocalAuto;
        local.email = Some(["fixture", "invalid"].join("@"));
        local.credentials =
            serde_json::from_value(serde_json::json!({"external_account_id":"a"})).unwrap();
        let mut oauth = local.clone();
        oauth.id = "oauth".into();
        oauth.source = AccountSource::OAuth;
        oauth.credentials.as_mut().unwrap().external_account_id = Some("b".into());
        assert!(!is_duplicate_login(&local, std::slice::from_ref(&oauth)));
        oauth.credentials.as_mut().unwrap().external_account_id = Some("a".into());
        oauth.email = None;
        assert!(is_duplicate_login(&local, &[oauth]));
    }

    #[test]
    fn model_only_quota_distinguishes_available_exhausted_and_unknown() {
        let mut acc = account("model-only", 0.0, 70, &[]);
        acc.provider = ProviderKind::Antigravity;
        let model = &mut acc.windows[0];
        model.id = "agy-m-0".into();
        model.label = "Model A".into();
        model.window_seconds = None;
        let mut store = PersistedStore {
            accounts: vec![acc],
            ..Default::default()
        };
        let dashboard = |s: &PersistedStore| build_dashboard(s, NewsSnapshot::default(), "en");
        let exhausted = dashboard(&store);
        assert!(exhausted.recommendations.is_empty());
        assert!(
            exhausted.accounts[0]
                .burn_reasons
                .contains(&Text::new("en").exhausted())
        );
        let mut other = store.accounts[0].windows[0].clone();
        other.id = "agy-m-1".into();
        other.remaining_percent = None;
        store.accounts[0].windows.push(other);
        let unknown = dashboard(&store);
        assert!(unknown.recommendations.is_empty());
        assert!(
            unknown.accounts[0]
                .burn_reasons
                .contains(&Text::new("en").quota_unknown())
        );
        store.accounts[0].windows[1].remaining_percent = Some(50.0);
        assert_eq!(dashboard(&store).recommendations.len(), 1);
    }

    #[test]
    fn primary_quota_needs_a_reading_and_weekly_estimates_need_weekly_data() {
        for provider in [ProviderKind::Claude, ProviderKind::Codex] {
            let mut acc = account("primary", 10.0, 4, &[]);
            acc.provider = provider;
            let mut session = acc.windows.pop().unwrap();
            let mut store = PersistedStore {
                accounts: vec![acc],
                ..Default::default()
            };
            let dash = build_dashboard(&store, NewsSnapshot::default(), "en");
            assert!(dash.recommendations.is_empty());
            assert!(
                dash.accounts[0]
                    .burn_reasons
                    .contains(&Text::new("en").quota_unknown())
            );
            session.label = "Session".into();
            session.window_seconds = Some(18_000);
            store.accounts[0].windows.push(session);
            let dash = build_dashboard(&store, NewsSnapshot::default(), "en");
            assert_eq!(dash.recommendations.len(), 1);
            assert_eq!(dash.recommendations[0].remaining_weekly_tokens, None);
            assert_eq!(dash.recommendations[0].remaining_weekly_value_usd, None);
        }
    }

    #[test]
    fn expiry_headline_counts_only_credits_expiring_this_week() {
        let acc = account("expiry", 50.0, 100, &[72, 96, 720]);
        let store = PersistedStore {
            accounts: vec![acc],
            ..Default::default()
        };
        let dash = build_dashboard(&store, NewsSnapshot::default(), "en");
        let estimate = &dash.accounts[0].token_estimate;
        let headline = &dash.recommendations[0].headline;
        assert!(headline.contains("2 Banked Resets expiring D-3"));
        assert!(headline.contains(&format_tokens_short(2 * estimate.weekly_capacity_tokens)));
    }

    #[test]
    fn future_promo_does_not_affect_recommendation() {
        let mut store = PersistedStore {
            accounts: vec![account("example", 50.0, 100, &[])],
            ..Default::default()
        };
        let baseline = build_dashboard(&store, NewsSnapshot::default(), "en")
            .recommendations
            .remove(0);
        store.promo_events.push(PromoEvent {
            id: "forecast".into(),
            provider: None,
            title: "Fixture event".into(),
            description: "Fixture description".into(),
            event_type: "fixture".into(),
            starts_at: Some(Utc::now() + Duration::days(1)),
            expires_at: None,
            url: None,
            active: true,
        });
        let future = build_dashboard(&store, NewsSnapshot::default(), "en")
            .recommendations
            .remove(0);
        assert_eq!(future.score, baseline.score);
        assert_eq!(future.headline, baseline.headline);
        store.promo_events[0].starts_at = Some(Utc::now() - Duration::days(1));
        let active = build_dashboard(&store, NewsSnapshot::default(), "en")
            .recommendations
            .remove(0);
        assert!(active.score > baseline.score);
    }

    #[test]
    fn renewal_event_begins_on_the_local_billing_date() {
        let mut acc = account("renewal", 50.0, 72, &[]);
        let today = Local::now().date_naive();
        acc.billing.next_renewal_date = Some(today.to_string());
        let store = PersistedStore {
            accounts: vec![acc],
            ..Default::default()
        };
        let dash = build_dashboard(&store, NewsSnapshot::default(), "en");
        let renewal = dash
            .timeline
            .iter()
            .find(|event| event.kind == "renewal")
            .unwrap();
        assert_eq!(renewal.days_from_now, 0.0);
        assert_eq!(
            renewal.at.with_timezone(&Local).naive_local(),
            today.and_time(chrono::NaiveTime::MIN)
        );
    }

    #[test]
    fn cancelled_billing_does_not_generate_a_renewal() {
        let mut billing = BillingInfo {
            renewal_day: Some(1),
            next_renewal_date: Some(Local::now().date_naive().to_string()),
            auto_renew: false,
            ..Default::default()
        };
        assert_eq!(
            compute_next_renewal(&billing, Local::now().date_naive()),
            (None, None)
        );
        // Accounts created in code renew like ones deserialized without the field.
        assert!(BillingInfo::default().auto_renew);
        billing.auto_renew = true;
        assert_eq!(
            compute_next_renewal(&billing, Local::now().date_naive()).1,
            Some(0)
        );
    }

    #[test]
    fn weekly_quota_about_to_reset_beats_a_distant_banked_reset() {
        let store = PersistedStore {
            accounts: vec![
                account("fresh-with-banked", 90.0, 6 * 24, &[200, 200, 200]),
                account("resets-in-30h", 40.0, 30, &[]),
            ],
            ..PersistedStore::default()
        };
        let dash = build_dashboard(&store, NewsSnapshot::default(), "ko");
        let first = &dash.recommendations[0];
        assert_eq!(first.account_id, "resets-in-30h");
        assert!(
            first.reasons.iter().any(|r| r.contains("증발 임박")),
            "{:?}",
            first.reasons
        );
    }
}
