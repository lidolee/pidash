//! Times of day in the settings ("HH:MM").

use chrono::{DateTime, LocalResult, NaiveDate, TimeDelta, TimeZone};
use chrono_tz::Tz;

/// Builds HH:MM on a date in local time.
///
/// - Normal time: unambiguous.
/// - Repeated hour (autumn change): the first one (daylight saving time).
/// - Gap (spring change, e.g. 02:30 on March 29): the time does not exist; move one hour ahead (to
///   03:30), as cron systems do, instead of dropping the event.
pub fn at_hhmm(date: NaiveDate, tz: Tz, hhmm: &str) -> Option<DateTime<Tz>> {
    let (h, m) = hhmm.split_once(':')?;
    let h: u32 = h.trim().parse().ok()?;
    let m: u32 = m.trim().parse().ok()?;
    let naive = date.and_hms_opt(h, m, 0)?;
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(t) => Some(t),
        LocalResult::Ambiguous(first, _) => Some(first),
        LocalResult::None => {
            let shifted = naive.checked_add_signed(TimeDelta::hours(1))?;
            tz.from_local_datetime(&shifted).earliest()
        }
    }
}

/// Checks only the "HH:MM" format (hour 0..=23, minute 0..=59). Used for a SINGLE warning when
/// settings are loaded or saved; logging where the time is used, every
/// 2 s, would flood the journal, which lives in RAM.
pub fn hhmm_valid(hhmm: &str) -> bool {
    let Some((h, m)) = hhmm.split_once(':') else {
        return false;
    };
    matches!(
        (h.trim().parse::<u32>(), m.trim().parse::<u32>()),
        (Ok(h), Ok(m)) if h < 24 && m < 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Offset, Timelike};

    const TZ: Tz = chrono_tz::Europe::Zurich;
    const BERLIN: Tz = chrono_tz::Europe::Berlin;

    #[test]
    fn at_hhmm_parses() {
        let d = NaiveDate::from_ymd_opt(2026, 10, 2).unwrap();
        let t = at_hhmm(d, TZ, "06:00").unwrap();
        assert_eq!(t.hour(), 6);
        assert_eq!(t.minute(), 0);
    }

    #[test]
    fn at_hhmm_rejects_invalid_input() {
        let d = NaiveDate::from_ymd_opt(2026, 10, 2).unwrap();
        assert!(at_hhmm(d, TZ, "25:00").is_none()); // hour outside 0..=23
        assert!(at_hhmm(d, TZ, "06").is_none()); // no colon
        assert!(at_hhmm(d, TZ, "ab:cd").is_none()); // not a number
    }

    /// 02:30 does not exist on 2026-03-29 in Berlin (02:00 -> 03:00). The event moves to 03:30
    /// (CEST) instead of being dropped.
    #[test]
    fn at_hhmm_in_the_dst_gap_moves_one_hour_ahead() {
        let d = NaiveDate::from_ymd_opt(2026, 3, 29).unwrap();
        let t = at_hhmm(d, BERLIN, "02:30").expect("gap is resolved");
        assert_eq!((t.hour(), t.minute()), (3, 30));
        assert_eq!(t.offset().fix().local_minus_utc(), 2 * 3600); // CEST

        // Right before and after the gap nothing changes.
        let before = at_hhmm(d, BERLIN, "01:59").unwrap();
        assert_eq!((before.hour(), before.minute()), (1, 59));
        assert_eq!(before.offset().fix().local_minus_utc(), 3600);
        let after = at_hhmm(d, BERLIN, "03:00").unwrap();
        assert_eq!((after.hour(), after.minute()), (3, 0));
    }

    /// 02:30 on 2026-10-25 exists twice; the first one (CEST) wins.
    #[test]
    fn at_hhmm_in_the_repeated_hour_takes_the_first() {
        let d = NaiveDate::from_ymd_opt(2026, 10, 25).unwrap();
        let t = at_hhmm(d, BERLIN, "02:30").unwrap();
        assert_eq!((t.hour(), t.minute()), (2, 30));
        assert_eq!(t.offset().fix().local_minus_utc(), 2 * 3600);
    }

    #[test]
    fn hhmm_valid_checks_the_format() {
        assert!(hhmm_valid("06:00"));
        assert!(hhmm_valid("23:59"));
        assert!(hhmm_valid("00:00"));
        assert!(hhmm_valid(" 6 : 5 ")); // trimmed
        assert!(!hhmm_valid("24:00")); // hour out of range
        assert!(!hhmm_valid("12:60")); // minute out of range
        assert!(!hhmm_valid("12")); // no colon
        assert!(!hhmm_valid("ab:cd")); // not a number
        assert!(!hhmm_valid("")); // empty
    }
}
