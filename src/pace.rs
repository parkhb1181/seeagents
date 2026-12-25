//! Burn pace per quota window: how fast a 5-hour or weekly limit is being used, when
//! it would run out at that pace, and the readings behind it (for a small chart).
//!
//! Two estimates, the better one wins:
//! - `recent`: the slope between readings this process took during the current window
//!   (the last hour for a 5-hour window, the last day for a weekly one);
//! - `window`: the share used since the window began, divided by the time since then.
//!
//! Readings live in memory only (one per account sync, at most [`MAX_SAMPLES`] per
//! window), so after a restart the `window` estimate is used until new syncs arrive.

use crate::models::{AccountRecord, QuotaWindow};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

const MAX_SAMPLES: usize = 240;
/// Below this many % per hour a window counts as not being used.
const IDLE_PCT_PER_HOUR: f64 = 0.05;

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct PaceSample {
    pub at: DateTime<Utc>,
    /// % left at that time.
    pub remaining: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WindowPace {
    pub window_id: String,
    pub label: String,
    /// `five` (5-hour), `week` (7-day) or `other` (any other timed limit).
    pub kind: &'static str,
    pub remaining_percent: f64,
    pub window_seconds: u64,
    pub started_at: DateTime<Utc>,
    pub resets_at: DateTime<Utc>,
    /// % of the limit used per hour at the current pace (`None`: too early to tell).
    pub pct_per_hour: Option<f64>,
    /// % per hour that would use exactly what is left by the reset.
    pub even_pct_per_hour: f64,
    /// When it reaches 0% at this pace; only set when that is before the reset.
    pub empty_at: Option<DateTime<Utc>>,
    /// `empty` | `fast` (runs out before the reset) | `on_track` | `slow` (much left
    /// unused at the reset) | `idle` | `unknown`
    pub status: &'static str,
    /// `recent` (readings of this window) or `window` (average since it began).
    pub basis: &'static str,
    /// Readings in this window, oldest first.
    pub samples: Vec<PaceSample>,
}

type SampleMap = HashMap<String, Vec<PaceSample>>;
static SAMPLES: LazyLock<Mutex<SampleMap>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn key(account_id: &str, window_id: &str) -> String {
    format!("{account_id}\u{1f}{window_id}")
}

fn kind_of(w: &QuotaWindow) -> &'static str {
    match w.window_seconds {
        Some(18_000) => "five",
        Some(604_800) => "week",
        _ => "other",
    }
}

/// Record the account's current readings (once per sync: keyed by its sync time).
pub fn observe(acc: &AccountRecord) {
    let Some(at) = acc.last_synced_at else { return };
    if acc.last_error.is_some() {
        return;
    }
    let Ok(mut map) = SAMPLES.lock() else { return };
    for w in &acc.windows {
        let (Some(rem), Some(secs), Some(reset)) =
            (w.remaining_percent, w.window_seconds, w.resets_at)
        else {
            continue;
        };
        if !rem.is_finite() || secs == 0 {
            continue;
        }
        let Some(started) = i64::try_from(secs)
            .ok()
            .and_then(Duration::try_seconds)
            .and_then(|d| reset.checked_sub_signed(d))
        else {
            continue;
        };
        let list = map.entry(key(&acc.id, &w.id)).or_default();
        // A new window: the readings of the previous one no longer apply.
        list.retain(|s| s.at >= started);
        if list.last().is_some_and(|s| s.at >= at) || at < started || at >= reset {
            continue;
        }
        list.push(PaceSample { at, remaining: rem });
        if list.len() > MAX_SAMPLES {
            // Thin the older half, keep the recent readings dense.
            let half = list.len() / 2;
            let mut i = 0;
            list.retain(|_| {
                i += 1;
                i > half || i % 2 == 0
            });
        }
    }
    if map.len() > 2_000 {
        map.clear();
    }
}

fn samples_of(account_id: &str, window_id: &str) -> Vec<PaceSample> {
    SAMPLES
        .lock()
        .ok()
        .and_then(|m| m.get(&key(account_id, window_id)).cloned())
        .unwrap_or_default()
}

/// Paces of every timed window of the account, with the readings recorded so far.
pub fn paces(acc: &AccountRecord, now: DateTime<Utc>) -> Vec<WindowPace> {
    acc.windows
        .iter()
        .filter_map(|w| {
            if w.resets_at.is_some_and(|r| r <= now) || acc.last_error.is_some() {
                return None;
            }
            compute(
                w,
                &samples_of(&acc.id, &w.id),
                acc.last_synced_at.unwrap_or(now).min(now),
            )
        })
        .collect()
}

/// Pace of one window from its current reading and earlier `samples` (any order).
pub fn compute(w: &QuotaWindow, samples: &[PaceSample], now: DateTime<Utc>) -> Option<WindowPace> {
    let remaining = w
        .remaining_percent
        .filter(|p| p.is_finite())?
        .clamp(0.0, 100.0);
    let secs = w.window_seconds.filter(|s| *s > 0)?;
    let reset = w.resets_at?;
    let started = reset.checked_sub_signed(Duration::try_seconds(i64::try_from(secs).ok()?)?)?;
    let kind = kind_of(w);
    let hours_left = ((reset - now).num_seconds() as f64 / 3600.0).max(0.0);
    let elapsed_h =
        ((now - started).num_seconds() as f64 / 3600.0).clamp(0.0, secs as f64 / 3600.0);

    let mut in_window: Vec<PaceSample> = samples
        .iter()
        .copied()
        .filter(|s| s.at >= started && s.at <= now)
        .collect();
    in_window.sort_by_key(|s| s.at);

    // Preserve the standard windows and scale the sample horizon for other durations.
    let (look_back, min_span) = if kind == "five" {
        (Duration::hours(1), Duration::minutes(15))
    } else if kind == "week" {
        (Duration::hours(24), Duration::hours(2))
    } else {
        let horizon = (secs / 5).clamp(1, 86_400) as i64;
        (
            Duration::seconds(horizon),
            Duration::seconds((horizon / 4).max(1)),
        )
    };
    let recent: Vec<&PaceSample> = in_window
        .iter()
        .filter(|s| s.at >= now - look_back)
        .collect();
    let recent_rate = match (recent.first(), recent.last()) {
        (Some(a), Some(b)) if b.at - a.at >= min_span => {
            let hours = (b.at - a.at).num_seconds() as f64 / 3600.0;
            Some(((a.remaining - b.remaining) / hours).max(0.0))
        }
        _ => None,
    };
    // Since the window began: too noisy in its first minutes.
    let window_rate = (elapsed_h >= 5.0 / 60.0).then_some((100.0 - remaining) / elapsed_h);
    let (pct_per_hour, basis) = match (recent_rate, window_rate) {
        (Some(r), _) => (Some(r), "recent"),
        (None, Some(r)) => (Some(r), "window"),
        _ => (None, "window"),
    };

    let even = if hours_left > 0.0 {
        remaining / hours_left
    } else {
        0.0
    };
    let empty_at = pct_per_hour
        .filter(|r| *r > IDLE_PCT_PER_HOUR && remaining > 0.5)
        .map(|r| now + Duration::seconds((remaining / r * 3600.0) as i64))
        .filter(|at| *at < reset);
    let status = if remaining <= 0.5 {
        "empty"
    } else if empty_at.is_some() {
        "fast"
    } else {
        match pct_per_hour {
            None => "unknown",
            Some(r) if r <= IDLE_PCT_PER_HOUR => "idle",
            // Less than half of what is left would be used by the reset.
            Some(r) if r * hours_left < remaining * 0.5 => "slow",
            Some(_) => "on_track",
        }
    };
    let round = |v: f64| (v * 100.0).round() / 100.0;
    Some(WindowPace {
        window_id: w.id.clone(),
        label: w.label.clone(),
        kind,
        remaining_percent: round(remaining),
        window_seconds: secs,
        started_at: started,
        resets_at: reset,
        pct_per_hour: pct_per_hour.map(round),
        even_pct_per_hour: round(even),
        empty_at,
        status,
        basis,
        samples: in_window,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(secs: u64, left: f64, reset_in_h: f64, now: DateTime<Utc>) -> QuotaWindow {
        QuotaWindow {
            id: "w".into(),
            label: "Session (5h)".into(),
            remaining_percent: Some(left),
            used_percent: Some(100.0 - left),
            window_seconds: Some(secs),
            resets_at: Some(now + Duration::seconds((reset_in_h * 3600.0) as i64)),
            extra_note: None,
        }
    }

    #[test]
    fn other_durations_keep_their_own_kind() {
        for secs in [3600, 30 * 86400] {
            assert_eq!(kind_of(&win(secs, 50.0, 0.5, Utc::now())), "other");
        }
    }

    #[test]
    fn average_since_the_window_began_predicts_running_out() {
        let now = Utc::now();
        // 5h window, 1h left: 4h elapsed, 80% used → 20%/h, 20% left → empty in 1h... at
        // the reset itself, so not before it.
        let p = compute(&win(18000, 20.0, 1.0, now), &[], now).unwrap();
        assert_eq!(p.kind, "five");
        assert_eq!(p.basis, "window");
        assert_eq!(p.pct_per_hour, Some(20.0));
        assert!(p.empty_at.is_none());
        // 2h elapsed, 60% used → 30%/h: 40% left lasts 80 minutes, the reset is in 3h.
        let p = compute(&win(18000, 40.0, 3.0, now), &[], now).unwrap();
        assert_eq!(p.status, "fast");
        let mins = (p.empty_at.unwrap() - now).num_minutes();
        assert!((79..=80).contains(&mins), "{mins}");
    }

    #[test]
    fn recent_readings_win_over_the_window_average() {
        let now = Utc::now();
        let w = win(7 * 86400, 70.0, 3.0 * 24.0, now);
        let samples = [
            PaceSample {
                at: now - Duration::hours(10),
                remaining: 70.0,
            },
            PaceSample {
                at: now - Duration::hours(3),
                remaining: 70.0,
            },
        ];
        let p = compute(&w, &samples, now).unwrap();
        assert_eq!((p.kind, p.basis, p.status), ("week", "recent", "idle"));
        assert_eq!(p.samples.len(), 2);
        // Used 10% in the last 5 hours: 2%/h, 70% lasts 35h < 72h.
        let samples = [
            PaceSample {
                at: now - Duration::hours(5),
                remaining: 80.0,
            },
            PaceSample {
                at: now,
                remaining: 70.0,
            },
        ];
        let p = compute(&w, &samples, now).unwrap();
        assert_eq!((p.pct_per_hour, p.status), (Some(2.0), "fast"));
    }

    #[test]
    fn slow_use_and_used_up_windows() {
        let now = Utc::now();
        // Weekly, 4 days in, 10% used: 2.5%/day ≈ 0.1%/h; 72h × 0.104 = 7.5% of 90%.
        let p = compute(&win(7 * 86400, 90.0, 72.0, now), &[], now).unwrap();
        assert_eq!(p.status, "slow");
        let p = compute(&win(18000, 0.0, 1.0, now), &[], now).unwrap();
        assert_eq!(p.status, "empty");
        assert!(p.empty_at.is_none());
        // No window length: no pace.
        let mut w = win(18000, 50.0, 1.0, now);
        w.window_seconds = None;
        assert!(compute(&w, &[], now).is_none());
    }

    #[test]
    fn readings_of_a_previous_window_are_dropped() {
        let now = Utc::now();
        let mut acc: AccountRecord = serde_json::from_value(serde_json::json!({
            "id": "pace-test", "provider": "claude", "source": "manual", "label": "x",
            "email": null, "plan": null, "native_app_note": null, "enabled": true,
            "last_synced_at": (now - Duration::hours(6)).to_rfc3339(), "last_error": null,
        }))
        .unwrap();
        acc.windows = vec![win(18000, 30.0, -1.5, now)];
        observe(&acc);
        assert_eq!(samples_of("pace-test", "w").len(), 1);
        acc.last_synced_at = Some(now);
        acc.windows = vec![win(18000, 90.0, 4.0, now)];
        observe(&acc);
        observe(&acc); // the same sync twice counts once
        let s = samples_of("pace-test", "w");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].remaining, 90.0);
    }
}
