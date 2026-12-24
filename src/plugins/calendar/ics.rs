//! iCal parser: lines, date values, VEVENTs and expanded recurrences.

use std::borrow::Cow;
use std::collections::HashSet;
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use rrule::{Frequency, RRule, RRuleSet};

use super::fetch::Error;
use super::google::api::{clean, sane, short_uid};
use super::zones::zone;
use super::{Ev, ParseStats, MAX_APPTS};

/// Time limit for computing a whole file, whatever it contains. On a fast PC, 3000 weekly
/// series since 2005 take a good second; small Pis are several times slower.
const LIMIT: Duration = Duration::from_secs(5);
/// Longest rule: long lists cost time at every step.
const MAX_RULE: usize = 500;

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
    v.replace("\\n", " ")
        .replace("\\N", " ")
        .replace("\\,", ",")
        .replace("\\;", ";")
        .replace("\\\\", "\\")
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

/// A line with `TZID` the way `rrule` reads it: with IANA names only.
fn iana_line(line: &str, tz: Tz) -> Cow<'_, str> {
    let zoned = split_prop(line).and_then(|(n, p, v)| Some((n, tzid(p, tz)?, v)));
    match zoned {
        Some((name, zone, value)) => Cow::Owned(format!("{name};TZID={zone}:{value}")),
        None => Cow::Borrowed(line),
    }
}

/// Date/time from an iCal value -> (UTC, all_day). In the repeated hour of a DST change the
/// earlier one applies; a local time inside the gap does not exist.
fn parse_dt(params: &str, value: &str, tz: Tz) -> Option<(DateTime<Utc>, bool)> {
    if value.len() == 8 {
        let d = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        let ndt = d.and_hms_opt(0, 0, 0).filter(sane)?;
        let dt = tz.from_local_datetime(&ndt).earliest()?;
        return Some((dt.with_timezone(&Utc), true));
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

/// Computes for up to [`LIMIT`] at a stretch: never call it directly on an async thread.
pub(super) fn parse_ics(
    ics: &str,
    tz: Tz,
    now: DateTime<Utc>,
    out: &mut Vec<Ev>,
) -> Result<ParseStats, Error> {
    let started = Instant::now();
    let in_time = || match started.elapsed() < LIMIT {
        true => Ok(()),
        false => Err(Error::TooComplex),
    };
    let mut stats = ParseStats::default();
    let lines = unfold(ics);
    // Collect the VEVENT blocks.
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut cur: Option<Vec<&str>> = None;
    for l in &lines {
        if l.starts_with("BEGIN:VEVENT") {
            cur = Some(Vec::new());
        } else if l.starts_with("END:VEVENT") {
            if let Some(b) = cur.take() {
                blocks.push(b);
            }
        } else if let Some(b) = cur.as_mut() {
            b.push(l);
        }
    }

    // Collect overrides (moved or changed single instances): (UID, original time) -> do not
    // expand this instance from the RRULE.
    let mut overrides: HashSet<(&str, i64)> = HashSet::new();
    for b in &blocks {
        in_time()?;
        let mut uid = "";
        let mut rid: Option<i64> = None;
        for l in b {
            if let Some((name, params, value)) = split_prop(l) {
                match name {
                    "UID" => uid = value,
                    "RECURRENCE-ID" => {
                        rid = parse_dt(params, value, tz).map(|(d, _)| d.timestamp())
                    }
                    _ => {}
                }
            }
        }
        if let Some(ts) = rid {
            overrides.insert((uid, ts));
        }
    }

    let horizon = now + chrono::Duration::days(400);
    for b in &blocks {
        in_time()?;
        let mut summary = String::new();
        let mut uid = "";
        let mut cancelled = false;
        let mut is_override = false;
        let mut dtstart: Option<(DateTime<Utc>, bool)> = None;
        let mut dtstart_line: Option<&str> = None;
        let mut dtend: Option<(DateTime<Utc>, bool)> = None;
        let mut duration: Option<TimeDelta> = None;
        let mut rrule_line: Option<&str> = None;
        let mut extra: Vec<&str> = Vec::new(); // EXDATE/RDATE for the RRuleSet

        for l in b {
            if let Some((name, params, value)) = split_prop(l) {
                match name {
                    "SUMMARY" => summary = clean(&unescape(value)),
                    "UID" => uid = value,
                    "STATUS" => cancelled = value.eq_ignore_ascii_case("CANCELLED"),
                    "RECURRENCE-ID" => is_override = true,
                    "DTSTART" => {
                        dtstart = parse_dt(params, value, tz);
                        dtstart_line = Some(l);
                    }
                    "DTEND" => dtend = parse_dt(params, value, tz),
                    "DURATION" => duration = parse_duration(value),
                    "RRULE" => rrule_line = Some(l),
                    "EXDATE" | "RDATE" => extra.push(l),
                    _ => {}
                }
            }
        }

        if cancelled {
            continue;
        }
        let Some((start, all_day)) = dtstart else {
            // DTSTART was present but could not be parsed: count the dropped event.
            if dtstart_line.is_some() {
                stats.dropped_dtstart += 1;
            }
            continue;
        };
        let end = dtend.map(|(e, _)| e);
        let end = end.or_else(|| start.checked_add_signed(duration?).filter(sane));
        let dur = event_duration(start, end, all_day);
        if summary.is_empty() {
            summary = "(no title)".to_string();
        }

        if let (Some(rl), Some(dl)) = (rrule_line, dtstart_line) {
            if !is_override {
                // Recurring: expand the next occurrences.
                let mut spec = format!("{}\n{rl}", iana_line(dl, tz));
                for e in &extra {
                    spec.push('\n');
                    spec.push_str(&iana_line(e, tz));
                }
                let set = (rl.len() <= MAX_RULE).then(|| spec.parse::<RRuleSet>());
                let set = set.and_then(Result::ok);
                if let Some(set) = set.filter(|s| s.get_rrule().iter().all(quick)) {
                    // A "floating" series (all-day DATE, or local time without TZID/Z): rrule
                    // 0.14 places it in the time zone of the MACHINE (Tz::LOCAL), not the
                    // configured one. Each occurrence is therefore reinterpreted as wall-clock
                    // time in `tz` (floating_occurrence). Rewriting to TZID is not an option:
                    // with TZID, rrule requires UNTIL in UTC, so a floating UNTIL would drop
                    // the whole series.
                    let floating = is_floating(dl);
                    // Start at `now - duration` so that ONGOING occurrences (a meeting in
                    // progress, today's all-day event) are kept; past ones are filtered out
                    // later. Floating series get one more day because the machine's zone and
                    // the target zone can be hours apart.
                    let mut window_start = series_window_start(now, dur);
                    if floating {
                        window_start -= chrono::Duration::days(1);
                    }
                    let mut left = MAX_APPTS;
                    // `limit()`: the search for the next occurrence must end, too.
                    for occ in &set.limit() {
                        in_time()?;
                        if occ < window_start {
                            continue;
                        }
                        if occ > horizon || left == 0 {
                            break;
                        }
                        left -= 1;
                        let s = if floating {
                            match floating_occurrence(occ.naive_local(), tz) {
                                Some(s) => s,
                                None => continue,
                            }
                        } else {
                            occ.with_timezone(&Utc)
                        };
                        if overrides.contains(&(uid, s.timestamp())) {
                            continue; // replaced by an override
                        }
                        let Some(end) = s.checked_add_signed(dur).filter(sane) else {
                            continue;
                        };
                        out.push(Ev {
                            start: s,
                            end,
                            summary: summary.clone(),
                            all_day,
                            uid: short_uid(uid),
                        });
                    }
                } else {
                    // RRULE cannot be parsed: count the dropped series.
                    stats.dropped_rrule += 1;
                }
                continue;
            }
        }

        // Single event (or a moved instance).
        out.push(Ev {
            start,
            end: start + dur,
            summary,
            all_day,
            uid: short_uid(uid),
        });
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

/// Duration of an event. All-day events last at least one day, even if `DTEND` is missing or
/// equal to `DTSTART`: otherwise the event would count as over right after midnight. Negative
/// durations (DTEND before DTSTART) become 0.
fn event_duration(
    start: DateTime<Utc>,
    end: Option<DateTime<Utc>>,
    all_day: bool,
) -> chrono::Duration {
    let d = end
        .map(|e| e - start)
        .unwrap_or_else(chrono::Duration::zero)
        .max(chrono::Duration::zero());
    if all_day {
        d.max(chrono::Duration::days(1))
    } else {
        d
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
/// `parse_dt`); in the repeated hour the earlier one applies.
fn floating_occurrence(wall: NaiveDateTime, tz: Tz) -> Option<DateTime<Utc>> {
    tz.from_local_datetime(&wall)
        .earliest()
        .map(|d| d.with_timezone(&Utc))
}

/// Earliest start the RRULE expansion should return: an occurrence that began at most `dur` ago
/// is still running.
fn series_window_start(now: DateTime<Utc>, dur: chrono::Duration) -> DateTime<Utc> {
    now - dur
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
    fn event_duration_rules() {
        let s = Utc.with_ymd_and_hms(2026, 11, 1, 9, 0, 0).unwrap();
        let h = chrono::Duration::hours(1);
        assert_eq!(event_duration(s, Some(s + h), false), h);
        assert_eq!(event_duration(s, None, false), chrono::Duration::zero());
        // DTEND before DTSTART -> 0 instead of negative.
        assert_eq!(
            event_duration(s, Some(s - h), false),
            chrono::Duration::zero()
        );
        // All-day: at least one day; longer ones stay.
        assert_eq!(event_duration(s, None, true), chrono::Duration::days(1));
        assert_eq!(
            event_duration(s, Some(s + chrono::Duration::days(3)), true),
            chrono::Duration::days(3)
        );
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
            floating_occurrence(wall, TZ),
            Some(Utc.with_ymd_and_hms(2026, 10, 31, 23, 0, 0).unwrap())
        );
        // 02:30 on 2026-03-29 falls into the DST gap and does not exist in Zurich.
        let gap = NaiveDate::from_ymd_opt(2026, 3, 29)
            .unwrap()
            .and_hms_opt(2, 30, 0)
            .unwrap();
        assert_eq!(floating_occurrence(gap, TZ), None);
    }

    #[test]
    fn series_window_start_goes_back_by_the_duration() {
        let n = now();
        assert_eq!(
            series_window_start(n, chrono::Duration::hours(2)),
            n - chrono::Duration::hours(2)
        );
        assert_eq!(series_window_start(n, chrono::Duration::zero()), n);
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

    /// 02:30 on 2026-10-25 occurs twice in Zurich: the first one applies.
    #[test]
    fn repeated_hour_of_the_dst_change() {
        for params in ["", "TZID=Europe/Zurich"] {
            let got = parse_dt(params, "20261025T023000", TZ);
            assert_eq!(got, Some((utc(10, 25, 0, 30), false)), "{params}");
        }
    }
}
