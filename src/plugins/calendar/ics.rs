//! Reads an iCal file: its lines and values, the VEVENTs in them, and from recurring ones the next
//! occurrences. Fetching the file and merging several calendars happens elsewhere.

use std::borrow::Cow;
use std::collections::HashSet;
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use rrule::{Frequency, RRule, RRuleSet};

use super::fetch::Error;
use super::google::api::{clean, day_start, days_later, sane, short_uid};
use super::zones::zone;
use super::{Ev, ParseStats, MAX_APPTS};

/// Time limit for computing a whole file, whatever it contains. On a fast PC, 3000 weekly
/// series since 2005 take a good second; small Pis are several times slower.
const LIMIT: Duration = Duration::from_secs(5);
/// Longest rule: long lists cost time at every step.
const MAX_RULE: usize = 500;
/// Occurrences of a series are computed this far ahead.
const HORIZON: TimeDelta = TimeDelta::days(400);

/// Unfolds iCal lines (continuation lines start with a space or tab).
fn unfold(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in s.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if (line.starts_with(' ') || line.starts_with('\t')) && !out.is_empty() {
            out.last_mut().unwrap().push_str(&line[1..]);
        } else {
            out.push(line.to_string());
        }
    }
    out
}

/// Property line "NAME;params:value" -> (name, params, value). Inside quotes, a parameter may
/// itself contain colons.
fn split_prop(line: &str) -> Option<(&str, &str, &str)> {
    let mut quoted = false;
    let colon = line.find(|c| {
        quoted ^= c == '"';
        c == ':' && !quoted
    })?;
    let (left, right) = (&line[..colon], &line[colon + 1..]);
    let (name, params) = match left.find(';') {
        Some(semi) => (&left[..semi], &left[semi + 1..]),
        None => (left, ""),
    };
    Some((name, params, right))
}

fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        match (c, chars.as_str().chars().next()) {
            ('\\', Some(next @ ('n' | 'N' | ',' | ';' | '\\'))) => {
                out.push(if matches!(next, 'n' | 'N') { ' ' } else { next });
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

/// Zone from `TZID`, with or without quotes. An unknown name is taken as the configured zone;
/// `None` = no `TZID`.
fn tzid(params: &str, tz: Tz) -> Option<Tz> {
    let v = params.strip_prefix("TZID=");
    let v = v.or_else(|| Some(params.split_once(";TZID=")?.1))?;
    let name = match v.strip_prefix('"') {
        Some(v) => v.split('"').next(),
        None => v.split(';').next(),
    };
    Some(name.and_then(zone).unwrap_or(tz))
}

/// The dates of `line` as property `name`, the way `rrule` reads them: with an IANA zone or
/// without parameters, as it rejects those it does not know.
fn date_line(name: &str, line: &str, tz: Tz) -> String {
    let (_, params, value) = split_prop(line).unwrap_or_default();
    match tzid(params, tz) {
        Some(zone) => format!("{name};TZID={zone}:{value}"),
        None => format!("{name}:{value}"),
    }
}

/// The rule with `UNTIL` as `rrule` demands it: in UTC, unless the start is floating. Many programs
/// write a bare date or local time there; a bare date includes that day. `start`: params and value
/// of `DTSTART`.
fn rule_line<'a>(rule: &'a str, (params, value): (&str, &str), tz: Tz) -> Cow<'a, str> {
    let as_is = Cow::Borrowed(rule);
    let Some((head, rest)) = rule.split_once("UNTIL=") else {
        return as_is;
    };
    let (until, tail) = rest.split_at(rest.find(';').unwrap_or(rest.len()));
    if value.len() == 8 || until.ends_with('Z') {
        return as_is;
    }
    let mut until = match until.len() {
        8 => format!("{until}T235959"),
        _ => until.to_string(),
    };
    let zone = match value.ends_with('Z') {
        true => Some(Tz::UTC),
        false => tzid(params, tz),
    };
    if let Some(zone) = zone {
        let params = format!("TZID={zone}");
        let Some((at, _)) = parse_dt(&params, &until, tz) else {
            return as_is;
        };
        until = at.format("%Y%m%dT%H%M%SZ").to_string();
    }
    Cow::Owned(format!("{head}UNTIL={until}{tail}"))
}

/// Date/time from an iCal value -> (UTC, all_day). In the repeated hour of a DST change the
/// earlier one applies; a local time inside the gap does not exist.
fn parse_dt(params: &str, value: &str, tz: Tz) -> Option<(DateTime<Utc>, bool)> {
    if value.len() == 8 {
        let d = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        return Some((day_start(d, tz)?, true));
    }
    let is_utc = value.ends_with('Z');
    let v = value.trim_end_matches('Z');
    let ndt = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S")
        .ok()
        .filter(sane)?;
    if is_utc {
        Some((Utc.from_utc_datetime(&ndt), false))
    } else {
        let zone = tzid(params, tz).unwrap_or(tz);
        let dt = zone.from_local_datetime(&ndt).earliest()?;
        Some((dt.with_timezone(&Utc), false))
    }
}

/// The name the calendar gives itself (`X-WR-CALNAME`).
pub(super) fn calendar_name(ics: &str) -> Option<String> {
    let lines = unfold(ics.split_once("BEGIN:VEVENT").map_or(ics, |(head, _)| head));
    let props = lines.iter().filter_map(|l| split_prop(l));
    let mut names = props.filter(|(name, ..)| *name == "X-WR-CALNAME");
    let name = clean(&unescape(names.next()?.2));
    (!name.is_empty()).then_some(name)
}

/// The lines of each VEVENT. An alarm inside an event is left out: it has a title, a duration and
/// a UID of its own.
fn event_blocks(lines: &[String]) -> Vec<Vec<&str>> {
    let mut blocks = Vec::new();
    let mut cur: Option<Vec<&str>> = None;
    let mut alarm = false;
    for l in lines {
        if l.starts_with("BEGIN:VALARM") || l.starts_with("END:VALARM") {
            alarm = l.starts_with("BEGIN");
        } else if l.starts_with("BEGIN:VEVENT") {
            (cur, alarm) = (Some(Vec::new()), false);
        } else if l.starts_with("END:VEVENT") {
            blocks.extend(cur.take());
        } else if let Some(b) = cur.as_mut().filter(|_| !alarm) {
            b.push(l);
        }
    }
    blocks
}

/// One VEVENT as the file has it.
#[derive(Default)]
struct Event<'a> {
    summary: String,
    uid: &'a str,
    cancelled: bool,
    /// The whole `DTSTART` line; `start` is `None` if it cannot be read.
    start_line: Option<&'a str>,
    /// With "all day".
    start: Option<(DateTime<Utc>, bool)>,
    end: Option<DateTime<Utc>>,
    duration: Option<TimeDelta>,
    rule: Option<&'a str>,
    /// `EXDATE` and `RDATE` lines with their names.
    dates: Vec<(&'a str, &'a str)>,
    /// A moved or changed instance of a series (`RECURRENCE-ID`) ...
    is_override: bool,
    /// ... and the original time of the instance it replaces, if readable.
    replaces: Option<i64>,
}

impl<'a> Event<'a> {
    fn read(lines: &[&'a str], tz: Tz) -> Self {
        let mut e = Self::default();
        for &l in lines {
            let Some((name, params, value)) = split_prop(l) else {
                continue;
            };
            match name {
                "SUMMARY" => e.summary = clean(&unescape(value)),
                "UID" => e.uid = value,
                "STATUS" => e.cancelled = value.eq_ignore_ascii_case("CANCELLED"),
                "RECURRENCE-ID" => {
                    e.is_override = true;
                    e.replaces = parse_dt(params, value, tz).map(|(d, _)| d.timestamp());
                }
                "DTSTART" => {
                    e.start = parse_dt(params, value, tz);
                    e.start_line = Some(l);
                }
                "DTEND" => e.end = parse_dt(params, value, tz).map(|(d, _)| d),
                "DURATION" => e.duration = parse_duration(value),
                "RRULE" => e.rule = Some(l),
                "EXDATE" | "RDATE" => e.dates.push((name, l)),
                _ => {}
            }
        }
        if e.summary.is_empty() {
            e.summary = "(no title)".to_string();
        }
        e
    }

    /// The `DTSTART` line of a recurring event: it has a rule or further dates.
    fn series(&self) -> Option<&'a str> {
        let recurs = self.rule.is_some() || self.dates.iter().any(|(name, _)| *name == "RDATE");
        self.start_line.filter(|_| recurs && !self.is_override)
    }
}

/// The rule of a series with its start, exceptions and further dates; `None` = unreadable or too
/// expensive.
fn rule_set(start_line: &str, e: &Event, tz: Tz) -> Option<RRuleSet> {
    let mut spec = date_line("DTSTART", start_line, tz);
    match e.rule {
        Some(rule) if rule.len() > MAX_RULE => return None,
        Some(rule) => {
            let (_, params, value) = split_prop(start_line).unwrap_or_default();
            spec += &format!("\n{}", rule_line(rule, (params, value), tz));
        }
        // Without a rule `rrule` does not count the start itself.
        None => spec += &format!("\n{}", date_line("RDATE", start_line, tz)),
    }
    for (name, line) in &e.dates {
        spec += &format!("\n{}", date_line(name, line, tz));
    }
    let set = spec.parse::<RRuleSet>().ok()?;
    // `limit()`: the search for the next occurrence must end, too.
    set.get_rrule().iter().all(quick).then(|| set.limit())
}

/// Start and end of one occurrence.
type Span = (DateTime<Utc>, DateTime<Utc>);

/// The computation of one file.
struct Run {
    tz: Tz,
    now: DateTime<Utc>,
    started: Instant,
}

impl Run {
    fn in_time(&self) -> Result<(), Error> {
        match self.started.elapsed() < LIMIT {
            true => Ok(()),
            false => Err(Error::TooComplex),
        }
    }

    /// Start and end of the next occurrences of a series, including one that is still running,
    /// without those that `replaced` names.
    ///
    /// `floating`: an all-day DATE, or local time without TZID/Z. rrule 0.14 places it in the time
    /// zone of the MACHINE (Tz::LOCAL), not the configured one. Each occurrence is therefore
    /// reinterpreted as wall-clock time in `tz` ([`floating_occurrence`]). Rewriting to TZID is not
    /// an option: with TZID, rrule requires UNTIL in UTC, so a floating UNTIL would drop the whole
    /// series.
    fn next_occurrences(
        &self,
        set: &RRuleSet,
        floating: bool,
        length: Length,
        replaced: impl Fn(DateTime<Utc>) -> bool,
    ) -> Result<Vec<Span>, Error> {
        // Floating series get one more day because the machine's zone and the target zone can be
        // hours apart.
        let mut from = self.now - length.at_most();
        if floating {
            from -= TimeDelta::days(1);
        }
        let horizon = self.now + HORIZON;
        let mut next: Vec<Span> = Vec::new();
        for occ in set {
            self.in_time()?;
            if occ < from {
                continue;
            }
            if occ > horizon || next.len() == MAX_APPTS {
                break;
            }
            let start = if floating {
                let all_day = matches!(length, Length::Days(_));
                floating_occurrence(occ.naive_local(), all_day, self.tz)
            } else {
                Some(occ.with_timezone(&Utc))
            };
            let Some(start) = start.filter(|s| !replaced(*s)) else {
                continue;
            };
            // A date can be listed twice.
            let known = next.last().is_some_and(|(last, _)| *last == start);
            let end = length.end(start, self.tz).filter(|end| *end >= self.now);
            next.extend(end.filter(|_| !known).map(|end| (start, end)));
        }
        Ok(next)
    }
}

/// Computes for up to [`LIMIT`] at a stretch: never call it directly on an async thread.
pub(super) fn parse_ics(
    ics: &str,
    tz: Tz,
    now: DateTime<Utc>,
    out: &mut Vec<Ev>,
) -> Result<ParseStats, Error> {
    let started = Instant::now();
    let run = Run { tz, now, started };
    let mut stats = ParseStats::default();
    let lines = unfold(ics);
    let mut events = Vec::new();
    for block in event_blocks(&lines) {
        run.in_time()?;
        events.push(Event::read(&block, tz));
    }
    // (UID, original time) of the instances that an event of their own replaces.
    let overrides: HashSet<(&str, i64)> = events
        .iter()
        .filter_map(|e| Some((e.uid, e.replaces?)))
        .collect();

    for e in events {
        run.in_time()?;
        if e.cancelled {
            continue;
        }
        let Some((start, all_day)) = e.start else {
            // DTSTART was present but could not be parsed: count the dropped event.
            if e.start_line.is_some() {
                stats.dropped_dtstart += 1;
            }
            continue;
        };
        let by_duration = || start.checked_add_signed(e.duration?).filter(sane);
        let length = Length::new(start, e.end.or_else(by_duration), all_day);
        let set = e.series().map(|line| (line, rule_set(line, &e, tz)));
        let occurrences = match set {
            Some((line, Some(set))) => {
                let replaced = |at: DateTime<Utc>| overrides.contains(&(e.uid, at.timestamp()));
                run.next_occurrences(&set, is_floating(line), length, replaced)?
            }
            unreadable => {
                stats.dropped_rrule += usize::from(unreadable.is_some());
                // The first date alone would be wrong for a rule: it may be years ago.
                let single = e.rule.is_none() || e.is_override;
                let end = length.end(start, tz).filter(|_| single);
                end.map(|end| (start, end)).into_iter().collect()
            }
        };
        let uid = short_uid(e.uid);
        out.extend(occurrences.into_iter().map(|(start, end)| Ev {
            start,
            end,
            summary: e.summary.clone(),
            all_day,
            uid: uid.clone(),
        }));
    }
    Ok(stats)
}

/// Does `rrule` get from one occurrence to the next quickly? [`LIMIT`] does not apply in
/// between. At minute and second frequency with `BY…` it searches for seconds on end; many
/// times per day are generated for a whole year at once.
fn quick(rule: &RRule) -> bool {
    let times = [
        rule.get_by_hour(),
        rule.get_by_minute(),
        rule.get_by_second(),
    ];
    let per_day: usize = times.iter().map(|t| t.len().max(1)).product();
    let fine = matches!(rule.get_freq(), Frequency::Minutely | Frequency::Secondly);
    per_day <= 100 && !(fine && rule.to_string().contains(";BY"))
}

/// How long an event lasts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Length {
    /// All-day. Counted in days because a day can have 23 or 25 hours.
    Days(i64),
    Time(TimeDelta),
}

impl Length {
    /// All-day events last at least one day, even if `DTEND` is missing or equal to `DTSTART`:
    /// otherwise the event would count as over right after midnight. Negative durations (DTEND
    /// before DTSTART) become 0.
    fn new(start: DateTime<Utc>, end: Option<DateTime<Utc>>, all_day: bool) -> Self {
        let time = end.map(|e| e - start).unwrap_or_default();
        match all_day {
            true => Self::Days((time + TimeDelta::hours(12)).num_days().max(1)),
            false => Self::Time(time.max(TimeDelta::zero())),
        }
    }

    fn end(self, start: DateTime<Utc>, tz: Tz) -> Option<DateTime<Utc>> {
        match self {
            Self::Days(days) => days_later(start, days, tz),
            Self::Time(time) => start.checked_add_signed(time).filter(sane),
        }
    }

    /// An occurrence that began at most this long ago can still be running.
    fn at_most(self) -> TimeDelta {
        match self {
            Self::Days(days) => TimeDelta::days(days) + TimeDelta::hours(1),
            Self::Time(time) => time,
        }
    }
}

/// iCal duration such as `PT1H30M`, `P1D` or `P2W`; `None` = unreadable or negative.
fn parse_duration(v: &str) -> Option<TimeDelta> {
    let v = v.strip_prefix('+').unwrap_or(v).strip_prefix('P')?;
    let (mut secs, mut digits, mut time, mut any) = (0i64, String::new(), false, false);
    for c in v.chars() {
        let unit = match (c, time) {
            ('0'..='9', _) => {
                digits.push(c);
                continue;
            }
            ('T', false) if digits.is_empty() => {
                time = true;
                continue;
            }
            ('W', false) => 7 * 86_400,
            ('D', false) => 86_400,
            ('H', true) => 3600,
            ('M', true) => 60,
            ('S', true) => 1,
            _ => return None,
        };
        let n: i64 = digits.parse().ok()?;
        secs = secs.checked_add(n.checked_mul(unit)?)?;
        digits.clear();
        any = true;
    }
    let done = any && digits.is_empty();
    done.then(|| TimeDelta::try_seconds(secs)).flatten()
}

/// Is the DTSTART line "floating" (no TZID parameter and no UTC `Z`)? All-day values
/// (`VALUE=DATE`) are always floating.
fn is_floating(dtstart_line: &str) -> bool {
    match split_prop(dtstart_line) {
        Some((_, params, value)) => tzid(params, Tz::UTC).is_none() && !value.ends_with('Z'),
        None => false,
    }
}

/// Interprets the wall-clock time of a floating occurrence in the configured time zone. Inside
/// a DST gap the local time does not exist -> `None` (the occurrence is dropped, as in
/// `parse_dt`; a whole day always exists); in the repeated hour the earlier one applies.
fn floating_occurrence(wall: NaiveDateTime, all_day: bool, tz: Tz) -> Option<DateTime<Utc>> {
    if all_day {
        return day_start(wall.date(), tz);
    }
    tz.from_local_datetime(&wall)
        .earliest()
        .map(|d| d.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    const TZ: Tz = chrono_tz::Europe::Zurich;

    /// Fixed "now" for reproducible RRULE tests: 2026-11-01 (Sunday).
    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap()
    }

    fn parse(ics: &str) -> Vec<Ev> {
        let mut out = Vec::new();
        assert!(parse_ics(ics, TZ, now(), &mut out).is_ok());
        out
    }

    #[test]
    fn unfold_joins_continuation_lines() {
        let s = "SUMMARY:Long\r\n er title\r\nUID:x";
        assert_eq!(unfold(s), vec!["SUMMARY:Longer title", "UID:x"]);
    }

    #[test]
    fn split_prop_separates_name_params_value() {
        assert_eq!(split_prop("UID:abc"), Some(("UID", "", "abc")));
        assert_eq!(
            split_prop("DTSTART;VALUE=DATE:20261105"),
            Some(("DTSTART", "VALUE=DATE", "20261105"))
        );
        assert_eq!(split_prop("no-colon"), None);
    }

    #[test]
    fn unescape_basics() {
        assert_eq!(unescape("a\\, b\\; c\\nd"), "a, b; c d");
        assert_eq!(unescape("path\\\\end"), "path\\end");
        assert_eq!(unescape("C:\\\\new\\x\\"), "C:\\new\\x\\");
    }

    #[test]
    fn parse_dt_date_only_is_all_day() {
        let (dt, all_day) = parse_dt("VALUE=DATE", "20261105", TZ).unwrap();
        assert!(all_day);
        // Midnight in Zurich (CET = UTC+1) -> 23:00 UTC on the previous day.
        assert_eq!(dt, Utc.with_ymd_and_hms(2026, 11, 4, 23, 0, 0).unwrap());
    }

    #[test]
    fn parse_dt_utc_and_tzid() {
        let (z, all_day) = parse_dt("", "20261102T090000Z", TZ).unwrap();
        assert!(!all_day);
        assert_eq!(z, Utc.with_ymd_and_hms(2026, 11, 2, 9, 0, 0).unwrap());
        // Local time with TZID -> converted to UTC (CET: 09:00 -> 08:00Z).
        let (local, _) = parse_dt("TZID=Europe/Zurich", "20261102T090000", TZ).unwrap();
        assert_eq!(local, Utc.with_ymd_and_hms(2026, 11, 2, 8, 0, 0).unwrap());
    }

    #[test]
    fn single_event_with_duration() {
        let ics = "BEGIN:VEVENT\nUID:a\nSUMMARY:Dentist\n\
                   DTSTART:20261105T080000Z\nDTEND:20261105T084500Z\nEND:VEVENT";
        let evs = parse(ics);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].summary, "Dentist");
        assert_eq!(evs[0].end - evs[0].start, chrono::Duration::minutes(45));
        assert!(!evs[0].all_day);
    }

    #[test]
    fn cancelled_is_skipped() {
        let ics = "BEGIN:VEVENT\nUID:a\nSTATUS:CANCELLED\n\
                   DTSTART:20261105T080000Z\nEND:VEVENT";
        assert_eq!(parse(ics).len(), 0);
    }

    #[test]
    fn missing_title_fallback() {
        let ics = "BEGIN:VEVENT\nUID:a\nDTSTART:20261105T080000Z\nEND:VEVENT";
        assert_eq!(parse(ics)[0].summary, "(no title)");
    }

    /// Like [`parse`], but timed and with separate VEVENTs.
    fn timed(events: &[String]) -> (Result<ParseStats, Error>, Vec<Ev>, Duration) {
        let blocks = events.iter();
        let ics: String = blocks
            .map(|e| format!("BEGIN:VEVENT\n{e}\nEND:VEVENT\n"))
            .collect();
        let (mut out, t) = (Vec::new(), Instant::now());
        let stats = parse_ics(&ics, TZ, now(), &mut out);
        (stats, out, t.elapsed())
    }

    fn series(start: &str, rule: &str) -> String {
        format!("UID:{rule}\nSUMMARY:x\nDTSTART{start}\nRRULE:{rule}")
    }

    #[test]
    fn one_deadline_applies_to_the_whole_file() {
        let second = series(":19700101T000000Z", "FREQ=SECONDLY");
        let daily = series(":19000101T000000Z", "FREQ=DAILY");
        for events in [vec![second], vec![daily; 5000]] {
            let (stats, _, took) = timed(&events);
            assert!(matches!(stats, Err(Error::TooComplex)));
            assert!(took < LIMIT + Duration::from_secs(1), "{took:?}");
        }
    }

    /// Here `rrule` computes for a long time or needs a lot of memory before it yields an
    /// occurrence.
    #[test]
    fn rules_without_occurrences_block_nothing() {
        let all = |n: u32| (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        let times = format!(
            "BYHOUR={};BYMINUTE={};BYSECOND={}",
            all(24),
            all(60),
            all(60)
        );
        let days = "BYDAY=MO,TU,WE,TH,FR,SA,SU";
        let rules = [
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30".to_string(),
            "FREQ=DAILY;BYMONTH=2;BYMONTHDAY=30".into(),
            "FREQ=HOURLY;INTERVAL=7;BYHOUR=3;BYSETPOS=2".into(),
            "FREQ=SECONDLY;INTERVAL=61;BYMONTHDAY=20;BYYEARDAY=39;BYMINUTE=43,46;BYSECOND=6,4;\
             BYSETPOS=-1"
                .into(),
            "FREQ=SECONDLY;INTERVAL=11;BYMINUTE=21,16;BYSECOND=12,5;BYSETPOS=-23".into(),
            format!("FREQ=YEARLY;{days};{times}"),
            format!(
                "FREQ=DAILY;BYDAY=MO;BYSETPOS={}",
                vec!["366"; 500_000].join(",")
            ),
        ];
        let mut events: Vec<String> = rules
            .iter()
            .map(|r| series(":19700101T000000Z", r))
            .collect();
        // Every part of this name could be a zone.
        let zone = "/a".repeat(500_000);
        events.push(format!("DTSTART;TZID={zone}:19700101T000000"));
        events.push("UID:good\nSUMMARY:good\nDTSTART:20261105T080000Z".into());
        let (stats, out, took) = timed(&events);
        assert!(took < LIMIT, "{took:?}");
        assert_eq!(stats.unwrap().dropped_rrule, 4);
        assert!(out.iter().any(|e| e.summary == "good"));
    }

    #[test]
    fn absurd_times_break_nothing() {
        let far = "+262142 12 31T000000Z";
        let starts = [
            ":20260101T000000Z",
            ":20261105T080000Z",
            ";VALUE=DATE:20261105",
        ];
        let ends = [
            format!("DTEND:{far}"),
            "DTEND:99981231T235959Z".into(),
            "DURATION:P95000000D".into(),
            "DURATION:PT9000000000000000S".into(),
            format!("RDATE:{far}"),
            format!("RECURRENCE-ID:{far}"),
        ];
        let mut events = Vec::new();
        for (start, end) in starts.iter().flat_map(|s| ends.iter().map(move |e| (s, e))) {
            events.push(format!("SUMMARY:x\nDTSTART{start}\n{end}"));
            for rule in ["FREQ=DAILY", "FREQ=YEARLY;UNTIL=99991231T235959Z"] {
                events.push(format!("SUMMARY:x\nDTSTART{start}\n{end}\nRRULE:{rule}"));
            }
        }
        for start in [far, "-262143 01 01T000000Z", "99991231T235959Z", "00000101"] {
            events.push(format!("SUMMARY:x\nDTSTART:{start}\nRRULE:FREQ=DAILY"));
        }
        let (stats, out, _) = timed(&events);
        assert_eq!(stats.unwrap().dropped_dtstart, 4);
        assert!(!out.is_empty());
        for e in &out {
            let _ = crate::plugins::calendar::to_appt(e, TZ);
            assert!((2026..9999).contains(&e.end.year()), "{}", e.end);
        }
    }

    #[test]
    fn texts_are_truncated_and_cleaned() {
        let long = "ä".repeat(1_000_000);
        let name = format!("BEGIN:VCALENDAR\nX-WR-CALNAME:{long}\n");
        assert_eq!(calendar_name(&name).unwrap().chars().count(), 200);
        let rule = "RRULE:FREQ=DAILY";
        for rule in ["", rule] {
            let start = "DTSTART:20261105T080000Z";
            let (_, out, _) = timed(&[
                format!("UID:{long}\nSUMMARY:{long}\n{start}\n{rule}"),
                format!("UID:short\nSUMMARY: a\tb\u{1b}[1m\\nc \n{start}\n{rule}"),
                format!("SUMMARY: \u{7}\n{start}\n{rule}"),
            ]);
            let last = out.len() / 3;
            assert_eq!(out[0].summary.chars().count(), 200);
            assert_eq!(out[0].uid, "", "too long means unknown");
            assert_eq!(out[last].summary, "a b [1m c");
            assert_eq!(out[last].uid, "short");
            assert_eq!(out[2 * last].summary, "(no title)");
        }
    }

    #[test]
    fn old_series_stay_correct() {
        let starts = |start: &str, rule: &str| -> Vec<String> {
            let (stats, out, _) = timed(&[series(start, rule)]);
            assert!(stats.unwrap() == ParseStats::default());
            let local = out.iter().map(|e| e.start.with_timezone(&TZ));
            local.map(|s| s.format("%F %H:%M").to_string()).collect()
        };
        assert_eq!(
            starts(";VALUE=DATE:19500315", "FREQ=YEARLY"),
            ["2027-03-15 00:00"]
        );
        // This is how Apple writes birthdays without a year.
        assert_eq!(
            starts(
                ";VALUE=DATE:16040229",
                "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=-1"
            ),
            ["2027-02-28 00:00"]
        );
        let weekly = starts(
            ";TZID=Europe/Zurich:20050103T090000",
            "FREQ=WEEKLY;BYDAY=MO",
        );
        assert_eq!(weekly.len(), MAX_APPTS);
        assert_eq!(weekly[..2], ["2026-11-02 09:00", "2026-11-09 09:00"]);
        assert_eq!(
            starts(":20050103T090000Z", "FREQ=WEEKLY;INTERVAL=2;COUNT=571"),
            ["2026-11-09 10:00"]
        );
    }

    #[test]
    fn rrule_expands_up_to_max() {
        let ics = "BEGIN:VEVENT\nUID:w\nSUMMARY:Standup\n\
                   DTSTART:20261102T090000Z\nRRULE:FREQ=WEEKLY;COUNT=20\nEND:VEVENT";
        let evs = parse(ics);
        // Capped at MAX_APPTS; first occurrence 2026-11-02 09:00Z.
        assert_eq!(evs.len(), MAX_APPTS);
        assert_eq!(
            evs[0].start,
            Utc.with_ymd_and_hms(2026, 11, 2, 9, 0, 0).unwrap()
        );
        assert_eq!(
            evs[1].start,
            Utc.with_ymd_and_hms(2026, 11, 9, 9, 0, 0).unwrap()
        );
    }

    #[test]
    fn rrule_exdate_excludes() {
        let ics = "BEGIN:VEVENT\nUID:w\nSUMMARY:Standup\n\
                   DTSTART:20261102T090000Z\nRRULE:FREQ=WEEKLY;COUNT=20\n\
                   EXDATE:20261109T090000Z\nEND:VEVENT";
        let evs = parse(ics);
        let excluded = Utc.with_ymd_and_hms(2026, 11, 9, 9, 0, 0).unwrap();
        assert!(evs.iter().all(|e| e.start != excluded));
    }

    #[test]
    fn recurrence_id_override_replaces_instance() {
        // Base series plus one moved instance (same UID) on 9 November.
        let ics = "BEGIN:VEVENT\nUID:w\nSUMMARY:Standup\n\
                   DTSTART:20261102T090000Z\nRRULE:FREQ=WEEKLY;COUNT=20\nEND:VEVENT\n\
                   BEGIN:VEVENT\nUID:w\nSUMMARY:Standup moved\n\
                   RECURRENCE-ID:20261109T090000Z\n\
                   DTSTART:20261109T140000Z\nEND:VEVENT";
        let evs = parse(ics);
        let orig = Utc.with_ymd_and_hms(2026, 11, 9, 9, 0, 0).unwrap();
        let moved = Utc.with_ymd_and_hms(2026, 11, 9, 14, 0, 0).unwrap();
        // The original 09:00 instance is gone, the moved 14:00 one is there.
        assert!(evs.iter().all(|e| e.start != orig));
        assert!(evs
            .iter()
            .any(|e| e.start == moved && e.summary == "Standup moved"));
    }

    // ---- Ongoing and all-day series ----

    #[test]
    fn ongoing_series_is_expanded() {
        // Daily meeting 22:00-02:00 UTC. `now` = 1 November 00:00Z -> the occurrence of 31
        // October (22:00-02:00) is in progress.
        let ics = "BEGIN:VEVENT\nUID:n\nSUMMARY:Night shift\n\
                   DTSTART:20261030T220000Z\nDTEND:20261031T020000Z\n\
                   RRULE:FREQ=DAILY;COUNT=10\nEND:VEVENT";
        let evs = parse(ics);
        let ongoing = Utc.with_ymd_and_hms(2026, 10, 31, 22, 0, 0).unwrap();
        assert!(
            evs.iter()
                .any(|e| e.start == ongoing && e.end > now() && e.start < now()),
            "ongoing occurrence is missing: {:?}",
            evs.iter().map(|e| e.start).collect::<Vec<_>>()
        );
    }

    #[test]
    fn all_day_series_of_today_is_expanded() {
        // Weekly all-day event starting 1 November (midnight in Zurich = 31 October 23:00Z,
        // i.e. BEFORE `now` = 1 November 00:00Z).
        let ics = "BEGIN:VEVENT\nUID:g\nSUMMARY:Garbage collection\n\
                   DTSTART;VALUE=DATE:20261101\nDTEND;VALUE=DATE:20261102\n\
                   RRULE:FREQ=WEEKLY;COUNT=4\nEND:VEVENT";
        let evs = parse(ics);
        let today = Utc.with_ymd_and_hms(2026, 10, 31, 23, 0, 0).unwrap();
        let e = evs
            .iter()
            .find(|e| e.start == today)
            .expect("today's all-day occurrence is missing");
        assert!(e.all_day);
        assert_eq!(e.end - e.start, chrono::Duration::days(1));
        assert!(e.end >= now(), "must not be dropped by the end>=now filter");
    }

    #[test]
    fn past_occurrences_stay_out() {
        // Short event (1 h) in a series that started well before `now`: only occurrences with
        // start >= now - 1h are expanded, not the one from three days ago.
        let ics = "BEGIN:VEVENT\nUID:k\nSUMMARY:Short\n\
                   DTSTART:20261029T090000Z\nDTEND:20261029T100000Z\n\
                   RRULE:FREQ=DAILY;COUNT=10\nEND:VEVENT";
        let evs = parse(ics);
        assert!(evs.iter().all(|e| e.end >= now()), "{:?}", evs.len());
    }

    #[test]
    fn all_day_without_dtend_lasts_one_day() {
        let ics = "BEGIN:VEVENT\nUID:e\nSUMMARY:Holiday\n\
                   DTSTART;VALUE=DATE:20261101\nEND:VEVENT";
        let evs = parse(ics);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].end - evs[0].start, chrono::Duration::days(1));
        assert!(evs[0].end >= now());
    }

    #[test]
    fn length_of_an_event() {
        let s = Utc.with_ymd_and_hms(2026, 10, 31, 23, 0, 0).unwrap();
        let of = |hours: Option<i64>, all_day| {
            let end = hours.map(|h| s + TimeDelta::hours(h));
            Length::new(s, end, all_day)
        };
        assert_eq!(of(Some(1), false), Length::Time(TimeDelta::hours(1)));
        assert_eq!(of(None, false), Length::Time(TimeDelta::zero()));
        // DTEND before DTSTART -> 0 instead of negative.
        assert_eq!(of(Some(-1), false), Length::Time(TimeDelta::zero()));
        // All-day: at least one day; longer ones stay.
        assert_eq!(of(None, true), Length::Days(1));
        assert_eq!(of(Some(72), true), Length::Days(3));
    }

    /// The days of the clock change have 25 and 23 hours.
    #[test]
    fn all_day_events_end_with_their_day() {
        for (day, start, end) in [
            ("20261018", utc(10, 24, 22, 0), utc(10, 25, 23, 0)),
            ("20260322", utc(3, 28, 23, 0), utc(3, 29, 22, 0)),
        ] {
            let ics = format!(
                "BEGIN:VEVENT\nUID:s\nDTSTART;VALUE=DATE:{day}\nRRULE:FREQ=WEEKLY\nEND:VEVENT"
            );
            let mut evs = Vec::new();
            assert!(parse_ics(&ics, TZ, start, &mut evs).is_ok());
            let sunday = evs.iter().find(|e| e.start == start).unwrap();
            assert_eq!(sunday.end, end, "{day}");
        }
    }

    #[test]
    fn floating_detection() {
        assert!(is_floating("DTSTART;VALUE=DATE:20261101"));
        assert!(is_floating("DTSTART:20261101T090000"));
        assert!(!is_floating("DTSTART:20261101T090000Z"));
        assert!(!is_floating("DTSTART;TZID=Europe/Zurich:20261101T090000"));
    }

    #[test]
    fn floating_occurrence_independent_of_the_machine_time_zone() {
        // 1 November 00:00 local time in Zurich = 31 October 23:00Z, wherever the process runs.
        let wall = NaiveDate::from_ymd_opt(2026, 11, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        assert_eq!(
            floating_occurrence(wall, false, TZ),
            Some(Utc.with_ymd_and_hms(2026, 10, 31, 23, 0, 0).unwrap())
        );
        // 02:30 on 2026-03-29 falls into the DST gap and does not exist in Zurich.
        let gap = NaiveDate::from_ymd_opt(2026, 3, 29)
            .unwrap()
            .and_hms_opt(2, 30, 0)
            .unwrap();
        assert_eq!(floating_occurrence(gap, false, TZ), None);
    }

    /// What is over or replaced by a cancelled instance takes no place from later occurrences.
    #[test]
    fn only_occurrences_that_are_shown_count() {
        let of = |ics: &str| parse(ics).iter().filter(|e| e.end >= now()).count();
        // Without a zone the expansion starts a day early.
        let hourly = "BEGIN:VEVENT\nUID:h\nDTSTART:20261001T000000\nDURATION:PT1H\n\
                      RRULE:FREQ=HOURLY;INTERVAL=3\nEND:VEVENT";
        assert_eq!(of(hourly), MAX_APPTS);
        let all_day = "BEGIN:VEVENT\nUID:d\nDTSTART;VALUE=DATE:20261001\nRRULE:FREQ=DAILY\n\
                       END:VEVENT";
        assert_eq!(of(all_day), MAX_APPTS);

        let mut daily = String::from(
            "BEGIN:VEVENT\nUID:m\nDTSTART:20261001T090000Z\nRRULE:FREQ=DAILY\nEND:VEVENT\n",
        );
        for day in 1..=6 {
            daily += &format!(
                "BEGIN:VEVENT\nUID:m\nSTATUS:CANCELLED\nRECURRENCE-ID:2026110{day}T090000Z\n\
                 DTSTART:2026110{day}T090000Z\nEND:VEVENT\n"
            );
        }
        let evs = parse(&daily);
        assert_eq!((evs.len(), evs[0].start), (MAX_APPTS, utc(11, 7, 9, 0)));
    }

    #[test]
    fn further_dates_without_a_rule() {
        let starts = |start: &str, dates: &str| -> Vec<_> {
            let ics = format!("BEGIN:VEVENT\nUID:r\nDTSTART{start}\n{dates}\nEND:VEVENT");
            parse(&ics).iter().map(|e| e.start).collect()
        };
        let past = starts(
            ":20261001T080000Z",
            "RDATE:20261105T080000Z,20261203T080000Z",
        );
        assert_eq!(past, [utc(11, 5, 8, 0), utc(12, 3, 8, 0)]);
        let first = starts(
            ";VALUE=DATE:20261103",
            "RDATE;VALUE=DATE:20261103,20261110\nEXDATE;VALUE=DATE:20261110",
        );
        assert_eq!(first, [utc(11, 2, 23, 0)], "the start counts, once");
        // Unreadable further dates do not cost the event itself.
        let period = starts(
            ":20261105T080000Z",
            "RDATE;VALUE=PERIOD:20261203T080000Z/PT1H",
        );
        assert_eq!(period, [utc(11, 5, 8, 0)]);
    }

    /// RFC 5545 allows any further parameter on a date.
    #[test]
    fn unknown_parameters_do_not_cost_the_series() {
        let ics = "BEGIN:VEVENT\nUID:p\nDTSTART;X-SOURCE=import;VALUE=DATE:20261103\n\
                   RRULE:FREQ=WEEKLY;COUNT=3\nEXDATE;X-SOURCE=import;VALUE=DATE:20261110\n\
                   END:VEVENT";
        let starts: Vec<_> = parse(ics).iter().map(|e| e.start).collect();
        assert_eq!(starts, [utc(11, 2, 23, 0), utc(11, 16, 23, 0)]);
    }

    // ---- Outlook, Apple and other sources ----

    fn utc(month: u32, day: u32, hour: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, month, day, hour, min, 0)
            .unwrap()
    }

    #[test]
    fn windows_zone_in_single_event() {
        let ics = "BEGIN:VEVENT\nUID:a\n\
                   DTSTART;TZID=Eastern Standard Time:20261105T090000\n\
                   DTEND;TZID=Eastern Standard Time:20261105T100000\nEND:VEVENT";
        let evs = parse(ics);
        assert_eq!(
            (evs[0].start, evs[0].end),
            (utc(11, 5, 14, 0), utc(11, 5, 15, 0))
        );
    }

    #[test]
    fn windows_zone_in_series_with_exceptions() {
        let zone = "TZID=W. Europe Standard Time";
        let ics = format!(
            "BEGIN:VEVENT\nUID:w\nDTSTART;{zone}:20261102T090000\n\
             RRULE:FREQ=DAILY;COUNT=4\nEXDATE;{zone}:20261103T090000\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:w\nRECURRENCE-ID;{zone}:20261104T090000\n\
             DTSTART;{zone}:20261104T140000\nEND:VEVENT"
        );
        let mut starts: Vec<_> = parse(&ics).iter().map(|e| e.start).collect();
        starts.sort();
        assert_eq!(
            starts,
            [utc(11, 2, 8, 0), utc(11, 4, 13, 0), utc(11, 5, 8, 0)]
        );
    }

    #[test]
    fn quoted_zone() {
        for rrule in ["", "RRULE:FREQ=DAILY;COUNT=1\n"] {
            let ics = format!(
                "BEGIN:VEVENT\nUID:a\nDTSTART;TZID=\"America/New_York\":20261105T090000\n\
                 {rrule}END:VEVENT"
            );
            let evs = parse(&ics);
            assert_eq!(
                evs.first().map(|e| e.start),
                Some(utc(11, 5, 14, 0)),
                "{rrule}"
            );
        }
    }

    /// Outlook's display name contains a colon and is not a zone: the configured one applies.
    #[test]
    fn unknown_zone_counts_as_local_time() {
        for rrule in ["", "RRULE:FREQ=DAILY;COUNT=1\n"] {
            let ics = format!(
                "BEGIN:VEVENT\nUID:a\nDTSTART;TZID=\"(UTC+01:00) Berlin; Bern\":20261105T090000\n\
                 {rrule}END:VEVENT"
            );
            let evs = parse(&ics);
            assert_eq!(
                evs.first().map(|e| e.start),
                Some(utc(11, 5, 8, 0)),
                "{rrule}"
            );
        }
    }

    #[test]
    fn duration_instead_of_dtend() {
        for (rrule, count) in [("", 1), ("RRULE:FREQ=DAILY;COUNT=2\n", 2)] {
            let ics = format!(
                "BEGIN:VEVENT\nUID:a\nDTSTART:20261105T090000Z\nDURATION:PT1H30M\n{rrule}END:VEVENT"
            );
            let evs = parse(&ics);
            assert_eq!(evs.len(), count);
            assert!(evs.iter().all(|e| (e.end - e.start).num_minutes() == 90));
        }
    }

    /// The default value may be spelled out; it does not mean all-day.
    #[test]
    fn value_date_time_is_not_all_day() {
        let got = parse_dt("VALUE=DATE-TIME", "20261105T090000Z", TZ);
        assert_eq!(got, Some((utc(11, 5, 9, 0), false)));
    }

    #[test]
    fn name_of_the_calendar() {
        let ics =
            "BEGIN:VCALENDAR\r\nX-WR-CALNAME;VALUE=TEXT:Fam\r\n ilie\\, Büro\r\nBEGIN:VEVENT\r\n";
        assert_eq!(calendar_name(ics).as_deref(), Some("Familie, Büro"));
        assert_eq!(calendar_name("X-WR-CALNAME: \n"), None);
        assert_eq!(calendar_name("BEGIN:VEVENT\nX-WR-CALNAME:x"), None);
    }

    #[test]
    fn duration_values() {
        let secs = |v| parse_duration(v).map(|d| d.num_seconds());
        assert_eq!(secs("P1W"), Some(604_800));
        assert_eq!(secs("P15DT5H0M20S"), Some(15 * 86_400 + 5 * 3600 + 20));
        assert_eq!(secs("+PT45M"), Some(2700));
        for bad in [
            "",
            "P",
            "PT",
            "1H",
            "PT1X",
            "P1H",
            "PTH",
            "PT9999999999999999999S",
            "PT9999999999999999M",
        ] {
            assert_eq!(secs(bad), None, "{bad}");
        }
    }

    #[test]
    fn an_alarm_changes_neither_title_nor_duration() {
        let ics = "BEGIN:VEVENT\nUID:a\nSUMMARY:Dentist\nDTSTART:20261105T080000Z\n\
                   DURATION:PT2H\nBEGIN:VALARM\nUID:b\nACTION:EMAIL\n\
                   SUMMARY:Alarm notification\nTRIGGER:-PT15M\nDURATION:PT5M\nREPEAT:2\n\
                   END:VALARM\nEND:VEVENT";
        let e = parse(ics).remove(0);
        assert_eq!((e.summary.as_str(), e.uid.as_str()), ("Dentist", "a"));
        assert_eq!(e.end - e.start, TimeDelta::hours(2));
    }

    /// `UNTIL` as a bare date or in local time, although the standard wants UTC. The last day
    /// counts.
    #[test]
    fn end_of_a_series_in_any_spelling() {
        let zurich = ";TZID=Europe/Zurich:20261103T090000";
        for (start, until) in [
            (zurich, "20261117"),
            (zurich, "20261117T090000"),
            (zurich, "20261117T080000Z"),
            (";TZID=W. Europe Standard Time:20261103T090000", "20261117"),
            (":20261103T080000Z", "20261117"),
            (":20261103T090000", "20261117"),
            (":20261103T090000", "20261117T090000"),
            (";VALUE=DATE:20261103", "20261117"),
        ] {
            for rule in [
                format!("FREQ=WEEKLY;UNTIL={until}"),
                format!("FREQ=WEEKLY;UNTIL={until};WKST=SU"),
            ] {
                let evs = timed(&[series(start, &rule)]).1;
                assert_eq!(evs.len(), 3, "{start} {rule}");
            }
        }
    }

    /// In Cairo the day 2026-04-24 begins at 01:00.
    #[test]
    fn whole_day_without_a_midnight() {
        let now = utc(4, 20, 0, 0);
        let day = "BEGIN:VEVENT\nUID:a\nDTSTART;VALUE=DATE:20260424\nEND:VEVENT";
        let weekly = "BEGIN:VEVENT\nUID:a\nDTSTART;VALUE=DATE:20260417\n\
                      RRULE:FREQ=WEEKLY;COUNT=2\nEND:VEVENT";
        for ics in [day, weekly] {
            let mut out = Vec::new();
            assert!(parse_ics(ics, chrono_tz::Africa::Cairo, now, &mut out).is_ok());
            let starts: Vec<_> = out.iter().map(|e| e.start).collect();
            assert_eq!(starts, [utc(4, 23, 22, 0)], "{ics}");
        }
    }

    /// 02:30 on 2026-10-25 occurs twice in Zurich: the first one applies.
    #[test]
    fn repeated_hour_of_the_dst_change() {
        for params in ["", "TZID=Europe/Zurich"] {
            let got = parse_dt(params, "20261025T023000", TZ);
            assert_eq!(got, Some((utc(10, 25, 0, 30), false)), "{params}");
        }
    }
}
