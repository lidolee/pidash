//! The prayer times of a day: from the sun ([`super::solar`]), the chosen calculation and the
//! user's corrections. chrono-tz converts them to local time, which handles daylight saving time.

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;

use super::solar::{Side, SolarDay, HORIZON};
use crate::calculation;
use crate::config::{Settings, ADJ_MAX_MINUTES, ANGLE_RANGE, LAT_RANGE, LON_RANGE};

/// The six times of the day in local time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Computed {
    pub fajr: DateTime<Tz>,
    pub sunrise: DateTime<Tz>,
    pub dhuhr: DateTime<Tz>,
    pub asr: DateTime<Tz>,
    pub maghrib: DateTime<Tz>,
    pub isha: DateTime<Tz>,
}

/// Why a day has no times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoTimes {
    /// The settings name no place yet.
    NoPlace,
    /// Polar night.
    NeverRises,
    /// Midnight sun.
    NeverSets,
}

impl NoTimes {
    /// What the sun does not do, as the API names it.
    pub fn missing(self) -> Option<&'static str> {
        match self {
            Self::NeverRises => Some("rise"),
            Self::NeverSets => Some("set"),
            Self::NoPlace => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Place {
    latitude: f64,
    longitude: f64,
    tz: Tz,
}

/// How the times follow from the sun.
struct Params {
    fajr_angle: f64,
    isha_angle: f64,
    /// Isha this many minutes after sunset; 0 = by angle.
    isha_minutes: i32,
    /// Asr when a shadow has grown by this many times the height of its thing.
    asr_shadow: f64,
    /// Without a sign, Fajr and Isha take their share of the night at [`REFERENCE`].
    share_of_night: bool,
    /// Added at the end: Fajr, sunrise, Dhuhr, Asr, Maghrib, Isha.
    minutes: [i64; 6],
}

fn asr_shadow(madhab: &str) -> f64 {
    match madhab.to_ascii_lowercase().as_str() {
        "hanafi" => 2.0,
        _ => 1.0,
    }
}

/// Clamps `v` to `range`; non-finite values (NaN, ±inf) become `fallback`. Line of defense behind
/// `Settings::validate`. Valid values stay unchanged.
fn clamp_finite(v: f64, (lo, hi): (f64, f64), fallback: f64) -> f64 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback
    }
}

impl Params {
    fn from_settings(date: NaiveDate, s: &Settings) -> Self {
        let defaults = Settings::default();
        let method = calculation::method(&s.calculation);
        let own = s.corrections();
        let of_method = method.map_or([0; 6], |m| m.minutes);
        Self {
            fajr_angle: clamp_finite(s.fajr_angle, ANGLE_RANGE, defaults.fajr_angle),
            isha_angle: clamp_finite(s.isha_angle, ANGLE_RANGE, defaults.isha_angle),
            isha_minutes: method.map_or(0, |m| m.isha_minutes(date)),
            asr_shadow: asr_shadow(&s.madhab),
            share_of_night: s.high_latitude && s.latitude.abs() > HIGH,
            minutes: std::array::from_fn(|i| {
                own[i].clamp(-ADJ_MAX_MINUTES, ADJ_MAX_MINUTES) + of_method[i]
            }),
        }
    }

    fn fixed_isha(&self, day: &Day) -> Option<DateTime<Utc>> {
        (self.isha_minutes > 0)
            .then(|| day.sunset + TimeDelta::minutes(i64::from(self.isha_minutes)))
    }
}

/// From here on the sign for Fajr or Isha may be missing, from [`POLAR`] on the sun itself.
pub const HIGH: f64 = 48.0;
pub const POLAR: f64 = 66.0;
/// Latitude whose times the resolution uses as the reference.
const REFERENCE: f64 = 45.0;

/// The sun on one day, without corrections. All times are whole minutes.
struct Day {
    sun: SolarDay,
    sunrise: DateTime<Utc>,
    noon: DateTime<Utc>,
    asr: DateTime<Utc>,
    sunset: DateTime<Utc>,
    /// Fajr is never earlier and Isha never later than the middle of the night.
    earliest_fajr: DateTime<Utc>,
    latest_isha: DateTime<Utc>,
}

/// Fajr and Isha.
type Twilight = (DateTime<Utc>, DateTime<Utc>);

impl Day {
    fn new(date: NaiveDate, at: Place, asr_shadow: f64) -> Result<Self, NoTimes> {
        let solar = |d| SolarDay::new(d, at.latitude, at.longitude, at.tz);
        let sun = solar(date);
        let missing = match sun.is_summer() {
            true => NoTimes::NeverSets,
            false => NoTimes::NeverRises,
        };
        let sunrise = sun.at_height(HORIZON, Side::BeforeNoon).ok_or(missing)?;
        let sunset = sun.at_height(HORIZON, Side::AfterNoon).ok_or(missing)?;
        let noon = sun.noon();
        // The sun turns back at the horizon within the minutes its position is corrected by.
        if !(sunrise < noon && noon < sunset) {
            return Err(missing);
        }
        // The lower the sun at noon, the closer Asr is to it. Around the polar night the formula
        // can miss the day, or there is no shadow (only the upper edge of the sun shows).
        let asr = sun.at_shadow(asr_shadow);
        let asr = asr.filter(|t| (noon..sunset).contains(t)).unwrap_or(noon);
        // On the last day before the midnight sun or the polar night, tomorrow has no sunrise.
        let next_sunrise = date
            .succ_opt()
            .and_then(|d| solar(d).at_height(HORIZON, Side::BeforeNoon))
            .unwrap_or(sunrise + TimeDelta::days(1));
        let night = (next_sunrise - sunset).num_minutes().max(0);
        Ok(Self {
            noon,
            asr,
            earliest_fajr: sunrise - TimeDelta::minutes(night / 2),
            latest_isha: sunset + TimeDelta::minutes(night - night / 2),
            sun,
            sunrise,
            sunset,
        })
    }

    /// Fajr and Isha with the angles of `p`, reduced to the part `scale` of them. `None` if the
    /// sun does not sink that far.
    fn twilight(&self, p: &Params, scale: f64) -> Option<Twilight> {
        let fajr = self
            .sun
            .at_height(-p.fajr_angle * scale, Side::BeforeNoon)?;
        let isha = match p.fixed_isha(self) {
            Some(isha) => isha,
            None => {
                let sign = self.sun.at_height(-p.isha_angle * scale, Side::AfterNoon)?;
                sign.min(self.latest_isha)
            }
        };
        Some((fajr.max(self.earliest_fajr), isha))
    }

    /// Fajr and Isha with the largest angles the sun reaches (bisection, both reduced together);
    /// in the shortest nights the middle of the night.
    fn reduced_twilight(&self, p: &Params) -> Twilight {
        let isha = p.fixed_isha(self).unwrap_or(self.latest_isha);
        let mut best = (self.earliest_fajr, isha);
        let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
        for _ in 0..6 {
            let mid = (lo + hi) / 2.0;
            // An angle as small as that of sunrise is no twilight.
            let night = |t: &Twilight| t.0 < self.sunrise && t.1 > self.sunset;
            match self.twilight(p, mid).filter(night) {
                Some(t) => (lo, best) = (mid, t),
                None => hi = mid,
            }
        }
        best
    }

    /// From sunset to the next sunrise.
    fn night_seconds(&self) -> f64 {
        (self.sunrise + TimeDelta::days(1) - self.sunset).num_seconds() as f64
    }

    /// Fajr and Isha by their share of the night on the same day at [`REFERENCE`]. A fixed Isha
    /// needs no sign, so it stays.
    fn shared_twilight(&self, date: NaiveDate, at: Place, p: &Params) -> Option<Twilight> {
        let latitude = REFERENCE.copysign(at.latitude);
        let there = Self::new(date, Place { latitude, ..at }, p.asr_shadow).ok()?;
        let (fajr, isha) = there.twilight(p, 1.0)?;
        let scale = self.night_seconds() / there.night_seconds();
        let part = |t: TimeDelta| {
            TimeDelta::minutes((t.num_seconds() as f64 * scale / 60.0).round() as i64)
        };
        Some((
            self.sunrise + part(fajr - there.sunrise),
            p.fixed_isha(self)
                .unwrap_or_else(|| self.sunset + part(isha - there.sunset)),
        ))
    }
}

fn compute(date: NaiveDate, at: Place, p: &Params) -> Result<Computed, NoTimes> {
    let day = Day::new(date, at, p.asr_shadow)?;
    let share = || {
        p.share_of_night
            .then(|| day.shared_twilight(date, at, p))
            .flatten()
    };
    let (fajr, isha) = day
        .twilight(p, 1.0)
        .or_else(share)
        .unwrap_or_else(|| day.reduced_twilight(p));
    let local =
        |t: DateTime<Utc>, i: usize| (t + TimeDelta::minutes(p.minutes[i])).with_timezone(&at.tz);
    Ok(Computed {
        fajr: local(fajr, 0),
        sunrise: local(day.sunrise, 1),
        dhuhr: local(day.noon, 2),
        asr: local(day.asr, 3),
        maghrib: local(day.sunset, 4),
        isha: local(isha, 5),
    })
}

/// The times of a day with these settings, or why there are none. Invalid values are clamped.
///
/// If the sun does not sink to the angles of Fajr and Isha (from about 50° latitude in summer),
/// both are reduced together to what it reaches, so the prayers are not dropped.
///
/// With `high_latitude`, resolution 6 of the 9th session of the Islamic Fiqh Council applies
/// instead (Muslim World League, 12-19 Rajab 1406; text: islamicfiqh.net/en/articles/267), which
/// the European Council for Fatwa and Research has adopted too: between 48° and 66°, if their sign
/// does not appear, Fajr and Isha take the same share of the night as at 45° latitude; beyond 66°
/// all times are those of 45° latitude.
pub fn times_of(date: NaiveDate, s: &Settings) -> Result<Computed, NoTimes> {
    if !s.has_place() {
        return Err(NoTimes::NoPlace);
    }
    let defaults = Settings::default();
    let mut latitude = clamp_finite(s.latitude, LAT_RANGE, defaults.latitude);
    if s.high_latitude && latitude.abs() > POLAR {
        latitude = REFERENCE.copysign(latitude);
    }
    let at = Place {
        latitude,
        longitude: clamp_finite(s.longitude, LON_RANGE, defaults.longitude),
        tz: s.tz(),
    };
    compute(date, at, &Params::from_settings(date, s))
}

/// Latitude, longitude (as bit patterns) and day of the last logged day without times.
type Logged = Option<(u64, u64, NaiveDate)>;

/// Is `date` news for the log? The engine asks for the same three days every 2 s, and the journal
/// lives in RAM.
fn is_news(logged: &mut Logged, date: NaiveDate, s: &Settings) -> bool {
    let place = (s.latitude.to_bits(), s.longitude.to_bits());
    if logged.is_some_and(|(lat, lon, day)| (lat, lon) == place && date <= day) {
        return false;
    }
    *logged = Some((place.0, place.1, date));
    true
}

/// Like [`times_of`]; a day without a sunrise or sunset is written to the log once.
pub fn compute_for_settings(date: NaiveDate, s: &Settings) -> Option<Computed> {
    static LOGGED: Mutex<Logged> = Mutex::new(None);
    let times = times_of(date, s);
    if let Err(why @ (NoTimes::NeverRises | NoTimes::NeverSets)) = times {
        if is_news(&mut LOGGED.lock(), date, s) {
            let what = match why {
                NoTimes::NeverSets => "set",
                _ => "rise",
            };
            tracing::warn!("prayer: no prayer times on {date}, the sun does not {what} there");
        }
    }
    times.ok()
}

#[cfg(test)]
mod every_day;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Offset, Timelike};
    use chrono_tz::Europe::Berlin;

    const BERLIN: Place = Place {
        latitude: 52.52,
        longitude: 13.405,
        tz: Berlin,
    };

    fn params(fajr_angle: f64, isha_angle: f64, minutes: [i64; 6]) -> Params {
        Params {
            fajr_angle,
            isha_angle,
            isha_minutes: 0,
            asr_shadow: 1.0,
            share_of_night: false,
            minutes,
        }
    }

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

    #[test]
    fn the_api_names_what_the_sun_does_not_do() {
        assert_eq!(NoTimes::NeverRises.missing(), Some("rise"));
        assert_eq!(NoTimes::NeverSets.missing(), Some("set"));
        assert_eq!(NoTimes::NoPlace.missing(), None);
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
                let c = compute(date, BERLIN, &params(a, 16.2, adj)).unwrap();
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
            let c = compute(date, BERLIN, &params(16.2, 16.2, adj)).unwrap();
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
    // These values are NOT official tables. They were computed with the crate `salah` 0.7.6 (with
    // the settings given) and make sure that calculation, time zone conversion and DST handling
    // do not change unnoticed. They do NOT check against a real reference (such as IVWP); only the
    // Berlin test above does that.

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
        let mecca = Place {
            latitude: 21.4225,
            longitude: 39.8262,
            tz: chrono_tz::Asia::Riyadh,
        };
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
            let c = compute(date, mecca, &params(18.5, 18.5, [0; 6])).unwrap();
            assert_eq!(six(&c), expected.map(String::from), "{date}");
        }
    }

    // ---------------- High latitudes ----------------

    /// The sun sinks only about 14° below the horizon of Berlin in June: with reduced angles there
    /// are still times, and in the right order.
    #[test]
    fn berlin_summer_has_times_without_the_sign() {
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
        }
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

    /// The engine asks for the same three days every 2 s: each is logged once, a new day and a new
    /// place again.
    #[test]
    fn a_day_without_times_is_news_only_once() {
        let mut logged = None;
        let s = north(69.65, false);
        let day = |d| NaiveDate::from_ymd_opt(2026, 6, d).unwrap();
        let mut news = |d, s: &Settings| is_news(&mut logged, day(d), s);
        assert!(news(20, &s) && news(21, &s) && news(22, &s));
        assert!(!news(20, &s) && !news(21, &s) && !news(22, &s));
        assert!(news(23, &s) && !news(22, &s));
        assert!(news(22, &north(70.0, false)));
    }

    /// Midnight sun (latitude 90 in June) and invalid values: no panic, at most no times.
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
