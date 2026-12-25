//! When the sun crosses the meridian or reaches a height, for a place and a day. A missing event
//! is `None`, and a time may lie on the day before or after: nothing here can panic.
//!
//! The formulas are those of Jean Meeus, "Astronomical Algorithms", 2nd edition (page numbers
//! below), taken over from the crate `salah` 0.7.6 so that every time stays the same to the
//! minute. Its licence:
//!
//! The MIT License (MIT)
//!
//! Copyright (c) 2019-2021-2021 Batoul Apps
//! Copyright (c) 2019-2022 Farhan Ahmed. All rights reserved.
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy of this software
//! and associated documentation files (the "Software"), to deal in the Software without
//! restriction, including without limitation the rights to use, copy, modify, merge, publish,
//! distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
//! Software is furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all copies or
//! substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
//! BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
//! NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
//! DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Offset, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;

/// Height of the sun's centre at sunrise and sunset: refraction and half its disc.
pub const HORIZON: f64 = -50.0 / 60.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    BeforeNoon,
    AfterNoon,
}

/// Position of the sun at 0h UTC, in degrees.
#[derive(Clone, Copy)]
struct Position {
    declination: f64,
    right_ascension: f64,
    /// Apparent sidereal time at Greenwich.
    sidereal_time: f64,
}

/// The sun over a place, from midnight to midnight.
pub struct SolarDay {
    midnight_utc: DateTime<Utc>,
    latitude: f64,
    longitude: f64,
    yesterday: Position,
    today: Position,
    tomorrow: Position,
    /// Approximate noon in days since `midnight_utc`; outside 0..1 near the date line.
    noon: f64,
}

impl SolarDay {
    /// `date` is a day in the time zone `tz`: its noon is on that date there.
    pub fn new(date: NaiveDate, latitude: f64, longitude: f64, tz: Tz) -> Self {
        let midnight_utc = date.and_time(NaiveTime::MIN).and_utc();
        let day = julian_day(date);
        let today = Position::at(day);
        let noon = turn(today.right_ascension - longitude - today.sidereal_time) / 360.0;
        // The formula finds the noon within the UTC day. Of all noons, that of `date` is the one
        // closest to 12:00 on the clock there.
        let midday = midnight_utc + TimeDelta::hours(12);
        let offset = tz.offset_from_utc_datetime(&midday.naive_utc()).fix();
        let expected = 0.5 - f64::from(offset.local_minus_utc()) / 86_400.0;
        Self {
            midnight_utc,
            latitude,
            longitude,
            yesterday: Position::at(day - 1.0),
            today,
            tomorrow: Position::at(day + 1.0),
            noon: noon + (expected - noon).round(),
        }
    }

    /// The sun at its highest (p. 102).
    pub fn noon(&self) -> DateTime<Utc> {
        let hour_angle = self.hour_angle(self.noon);
        let shifted = hour_angle - 360.0 * (hour_angle / 360.0).round();
        self.whole_minute(self.noon - shifted / 360.0)
    }

    /// The sun at `height` degrees (p. 102). `None` if it stays above or below that all day.
    pub fn at_height(&self, height: f64, side: Side) -> Option<DateTime<Utc>> {
        let latitude = self.latitude.to_radians();
        let declination = self.today.declination.to_radians();
        let cosine = (height.to_radians().sin() - latitude.sin() * declination.sin())
            / (latitude.cos() * declination.cos());
        let half_arc = cosine.acos().to_degrees() / 360.0;
        // One correction with the position of the sun at the approximate time.
        let time = match side {
            Side::BeforeNoon => self.noon - half_arc,
            Side::AfterNoon => self.noon + half_arc,
        };
        let declination = self.declination(time).to_radians();
        let hour_angle = self.hour_angle(time).to_radians();
        let reached = (latitude.sin() * declination.sin()
            + latitude.cos() * declination.cos() * hour_angle.cos())
        .asin()
        .to_degrees();
        let correction =
            (reached - height) / (360.0 * declination.cos() * latitude.cos() * hour_angle.sin());
        let time = time + correction;
        // `acos` beyond its range is not a number. Where the sun only grazes the height, the
        // correction can lead past the middle of the night, when it is lowest.
        ((time - self.noon).abs() < 0.5).then(|| self.whole_minute(time))
    }

    /// The shadow of a thing is `factor` times its height longer than at noon. `None` without a
    /// shadow at noon.
    pub fn at_shadow(&self, factor: f64) -> Option<DateTime<Utc>> {
        let from_zenith = (self.latitude - self.today.declination).abs();
        if from_zenith >= 90.0 {
            return None;
        }
        let shadow = factor + from_zenith.to_radians().tan();
        self.at_height((1.0 / shadow).atan().to_degrees(), Side::AfterNoon)
    }

    /// Is the sun up all day where it neither rises nor sets?
    pub fn is_summer(&self) -> bool {
        self.latitude * self.today.declination > 0.0
    }

    /// How far the sun is past the meridian (degrees, whole turns not removed).
    fn hour_angle(&self, time: f64) -> f64 {
        let (before, now, after) = (&self.yesterday, &self.today, &self.tomorrow);
        // Right ascension starts again at 0 once a year.
        let a = turn(now.right_ascension - before.right_ascension);
        let b = turn(after.right_ascension - now.right_ascension);
        let right_ascension = now.right_ascension + interpolated(a, b, time);
        turn(now.sidereal_time + 360.985647 * time) + self.longitude - turn(right_ascension)
    }

    fn declination(&self, time: f64) -> f64 {
        let now = self.today.declination;
        let a = now - self.yesterday.declination;
        let b = self.tomorrow.declination - now;
        now + interpolated(a, b, time)
    }

    /// `time` (days since `midnight_utc`) to the nearest minute.
    fn whole_minute(&self, time: f64) -> DateTime<Utc> {
        let seconds = (time * 86_400.0).floor() as i64;
        self.midnight_utc + TimeDelta::minutes((seconds + 30).div_euclid(60))
    }
}

/// Change since 0h, from the changes `a` over the day before and `b` over this day (p. 24).
fn interpolated(a: f64, b: f64, time: f64) -> f64 {
    time / 2.0 * (a + b + time * (b - a))
}

/// An angle within one turn, 0..360.
fn turn(degrees: f64) -> f64 {
    degrees - 360.0 * (degrees / 360.0).floor()
}

/// Julian day at 0h UTC (p. 60).
fn julian_day(date: NaiveDate) -> f64 {
    const DAY_BEFORE_YEAR_1: f64 = 1_721_424.5;
    DAY_BEFORE_YEAR_1 + f64::from(date.num_days_from_ce())
}

impl Position {
    fn at(julian_day: f64) -> Self {
        const J2000: f64 = 2_451_545.0;
        let days = julian_day - J2000;
        let t = days / 36_525.0; // Julian centuries
        let (t2, t3) = (t * t, t * t * t);
        let sin = |degrees: f64| degrees.to_radians().sin();
        let cos = |degrees: f64| degrees.to_radians().cos();

        // Mean longitudes and the node of the moon's orbit (p. 163, 144)
        let sun = turn(280.4664567 + 36000.76983 * t + 0.0003032 * t2);
        let moon = turn(218.3165 + 481_267.881_3 * t);
        let node = turn(125.04452 - 1_934.136261 * t + 0.0020708 * t2 + t3 / 450_000.0);
        // The sun's true, then apparent longitude (p. 163, 164)
        let anomaly = turn(357.52911 + 35_999.050_29 * t - 0.0001537 * t2);
        let centre = (1.914602 - 0.004817 * t - 0.000014 * t2) * sin(anomaly)
            + (0.019993 - 0.000101 * t) * sin(2.0 * anomaly)
            + 0.000289 * sin(3.0 * anomaly);
        let omega = 125.04 - 1_934.136 * t;
        let longitude = turn(sun + centre - 0.00569 - 0.00478 * sin(omega));
        // Tilt of the earth's axis (p. 147, 165)
        let mean_tilt = 23.439291 - 0.013004167 * t - 0.0000001639 * t2 + 0.0000005036 * t3;
        let tilt = mean_tilt + 0.00256 * cos(omega);
        // Nutation in longitude and in the tilt (p. 144)
        let nutation = (-17.2 * sin(node) - 1.32 * sin(2.0 * sun) - 0.23 * sin(2.0 * moon)
            + 0.21 * sin(2.0 * node))
            / 3_600.0;
        let tilt_nutation = (9.2 * cos(node) + 0.57 * cos(2.0 * sun) + 0.10 * cos(2.0 * moon)
            - 0.09 * cos(2.0 * node))
            / 3_600.0;
        // Sidereal time (p. 88, 165)
        let mean_sidereal =
            turn(280.46061837 + 360.98564736629 * days + 0.000387933 * t2 - t3 / 38_710_000.0);
        let ascension = (cos(tilt) * sin(longitude)).atan2(cos(longitude));
        Self {
            declination: (sin(tilt) * sin(longitude)).asin().to_degrees(),
            right_ascension: turn(ascension.to_degrees()),
            sidereal_time: mean_sidereal + nutation * cos(mean_tilt + tilt_nutation),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    /// Examples 7.a and 25.a of the book: the Julian day and the sun on 13 October 1992.
    #[test]
    fn position_matches_the_book() {
        assert_eq!(julian_day(date("2000-01-01")), 2_451_544.5);
        assert_eq!(julian_day(date("1957-10-04")), 2_436_115.5);
        let sun = Position::at(julian_day(date("1992-10-13")));
        assert!((sun.declination - -7.78507).abs() < 0.0001);
        assert!((sun.right_ascension - 198.38083).abs() < 0.0001);
    }

    /// Sunset in New York at 20:00 local time in May: 24:00 UTC, which is on the next UTC day.
    #[test]
    fn a_time_rounded_to_midnight_belongs_to_the_next_day() {
        let tz = chrono_tz::America::New_York;
        let day = SolarDay::new(date("2026-05-08"), 40.7128, -74.006, tz);
        let sunset = day.at_height(HORIZON, Side::AfterNoon).unwrap();
        assert_eq!(sunset.to_rfc3339(), "2026-05-09T00:00:00+00:00");
    }

    #[test]
    fn a_height_the_sun_does_not_reach_is_none() {
        let oslo = chrono_tz::Europe::Oslo;
        for (day, summer) in [("2026-06-21", true), ("2026-12-21", false)] {
            let day = SolarDay::new(date(day), 69.65, 18.96, oslo);
            assert!(day.at_height(HORIZON, Side::BeforeNoon).is_none());
            assert_eq!(day.is_summer(), summer);
        }
        let berlin = SolarDay::new(date("2026-06-21"), 52.52, 13.405, chrono_tz::Europe::Berlin);
        assert!(berlin.at_height(-16.2, Side::AfterNoon).is_none());
        assert!(berlin.at_height(-14.0, Side::AfterNoon).is_some());
    }
}
