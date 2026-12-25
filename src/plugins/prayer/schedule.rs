//! When something plays: calls to prayer, Friday events and the next prayer for display.
//!
//! The time is a parameter (`*_at(settings, now)`), so DST changes, midnight and "after Isha" can
//! be tested deterministically.
//!
//! All time arithmetic is `checked`: even absurd settings can at most drop an event, never end the
//! audio thread.

use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, Utc, Weekday};
use chrono_tz::Tz;

use super::times::{self, Computed};
use crate::announce::{Announcement, Follower, Sound};
use crate::clock::{Clock, SystemClock};
use crate::config::Settings;
use crate::hhmm::at_hhmm;
use crate::AppState;

#[derive(Clone)]
struct Event {
    time: DateTime<Tz>,
    audio: &'static str,
    label: String,
}

const fn sound(file: &'static str, substitute: Option<&'static str>) -> Sound {
    Sound { file, substitute }
}

/// The Fajr adhan is right only for Fajr (it has its own wording), so it never replaces the regular
/// one; Friday morning and salawat have no sensible substitute.
pub const SOUNDS: &[Sound] = &[
    sound("adhan.mp3", None),
    sound("adhan_fajr.mp3", Some("adhan.mp3")),
    sound("friday_morning.mp3", None),
    sound("salawat.mp3", None),
];

/// Follows each daily adhan, but not the Friday morning sound.
const SALAWAT: Follower = Follower {
    file: "salawat.mp3",
    label: crate::announce::SALAWAT,
};

/// `base` + `minutes` without ever panicking: `None` if the minutes do not fit into a `TimeDelta`
/// or the sum exceeds the date range.
fn checked_after(base: DateTime<Tz>, minutes: i64) -> Option<DateTime<Tz>> {
    base.checked_add_signed(TimeDelta::try_minutes(minutes)?)
}

/// Label of the Friday morning sound (not a call to prayer).
const FRIDAY_MORNING: &str = crate::announce::FRIDAY_MORNING[0];

/// All sound events of a calendar day (without sunrise).
fn events_for_date(date: NaiveDate, s: &Settings, tz: Tz, c: &Computed) -> Vec<Event> {
    let mut out = Vec::new();
    let mut push = |on: bool, time: DateTime<Tz>, audio: &'static str, label: &str| {
        if on {
            out.push(Event {
                time,
                audio,
                label: label.to_string(),
            });
        }
    };

    push(s.enable_fajr, c.fajr, "adhan_fajr.mp3", "Fajr");
    push(s.enable_dhuhr, c.dhuhr, "adhan.mp3", "Dhuhr");
    push(s.enable_asr, c.asr, "adhan.mp3", "Asr");
    push(s.enable_maghrib, c.maghrib, "adhan.mp3", "Maghrib");
    push(s.enable_isha, c.isha, "adhan.mp3", "Isha");

    if date.weekday() == Weekday::Fri {
        if let Some(t) = at_hhmm(date, tz, &s.friday_morning_time) {
            push(
                s.enable_friday_morning,
                t,
                "friday_morning.mp3",
                FRIDAY_MORNING,
            );
        }
        // "Friday after Dhuhr" is not a sound event: at that time `friday` switches the music
        // source to the playlist `friday_after_dhuhr_playlist`.
    }

    out
}

/// Times (UTC epoch, yesterday/today/tomorrow) at which "Friday after Dhuhr" switches the music
/// source to the Friday playlist. Empty if it is turned off, no playlist is set or the time is
/// invalid.
pub fn friday_playlist_epochs_at(s: &Settings, now: DateTime<Utc>) -> Vec<i64> {
    if !s.enable_friday_after_dhuhr || s.friday_after_dhuhr_playlist.trim().is_empty() {
        return Vec::new();
    }
    let tz = s.tz();
    let today = now.with_timezone(&tz).date_naive();
    let mut out = Vec::new();
    for d in [
        today.pred_opt().unwrap_or(today),
        today,
        today.succ_opt().unwrap_or(today),
    ] {
        if d.weekday() != Weekday::Fri {
            continue;
        }
        let Some(c) = times::compute_for_settings(d, s) else {
            continue;
        };
        if let Some(after) = checked_after(c.dhuhr, s.friday_after_dhuhr_minutes) {
            out.push(after.with_timezone(&Utc).timestamp());
        }
    }
    out
}

/// Sound events yesterday, today and tomorrow. "Today" is the calendar day of `now` in the time zone from
/// the settings.
pub fn audio_events_at(s: &Settings, now: DateTime<Utc>) -> Vec<Announcement> {
    let tz = s.tz();
    let today = now.with_timezone(&tz).date_naive();
    let mut out = Vec::new();
    let days = [
        today.pred_opt().unwrap_or(today),
        today,
        today.succ_opt().unwrap_or(today),
    ];
    for d in days {
        // No times computable (midnight sun or polar night): this day has no events, the others are
        // unaffected.
        let Some(c) = times::compute_for_settings(d, s) else {
            continue;
        };
        for e in events_for_date(d, s, tz, &c) {
            let daily = e.audio != "friday_morning.mp3";
            out.push(Announcement {
                epoch: e.time.with_timezone(&Utc).timestamp(),
                file: e.audio,
                label: e.label,
                then: (daily && s.enable_salawat).then_some(SALAWAT),
            });
        }
    }
    out.sort_by_key(|e| e.epoch);
    out
}

/// View for the web UI: today's times, next prayer, seconds left.
pub struct TodayView {
    pub date: NaiveDate,
    /// `None` if no times can be computed for today (midnight sun or polar night).
    pub times: Option<Computed>,
    pub next_label: Option<String>,
    pub next_time: Option<DateTime<Tz>>,
    /// `false` only if the clock cannot be trusted and therefore nothing plays (banner on the
    /// dashboard); "no internet but trustworthy" is `true`.
    pub synced: bool,
}

/// Like [`today_view_with`] with the system clock.
pub fn today_view(s: &Settings) -> TodayView {
    today_view_with(s, &SystemClock)
}

/// View of the day at the time of the given [`Clock`].
pub fn today_view_with(s: &Settings, clock: &dyn Clock) -> TodayView {
    today_view_at(s, clock.now_utc())
}

/// View of the day at the time `now`.
pub fn today_view_at(s: &Settings, now: DateTime<Utc>) -> TodayView {
    let tz = s.tz();
    let now = now.with_timezone(&tz);
    let today = now.date_naive();
    let times = times::compute_for_settings(today, s);

    // Next of the five prayers, for display only. In summer, yesterday's Maghrib and Isha can be
    // after midnight.
    let yesterday = today.pred_opt().unwrap_or(today);
    let tomorrow = today.succ_opt().unwrap_or(today);
    let days = [
        times::compute_for_settings(yesterday, s),
        times,
        times::compute_for_settings(tomorrow, s),
    ];
    let next = days
        .iter()
        .flatten()
        .flat_map(|t| {
            [
                ("Fajr", t.fajr),
                ("Dhuhr", t.dhuhr),
                ("Asr", t.asr),
                ("Maghrib", t.maghrib),
                ("Isha", t.isha),
            ]
        })
        .filter(|(_, t)| *t > now)
        .min_by_key(|(_, t)| *t);

    TodayView {
        date: today,
        times,
        next_label: next.map(|(l, _)| l.to_string()),
        next_time: next.map(|(_, t)| t),
        synced: crate::clock_trust::clock_state().plays(),
    }
}

/// Why something has to wait while a call plays.
pub const PLAYING: &str = "The call to prayer is playing. Please try again when it has ended.";

/// Prayer audio is in progress, also in the silence between two sounds, or a prayer is closer than
/// `margin` seconds.
pub fn busy_until(state: &AppState, now: DateTime<Utc>, margin: i64) -> Option<String> {
    if state.now_playing.read().announcing() {
        return Some(PLAYING.into());
    }
    prayer_near(&state.settings.read(), now, margin)
}

fn prayer_near(s: &Settings, now: DateTime<Utc>, margin: i64) -> Option<String> {
    // Disabled prayers count too: it stays quiet around the prayer time.
    let all = Settings {
        enable_fajr: true,
        enable_dhuhr: true,
        enable_asr: true,
        enable_maghrib: true,
        enable_isha: true,
        ..s.clone()
    };
    let events = audio_events_at(&all, now);
    let near = |t: i64| events.iter().find(|e| (e.epoch - t).abs() < margin);
    let first = near(now.timestamp())?;
    // If the next event follows right away (Friday morning), the release moves back.
    let mut free = now.timestamp();
    while let Some(e) = near(free) {
        free = e.epoch + margin;
    }
    let tz = s.tz();
    let hhmm = |t: i64| {
        DateTime::from_timestamp(t, 0)
            .map(|d| d.with_timezone(&tz).format("%H:%M").to_string())
            .unwrap_or_default()
    };
    // Round up to full minutes, otherwise the minute named would still be blocked.
    Some(format!(
        "Too close to a prayer ({} at {}). Please try again after {}.",
        first.label,
        hhmm(first.epoch),
        hhmm(free + 59)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Offset, TimeZone, Timelike};

    const TZ: Tz = chrono_tz::Europe::Zurich;
    const BERLIN: Tz = chrono_tz::Europe::Berlin;

    /// Computed with freely chosen (but plausibly ordered) times on the date.
    fn computed(date: NaiveDate) -> Computed {
        let at = |h, m| {
            TZ.with_ymd_and_hms(date.year(), date.month(), date.day(), h, m, 0)
                .unwrap()
        };
        Computed {
            fajr: at(5, 0),
            sunrise: at(7, 0),
            dhuhr: at(12, 0),
            asr: at(15, 0),
            maghrib: at(17, 0),
            isha: at(19, 0),
        }
    }

    #[test]
    fn events_for_date_has_five_prayers_on_weekdays() {
        let s = Settings::default();
        let d = NaiveDate::from_ymd_opt(2026, 11, 2).unwrap(); // Monday
        let c = computed(d);
        let evs = events_for_date(d, &s, TZ, &c);
        let labels: Vec<&str> = evs.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["Fajr", "Dhuhr", "Asr", "Maghrib", "Isha"]);
        // Fajr has its own file, the others use the standard adhan.
        assert_eq!(evs[0].audio, "adhan_fajr.mp3");
        assert!(evs[1..].iter().all(|e| e.audio == "adhan.mp3"));
    }

    #[test]
    fn events_for_date_respects_the_enable_flags() {
        let s = Settings {
            enable_fajr: false,
            enable_dhuhr: false,
            enable_asr: false,
            enable_maghrib: false,
            enable_isha: false,
            ..Settings::default()
        };
        let d = NaiveDate::from_ymd_opt(2026, 11, 2).unwrap(); // Monday, not a Friday
        let evs = events_for_date(d, &s, TZ, &computed(d));
        assert!(evs.is_empty());
    }

    #[test]
    fn events_for_date_on_friday_adds_only_the_morning_sound() {
        let s = Settings::default();
        let d = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap(); // Friday
        let evs = events_for_date(d, &s, TZ, &computed(d));
        assert_eq!(evs.len(), 6); // 5 prayers + Friday morning
        let labels: Vec<&str> = evs.iter().map(|e| e.label.as_str()).collect();
        assert!(labels.contains(&"Friday morning"));
        assert!(
            !labels.contains(&"Friday after Dhuhr"),
            "a playlist, not a sound"
        );
    }

    #[test]
    fn friday_playlist_time_is_dhuhr_plus_minutes_on_fridays_only() {
        let s = Settings {
            friday_after_dhuhr_minutes: 60,
            ..Settings::default()
        };
        // Friday 2026-11-06, 12:00 UTC: today is Friday -> exactly one time.
        let now = chrono::Utc.with_ymd_and_hms(2026, 11, 6, 12, 0, 0).unwrap();
        let eps = friday_playlist_epochs_at(&s, now);
        assert_eq!(eps.len(), 1);
        let d = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
        let dhuhr = times::compute_for_settings(d, &s).unwrap().dhuhr;
        let expect = (dhuhr + TimeDelta::minutes(60))
            .with_timezone(&Utc)
            .timestamp();
        assert_eq!(eps[0], expect);
        // Wednesday: no Friday in yesterday/today/tomorrow.
        let wed = chrono::Utc.with_ymd_and_hms(2026, 11, 4, 12, 0, 0).unwrap();
        assert!(friday_playlist_epochs_at(&s, wed).is_empty());
        // Turned off or without a playlist: nothing.
        let off = Settings {
            enable_friday_after_dhuhr: false,
            ..s.clone()
        };
        assert!(friday_playlist_epochs_at(&off, now).is_empty());
        let none = Settings {
            friday_after_dhuhr_playlist: " ".into(),
            ..s
        };
        assert!(friday_playlist_epochs_at(&none, now).is_empty());
    }

    /// The complete list for a Friday and its neighbours, to the second.
    #[test]
    fn times_files_and_order_are_fixed() {
        let s = Settings {
            latitude: 47.3769,
            longitude: 8.5417,
            timezone: "Europe/Zurich".into(),
            ..Settings::default()
        };
        let now = Utc.with_ymd_and_hms(2026, 11, 6, 12, 0, 0).unwrap();
        let got: Vec<String> = audio_events_at(&s, now)
            .iter()
            .map(|e| format!("{} {} {}", e.epoch, e.file, e.label))
            .collect();
        assert_eq!(
            got,
            [
                "1793853660 adhan_fajr.mp3 Fajr",
                "1793877120 adhan.mp3 Dhuhr",
                "1793886060 adhan.mp3 Asr",
                "1793894700 adhan.mp3 Maghrib",
                "1793900220 adhan.mp3 Isha",
                "1793940120 adhan_fajr.mp3 Fajr",
                "1793941200 friday_morning.mp3 Friday morning",
                "1793963520 adhan.mp3 Dhuhr",
                "1793972340 adhan.mp3 Asr",
                "1793981040 adhan.mp3 Maghrib",
                "1793986560 adhan.mp3 Isha",
                "1794026640 adhan_fajr.mp3 Fajr",
                "1794049980 adhan.mp3 Dhuhr",
                "1794058680 adhan.mp3 Asr",
                "1794067320 adhan.mp3 Maghrib",
                "1794072900 adhan.mp3 Isha",
            ]
        );
    }

    // ---------------- Never panic ----------------

    /// Absurd minute values must not make the time arithmetic panic (that would kill the audio
    /// thread and cause a restart loop).
    #[test]
    fn absurd_friday_minutes_do_not_panic() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap(); // Friday
        for minutes in [
            i64::MAX,
            i64::MIN,
            10_i64.pow(14),
            10_i64.pow(12),
            -10_i64.pow(12),
        ] {
            let s = Settings {
                friday_after_dhuhr_minutes: minutes,
                ..Settings::default()
            };
            let evs = events_for_date(d, &s, TZ, &computed(d));
            assert_eq!(evs.len(), 6, "{minutes}: all sound events stay");
            let now = chrono::Utc.with_ymd_and_hms(2026, 11, 6, 12, 0, 0).unwrap();
            assert!(
                friday_playlist_epochs_at(&s, now).is_empty(),
                "{minutes}: impossible playlist time is dropped"
            );
        }
    }

    /// The whole path with extreme (invalid) values on a Friday: no panic.
    #[test]
    fn audio_events_at_does_not_panic_with_extreme_settings() {
        let s = Settings {
            friday_after_dhuhr_minutes: i64::MAX,
            adj_fajr: i64::MAX,
            adj_isha: i64::MIN,
            adj_dhuhr: 10_i64.pow(15),
            latitude: f64::NAN,
            longitude: 1e9,
            fajr_angle: f64::INFINITY,
            isha_angle: -1e9,
            ..Settings::default()
        };
        let friday = Utc.with_ymd_and_hms(2026, 11, 6, 10, 0, 0).unwrap();
        let _ = audio_events_at(&s, friday);
        let _ = today_view_at(&s, friday);
    }

    // ---------------- Injected time ----------------

    fn berlin_settings() -> Settings {
        Settings {
            latitude: 52.52,
            longitude: 13.405,
            timezone: "Europe/Berlin".into(),
            ..Settings::default()
        }
    }

    fn local_hour(e: &Announcement) -> (u32, i32) {
        let t = Utc
            .timestamp_opt(e.epoch, 0)
            .unwrap()
            .with_timezone(&BERLIN);
        (t.hour(), t.offset().fix().local_minus_utc() / 3600)
    }

    /// Spring change: yesterday (Sat Mar 28) CET, today (Sun Mar 29) CEST. The wall clock time
    /// jumps along, the epochs stay monotonic, and there are no duplicate or missing events.
    #[test]
    fn audio_events_at_dst_spring() {
        let s = berlin_settings();
        // Sun 2026-03-29 12:00 CEST = 10:00 UTC.
        let now = Utc.with_ymd_and_hms(2026, 3, 29, 10, 0, 0).unwrap();
        let evs = audio_events_at(&s, now);
        // Sat, Sun, Mon: 5 prayers each, no Friday in the window.
        assert_eq!(evs.len(), 15);
        assert!(evs.windows(2).all(|w| w[0].epoch < w[1].epoch));
        // Dhuhr on Sat Mar 28 (CET) vs. Sun Mar 29 (CEST): same solar time, different clock.
        let dhuhr: Vec<_> = evs.iter().filter(|e| e.label == "Dhuhr").collect();
        let (h_sat, off_sat) = local_hour(dhuhr[0]);
        let (h_sun, off_sun) = local_hour(dhuhr[1]);
        assert_eq!((off_sat, off_sun), (1, 2));
        assert_eq!(h_sun, h_sat + 1, "wall clock jumps one hour ahead");
        // The two Dhuhrs are 24 h apart minus ~1 min of solar movement, NOT 23 h (that would be a
        // DST error in the epoch).
        let delta = dhuhr[1].epoch - dhuhr[0].epoch;
        assert!((delta - 86_400).abs() < 120, "delta {delta}s");
    }

    /// Autumn change on 2026-10-25 (03:00 CEST -> 02:00 CET).
    #[test]
    fn audio_events_at_dst_autumn() {
        let s = berlin_settings();
        let now = Utc.with_ymd_and_hms(2026, 10, 25, 10, 0, 0).unwrap();
        let evs = audio_events_at(&s, now);
        assert_eq!(evs.len(), 15);
        assert!(evs.windows(2).all(|w| w[0].epoch < w[1].epoch));
        let dhuhr: Vec<_> = evs.iter().filter(|e| e.label == "Dhuhr").collect();
        let (h_sat, off_sat) = local_hour(dhuhr[0]);
        let (h_sun, off_sun) = local_hour(dhuhr[1]);
        assert_eq!((off_sat, off_sun), (2, 1));
        assert_eq!(h_sun, h_sat - 1, "wall clock jumps one hour back");
    }

    /// "Today" changes exactly at local midnight (Berlin in November: UTC+1).
    #[test]
    fn today_view_at_changes_at_local_midnight() {
        let s = berlin_settings();
        // 2026-11-01 22:59:59 UTC = 23:59:59 Berlin; +1 s = Nov 2, 00:00:00.
        let before = Utc.with_ymd_and_hms(2026, 11, 1, 22, 59, 59).unwrap();
        let after = before + TimeDelta::seconds(1);
        assert_eq!(
            today_view_at(&s, before).date,
            NaiveDate::from_ymd_opt(2026, 11, 1).unwrap()
        );
        assert_eq!(
            today_view_at(&s, after).date,
            NaiveDate::from_ymd_opt(2026, 11, 2).unwrap()
        );
    }

    /// Midnight within the event window: at 23:59:59 "today" is still the old day, and the window
    /// yesterday/today/tomorrow moves with it.
    #[test]
    fn audio_events_at_window_follows_the_local_day() {
        let s = berlin_settings();
        let before = Utc.with_ymd_and_hms(2026, 11, 1, 22, 59, 59).unwrap();
        let after = before + TimeDelta::seconds(1);
        let a = audio_events_at(&s, before);
        let b = audio_events_at(&s, after);
        // Window b has moved ahead by exactly one day.
        assert_eq!(a.len(), 15);
        assert_eq!(b.len(), 15);
        assert!(b[0].epoch > a[0].epoch);
        assert!(b.last().unwrap().epoch > a.last().unwrap().epoch);
    }

    /// After Isha the "next" prayer is tomorrow's Fajr.
    #[test]
    fn today_view_at_after_isha_shows_tomorrows_fajr() {
        let s = berlin_settings();
        let v0 = today_view_at(&s, Utc.with_ymd_and_hms(2026, 11, 2, 12, 0, 0).unwrap());
        let after_isha = v0.times.unwrap().isha.with_timezone(&Utc) + TimeDelta::minutes(1);
        let v = today_view_at(&s, after_isha);
        assert_eq!(v.next_label.as_deref(), Some("Fajr"));
        let next = v.next_time.unwrap();
        assert_eq!(next.date_naive(), v.date.succ_opt().unwrap());
    }

    /// An Isha after midnight stays the next prayer across the change of day.
    #[test]
    fn today_view_at_isha_after_midnight() {
        let s = Settings {
            adj_isha: 12,
            ..Settings::default()
        };
        let day = NaiveDate::from_ymd_opt(2026, 6, 21).unwrap();
        let isha = times::compute_for_settings(day, &s).unwrap().isha;
        assert_ne!(isha.date_naive(), day);
        let next = |secs| {
            let v = today_view_at(&s, isha.with_timezone(&Utc) + TimeDelta::seconds(secs));
            (v.next_label.unwrap(), v.next_time.unwrap())
        };
        assert_eq!(next(-60), ("Isha".to_string(), isha));
        assert_eq!(next(60).0, "Fajr");
    }

    /// Reykjavik in June: the sun sets after midnight, so yesterday's Maghrib is still to come.
    #[test]
    fn today_view_at_maghrib_after_midnight() {
        let s = Settings {
            latitude: 64.1,
            longitude: -21.9,
            timezone: "Atlantic/Reykjavik".into(),
            ..Settings::default()
        };
        let day = NaiveDate::from_ymd_opt(2027, 6, 21).unwrap();
        let maghrib = times::compute_for_settings(day, &s).unwrap().maghrib;
        assert_ne!(maghrib.date_naive(), day);
        let v = today_view_at(&s, maghrib.with_timezone(&Utc) - TimeDelta::seconds(60));
        assert_eq!(v.date, maghrib.date_naive());
        assert_eq!(
            (v.next_label.as_deref(), v.next_time),
            (Some("Maghrib"), Some(maghrib))
        );
    }

    /// Before Fajr the next prayer is Fajr; after Dhuhr it is Asr.
    #[test]
    fn today_view_at_next_prayer() {
        let s = berlin_settings();
        let v0 = today_view_at(&s, Utc.with_ymd_and_hms(2026, 11, 2, 12, 0, 0).unwrap());
        let before_fajr = v0.times.unwrap().fajr.with_timezone(&Utc) - TimeDelta::minutes(1);
        assert_eq!(
            today_view_at(&s, before_fajr).next_label.as_deref(),
            Some("Fajr")
        );
        let after_dhuhr = v0.times.unwrap().dhuhr.with_timezone(&Utc) + TimeDelta::minutes(1);
        assert_eq!(
            today_view_at(&s, after_dhuhr).next_label.as_deref(),
            Some("Asr")
        );
    }

    /// Friday events appear in the window if yesterday, today or tomorrow is a Friday.
    #[test]
    fn audio_events_at_friday_in_the_window() {
        let s = berlin_settings();
        // Thu 2026-11-05 -> tomorrow is Friday, Nov 6.
        let evs = audio_events_at(&s, Utc.with_ymd_and_hms(2026, 11, 5, 12, 0, 0).unwrap());
        assert_eq!(evs.len(), 16); // 15 prayers + Friday morning (after Dhuhr = playlist)
        let friday = evs.iter().find(|e| e.label == "Friday morning").unwrap();
        assert_eq!(local_hour(friday).0, 6);
    }

    // ---------------- FixedClock through the Clock wrappers ----------------

    use crate::announce::Announcement;
    use crate::clock::FixedClock;

    fn zurich_settings() -> Settings {
        Settings {
            latitude: 47.3769,
            longitude: 8.5417,
            timezone: "Europe/Zurich".into(),
            ..Settings::default()
        }
    }

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, se: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, se).unwrap()
    }

    /// (Hour, UTC offset in h) of the event in Zurich local time.
    fn zurich_hour(e: &Announcement) -> (u32, i32) {
        let t = Utc.timestamp_opt(e.epoch, 0).unwrap().with_timezone(&TZ);
        (t.hour(), t.offset().fix().local_minus_utc() / 3600)
    }

    fn dhuhr_zurich(evs: &[Announcement]) -> Vec<&Announcement> {
        evs.iter().filter(|e| e.label == "Dhuhr").collect()
    }

    /// Last Sunday in March 2026 (Mar 29): Zurich changes from CET to CEST.
    #[test]
    fn clock_dst_spring_zurich() {
        let clock = FixedClock::new(utc(2026, 3, 29, 10, 0, 0));
        let evs = audio_events_at(&zurich_settings(), clock.now_utc());
        assert_eq!(evs.len(), 15, "Sat, Sun, Mon: 5 prayers each");
        assert!(evs.windows(2).all(|w| w[0].epoch < w[1].epoch));
        let d = dhuhr_zurich(&evs);
        let ((h_sat, off_sat), (h_sun, off_sun)) = (zurich_hour(d[0]), zurich_hour(d[1]));
        assert_eq!((off_sat, off_sun), (1, 2));
        assert_eq!(h_sun, h_sat + 1, "wall clock jumps ahead");
        assert!((d[1].epoch - d[0].epoch - 86_400).abs() < 120);
    }

    /// Last Sunday in October 2026 (Oct 25): CEST -> CET.
    #[test]
    fn clock_dst_autumn_zurich() {
        let clock = FixedClock::new(utc(2026, 10, 25, 10, 0, 0));
        let evs = audio_events_at(&zurich_settings(), clock.now_utc());
        assert_eq!(evs.len(), 15);
        assert!(evs.windows(2).all(|w| w[0].epoch < w[1].epoch));
        let d = dhuhr_zurich(&evs);
        let ((h_sat, off_sat), (h_sun, off_sun)) = (zurich_hour(d[0]), zurich_hour(d[1]));
        assert_eq!((off_sat, off_sun), (2, 1));
        assert_eq!(h_sun, h_sat - 1, "wall clock jumps back");
        assert!((d[1].epoch - d[0].epoch - 86_400).abs() < 120);
    }

    /// Local midnight in the DST night: the date changes exactly, although the day has only 23 h
    /// (March) or 25 h (October). The clock is moved with `advance`.
    #[test]
    fn clock_midnight_in_the_dst_night() {
        let s = zurich_settings();
        let d = |y, m, t| NaiveDate::from_ymd_opt(y, m, t).unwrap();

        // Mar 28 23:59:59 CET = 22:59:59 UTC -> +1 s = Mar 29 00:00:00 CET.
        let clock = FixedClock::new(utc(2026, 3, 28, 22, 59, 59));
        assert_eq!(today_view_with(&s, &clock).date, d(2026, 3, 28));
        clock.advance(TimeDelta::seconds(1));
        assert_eq!(today_view_with(&s, &clock).date, d(2026, 3, 29));
        // Mar 29 has 23 h: at 22:00 UTC (= 00:00 CEST on the 30th) it is Monday.
        clock.set(utc(2026, 3, 29, 21, 59, 59));
        assert_eq!(today_view_with(&s, &clock).date, d(2026, 3, 29));
        clock.advance(TimeDelta::seconds(1));
        assert_eq!(today_view_with(&s, &clock).date, d(2026, 3, 30));

        // October: Oct 24 23:59:59 CEST = 21:59:59 UTC -> +1 s = Oct 25.
        clock.set(utc(2026, 10, 24, 21, 59, 59));
        assert_eq!(today_view_with(&s, &clock).date, d(2026, 10, 24));
        clock.advance(TimeDelta::seconds(1));
        assert_eq!(today_view_with(&s, &clock).date, d(2026, 10, 25));
        // Oct 25 has 25 h: it ends only at 23:00 UTC.
        clock.set(utc(2026, 10, 25, 22, 59, 59));
        assert_eq!(today_view_with(&s, &clock).date, d(2026, 10, 25));
        clock.advance(TimeDelta::seconds(1));
        assert_eq!(today_view_with(&s, &clock).date, d(2026, 10, 26));
    }

    /// The event window moves by exactly one day at local midnight.
    #[test]
    fn clock_window_moves_at_local_midnight() {
        let s = zurich_settings();
        let clock = FixedClock::new(utc(2026, 11, 1, 22, 59, 59)); // 23:59:59 CET
        let before = audio_events_at(&s, clock.now_utc());
        clock.advance(TimeDelta::seconds(1));
        let after = audio_events_at(&s, clock.now_utc());
        assert_eq!((before.len(), after.len()), (15, 15));
        assert!(after[0].epoch > before[0].epoch);
        assert!(after.last().unwrap().epoch > before.last().unwrap().epoch);
    }

    /// Friday rule: events only if yesterday, today or tomorrow is a Friday.
    #[test]
    fn clock_friday_rule() {
        let s = zurich_settings();
        // Wed 2026-03-25: window Tue/Wed/Thu -> no Friday.
        let clock = FixedClock::new(utc(2026, 3, 25, 12, 0, 0));
        assert_eq!(audio_events_at(&s, clock.now_utc()).len(), 15);
        // Thu Mar 26: tomorrow is Friday, Mar 27.
        clock.advance(TimeDelta::days(1));
        let evs = audio_events_at(&s, clock.now_utc());
        assert_eq!(evs.len(), 16);
        let friday = evs.iter().find(|e| e.label == "Friday morning").unwrap();
        assert_eq!(zurich_hour(friday), (6, 1), "Friday, Mar 27 is still CET");
        // Sat Mar 28: yesterday was Friday -> still 16.
        clock.advance(TimeDelta::days(2));
        assert_eq!(audio_events_at(&s, clock.now_utc()).len(), 16);
        // Mon Mar 30 (after the change): window Sun/Mon/Tue -> 15 again.
        clock.advance(TimeDelta::days(2));
        assert_eq!(audio_events_at(&s, clock.now_utc()).len(), 15);
    }

    /// What the pages show as the next prayer is the second at which the engine plays it. Zurich,
    /// 24 December 2026: Fajr is at 06:30, the day after at 06:31. After Isha "today's Fajr" and
    /// "the next Fajr" therefore differ by a minute; a page that names the next prayer must show
    /// `next_time`, not today's list.
    #[test]
    fn next_prayer_is_the_minute_the_call_plays_also_across_midnight() {
        let s = zurich_settings();
        let hhmm = |t: DateTime<Tz>| t.format("%d %H:%M:%S").to_string();
        let played = |now, label: &str, epoch: i64| {
            audio_events_at(&s, now)
                .iter()
                .any(|e| e.label == label && e.epoch == epoch)
        };

        // 23:42 on the 24th: the list is that of the 24th, the next call is on the 25th.
        let evening = utc(2026, 12, 24, 22, 42, 0);
        let v = today_view_at(&s, evening);
        assert_eq!(hhmm(v.times.unwrap().fajr), "24 06:30:00");
        let next = v.next_time.unwrap();
        assert_eq!(
            (v.next_label.as_deref(), hhmm(next).as_str()),
            (Some("Fajr"), "25 06:31:00")
        );
        assert!(played(evening, "Fajr", next.timestamp()));

        // 00:05 on the 25th: list, next prayer and engine name the same minute.
        let night = utc(2026, 12, 24, 23, 5, 0);
        let v = today_view_at(&s, night);
        assert_eq!(v.times.unwrap().fajr, v.next_time.unwrap());
        assert_eq!(v.next_time.unwrap(), next);
        assert!(played(night, "Fajr", next.timestamp()));

        // Every time of the day and every event is a whole minute: nothing to round on a page.
        let t = v.times.unwrap();
        for at in [t.fajr, t.sunrise, t.dhuhr, t.asr, t.maghrib, t.isha] {
            assert_eq!(at.second(), 0, "{at}");
        }
        assert!(audio_events_at(&s, night).iter().all(|e| e.epoch % 60 == 0));
    }

    /// The wrappers with `SystemClock` run and return a plausible window (15 or 16 events,
    /// depending on Friday) and a day close to UTC.
    #[test]
    fn wrappers_use_the_system_clock() {
        let s = zurich_settings();
        let n = audio_events_at(&s, Utc::now()).len();
        assert!(n == 15 || n == 16, "window with {n} events");
        let today_utc = Utc::now().date_naive();
        let diff = (today_view(&s).date - today_utc).num_days().abs();
        assert!(
            diff <= 1,
            "the local day differs from UTC by at most one day"
        );
    }

    #[test]
    fn blocked_around_every_prayer_even_if_disabled() {
        const MARGIN: i64 = crate::update::INSTALL_MARGIN;
        let s = Settings {
            enable_dhuhr: false,
            enable_salawat: false,
            ..Settings::default()
        };
        // A Wednesday (no Friday event).
        let noon = Utc.with_ymd_and_hms(2026, 12, 23, 11, 0, 0).unwrap();
        let on = Settings::default();
        let dhuhr = audio_events_at(&on, noon)
            .into_iter()
            .find(|e| e.label == "Dhuhr" && (e.epoch - noon.timestamp()).abs() < 7200)
            .expect("Dhuhr")
            .epoch;
        let at = |offset: i64| {
            prayer_near(
                &s,
                DateTime::from_timestamp(dhuhr + offset, 0).unwrap(),
                MARGIN,
            )
        };
        assert_eq!(at(-MARGIN), None);
        assert_eq!(at(MARGIN), None);
        for o in [1 - MARGIN, 0, MARGIN - 1] {
            let text = at(o).unwrap_or_else(|| panic!("{o} s: not blocked"));
            assert!(text.contains("Dhuhr at 1"), "{text}");
        }
        let hhmm = |epoch: i64| {
            let utc = DateTime::from_timestamp(epoch, 0).unwrap();
            let local = utc.with_timezone(&chrono_tz::Europe::Zurich);
            local.format("%H:%M").to_string()
        };
        let (when, free) = (hhmm(dhuhr), hhmm(dhuhr + MARGIN));
        assert_eq!(
            at(0).unwrap(),
            format!("Too close to a prayer (Dhuhr at {when}). Please try again after {free}.")
        );
    }

    #[test]
    fn current_prayer_audio_blocks() {
        let (state, _rx) = crate::test_support::test_state();
        state.now_playing.write().event = Some("Fajr".into());
        assert!(busy_until(&state, Utc::now(), 0)
            .unwrap()
            .contains("playing"));
    }

    /// The salawat follows the call after a few seconds of silence. A restart in between would cut
    /// it off, although the time of the prayer is long past.
    #[test]
    fn the_silence_before_the_salawat_blocks() {
        let (state, _rx) = crate::test_support::test_state();
        state.now_playing.write().event_next = Some("Salawat".into());
        assert!(busy_until(&state, Utc::now(), 0)
            .unwrap()
            .contains("playing"));
    }
}
