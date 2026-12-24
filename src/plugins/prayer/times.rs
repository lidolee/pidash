//! Prayer time calculation using the `salah` crate. salah returns times in UTC; chrono-tz converts
//! them to local time, which handles daylight saving time.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;
use salah::prelude::{Coordinates, Madhab, Parameters, Prayer, PrayerTimes, TimeAdjustment};

use crate::calculation;
use crate::config::{Settings, ADJ_MAX_MINUTES, ANGLE_RANGE, LAT_RANGE, LON_RANGE};

/// The six times of the day in local time.
#[derive(Clone, Copy)]
pub struct Computed {
    pub fajr: DateTime<Tz>,
    pub sunrise: DateTime<Tz>,
    pub dhuhr: DateTime<Tz>,
    pub asr: DateTime<Tz>,
    pub maghrib: DateTime<Tz>,
    pub isha: DateTime<Tz>,
}

pub fn madhab_from_str(s: &str) -> Madhab {
    match s.to_ascii_lowercase().as_str() {
        "hanafi" => Madhab::Hanafi,
        _ => Madhab::Shafi,
    }
}

/// Builds the salah parameters. `Parameters::new` already sets method=Other, madhab=Shafi,
/// rounding=Nearest (to whole minutes). adj = [fajr, sunrise, dhuhr, asr, maghrib, isha] in
/// minutes.
pub fn build_params(fajr_angle: f64, isha_angle: f64, madhab: Madhab, adj: [i64; 6]) -> Parameters {
    let mut p = Parameters::new(fajr_angle, isha_angle);
    p.madhab = madhab;
    p.adjustments = TimeAdjustment::new(adj[0], adj[1], adj[2], adj[3], adj[4], adj[5]);
    p
}

/// Clamps `v` to `range`; non-finite values (NaN, ±inf) become `fallback`. Line of defense behind
/// `Settings::validate`: `salah` calls `unwrap()` on time arithmetic, which would panic on absurd
/// values. Valid values stay unchanged.
fn clamp_finite(v: f64, (lo, hi): (f64, f64), fallback: f64) -> f64 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback
    }
}

pub fn params_from_settings(date: NaiveDate, s: &Settings) -> Parameters {
    let adj = |m: i64| m.clamp(-ADJ_MAX_MINUTES, ADJ_MAX_MINUTES);
    let defaults = Settings::default();
    let mut p = build_params(
        clamp_finite(s.fajr_angle, ANGLE_RANGE, defaults.fajr_angle),
        clamp_finite(s.isha_angle, ANGLE_RANGE, defaults.isha_angle),
        madhab_from_str(&s.madhab),
        [
            adj(s.adj_fajr),
            adj(s.adj_sunrise),
            adj(s.adj_dhuhr),
            adj(s.adj_asr),
            adj(s.adj_maghrib),
            adj(s.adj_isha),
        ],
    );
    if let Some(m) = calculation::method(&s.calculation) {
        let [fajr, sunrise, dhuhr, asr, maghrib, isha] = m.minutes;
        p.method_adjustments = TimeAdjustment::new(fajr, sunrise, dhuhr, asr, maghrib, isha);
        p.isha_interval = m.isha_minutes(date);
    }
    p
}

/// Computes the times for a calendar day at the given place, in local time.
pub fn compute(date: NaiveDate, lat: f64, lon: f64, tz: Tz, params: Parameters) -> Computed {
    let coords = Coordinates::new(lat, lon);
    let pt = PrayerTimes::new(date, coords, params);
    let to_local = |p: Prayer| -> DateTime<Tz> {
        let utc: DateTime<Utc> = pt.time(p);
        utc.with_timezone(&tz)
    };
    Computed {
        fajr: to_local(Prayer::Fajr),
        sunrise: to_local(Prayer::Sunrise),
        dhuhr: to_local(Prayer::Dhuhr),
        asr: to_local(Prayer::Asr),
        maghrib: to_local(Prayer::Maghrib),
        isha: to_local(Prayer::Isha),
    }
}

/// Key for known failures: date + place + angles (as bit patterns, so that `f64` can be hashed) +
/// fixed Isha.
type FailKey = (NaiveDate, u64, u64, u64, u64, i32);

/// Result of a known failure: `Some((fajr, isha))` = computable with these reduced angles, `None` =
/// not computable at all.
type FailValue = Option<(f64, f64)>;

/// Remembers days on which `salah` would panic with the requested angles. This way `salah` panics
/// (and prints) at most once per day instead of every 2 s.
static KNOWN_FAILURES: Mutex<Option<HashMap<FailKey, FailValue>>> = Mutex::new(None);

/// Maximum number of remembered days (keeps memory bounded).
const KNOWN_FAILURES_MAX: usize = 64;

/// `compute`, but a panic in `salah` is caught and becomes `None`.
///
/// **Why:** `salah` calls `unwrap()` on times that do not exist: if the sun never reaches the
/// twilight angle (from about 50° latitude in summer, Fajr/Isha at 16.2°) or does not rise or set
/// (midnight sun), the crate panics. In the audio thread that would end the process. Measured over
/// 2026: latitude 50.5° panics on 6 days, 60° on 56 days (183 days checked each).
fn try_compute(
    date: NaiveDate,
    lat: f64,
    lon: f64,
    tz: Tz,
    fajr_angle: f64,
    isha_angle: f64,
    base: &Parameters,
) -> Option<Computed> {
    let mut params = *base;
    params.fajr_angle = fajr_angle;
    params.isha_angle = isha_angle;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        compute(date, lat, lon, tz, params)
    }))
    .ok()
}

/// Convenience call straight from the settings; `None` if no times can be computed for this day and
/// place (midnight sun or polar night).
///
/// If only the twilight condition cannot be met (Fajr/Isha angle too large for the place and
/// season), both angles are reduced together to the largest reachable value (bisection). `salah`
/// then limits the times itself through its night portions (see `calculate_fajr`/`calculate_isha`),
/// so the prayers are not dropped but follow the library's high-latitude rule. The input is also
/// clamped so that even invalid values never panic.
///
/// With `high_latitude`, resolution 6 of the 9th session of the Islamic Fiqh Council applies
/// instead (Muslim World League, 12-19 Rajab 1406; text: islamicfiqh.net/en/articles/267), which
/// the European Council for Fatwa and Research has adopted too: between 48° and 66°, if their sign
/// does not appear, Fajr and Isha take the same share of the night as at 45° latitude; beyond 66°
/// all times are those of 45° latitude.
pub fn compute_for_settings(date: NaiveDate, s: &Settings) -> Option<Computed> {
    let defaults = Settings::default();
    if !s.has_place() {
        return None;
    }
    let mut lat = clamp_finite(s.latitude, LAT_RANGE, defaults.latitude);
    if s.high_latitude && lat.abs() > POLAR {
        lat = REFERENCE.copysign(lat);
    }
    let lon = clamp_finite(s.longitude, LON_RANGE, defaults.longitude);
    let tz = s.tz();
    let params = params_from_settings(date, s);
    let (fajr, isha) = (params.fajr_angle, params.isha_angle);
    let key: FailKey = (
        date,
        lat.to_bits(),
        lon.to_bits(),
        fajr.to_bits(),
        isha.to_bits(),
        params.isha_interval,
    );

    let shorter = |f, i| {
        let c = try_compute(date, lat, lon, tz, f, i, &params)?;
        let by_share = s.high_latitude && lat.abs() > HIGH;
        let shared = by_share.then(|| night_share(date, lat, lon, tz, (f, i), &params));
        Some(match shared.flatten() {
            Some((fajr, isha)) => Computed { fajr, isha, ..c },
            None => c,
        })
    };
    let known = KNOWN_FAILURES
        .lock()
        .as_ref()
        .and_then(|m| m.get(&key).copied());
    let result = match known {
        Some(Some((f, i))) => shorter(f, i),
        Some(None) => None,
        None => match try_compute(date, lat, lon, tz, fajr, isha, &params) {
            Some(c) => return Some(c),
            None => {
                let reduced = reduced_angles(date, lat, lon, tz, &params);
                remember_failure(key, reduced);
                reduced.and_then(|(f, i)| shorter(f, i))
            }
        },
    };
    if result.is_none() {
        tracing::error!(
            "prayer: cannot compute prayer times for {date} at {lat},{lon} (midnight sun or polar night?)"
        );
    }
    result
}

/// From here on the sign for Fajr or Isha may be missing, from [`POLAR`] on the sun itself.
pub const HIGH: f64 = 48.0;
pub const POLAR: f64 = 66.0;
/// Latitude whose times the resolution uses as the reference.
const REFERENCE: f64 = 45.0;

/// Fajr and Isha by their share of the night at 45° latitude. `angles`: reachable angles for
/// sunrise and sunset at the place. The user's own corrections are added only afterwards.
fn night_share(
    date: NaiveDate,
    lat: f64,
    lon: f64,
    tz: Tz,
    angles: (f64, f64),
    params: &Parameters,
) -> Option<(DateTime<Tz>, DateTime<Tz>)> {
    let mut plain = *params;
    plain.adjustments = TimeAdjustment::new(0, 0, 0, 0, 0, 0);
    plain.method_adjustments = plain.adjustments;
    let here = try_compute(date, lat, lon, tz, angles.0, angles.1, &plain)?;
    let there = REFERENCE.copysign(lat);
    let (fajr, isha) = (params.fajr_angle, params.isha_angle);
    let there = try_compute(date, there, lon, tz, fajr, isha, &plain)?;
    let night = |c: &Computed| (c.sunrise + TimeDelta::days(1) - c.maghrib).num_seconds() as f64;
    let scale = night(&here) / night(&there);
    let part = |t: TimeDelta, extra: i64| {
        let minutes = (t.num_seconds() as f64 * scale / 60.0).round() as i64;
        TimeDelta::minutes(minutes + extra)
    };
    let (own, method) = (&params.adjustments, &params.method_adjustments);
    Some((
        here.sunrise + part(there.fajr - there.sunrise, own.fajr + method.fajr),
        here.maghrib + part(there.isha - there.maghrib, own.isha + method.isha),
    ))
}

/// Bisection over the scaling factor `t` in [0, 1] for both angles: the largest `t` at which
/// `salah` does not panic. `None` if even `t = 0` fails.
fn reduced_angles(date: NaiveDate, lat: f64, lon: f64, tz: Tz, base: &Parameters) -> FailValue {
    let (f0, i0) = (base.fajr_angle, base.isha_angle);
    let works = |t: f64| try_compute(date, lat, lon, tz, f0 * t, i0 * t, base).is_some();
    if !works(0.0) {
        return None;
    }
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    for _ in 0..6 {
        let mid = (lo + hi) / 2.0;
        if works(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some((f0 * lo, i0 * lo))
}

fn remember_failure(key: FailKey, value: FailValue) {
    let mut guard = KNOWN_FAILURES.lock();
    let map = guard.get_or_insert_with(HashMap::new);
    if map.len() >= KNOWN_FAILURES_MAX {
        map.clear();
    }
    map.insert(key, value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Offset, Timelike};
    use chrono_tz::Europe::Berlin;

    // Reference table for Berlin, October 2026 (derived from IVWP): (day, Fajr, sunrise, Dhuhr,
    // Asr, Maghrib, Isha)
    const TABLE: &[(u32, &str, &str, &str, &str, &str, &str)] = &[
        (1, "05:27", "07:06", "12:59", "16:04", "18:46", "20:26"),
        (2, "05:28", "07:08", "12:58", "16:02", "18:43", "20:23"),
        (3, "05:30", "07:10", "12:58", "16:00", "18:41", "20:21"),
        (4, "05:32", "07:11", "12:58", "15:59", "18:39", "20:19"),
        (5, "05:33", "07:13", "12:57", "15:57", "18:37", "20:17"),
        (6, "05:35", "07:15", "12:57", "15:55", "18:34", "20:15"),
        (7, "05:37", "07:17", "12:57", "15:53", "18:32", "20:13"),
        (8, "05:38", "07:18", "12:56", "15:52", "18:30", "20:11"),
        (9, "05:40", "07:20", "12:56", "15:50", "18:27", "20:08"),
        (10, "05:41", "07:22", "12:56", "15:48", "18:25", "20:05"),
        (11, "05:43", "07:23", "12:56", "15:46", "18:23", "20:03"),
        (12, "05:45", "07:25", "12:55", "15:45", "18:21", "20:01"),
        (13, "05:46", "07:27", "12:55", "15:43", "18:18", "19:58"),
        (14, "05:48", "07:29", "12:55", "15:41", "18:17", "19:57"),
        (15, "05:49", "07:31", "12:55", "15:39", "18:14", "19:54"),
        (16, "05:51", "07:32", "12:55", "15:38", "18:12", "19:52"),
        (17, "05:53", "07:34", "12:54", "15:36", "18:09", "19:49"),
        (18, "05:54", "07:36", "12:54", "15:34", "18:07", "19:48"),
        (19, "05:56", "07:38", "12:54", "15:32", "18:05", "19:46"),
        (20, "05:57", "07:39", "12:54", "15:31", "18:03", "19:44"),
        (21, "05:59", "07:41", "12:54", "15:29", "18:01", "19:42"),
        (22, "06:01", "07:43", "12:53", "15:27", "17:59", "19:40"),
        (23, "06:02", "07:45", "12:53", "15:26", "17:57", "19:38"),
        (24, "06:04", "07:47", "12:53", "15:24", "17:55", "19:36"),
        // standard time from 2026-10-25 on (clock 1 h back)
        (25, "05:05", "06:48", "11:53", "14:22", "16:53", "18:34"),
        (26, "05:07", "06:50", "11:53", "14:21", "16:51", "18:32"),
        (27, "05:09", "06:52", "11:53", "14:19", "16:49", "18:30"),
        (28, "05:10", "06:54", "11:53", "14:18", "16:47", "18:29"),
        (29, "05:12", "06:56", "11:53", "14:16", "16:45", "18:27"),
        (30, "05:13", "06:58", "11:53", "14:14", "16:43", "18:25"),
        (31, "05:15", "06:59", "11:53", "14:13", "16:41", "18:24"),
    ];

    fn hhmm_to_min(s: &str) -> i64 {
        let (h, m) = s.split_once(':').unwrap();
        h.parse::<i64>().unwrap() * 60 + m.parse::<i64>().unwrap()
    }

    // Diagnostic sweep: shows which Fajr angle matches the table best. Run: cargo test --release
    // sweep_fajr_angle -- --ignored --nocapture
    #[test]
    #[ignore]
    fn sweep_fajr_angle() {
        for a in [15.8, 15.9, 16.0, 16.1, 16.2, 16.3, 16.4] {
            let adj = [0i64, -1, 3, 3, 2, 0];
            let mut breaches = 0;
            let mut day1 = String::new();
            let mut max = 0i64;
            for &(day, f, ..) in TABLE {
                let date = NaiveDate::from_ymd_opt(2026, 10, day).unwrap();
                let c = compute(
                    date,
                    52.5200,
                    13.4050,
                    Berlin,
                    build_params(a, 16.2, Madhab::Shafi, adj),
                );
                let g = c.fajr.hour() as i64 * 60 + c.fajr.minute() as i64;
                let d = (g - hhmm_to_min(f)).abs();
                if d > max {
                    max = d;
                }
                if d > 2 {
                    breaches += 1;
                }
                if day == 1 {
                    day1 = format!("{} (exp. {f})", c.fajr.format("%H:%M"));
                }
            }
            tracing::info!(
                "Fajr angle {a}: day1={day1}, max|Δ|={max} min, Fajr breaches={breaches}"
            );
        }
    }

    #[test]
    fn berlin_october_2026_within_2min() {
        // Berlin is the place of the reference table, not a default.
        let adj = [0i64, -1, 3, 3, 2, 0]; // fajr, sunrise, dhuhr, asr, maghrib, isha
        let labels = ["fajr", "sunrise", "dhuhr", "asr", "maghrib", "isha"];
        let mut per_prayer_max = [0i64; 6];
        let mut signed_sum = [0i64; 6]; // sign: + = computed later than expected
        let mut failures = Vec::new();

        for &(day, f, sr, d, a, m, i) in TABLE {
            let date = NaiveDate::from_ymd_opt(2026, 10, day).unwrap();
            let params = build_params(16.2, 16.2, Madhab::Shafi, adj);
            let c = compute(date, 52.5200, 13.4050, Berlin, params);
            let got = [c.fajr, c.sunrise, c.dhuhr, c.asr, c.maghrib, c.isha];
            let exp = [f, sr, d, a, m, i];

            for k in 0..6 {
                let g = got[k].hour() as i64 * 60 + got[k].minute() as i64;
                let signed = g - hhmm_to_min(exp[k]);
                let diff = signed.abs();
                signed_sum[k] += signed;
                if diff > per_prayer_max[k] {
                    per_prayer_max[k] = diff;
                }
                if diff > 2 {
                    failures.push(format!(
                        "day {day} {}: computed {} expected {} (Δ {signed:+} min)",
                        labels[k],
                        got[k].format("%H:%M"),
                        exp[k]
                    ));
                }
            }
        }

        let n = TABLE.len() as i64;
        tracing::info!("--- Diagnostics (31 days) ---");
        for k in 0..6 {
            tracing::info!(
                "{:9}  max |Δ| = {} min,  mean offset = {:+.1} min",
                labels[k],
                per_prayer_max[k],
                signed_sum[k] as f64 / n as f64
            );
        }
        if !failures.is_empty() {
            tracing::info!("--- {} breaches (>2 min) ---", failures.len());
            for f in &failures {
                tracing::info!("{f}");
            }
        }
        assert!(failures.is_empty(), "{} deviations > 2 min", failures.len());
    }

    // ---------------- Additional references (regression anchors) ----------------
    //
    // These values are NOT official tables. They were computed with the crate `salah` 0.7.6 itself
    // (with the settings given) and make sure that calculation, time zone conversion and DST
    // handling do not change unnoticed when the crate or the code is updated. They do NOT check
    // against a real reference (such as IVWP); only the Berlin test above does that.

    fn hhmm(t: DateTime<Tz>) -> String {
        t.format("%H:%M").to_string()
    }

    fn six(c: &Computed) -> [String; 6] {
        [c.fajr, c.sunrise, c.dhuhr, c.asr, c.maghrib, c.isha].map(hhmm)
    }

    /// Default settings (Europe/Zurich, 16.2°, adj 0/-1/3/3/2/0): winter, summer and the days
    /// around the start of daylight saving time.
    #[test]
    fn default_place_regression_anchor_winter_summer_dst() {
        let s = Settings::default();
        let cases = [
            (
                (2026, 12, 21),
                ["06:29", "08:09", "12:27", "14:24", "16:40", "18:19"],
                1,
            ),
            (
                (2026, 6, 21),
                ["03:00", "05:28", "13:31", "17:45", "21:28", "23:56"],
                2,
            ),
            // Sat Mar 28 is still standard time, Sun Mar 29 is DST: the wall clock jumps by +1 h.
            (
                (2026, 3, 28),
                ["04:39", "06:12", "12:34", "16:05", "18:52", "20:24"],
                1,
            ),
            (
                (2026, 3, 29),
                ["05:37", "07:10", "13:34", "17:05", "19:53", "21:26"],
                2,
            ),
        ];
        for ((y, m, d), expected, offset_h) in cases {
            let date = NaiveDate::from_ymd_opt(y, m, d).unwrap();
            let c = compute_for_settings(date, &s).expect("computable");
            assert_eq!(six(&c), expected.map(String::from), "{date}");
            assert_eq!(
                c.dhuhr.offset().fix().local_minus_utc(),
                offset_h * 3600,
                "{date}: UTC offset"
            );
        }
    }

    /// Mecca (21.4225/39.8262, Asia/Riyadh, 18.5°/18.5°, Shafi, no corrections): a second place
    /// without DST, winter and summer.
    #[test]
    fn mecca_regression_anchor_winter_summer() {
        let tz: Tz = "Asia/Riyadh".parse().unwrap();
        let cases = [
            (
                (2026, 12, 21),
                ["05:32", "06:54", "12:19", "15:23", "17:44", "19:05"],
            ),
            (
                (2026, 6, 21),
                ["04:11", "05:39", "12:22", "15:42", "19:06", "20:34"],
            ),
        ];
        for ((y, m, d), expected) in cases {
            let date = NaiveDate::from_ymd_opt(y, m, d).unwrap();
            let c = compute(
                date,
                21.4225,
                39.8262,
                tz,
                build_params(18.5, 18.5, Madhab::Shafi, [0; 6]),
            );
            assert_eq!(six(&c), expected.map(String::from), "{date}");
        }
    }

    // ---------------- salah panics at high latitudes ----------------

    /// Proof of the cause: `salah` panics if the sun never reaches the twilight angle. Berlin on
    /// June 21 with 16.2° (the sun sinks only ~14° below the horizon there). Without the safety net
    /// this would end the process from the audio thread.
    #[test]
    fn berlin_summer_panics_in_salah_directly() {
        let date = NaiveDate::from_ymd_opt(2026, 6, 21).unwrap();
        let r = std::panic::catch_unwind(|| {
            compute(
                date,
                52.52,
                13.405,
                Berlin,
                build_params(16.2, 16.2, Madhab::Shafi, [0; 6]),
            )
        });
        assert!(
            r.is_err(),
            "salah panics directly (the reason for the safety net)"
        );
    }

    /// `compute_for_settings` returns times for Berlin in summer (with reduced angles) instead of
    /// panicking, and their order stays sensible.
    #[test]
    fn berlin_summer_returns_times_instead_of_a_panic() {
        let s = Settings {
            latitude: 52.52,
            longitude: 13.405,
            timezone: "Europe/Berlin".into(),
            ..Settings::default()
        };
        for (m, d) in [(6, 21), (6, 22), (7, 1), (5, 25)] {
            let date = NaiveDate::from_ymd_opt(2026, m, d).unwrap();
            let c = compute_for_settings(date, &s).expect("times despite the high latitude");
            assert!(c.fajr < c.sunrise, "{date}");
            assert!(c.sunrise < c.dhuhr, "{date}");
            assert!(c.dhuhr < c.asr, "{date}");
            assert!(c.asr < c.maghrib, "{date}");
            assert!(c.maghrib < c.isha, "{date}");
            // A second call (known failure from the cache) returns the same.
            let again = compute_for_settings(date, &s).unwrap();
            assert_eq!(six(&c), six(&again), "{date}");
        }
    }

    /// Where `salah` does not panic, the result is exactly that of the direct calculation (the
    /// safety net has no effect).
    #[test]
    fn compute_for_settings_matches_the_direct_calculation() {
        let s = Settings::default();
        let date = NaiveDate::from_ymd_opt(2026, 11, 2).unwrap();
        let direct = compute(
            date,
            s.latitude,
            s.longitude,
            s.tz(),
            params_from_settings(date, &s),
        );
        let via = compute_for_settings(date, &s).unwrap();
        assert_eq!(six(&direct), six(&via));
    }

    fn north(latitude: f64, high_latitude: bool) -> Settings {
        Settings {
            latitude,
            longitude: 10.75,
            timezone: "Europe/Oslo".into(),
            high_latitude,
            ..Settings::for_new_device()
        }
    }

    /// Resolution 6 of the Islamic Fiqh Council: beyond 66° the times of 45° latitude, below that
    /// the same share of the night, but only if the sign does not appear.
    #[test]
    fn far_north_optionally_uses_45_degrees_as_the_reference() {
        let (june, december) = ("2026-06-21".parse().unwrap(), "2026-12-24".parse().unwrap());
        let at45 = |d| compute_for_settings(d, &north(45.0, false)).unwrap();
        for day in [june, december] {
            assert!(compute_for_settings(day, &north(69.65, false)).is_none());
            let c = compute_for_settings(day, &north(69.65, true)).unwrap();
            assert_eq!(six(&c), six(&at45(day)), "{day}");
        }

        let share = |c: &Computed| {
            let night = (c.sunrise + TimeDelta::days(1) - c.maghrib).num_minutes() as f64;
            let part = |t: TimeDelta| t.num_minutes() as f64 / night;
            (part(c.sunrise - c.fajr), part(c.isha - c.maghrib))
        };
        let c = compute_for_settings(june, &north(59.91, true)).unwrap();
        let (got, want) = (share(&c), share(&at45(june)));
        assert!((got.0 - want.0).abs() < 0.005 && (got.1 - want.1).abs() < 0.005);
        let plain = compute_for_settings(june, &north(59.91, false)).unwrap();
        assert_eq!(c.maghrib, plain.maghrib, "only Fajr and Isha");
        let winter = |rule| six(&compute_for_settings(december, &north(59.91, rule)).unwrap());
        assert_eq!(
            winter(true),
            winter(false),
            "sign present: nothing replaced"
        );
    }

    /// Midnight sun (latitude 90 in June): no panic, at most `None`.
    #[test]
    fn pole_and_extreme_values_do_not_panic() {
        for lat in [90.0, -90.0, 89.9, f64::NAN, 1e9] {
            for (m, d) in [(6, 21), (12, 21)] {
                let s = Settings {
                    latitude: lat,
                    longitude: f64::INFINITY,
                    adj_fajr: i64::MAX,
                    adj_isha: i64::MIN,
                    fajr_angle: f64::NAN,
                    isha_angle: 1e9,
                    ..Settings::default()
                };
                let date = NaiveDate::from_ymd_opt(2026, m, d).unwrap();
                let _ = compute_for_settings(date, &s);
            }
        }
    }

    #[test]
    fn clamp_finite_limits_and_replaces_non_finite_values() {
        assert_eq!(clamp_finite(5.0, (0.0, 30.0), 16.2), 5.0);
        assert_eq!(clamp_finite(99.0, (0.0, 30.0), 16.2), 30.0);
        assert_eq!(clamp_finite(-3.0, (0.0, 30.0), 16.2), 0.0);
        assert_eq!(clamp_finite(f64::NAN, (0.0, 30.0), 16.2), 16.2);
        assert_eq!(clamp_finite(f64::INFINITY, (0.0, 30.0), 16.2), 16.2);
    }
}
