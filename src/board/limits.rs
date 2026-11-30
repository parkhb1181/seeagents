//! "Usage limit reached" errors from Claude Code and Codex, and when the limit resets.
//!
//! Seen in the wild:
//! - Claude: `Claude AI usage limit reached|1764432000` (epoch seconds), or
//!   `5-hour limit reached ∙ resets 3pm`, `You've hit your limit · resets 3pm (Asia/Seoul)`
//! - Codex: `You've hit your usage limit. … try again in 2 days 3 hours 5 minutes.`,
//!   `… Try again at 3:05 PM.`

use chrono::{DateTime, Duration, Local, NaiveTime, TimeZone, Utc};
use regex::Regex;
use std::sync::OnceLock;

/// `Some(reset)` when `text` says a usage limit stopped the agent (`reset` when known).
pub fn limit_reset(text: &str, now: DateTime<Utc>) -> Option<Option<DateTime<Utc>>> {
    limit_reset_in(&Local, text, now)
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

pub fn limit_reset_in<Tz: TimeZone>(
    tz: &Tz,
    text: &str,
    now: DateTime<Utc>,
) -> Option<Option<DateTime<Utc>>> {
    static IS_LIMIT: OnceLock<Regex> = OnceLock::new();
    static EPOCH: OnceLock<Regex> = OnceLock::new();
    static AT_TIME: OnceLock<Regex> = OnceLock::new();
    static IN_DUR: OnceLock<Regex> = OnceLock::new();
    let lower = text.to_lowercase();
    if !re(
        &IS_LIMIT,
        r"usage limit|limit reached|hit your (usage )?limit|out of (extra )?usage",
    )
    .is_match(&lower)
    {
        return None;
    }
    if let Some(c) = re(&EPOCH, r"limit reached\|(\d{10})").captures(&lower) {
        return Some(
            c[1].parse::<i64>()
                .ok()
                .and_then(|s| Utc.timestamp_opt(s, 0).single()),
        );
    }
    if let Some(c) = re(&IN_DUR, r"try again in\s+(?:(\d+)\s*days?)?[\s,]*(?:(\d+)\s*hours?)?[\s,]*(?:(\d+)\s*min(?:ute)?s?)?").captures(&lower) {
        // Capped (no limit lasts longer than a month) so odd numbers can never overflow.
        let n = |i: usize, cap: i64| {
            c.get(i)
                .and_then(|m| m.as_str().parse::<i64>().ok())
                .unwrap_or(0)
                .min(cap)
        };
        let total = Duration::days(n(1, 31)) + Duration::hours(n(2, 24 * 31)) + Duration::minutes(n(3, 60 * 24 * 31));
        if total > Duration::zero() {
            return Some(now.checked_add_signed(total));
        }
    }
    if let Some(c) = re(
        &AT_TIME,
        r"(?:resets?|try again at)\s+(?:at\s+)?(\d{1,2})(?::(\d{2}))?\s*(am|pm)?",
    )
    .captures(&lower)
    {
        let mut hour: u32 = c[1].parse().ok()?;
        let minute: u32 = c.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        match c.get(3).map(|m| m.as_str()) {
            Some("pm") if hour < 12 => hour += 12,
            Some("am") if hour == 12 => hour = 0,
            _ => {}
        }
        let time = NaiveTime::from_hms_opt(hour, minute, 0)?;
        let local_now = now.with_timezone(tz);
        for days in 0..=1 {
            let date = local_now.date_naive() + Duration::days(days);
            if let Some(at) = tz.from_local_datetime(&date.and_time(time)).earliest() {
                let at = at.with_timezone(&Utc);
                if at > now {
                    return Some(Some(at));
                }
            }
        }
    }
    Some(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn reads_the_reset_from_each_wording() {
        let seoul = FixedOffset::east_opt(9 * 3600).unwrap();
        let now = utc("2026-11-30T05:00:00Z"); // 14:00 in Seoul
        assert_eq!(
            limit_reset_in(&seoul, "Claude AI usage limit reached|1764432000", now),
            Some(Utc.timestamp_opt(1_764_432_000, 0).single())
        );
        assert_eq!(
            limit_reset_in(&seoul, "5-hour limit reached ∙ resets 3pm", now),
            Some(Some(utc("2026-11-30T06:00:00Z"))),
            "15:00 Seoul today"
        );
        assert_eq!(
            limit_reset_in(
                &seoul,
                "You've hit your limit · resets 1:30pm (Asia/Seoul)",
                now
            ),
            Some(Some(utc("2026-12-01T04:30:00Z"))),
            "13:30 has passed: tomorrow"
        );
        assert_eq!(
            limit_reset_in(
                &seoul,
                "You've hit your usage limit. Upgrade to Pro, or try again in 2 days 3 hours 5 minutes.",
                now
            ),
            Some(Some(
                now + Duration::days(2) + Duration::hours(3) + Duration::minutes(5)
            ))
        );
        assert_eq!(
            limit_reset_in(
                &seoul,
                "You've hit your usage limit. Try again at 11:05 PM.",
                now
            ),
            Some(Some(utc("2026-11-30T14:05:00Z")))
        );
        assert_eq!(
            limit_reset_in(&seoul, "Usage limit reached for this model.", now),
            Some(None)
        );
    }

    #[test]
    fn absurd_numbers_do_not_panic() {
        let now = Utc::now();
        let r = limit_reset(
            "usage limit reached, try again in 999999999999999 days 99999999999 hours",
            now,
        );
        assert!(matches!(r, Some(Some(t)) if t <= now + Duration::days(32 + 31)));
    }

    #[test]
    fn other_errors_are_not_limits() {
        let now = Utc::now();
        assert_eq!(limit_reset("API Error: 529 Overloaded", now), None);
        assert_eq!(
            limit_reset("stream disconnected before completion", now),
            None
        );
        assert_eq!(limit_reset("Rate limited, retrying", now), None);
    }
}
