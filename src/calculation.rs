//! Calculation methods that can be chosen instead of PiDash's own. None applies by itself, not
//! even by country: a new device calculates with [`PIDASH`] everywhere.
//!
//! A method is only included with a source. `official` means: compared with the published table
//! on 2026-12-24 (angles and minutes match it to the minute in the median and are otherwise at
//! most 3 minutes off; sunrise in Sarajevo 4).
//!
//! Sources:
//! - [P] praytimes.org/docs/methods (angles and "Region Used")
//! - [A] api.aladhan.com/v1/methods
//! - [M] help.mawaqit.net, article 9047426 (angles used by the authorities)
//! - Turkey: namazvakitleri.diyanet.gov.tr (Istanbul, one year), official
//! - Indonesia: Kementerian Agama, Jakarta table via api.myquran.com, official
//! - Malaysia: JAKIM, e-solat.gov.my (zone WLY01, one year), official. Fajr 18° instead of the
//!   20° in [A]: decided in November 2019.
//! - Singapore: MUIS via data.gov.sg (2024), official
//! - Kazakhstan: api.muftyat.kz (Almaty, one year), official, including Hanafi Asr
//! - Bosnia: vaktija.ba of the Islamic Community (Sarajevo), official
//!
//! Deliberately left out because the sources disagree or there is only one: Morocco (19/17 or
//! 18/17), France (12, 15 or 18), the Emirates, Jordan, Germany, Switzerland, Austria. Iran is
//! missing because its Maghrib (4.5° after sunset) cannot be calculated here.

use chrono::{Days, NaiveDate};
use serde::Serialize;

#[derive(Debug, PartialEq, Serialize)]
pub struct Method {
    /// Its name is in `start.methods` of the translations.
    pub key: &'static str,
    pub fajr_angle: f64,
    /// With a fixed Isha ([`Method::isha_minutes`]) only the fallback for older versions.
    pub isha_angle: f64,
    /// Isha this many minutes after sunset; 0 = by angle.
    pub isha_minutes: i32,
    pub madhab: &'static str,
    /// Minutes that belong to the method: Fajr, sunrise, Dhuhr, Asr, Maghrib, Isha.
    #[serde(skip)]
    pub minutes: [i64; 6],
}

const fn angles(
    key: &'static str,
    (fajr_angle, isha_angle): (f64, f64),
    minutes: [i64; 6],
) -> Method {
    Method {
        key,
        fajr_angle,
        isha_angle,
        isha_minutes: 0,
        madhab: "shafi",
        minutes,
    }
}

const NONE: [i64; 6] = [0; 6];
const UMM_AL_QURA: &str = "umm-al-qura";
/// The values of [`crate::config::Settings::default`], including their minutes. Not in the
/// table: the settings page shows them as custom values.
pub const PIDASH: &str = "pidash";

pub static METHODS: &[Method] = &[
    // [P] [A] [M]
    angles("mwl", (18.0, 17.0), NONE),
    angles("isna", (15.0, 15.0), NONE),
    angles("egypt", (19.5, 17.5), NONE),
    // Pakistan, India, Bangladesh, Afghanistan according to [P]. No official source on whether
    // Asr follows Hanafi there.
    angles("karachi", (18.0, 18.0), NONE),
    // [P] [A]; 120 minutes during Ramadan, see `isha_minutes`.
    Method {
        isha_minutes: 90,
        ..angles(UMM_AL_QURA, (18.5, 18.0), NONE)
    },
    // [A] [M]
    Method {
        isha_minutes: 90,
        ..angles("qatar", (18.0, 18.0), NONE)
    },
    angles("kuwait", (18.0, 17.5), NONE),
    angles("algeria", (18.0, 17.0), NONE),
    // [A], also salahtimes.com
    angles("tunisia", (18.0, 18.0), NONE),
    // [P] [M]
    angles("russia", (16.0, 15.0), NONE),
    // Official (see above)
    angles("turkey", (18.0, 17.0), [0, -7, 5, 4, 7, 0]),
    angles("indonesia", (20.0, 18.0), [2, -3, 3, 2, 3, 2]),
    angles("malaysia", (18.0, 18.0), [2, -1, 3, 2, 2, 2]),
    angles("singapore", (20.0, 18.0), [0, 0, 2, 1, 1, 1]),
    Method {
        madhab: "hanafi",
        ..angles("kazakhstan", (15.0, 15.0), [0, -3, 3, 3, 3, 0])
    },
    angles("bosnia", (18.0, 16.0), [0, -6, 1, 0, 6, 0]),
];

pub fn method(key: &str) -> Option<&'static Method> {
    METHODS.iter().find(|m| m.key == key)
}

impl Method {
    /// Isha in minutes after sunset on this day; 0 = by angle.
    pub fn isha_minutes(&self, date: NaiveDate) -> i32 {
        if self.key == UMM_AL_QURA && ramadan(date) {
            return 120;
        }
        self.isha_minutes
    }
}

/// Ramadan in the Umm al-Qura calendar (Unicode ICU, `islamic-umalqura`): first day and
/// length. After the last entry Isha would stay at 90 minutes.
const RAMADAN: &[(i32, u32, u32, u64)] = &[
    (2026, 2, 18, 30),
    (2027, 2, 8, 29),
    (2028, 1, 28, 29),
    (2029, 1, 16, 29),
    (2030, 1, 5, 30),
    (2030, 12, 26, 29),
    (2031, 12, 16, 29),
    (2032, 12, 4, 30),
    (2033, 11, 23, 30),
    (2034, 11, 12, 30),
    (2035, 11, 1, 30),
    (2036, 10, 21, 29),
    (2037, 10, 10, 30),
    (2038, 9, 30, 29),
    (2039, 9, 19, 30),
    (2040, 9, 8, 29),
    (2041, 8, 28, 30),
    (2042, 8, 17, 30),
    (2043, 8, 6, 30),
    (2044, 7, 26, 29),
    (2045, 7, 16, 29),
    (2046, 7, 5, 30),
    (2047, 6, 25, 29),
    (2048, 6, 13, 30),
    (2049, 6, 2, 30),
    (2050, 5, 22, 30),
];

fn ramadan(date: NaiveDate) -> bool {
    RAMADAN.iter().any(|&(y, m, d, days)| {
        let first = NaiveDate::from_ymd_opt(y, m, d);
        first.is_some_and(|f| f <= date && date < f + Days::new(days))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Settings, MADHABS};
    use crate::plugins::compute_for_settings;

    #[test]
    fn table_is_unique_and_valid() {
        let mut seen: Vec<&str> = Vec::new();
        for m in METHODS {
            assert!(!seen.contains(&m.key), "{} listed twice", m.key);
            seen.push(m.key);
            assert!(MADHABS.contains(&m.madhab), "{}", m.key);
        }
        assert!(method(PIDASH).is_none());
    }

    /// The authorities' published times, at most 2 minutes off.
    #[test]
    fn matches_the_official_tables() {
        type Row = (
            &'static str,
            f64,
            f64,
            &'static str,
            &'static str,
            [&'static str; 6],
        );
        let rows: &[Row] = &[
            (
                "turkey",
                41.0082,
                28.9784,
                "Europe/Istanbul",
                "2026-12-24",
                ["06:47", "08:20", "13:08", "15:27", "17:47", "19:14"],
            ),
            (
                "turkey",
                41.0082,
                28.9784,
                "Europe/Istanbul",
                "2027-06-22",
                ["03:24", "05:25", "13:11", "17:11", "20:47", "22:38"],
            ),
            (
                "indonesia",
                -6.2,
                106.8166,
                "Asia/Jakarta",
                "2026-12-24",
                ["04:15", "05:34", "11:56", "15:22", "18:10", "19:25"],
            ),
            (
                "indonesia",
                -6.2,
                106.8166,
                "Asia/Jakarta",
                "2026-06-21",
                ["04:40", "05:58", "11:58", "15:19", "17:51", "19:05"],
            ),
            (
                "malaysia",
                3.139,
                101.6869,
                "Asia/Kuala_Lumpur",
                "2026-12-24",
                ["06:02", "07:14", "13:15", "16:38", "19:13", "20:27"],
            ),
            (
                "malaysia",
                3.139,
                101.6869,
                "Asia/Kuala_Lumpur",
                "2026-06-21",
                ["05:52", "07:05", "13:18", "16:44", "19:27", "20:43"],
            ),
            (
                "singapore",
                1.3521,
                103.8198,
                "Asia/Singapore",
                "2024-12-24",
                ["05:40", "07:04", "13:06", "16:30", "19:07", "20:22"],
            ),
            (
                "kazakhstan",
                43.238293,
                76.945465,
                "Asia/Almaty",
                "2026-12-24",
                ["05:56", "07:19", "11:55", "14:42", "16:24", "17:47"],
            ),
            (
                "kazakhstan",
                43.238293,
                76.945465,
                "Asia/Almaty",
                "2026-06-21",
                ["02:23", "04:09", "11:57", "17:16", "19:39", "21:25"],
            ),
            (
                "bosnia",
                43.8563,
                18.4131,
                "Europe/Sarajevo",
                "2026-12-24",
                ["05:34", "07:12", "11:47", "13:56", "16:19", "17:46"],
            ),
            (
                "bosnia",
                43.8563,
                18.4131,
                "Europe/Sarajevo",
                "2026-06-21",
                ["02:40", "04:57", "12:49", "16:55", "20:38", "22:34"],
            ),
        ];
        for (key, lat, lon, tz, day, want) in rows {
            let s = with_method(key, *lat, *lon, tz);
            let c = compute_for_settings(day.parse().unwrap(), &s).unwrap();
            let got = [c.fajr, c.sunrise, c.dhuhr, c.asr, c.maghrib, c.isha];
            for (g, w) in got.iter().zip(want) {
                let w: chrono::NaiveTime = w.parse().unwrap();
                let off = (g.time() - w).num_seconds().abs();
                assert!(off <= 120, "{key} {day}: {g} instead of {w}");
            }
        }
    }

    fn with_method(key: &str, latitude: f64, longitude: f64, tz: &str) -> Settings {
        let mut s = Settings {
            latitude,
            longitude,
            timezone: tz.into(),
            ..Settings::for_new_device()
        };
        assert!(s.choose_method(key));
        s
    }

    #[test]
    fn makkah_isha_is_90_minutes_after_maghrib_and_120_in_ramadan() {
        let s = with_method(UMM_AL_QURA, 21.4225, 39.8262, "Asia/Riyadh");
        for (day, minutes) in [
            ("2026-02-17", 90),
            ("2026-02-18", 120),
            ("2026-03-19", 120),
            ("2026-03-20", 90),
        ] {
            let c = compute_for_settings(day.parse().unwrap(), &s).unwrap();
            assert_eq!((c.isha - c.maghrib).num_minutes(), minutes, "{day}");
        }
    }
}
