//! "Usage limit reached" errors from Claude Code and Codex, and when the limit resets.
//!
//! Seen in the wild:
//! - Claude: `Claude AI usage limit reached|1764432000` (epoch seconds), or
//!   `5-hour limit reached ∙ resets 3pm`, `You've hit your limit · resets 3pm (Asia/Seoul)`
//! - Codex: `You've hit your usage limit. … try again in 2 days 3 hours 5 minutes.`,
//!   `… Try again at 3:05 PM.`

use chrono::{DateTime, Duration, FixedOffset, Local, NaiveTime, TimeZone, Utc};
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
        r"(?i)(?:resets?|try again at)\s+(?:at\s+)?(\d{1,2})(?::(\d{2}))?\s*(am|pm)?(?:\s*\(([^)]+)\))?",
    )
    .captures(text)
    {
        let mut hour: u32 = c[1].parse().ok()?;
        let minute: u32 = c.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        if let Some(period) = c.get(3) {
            if period.as_str().eq_ignore_ascii_case("pm") && hour < 12 {hour += 12;}
            if period.as_str().eq_ignore_ascii_case("am") && hour == 12 {hour = 0;}
        }
        let time = NaiveTime::from_hms_opt(hour, minute, 0)?;
        if let Some(zone) = c.get(4) {
            return Some(named_reset(zone.as_str().trim(), time, now));
        }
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

// Resolve wall times against both offsets around a clock change. Round-tripping
// rejects nonexistent spring times and keeps both occurrences of a repeated hour.
fn named_reset(zone: &str, time: NaiveTime, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if zone.len() > 128
        || !zone.split('/').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
        })
    {
        return None;
    }
    let current = zone_offset(zone, now)?;
    let later = zone_offset(zone, now.checked_add_signed(Duration::days(2))?)?;
    let date = now.with_timezone(&current).date_naive();
    for days in 0..=2 {
        let wall = date
            .checked_add_signed(Duration::days(days))?
            .and_time(time);
        let mut next = None;
        for offset in [current, later] {
            let at = offset
                .from_local_datetime(&wall)
                .single()?
                .with_timezone(&Utc);
            if at > now && zone_offset(zone, at)? == offset {
                next = Some(next.map_or(at, |earlier: DateTime<Utc>| earlier.min(at)));
                if current == later {
                    break;
                }
            }
        }
        if next.is_some() {
            return next;
        }
    }
    None
}

// macOS and Windows ship the ICU calendar API with the operating system.
#[cfg(any(target_os = "macos", windows))]
fn zone_offset(zone: &str, at: DateTime<Utc>) -> Option<FixedOffset> {
    use std::ffi::{c_char, c_void};
    #[cfg_attr(target_os = "macos", link(name = "icucore"))]
    #[cfg_attr(windows, link(name = "icu"))]
    unsafe extern "C" {
        fn ucal_getCanonicalTimeZoneID(
            id: *const u16,
            len: i32,
            result: *mut u16,
            capacity: i32,
            is_system: *mut i8,
            error: *mut i32,
        ) -> i32;
        fn ucal_open(
            id: *const u16,
            len: i32,
            locale: *const c_char,
            kind: i32,
            error: *mut i32,
        ) -> *mut c_void;
        fn ucal_setMillis(calendar: *mut c_void, millis: f64, error: *mut i32);
        fn ucal_get(calendar: *const c_void, field: i32, error: *mut i32) -> i32;
        fn ucal_close(calendar: *mut c_void);
    }
    let id: Vec<u16> = zone.encode_utf16().collect();
    let len = i32::try_from(id.len()).ok()?;
    let (mut canonical, mut known, mut error) = ([0u16; 128], 0, 0);
    const ZONE_OFFSET: i32 = 15;
    const DST_OFFSET: i32 = 16;
    // SAFETY: the ICU buffers have the indicated lengths. The calendar is used
    // only after a successful open and is closed once after the final read.
    unsafe {
        ucal_getCanonicalTimeZoneID(
            id.as_ptr(),
            len,
            canonical.as_mut_ptr(),
            canonical.len() as i32,
            &mut known,
            &mut error,
        );
        if error > 0 || known == 0 {
            return None;
        }
        let cal = ucal_open(id.as_ptr(), len, c"en_US".as_ptr(), 1, &mut error);
        if cal.is_null() {
            return None;
        }
        ucal_setMillis(cal, at.timestamp_millis() as f64, &mut error);
        let raw = ucal_get(cal, ZONE_OFFSET, &mut error);
        let dst = ucal_get(cal, DST_OFFSET, &mut error);
        ucal_close(cal);
        if error > 0 {
            return None;
        }
        FixedOffset::east_opt(raw.checked_add(dst)? / 1000)
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn zone_offset(zone: &str, at: DateTime<Utc>) -> Option<FixedOffset> {
    // The TZ directory check excludes unknown names (date silently uses UTC).
    // The override belongs to this one child, never to the server process.
    if !std::path::Path::new("/usr/share/zoneinfo")
        .join(zone)
        .is_file()
    {
        return None;
    }
    let result = std::process::Command::new("/bin/date")
        .env("TZ", zone)
        .args(["-d", &format!("@{}", at.timestamp()), "+%z"])
        .output()
        .ok()?;
    if !result.status.success() {
        return None;
    }
    std::str::from_utf8(&result.stdout)
        .ok()?
        .trim()
        .parse()
        .ok()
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
                &Utc,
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
    fn named_zone_handles_dst_and_unknown_names() {
        let message = "Usage limit reached, resets 1:30am (America/New_York)";
        let now = utc("2026-11-01T05:45:00Z");
        assert_eq!(
            limit_reset_in(&Utc, message, now),
            Some(Some(utc("2026-11-01T06:30:00Z")))
        );
        assert_eq!(
            limit_reset_in(&Utc, "Usage limit reached, resets 3pm (Unknown/City)", now),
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
