//! Google Calendar API v3, read-only: `calendarList.list` and `events.list`. Responses are
//! untrusted data: size is limited, ids and colors are checked, texts are truncated. Errors
//! carry neither token nor address nor event title.

use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, SecondsFormat, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{de::DeserializeOwned, Deserialize};
use url::Url;

use crate::plugins::calendar::feeds::Listed;
use crate::plugins::calendar::fetch::{self, Error};
use crate::plugins::calendar::{Ev, BUSY, KEEP};

const MAX_BYTES: usize = 2 << 20;
/// Guards against endless paging. Google may return empty pages that still have a next page.
const MAX_PAGES: usize = 10;
const PAGE: &str = "100";
/// Same time window as for iCal (`ics::parse_ics`).
const HORIZON: TimeDelta = TimeDelta::days(400);
const MAX_TEXT: usize = 200;

const LIST_FIELDS: &str =
    "nextPageToken,items(id,summary,summaryOverride,backgroundColor,primary,deleted)";
const EVENT_FIELDS: &str = "nextPageToken,accessRole,items(status,summary,visibility,eventType,\
     iCalUID,start(date,dateTime),end(date,dateTime),attendees(self,responseStatus))";

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorInfo,
}

#[derive(Deserialize)]
struct ErrorInfo {
    #[serde(default)]
    errors: Vec<Reason>,
    #[serde(default)]
    details: Vec<Reason>,
}

#[derive(Deserialize)]
struct Reason {
    #[serde(default)]
    reason: String,
}

fn classify(status: u16, body: &[u8], retry_after: Option<Duration>) -> Error {
    match status {
        401 => Error::Unauthorized,
        403 => {
            let info = serde_json::from_slice::<ErrorBody>(body).ok();
            let reasons: Vec<Reason> = info
                .into_iter()
                .flat_map(|b| b.error.errors.into_iter().chain(b.error.details))
                .collect();
            let has = |names: &[&str]| reasons.iter().any(|r| names.contains(&&*r.reason));
            if has(&["accessNotConfigured", "SERVICE_DISABLED"]) {
                Error::ApiOff
            } else if has(&["insufficientPermissions", "ACCESS_TOKEN_SCOPE_INSUFFICIENT"]) {
                Error::Scope
            } else if has(&["forbidden", "requiredAccessLevel"]) {
                Error::Calendar
            } else {
                Error::Busy(retry_after)
            }
        }
        429 | 500..=599 => Error::Busy(retry_after),
        _ => Error::Calendar,
    }
}

/// API access for one consent.
#[derive(Clone, Copy)]
pub(super) struct Api<'a> {
    /// Ends with `/`.
    pub base: &'a str,
    pub token: &'a str,
}

impl Api<'_> {
    /// Without redirects: the token only goes to `base`.
    async fn get<T: DeserializeOwned>(&self, mut url: Url, page: Option<&str>) -> Result<T, Error> {
        if let Some(p) = page {
            url.query_pairs_mut().append_pair("pageToken", p);
        }
        let auth = format!("Authorization: Bearer {}", self.token);
        let r = fetch::request(url.as_str(), &[("header", &auth)], 20, MAX_BYTES).await?;
        if r.status != 200 {
            let e = classify(r.status, &r.body, r.retry_after);
            tracing::debug!(status = r.status, kind = ?e, "google calendar: request rejected");
            return Err(e);
        }
        // serde's error text could quote content: do not log it.
        serde_json::from_slice(&r.body).map_err(|_| Error::Calendar)
    }

    /// The account name and all its calendars, the primary calendar first.
    pub(super) async fn calendars(&self) -> Result<(Option<String>, Vec<Listed>), Error> {
        let mut url = Url::parse(self.base)
            .and_then(|u| u.join("users/me/calendarList"))
            .map_err(|_| Error::Calendar)?;
        url.query_pairs_mut()
            .append_pair("maxResults", PAGE)
            .append_pair("fields", LIST_FIELDS);
        let mut out = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page: ListPage = self.get(url.clone(), next.as_deref()).await?;
            out.extend(page.items.into_iter().filter_map(listed));
            next = page.next_page_token;
            if next.is_none() {
                break;
            }
        }
        out.sort_by_key(|c| !c.primary);
        // The primary calendar is named after the account: its address.
        let account = out.first().filter(|c| c.primary).map(|c| c.id.clone());
        Ok((account, out))
    }

    /// The next events of a calendar (at most [`KEEP`]).
    pub(super) async fn events(
        &self,
        id: &str,
        tz: Tz,
        now: DateTime<Utc>,
    ) -> Result<Vec<Ev>, Error> {
        let url = events_url(self.base, id, now).ok_or(Error::Calendar)?;
        let mut out = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page: EventPage = self.get(url.clone(), next.as_deref()).await?;
            let hidden = page.access_role == "freeBusyReader";
            out.extend(page.items.into_iter().filter_map(|i| event(i, hidden, tz)));
            next = page.next_page_token;
            if next.is_none() || out.len() >= KEEP {
                break;
            }
        }
        // Google returns them sorted by start.
        out.truncate(KEEP);
        Ok(out)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListPage {
    next_page_token: Option<String>,
    #[serde(default)]
    items: Vec<ListItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListItem {
    #[serde(default)]
    id: String,
    summary: Option<String>,
    summary_override: Option<String>,
    background_color: Option<String>,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    deleted: bool,
}

fn listed(i: ListItem) -> Option<Listed> {
    if i.deleted || !valid_id(&i.id) {
        return None;
    }
    let name = [i.summary_override, i.summary]
        .into_iter()
        .flatten()
        .map(|s| clean(&s))
        .find(|s| !s.is_empty());
    Some(Listed {
        name: name.unwrap_or_else(|| i.id.clone()),
        color: i.background_color.filter(|c| is_color(c)),
        primary: i.primary,
        id: i.id,
    })
}

/// Ids look like e-mail addresses (`…@group.v.calendar.google.com`, possibly with `#`).
fn valid_id(id: &str) -> bool {
    (1..=256).contains(&id.len())
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_graphic() && !"/\\\"<>?".contains(c))
}

pub(in crate::plugins::calendar) fn is_color(c: &str) -> bool {
    let hex = c.strip_prefix('#').unwrap_or("");
    hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Text for display: without control characters and limited in length.
pub(in crate::plugins::calendar) fn clean(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_TEXT)
        .collect();
    s.trim().to_string()
}

/// UID for detecting duplicates. Truncated, it could confuse two events, so an overlong one
/// counts as unknown.
pub(in crate::plugins::calendar) fn short_uid(uid: &str) -> String {
    match uid.len() {
        0..=1000 => uid.into(),
        _ => String::new(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventPage {
    next_page_token: Option<String>,
    #[serde(default)]
    access_role: String,
    #[serde(default)]
    items: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    #[serde(default)]
    status: String,
    summary: Option<String>,
    #[serde(default)]
    visibility: String,
    #[serde(default)]
    event_type: String,
    #[serde(rename = "iCalUID", default)]
    ical_uid: String,
    start: Option<When>,
    end: Option<When>,
    #[serde(default)]
    attendees: Vec<Attendee>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct When {
    date: Option<String>,
    date_time: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attendee {
    #[serde(rename = "self", default)]
    me: bool,
    #[serde(default)]
    response_status: String,
}

fn events_url(base: &str, id: &str, now: DateTime<Utc>) -> Option<Url> {
    if !valid_id(id) {
        return None;
    }
    let mut url = Url::parse(base).ok()?;
    // `push` encodes the id as a SINGLE path segment.
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .extend(["calendars", id, "events"]);
    let at = |t: DateTime<Utc>| t.to_rfc3339_opts(SecondsFormat::Secs, true);
    url.query_pairs_mut()
        .append_pair("singleEvents", "true")
        .append_pair("orderBy", "startTime")
        // `timeMin` filters by end time, so ongoing events are included.
        .append_pair("timeMin", &at(now))
        .append_pair("timeMax", &at(now + HORIZON))
        // With more guests, only this calendar's own entry is returned.
        .append_pair("maxAttendees", "1")
        .append_pair("maxResults", PAGE)
        .append_pair("fields", EVENT_FIELDS);
    Some(url)
}

/// `None` = do not show: cancelled, declined by the owner, a working location or without a
/// time.
fn event(i: Item, hidden: bool, tz: Tz) -> Option<Ev> {
    let declined = |a: &Attendee| a.me && a.response_status == "declined";
    if i.status == "cancelled"
        || i.event_type == "workingLocation"
        || i.attendees.iter().any(declined)
    {
        return None;
    }
    let (start, all_day) = i.start?.at(tz)?;
    let end = i.end.and_then(|e| e.at(tz)).map_or(start, |(e, _)| e);
    let end = match all_day {
        true => end.max(days_later(start, 1, tz)?),
        false => end.max(start),
    };
    let private = hidden || matches!(i.visibility.as_str(), "private" | "confidential");
    let title = i.summary.map(|s| clean(&s)).filter(|s| !s.is_empty());
    let untitled = if private { BUSY } else { "(no title)" };
    Some(Ev {
        start,
        end,
        summary: title.unwrap_or_else(|| untitled.to_string()),
        all_day,
        uid: short_uid(&i.ical_uid),
    })
}

impl When {
    /// The point in time and whether it is a whole day. Days are in the device's time zone.
    fn at(&self, tz: Tz) -> Option<(DateTime<Utc>, bool)> {
        if let Some(t) = &self.date_time {
            let t = DateTime::parse_from_rfc3339(t).ok()?.to_utc();
            return sane(&t).then_some((t, false));
        }
        let day = NaiveDate::parse_from_str(self.date.as_deref()?, "%Y-%m-%d").ok()?;
        Some((day_start(day, tz)?, true))
    }
}

/// Absurd years would overflow later date arithmetic. Old ones are allowed: Apple stores
/// birthdays without a year in 1604.
pub(in crate::plugins::calendar) fn sane(d: &impl Datelike) -> bool {
    (1..9999).contains(&d.year())
}

/// Start of a day. Where daylight saving time begins at midnight, 00:00 does not exist.
pub(in crate::plugins::calendar) fn day_start(d: NaiveDate, tz: Tz) -> Option<DateTime<Utc>> {
    if !sane(&d) {
        return None;
    }
    (0..3).find_map(|h| {
        let at = tz
            .from_local_datetime(&d.and_hms_opt(h, 0, 0)?)
            .earliest()?;
        Some(at.with_timezone(&Utc))
    })
}

/// Start of the day `days` after the one that begins at `start`: a day can have 23 or 25 hours.
pub(in crate::plugins::calendar) fn days_later(
    start: DateTime<Utc>,
    days: i64,
    tz: Tz,
) -> Option<DateTime<Utc>> {
    let day = start.with_timezone(&tz).date_naive();
    day_start(day.checked_add_signed(TimeDelta::try_days(days)?)?, tz)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://www.googleapis.com/calendar/v3/";

    #[test]
    fn ids_are_checked_and_encoded() {
        let now = Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap();
        let url = events_url(BASE, "de.ch#holiday@group.v.calendar.google.com", now).unwrap();
        assert_eq!(url.host_str(), Some("www.googleapis.com"));
        assert_eq!(
            url.path(),
            "/calendar/v3/calendars/de.ch%23holiday@group.v.calendar.google.com/events"
        );
        assert!(url
            .query()
            .unwrap()
            .contains("timeMin=2026-11-01T00%3A00%3A00Z"));
        assert!(url.fragment().is_none());
        // An already encoded slash is not read as a slash.
        let url = events_url(BASE, "a%2Fb", now).unwrap();
        assert!(url.path().ends_with("/calendars/a%252Fb/events"));
        let long = "x".repeat(257);
        for id in [
            "", ".", "..", "a/b", "a?b", "a b", "a\nb", "a\"b", "ä@b", &long,
        ] {
            assert!(events_url(BASE, id, now).is_none(), "{id:?}");
        }
    }

    #[test]
    fn errors_are_separated_by_cause() {
        let old = |r: &str| format!(r#"{{"error":{{"code":403,"errors":[{{"reason":"{r}"}}]}}}}"#);
        let new = |r: &str| {
            format!(r#"{{"error":{{"code":403,"details":[{{"@type":"x"}},{{"reason":"{r}"}}]}}}}"#)
        };
        for (status, body, want) in [
            (401, String::new(), Error::Unauthorized),
            (403, old("rateLimitExceeded"), Error::Busy(None)),
            (403, old("userRateLimitExceeded"), Error::Busy(None)),
            (403, old("quotaExceeded"), Error::Busy(None)),
            (403, "<html>".into(), Error::Busy(None)),
            (403, old("accessNotConfigured"), Error::ApiOff),
            (403, new("SERVICE_DISABLED"), Error::ApiOff),
            (403, old("insufficientPermissions"), Error::Scope),
            (403, new("ACCESS_TOKEN_SCOPE_INSUFFICIENT"), Error::Scope),
            (403, old("forbidden"), Error::Calendar),
            (404, String::new(), Error::Calendar),
            (429, String::new(), Error::Busy(None)),
            (500, String::new(), Error::Busy(None)),
            (503, String::new(), Error::Busy(None)),
        ] {
            assert_eq!(
                classify(status, body.as_bytes(), None),
                want,
                "{status} {body}"
            );
        }
    }

    #[test]
    fn absurd_times_break_nothing() {
        let days = ["+262142-12-31", "-262143-01-01", "9998-12-31", "0001-01-01"];
        let whens = days.iter().flat_map(|d| {
            let time = format!(r#"{{"dateTime":"{d}T23:59:59-14:00"}}"#);
            [format!(r#"{{"date":"{d}"}}"#), time]
        });
        let whens: Vec<String> = whens.collect();
        let mut shown = 0;
        for (start, end) in whens.iter().flat_map(|s| whens.iter().map(move |e| (s, e))) {
            let item = format!(r#"{{"start":{start},"end":{end}}}"#);
            let item: Item = serde_json::from_str(&item).unwrap();
            if let Some(e) = event(item, false, chrono_tz::Pacific::Kiritimati) {
                crate::plugins::calendar::to_appt(&e, chrono_tz::Pacific::Kiritimati);
                shown += 1;
            }
        }
        assert!(shown > 0);
    }

    #[test]
    fn texts_are_truncated() {
        let long = "x".repeat(1_000_000);
        let item =
            format!(r#"{{"summary":"{long}","iCalUID":"{long}","start":{{"date":"2026-11-05"}}}}"#);
        let e = event(serde_json::from_str(&item).unwrap(), false, Tz::UTC).unwrap();
        assert_eq!((e.summary.len(), e.uid.as_str()), (200, ""));
    }

    #[test]
    fn start_of_day_even_without_midnight() {
        let d = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        // Cairo moves from 00:00 to 01:00 on 2026-04-24 (UTC+2 -> +3).
        assert_eq!(
            day_start(d(2026, 4, 24), chrono_tz::Africa::Cairo),
            Some(Utc.with_ymd_and_hms(2026, 4, 23, 22, 0, 0).unwrap())
        );
        assert_eq!(day_start(NaiveDate::MAX, chrono_tz::Europe::Zurich), None);
    }

    /// Without an end, an all-day event lasts to the end of its day: 23 hours on 29 March.
    #[test]
    fn a_day_without_an_end_ends_at_midnight() {
        let item = serde_json::from_str(r#"{"start":{"date":"2026-03-29"}}"#).unwrap();
        let e = event(item, false, chrono_tz::Europe::Zurich).unwrap();
        assert_eq!((e.end - e.start).num_hours(), 23);
    }
}
