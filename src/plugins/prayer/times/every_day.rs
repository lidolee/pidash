//! Every day of four years at many places: no day is without times unless the sun really stays up
//! or down, and the times are in order and on the right day.

use chrono::{Datelike, Weekday};

use super::*;

const PLACES: &[(&str, f64, f64, &str)] = &[
    ("Winterthur", 47.4988, 8.7237, "Europe/Zurich"),
    ("Berlin", 52.52, 13.405, "Europe/Berlin"),
    ("London", 51.5074, -0.1278, "Europe/London"),
    ("Istanbul", 41.0082, 28.9784, "Europe/Istanbul"),
    ("Moscow", 55.7558, 37.6173, "Europe/Moscow"),
    ("Oslo", 59.9139, 10.7522, "Europe/Oslo"),
    ("Reykjavik", 64.1466, -21.9426, "Atlantic/Reykjavik"),
    ("Rovaniemi", 66.5039, 25.7294, "Europe/Helsinki"),
    ("Tromso", 69.6492, 18.9553, "Europe/Oslo"),
    ("Longyearbyen", 78.2232, 15.6267, "Arctic/Longyearbyen"),
    ("Mecca", 21.4225, 39.8262, "Asia/Riyadh"),
    ("Delhi", 28.6139, 77.209, "Asia/Kolkata"),
    ("Lahore", 31.5204, 74.3587, "Asia/Karachi"),
    ("Dhaka", 23.8103, 90.4125, "Asia/Dhaka"),
    ("Kashgar", 39.4704, 75.9898, "Asia/Shanghai"),
    ("Jakarta", -6.2088, 106.8456, "Asia/Jakarta"),
    ("Tokyo", 35.6762, 139.6503, "Asia/Tokyo"),
    ("Anadyr", 64.7337, 177.4968, "Asia/Anadyr"),
    ("Cairo", 30.0444, 31.2357, "Africa/Cairo"),
    ("Dakar", 14.7167, -17.4677, "Africa/Dakar"),
    ("Nairobi", -1.2921, 36.8219, "Africa/Nairobi"),
    ("Cape Town", -33.9249, 18.4241, "Africa/Johannesburg"),
    ("New York", 40.7128, -74.006, "America/New_York"),
    ("Toronto", 43.6532, -79.3832, "America/Toronto"),
    ("Chicago", 41.8781, -87.6298, "America/Chicago"),
    ("Houston", 29.7604, -95.3698, "America/Chicago"),
    ("Los Angeles", 34.0522, -118.2437, "America/Los_Angeles"),
    ("Anchorage", 61.2181, -149.9003, "America/Anchorage"),
    ("Utqiagvik", 71.2906, -156.7886, "America/Anchorage"),
    ("Adak", 51.88, -176.6581, "America/Adak"),
    ("Quito", -0.1807, -78.4678, "America/Guayaquil"),
    ("Sao Paulo", -23.5505, -46.6333, "America/Sao_Paulo"),
    ("Ushuaia", -54.8019, -68.303, "America/Argentina/Ushuaia"),
    ("Sydney", -33.8688, 151.2093, "Australia/Sydney"),
    ("Auckland", -36.8509, 174.7645, "Pacific/Auckland"),
    ("Chatham Islands", -43.95, -176.55, "Pacific/Chatham"),
    ("Suva", -18.1416, 178.4419, "Pacific/Fiji"),
    ("Apia", -13.8333, -171.7667, "Pacific/Apia"),
    ("Tongatapu", -21.1394, -175.2018, "Pacific/Tongatapu"),
    ("Kiritimati", 1.8721, -157.4278, "Pacific/Kiritimati"),
    ("Honolulu", 21.3069, -157.8583, "Pacific/Honolulu"),
    ("Pago Pago", -14.2756, -170.702, "Pacific/Pago_Pago"),
    ("McMurdo", -77.8419, 166.6863, "Antarctica/McMurdo"),
];

/// Up to here the sun rises and sets every day.
const POLAR_CIRCLE: f64 = 65.7;

fn settings(place: &(&str, f64, f64, &str), high_latitude: bool, method: &str) -> Settings {
    let &(_, latitude, longitude, timezone) = place;
    let mut s = Settings {
        latitude,
        longitude,
        timezone: timezone.into(),
        high_latitude,
        ..Settings::for_new_device()
    };
    assert!(s.choose_method(method), "{method}");
    s
}

fn four_years() -> impl Iterator<Item = NaiveDate> {
    let first = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
    first.iter_days().take(4 * 365 + 1)
}

/// `what` names place, method and rule for the message of a failure.
fn check_day(what: &str, date: NaiveDate, c: &Computed, before: Option<&Computed>, polar: bool) {
    let order = [c.fajr, c.sunrise, c.dhuhr, c.asr, c.maghrib, c.isha];
    // Around the polar night noon and Asr can fall on the same minute.
    let sorted = order
        .windows(2)
        .all(|w| w[0] < w[1] || polar && w[0] == w[1]);
    assert!(sorted, "{what} {date}: {c:?}");
    assert_eq!(c.dhuhr.date_naive(), date, "{what}: {c:?}");
    let Some(b) = before else { return };
    // Around the midnight sun a night can be twice as long as the one before it.
    let after_isha = b.isha <= c.fajr || polar;
    assert!(
        after_isha,
        "{what} {date}: Fajr before Isha of the day before"
    );
    let noons = (c.dhuhr - b.dhuhr).num_minutes();
    assert!((1438..=1442).contains(&noons), "{what} {date}: {noons} min");
}

#[test]
fn every_day_has_its_times_or_a_true_reason() {
    for place in PLACES {
        let (name, latitude, ..) = *place;
        let polar = latitude.abs() > POLAR_CIRCLE;
        for (method, high) in [("mwl", true), ("mwl", false), ("isna", true)] {
            let what = format!("{name}, {method}, rule {high}");
            let s = settings(place, high, method);
            let mut before = None;
            for date in four_years() {
                let times = times_of(date, &s);
                if let Err(why) = times {
                    assert!(polar && !high, "{what} {date}: {why:?}");
                    let summer = (4..=9).contains(&date.month()) == (latitude > 0.0);
                    let expected = match summer {
                        true => NoTimes::NeverSets,
                        false => NoTimes::NeverRises,
                    };
                    assert_eq!(why, expected, "{what} {date}");
                }
                if let Ok(c) = &times {
                    check_day(&what, date, c, before.as_ref(), polar);
                }
                before = times.ok();
            }
        }
    }
}

/// 90 minutes are 90 minutes, also where the sign for Fajr is missing.
#[test]
fn a_fixed_isha_is_exact_at_every_place() {
    for place in PLACES {
        for (method, high) in [
            ("umm-al-qura", true),
            ("umm-al-qura", false),
            ("qatar", true),
        ] {
            let s = settings(place, high, method);
            for date in four_years() {
                let Ok(c) = times_of(date, &s) else { continue };
                let fixed = calculation::method(method).unwrap().isha_minutes(date);
                let got = (c.isha - c.maghrib).num_minutes();
                assert_eq!(got, i64::from(fixed), "{}, {method}, {date}", place.0);
            }
        }
    }
}

/// Days on which an event falls on 24:00 UTC.
#[test]
fn days_with_an_event_at_midnight_utc_have_times() {
    for (name, days) in [
        ("New York", ["2026-05-06", "2026-05-07", "2026-05-08"]),
        ("Toronto", ["2026-04-12", "2026-04-13", "2026-04-14"]),
        ("Dhaka", ["2026-03-21", "2026-03-22", "2026-03-23"]),
        ("Reykjavik", ["2027-06-13", "2027-06-14", "2027-06-15"]),
    ] {
        let place = PLACES.iter().find(|p| p.0 == name).unwrap();
        let s = settings(place, false, "pidash");
        for day in days {
            assert!(times_of(day.parse().unwrap(), &s).is_ok(), "{name} {day}");
        }
    }
}

/// West of the date line's bend the local day begins on the UTC day before.
#[test]
fn friday_noon_is_on_friday_next_to_the_date_line() {
    let friday: NaiveDate = "2026-11-06".parse().unwrap();
    for name in ["Apia", "Tongatapu", "Kiritimati", "Suva", "Auckland"] {
        let place = PLACES.iter().find(|p| p.0 == name).unwrap();
        let c = times_of(friday, &settings(place, true, "pidash")).unwrap();
        assert_eq!(c.dhuhr.weekday(), Weekday::Fri, "{name}");
        assert_eq!(c.fajr.date_naive(), friday, "{name}");
    }
}
