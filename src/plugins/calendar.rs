//! Calendars (plugin): upcoming appointments from every source, that is iCal links from
//! `calendars.txt` and the web UI, and Google and Microsoft accounts ([`feeds`]). They are merged
//! on delivery. Links and tokens stay on the device: never in a response, a log or a command line.

mod accounts;
mod api;
mod consent;
pub(super) mod feeds;
mod fetch;
mod google;
mod ics;
mod link;
mod microsoft;
mod zones;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use chrono::{DateTime, Datelike, TimeDelta, Timelike, Utc};
use chrono_tz::Tz;
use parking_lot::RwLock;
use serde::Serialize;

use super::{Backup, Forget, Plugin, Task};
use crate::env_config::EnvConfig;
use crate::problems::{Level, Problem};
use crate::AppState;
use accounts::Accounts;

/// Nobody notices shorter outages: the appointments stay.
const GRACE: Duration = Duration::from_secs(6 * 3600);

pub(crate) struct Calendar {
    pub(crate) now: RwLock<Now>,
    accounts: Accounts,
}

/// The core and the state of this plugin.
#[derive(Clone)]
pub(crate) struct Ctx {
    core: Arc<AppState>,
    pub(crate) calendar: Arc<Calendar>,
}

impl std::ops::Deref for Ctx {
    type Target = AppState;
    fn deref(&self) -> &AppState {
        &self.core
    }
}

impl Calendar {
    /// Tests keep the connections in memory and read nothing from the environment.
    pub(super) fn from_env() -> Self {
        Self::with_accounts(match cfg!(test) {
            true => Accounts::new(&EnvConfig::default(), None),
            false => Accounts::from_env(),
        })
    }

    fn with_accounts(accounts: Accounts) -> Self {
        Self {
            now: RwLock::default(),
            accounts,
        }
    }

    fn with(self: Arc<Self>, core: &Arc<AppState>) -> Ctx {
        Ctx {
            core: core.clone(),
            calendar: self,
        }
    }
}

impl Plugin for Calendar {
    fn id(&self) -> &'static str {
        "calendar"
    }

    fn routes(self: Arc<Self>, state: &Arc<AppState>) -> Router<Arc<AppState>> {
        let routes = api::router().merge(consent::router());
        routes.with_state(self.with(state)).merge(api::page())
    }

    fn tasks(self: Arc<Self>, state: &Arc<AppState>) -> Vec<Task> {
        let state = self.with(state);
        vec![Task::new("calendar", move || {
            let state = state.clone();
            async move { feeds::run(&state).await }
        })]
    }

    /// The next owner must not see the previous owner's calendars. `calendars.txt` belongs to the
    /// device and stays.
    fn forget_owner(self: Arc<Self>, at: Forget) -> std::io::Result<()> {
        let done = match at {
            Forget::Running(state) => feeds::forget(&self.with(state)),
            Forget::Offline(db) => accounts::forget(db),
        };
        done.map_err(|e| {
            let text = format!("the calendar access could not be deleted: {e}");
            std::io::Error::new(e.kind(), text)
        })
    }

    /// Old versions kept calendar ids here, and those are often email addresses.
    fn backup(&self) -> Backup {
        Backup {
            private: vec!["google"],
            ..Backup::default()
        }
    }

    fn set_up(&self, _: &AppState) -> bool {
        !feeds::connections(&self.now.read()).is_empty()
    }

    fn problem(&self, _: &AppState) -> Option<Problem> {
        problem(self.now.read().failing_for())
    }
}

fn problem(failing: Option<Duration>) -> Option<Problem> {
    let hours = failing.filter(|d| *d >= GRACE)?.as_secs() / 3600;
    Some(Problem {
        id: "calendar",
        level: Level::Warn,
        text: format!("The calendar could not be loaded for {hours} hours. New appointments are missing."),
        hint: Some("Check the internet connection and your calendars under Settings > Calendars. A calendar link may no longer be valid."),
    })
}

#[cfg(test)]
pub(crate) fn of(state: &Arc<AppState>) -> Ctx {
    state.plugins.find::<Calendar>().with(state)
}

/// An appointment, formatted for display (date label, title, time range).
#[derive(Clone, PartialEq, Serialize)]
pub struct Appt {
    /// All-day events have no time.
    pub all_day: bool,
    pub date_label: String, // "Fri 30 Oct"
    /// First day ("2026-10-30") in the configured time zone; the wall display formats it in its
    /// own language.
    pub day: String,
    pub summary: String,
    pub time_label: String, // "09:00 - 09:45" or "all day"
    /// Last day of a multi-day event.
    pub until: Option<String>,
}

/// Raw event, used for sorting and merging.
#[derive(Clone, PartialEq)]
pub(crate) struct Ev {
    pub(crate) start: DateTime<Utc>,
    pub(crate) end: DateTime<Utc>,
    pub(crate) summary: String,
    pub(crate) all_day: bool,
    /// iCal UID; together with the start it identifies the same event in two calendars. Empty =
    /// unknown.
    pub(crate) uid: String,
}

/// Shown for events whose title the user may not see.
const BUSY: &str = "Busy";

/// Last fetched state. It survives an outage; past events are dropped on delivery.
#[derive(Default)]
pub(crate) struct Now {
    feeds: Vec<feeds::Feed>,
    /// Whether the connections have been read at least once.
    ready: bool,
}

impl Now {
    /// The next appointments; `None` = not known yet.
    pub fn upcoming(&self, now: DateTime<Utc>, tz: Tz) -> Option<Vec<Appt>> {
        let list = self.merged(now);
        // Empty means "no appointments" only once every source has answered.
        let waiting = !self.ready || self.feeds.iter().any(feeds::Feed::waiting);
        if list.is_empty() && waiting {
            return None;
        }
        Some(
            list.into_iter()
                .take(MAX_APPTS)
                .map(|e| to_appt(e, tz))
                .collect(),
        )
    }

    /// All sources ordered by start, without past events and without duplicates. If one
    /// calendar has the title and another only [`BUSY`], the title wins.
    fn merged(&self, now: DateTime<Utc>) -> Vec<&Ev> {
        let feeds = self.feeds.iter().flat_map(feeds::Feed::events);
        let mut list: Vec<&Ev> = feeds.filter(|e| e.end >= now).collect();
        list.sort_by_key(|e| (e.start, e.summary == BUSY));
        let mut seen = HashSet::new();
        list.retain(|e| e.uid.is_empty() || seen.insert((e.uid.as_str(), e.start)));
        list
    }

    /// How long a source has been failing (`None` = all fine).
    pub fn failing_for(&self) -> Option<Duration> {
        let feeds = self.feeds.iter().filter_map(feeds::Feed::failing_since);
        feeds.min().map(|t| t.elapsed())
    }

    /// A loaded link with these events.
    #[cfg(test)]
    pub(crate) fn loaded(&mut self, events: Vec<Ev>) {
        let mut feed = feeds::Feed::new(feeds::Source::File("https://h/a.ics".into()));
        let parts = Some(vec![(String::new(), Some(events))]);
        let round = feeds::Round {
            parts,
            ..Default::default()
        };
        feed.apply(round, Utc::now());
        let account = |f: &feeds::Feed| matches!(f.source, feeds::Source::Account(_));
        self.feeds.retain(account);
        self.feeds.push(feed);
        self.ready = true;
    }
}

const MAX_APPTS: usize = 6;
/// Events kept per calendar: [`MAX_APPTS`] are shown, the rest carry the display through an
/// outage.
const KEEP: usize = 50;

/// Counts VEVENTs dropped during a fetch, for one log line per cycle.
#[derive(Default, Clone, PartialEq, Eq)]
struct ParseStats {
    /// The VEVENT has a DTSTART that cannot be parsed (e.g. a local time inside the DST gap):
    /// the event is dropped.
    dropped_dtstart: usize,
    /// A recurring event with an unparsable RRULE: the whole series is dropped.
    dropped_rrule: usize,
}

const WD: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MON: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn to_appt(e: &Ev, tz: Tz) -> Appt {
    let s = e.start.with_timezone(&tz);
    let wd = WD[s.weekday().num_days_from_monday() as usize];
    let mon = MON[(s.month0()) as usize];
    let date_label = format!("{wd} {} {mon}", s.day());

    // An event entered from midnight to midnight covers whole days, like an all-day one.
    let midnight = |t: DateTime<Tz>| t.num_seconds_from_midnight() == 0;
    let whole_days = e.end > e.start && midnight(s) && midnight(e.end.with_timezone(&tz));
    let all_day = e.all_day || whole_days;

    // Last day of a multi-day event. All-day events count days, not hours: on DST changes a day
    // has 23 or 25.
    let dur = e.end - e.start;
    let last = if e.all_day {
        let days = (dur + TimeDelta::hours(12)).num_days();
        s.date_naive() + TimeDelta::days(days - 1)
    } else {
        // The end itself no longer belongs to the event: until midnight is until the day before.
        let last = (e.end - TimeDelta::seconds(1)).max(e.start);
        last.with_timezone(&tz).date_naive()
    };
    let until = (last > s.date_naive() && dur >= TimeDelta::days(1)).then_some(last);
    let time_label = if until.is_some() {
        format!("until {} {}", last.day(), MON[last.month0() as usize])
    } else if all_day {
        "all day".to_string()
    } else {
        let en = e.end.with_timezone(&tz);
        if e.end > e.start {
            format!(
                "{:02}:{:02} - {:02}:{:02}",
                s.hour(),
                s.minute(),
                en.hour(),
                en.minute()
            )
        } else {
            format!("{:02}:{:02}", s.hour(), s.minute())
        }
    };

    Appt {
        all_day,
        date_label,
        day: s.date_naive().to_string(),
        summary: e.summary.clone(),
        time_label,
        until: until.map(|d| d.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_outage_is_reported() {
        assert!(problem(None).is_none());
        assert!(problem(Some(GRACE - Duration::from_secs(1))).is_none());
        let p = problem(Some(GRACE)).unwrap();
        assert_eq!((p.id, p.level), ("calendar", Level::Warn));
        assert!(p.text.contains("for 6 hours"), "{}", p.text);
    }
    use chrono::TimeZone;

    const TZ: Tz = chrono_tz::Europe::Zurich;

    #[test]
    fn to_appt_formats_date_and_time() {
        let start = Utc.with_ymd_and_hms(2026, 11, 2, 8, 0, 0).unwrap(); // Mon, 09:00 CET
        let e = Ev {
            start,
            end: start + chrono::Duration::minutes(45),
            summary: "Meeting".into(),
            all_day: false,
            uid: String::new(),
        };
        let a = to_appt(&e, TZ);
        assert_eq!(a.date_label, "Mon 2 Nov");
        assert_eq!(a.time_label, "09:00 - 09:45");
    }

    #[test]
    fn to_appt_all_day() {
        let start = Utc.with_ymd_and_hms(2026, 11, 2, 0, 0, 0).unwrap();
        let e = Ev {
            start,
            end: start + TimeDelta::days(1),
            summary: "Holiday".into(),
            all_day: true,
            uid: String::new(),
        };
        assert_eq!(to_appt(&e, TZ).time_label, "all day");
    }

    #[test]
    fn to_appt_multi_day_names_the_last_day() {
        let label = |start: (u32, u32), hours: i64, all_day| {
            let day = chrono::NaiveDate::from_ymd_opt(2026, start.0, start.1).unwrap();
            let at = day.and_hms_opt(0, 0, 0).unwrap();
            let start = TZ.from_local_datetime(&at).unwrap().with_timezone(&Utc);
            let e = Ev {
                start,
                end: start + TimeDelta::hours(hours),
                summary: "Vacation".into(),
                all_day,
                uid: String::new(),
            };
            to_appt(&e, TZ).time_label
        };
        assert_eq!(label((11, 2), 14 * 24, true), "until 15 Nov");
        assert_eq!(
            label((10, 24), 2 * 24 + 1, true),
            "until 25 Oct",
            "25-hour day"
        );
        for (day, hours) in [((10, 25), 25), ((10, 25), 24), ((3, 29), 23), ((3, 29), 24)] {
            assert_eq!(label(day, hours, true), "all day", "{day:?} {hours}");
        }
        assert_eq!(label((11, 2), 50, false), "until 4 Nov");
        assert_eq!(label((11, 2), 23, false), "00:00 - 23:00");
    }

    /// The end is exclusive: a timed event that ends at midnight is over when that day begins.
    #[test]
    fn an_end_at_midnight_is_not_a_further_day() {
        let local = |day, hour| {
            let at = TZ.with_ymd_and_hms(2026, 11, day, hour, 0, 0).unwrap();
            at.with_timezone(&Utc)
        };
        let appt = |start, end| {
            let e = Ev {
                start,
                end,
                summary: "x".into(),
                all_day: false,
                uid: String::new(),
            };
            let a = to_appt(&e, TZ);
            (a.all_day, a.time_label)
        };
        let whole = appt(local(2, 0), local(3, 0));
        assert_eq!(whole, (true, "all day".into()));
        let two = appt(local(2, 0), local(4, 0));
        assert_eq!(two, (true, "until 3 Nov".into()));
        let weekend = appt(local(6, 18), local(9, 0));
        assert_eq!(weekend, (false, "until 8 Nov".into()));
        let evening = appt(local(2, 18), local(3, 0));
        assert_eq!(evening, (false, "18:00 - 00:00".into()));
        let point = appt(local(2, 0), local(2, 0));
        assert_eq!(point, (false, "00:00".into()));
    }

    #[test]
    fn past_events_drop_out_without_a_new_fetch() {
        let t0 = Utc.with_ymd_and_hms(2026, 11, 2, 8, 0, 0).unwrap();
        let ev = |h: i64| Ev {
            start: t0 + TimeDelta::hours(h),
            end: t0 + TimeDelta::hours(h + 1),
            summary: h.to_string(),
            all_day: false,
            uid: String::new(),
        };
        let mut c = Now::default();
        assert!(
            c.upcoming(t0, TZ).is_none(),
            "never loaded is not the same as empty"
        );
        c.loaded((0..8).map(ev).collect());
        let at = |h| -> Vec<String> {
            let list = c.upcoming(t0 + TimeDelta::hours(h), TZ).unwrap();
            list.into_iter().map(|a| a.summary).collect()
        };
        assert_eq!(at(0), ["0", "1", "2", "3", "4", "5"]);
        assert_eq!(at(4), ["3", "4", "5", "6", "7"]);
        assert!(at(20).is_empty());
    }

    /// The API labels are English: all weekdays and months, no periods, 24-hour times.
    #[test]
    fn to_appt_date_is_english() {
        let label = |y, m, d| {
            let start = Utc.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap();
            let e = Ev {
                start,
                end: start + chrono::Duration::hours(2),
                summary: "x".into(),
                all_day: false,
                uid: String::new(),
            };
            to_appt(&e, TZ)
        };
        // 2026-12-21 is a Monday.
        let week: Vec<String> = (21..=27).map(|d| label(2026, 12, d).date_label).collect();
        assert_eq!(
            week,
            [
                "Mon 21 Dec",
                "Tue 22 Dec",
                "Wed 23 Dec",
                "Thu 24 Dec",
                "Fri 25 Dec",
                "Sat 26 Dec",
                "Sun 27 Dec"
            ]
        );
        let months: Vec<String> = (1..=12)
            .map(|m| label(2026, m, 1).date_label[6..].to_string())
            .collect();
        assert_eq!(
            months,
            ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        );
        assert_eq!(label(2026, 12, 21).time_label, "13:00 - 15:00");
    }
}
