//! Outlook and Microsoft 365: sign-in with a device code and events via Microsoft Graph,
//! read-only (`Calendars.ReadBasic`).
//!
//! The device code flow needs no redirect address and no secret: the device shows a code, the
//! owner enters it at Microsoft, and the device keeps polling. The browser only ever gets the
//! code to type in, never the `device_code` or a token.

use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDateTime, SecondsFormat, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::task::AbortHandle;
use url::Url;

use super::accounts::{Access, Grant, Provider};
use super::feeds::{changed, Known, Listed, Round};
use super::fetch::{self, Error, Reply};
use super::google::api::{clean, day_start, days_later, is_color, sane, short_uid};
use super::zones::zone;
use super::{Ctx, Ev, BUSY, KEEP};
use axum::http::StatusCode;

use crate::error::AppError;

const LOGIN: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/";
const GRAPH: &str = "https://graph.microsoft.com/v1.0/";
const SCOPE: &str = "https://graph.microsoft.com/Calendars.ReadBasic offline_access";

/// Every renewal returns a new refresh token while the old one stays valid (90 days): saving
/// once a day is easy on the SD card.
const SAVE_EVERY: i64 = 86_400;
const MAX_BYTES: usize = 2 << 20;
/// Guards against endless paging.
const MAX_PAGES: usize = 10;
const HORIZON: TimeDelta = TimeDelta::days(400);

pub(crate) struct Microsoft {
    /// `None`: connecting is not offered, existing accounts keep working.
    app: Option<String>,
    login: String,
    graph: String,
    /// Length of a "second" while polling (shorter in tests).
    second: Duration,
    /// At most one sign-in at a time.
    flow: Mutex<Option<Flow>>,
}

struct Flow {
    state: State,
    code: String,
    url: String,
    until: Instant,
    task: Option<AbortHandle>,
}

impl Drop for Flow {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Waiting,
    Connected,
    Declined,
    Expired,
    Blocked,
    Failed,
}

/// Sign-in progress for the web UI.
#[derive(Serialize)]
pub struct Progress {
    state: State,
    code: String,
    url: String,
    /// Seconds
    expires_in: u64,
}

impl Microsoft {
    pub(super) fn new(app: Option<String>) -> Self {
        Self {
            app,
            login: LOGIN.into(),
            graph: GRAPH.into(),
            second: Duration::from_secs(1),
            flow: Mutex::default(),
        }
    }

    pub(super) fn available(&self) -> bool {
        self.app.is_some()
    }

    fn progress(&self) -> Option<Progress> {
        self.flow.lock().as_ref().map(|f| Progress {
            state: f.state,
            code: f.code.clone(),
            url: f.url.clone(),
            expires_in: f.until.saturating_duration_since(Instant::now()).as_secs(),
        })
    }

    async fn post(&self, path: &str, form: &[(&str, &str)]) -> Result<Reply, Error> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let url = format!("{}{path}", self.login);
        fetch::request(&url, &[("data", &body)], 10, 64 << 10).await
    }

    async fn get<T: DeserializeOwned>(&self, url: &str, token: &str) -> Result<T, Error> {
        let auth = format!("Authorization: Bearer {token}");
        let r = fetch::request(url, &[("header", &auth)], 20, MAX_BYTES).await?;
        match r.status {
            // serde's error text could quote content: do not log it.
            200 => serde_json::from_slice(&r.body).map_err(|_| Error::Calendar),
            401 => Err(Error::Unauthorized),
            429 | 500..=599 => Err(Error::Busy(r.retry_after)),
            status => {
                tracing::debug!(status, "outlook: request rejected");
                Err(Error::Calendar)
            }
        }
    }
}

// ------------------------------ Sign-in ------------------------------

#[derive(Deserialize)]
struct DeviceCode {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    #[serde(default)]
    interval: u64,
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
}

#[derive(Default, Deserialize)]
struct LoginError {
    #[serde(default)]
    error: String,
    /// Message numbers (`AADSTS…`).
    #[serde(default)]
    error_codes: Vec<u64>,
}

impl LoginError {
    fn of(r: &Reply) -> Self {
        serde_json::from_slice(&r.body).unwrap_or_default()
    }

    /// `AADSTS90094` and `AADSTS90095`: an administrator must consent.
    fn blocked(&self) -> bool {
        self.error_codes.iter().any(|c| matches!(c, 90094 | 90095))
    }

    fn log(&self, what: &str) {
        let known = |c: &char| c.is_ascii_lowercase() || *c == '_';
        let error: String = self.error.chars().filter(known).take(40).collect();
        tracing::warn!(error, codes = ?self.error_codes, "outlook: {what}");
    }
}

pub fn available(state: &Ctx) -> bool {
    state.calendar.accounts.microsoft.available()
}

pub fn progress(state: &Ctx) -> Option<Progress> {
    state.calendar.accounts.microsoft.progress()
}

/// Cancels a sign-in or clears a finished one.
pub fn cancel(state: &Ctx) {
    *state.calendar.accounts.microsoft.flow.lock() = None;
}

/// Starts a sign-in; one already running ends. `account`: renew this connection.
pub async fn start(state: &Ctx, account: Option<String>) -> Result<Progress, AppError> {
    let ms = &state.calendar.accounts.microsoft;
    let app = ms.app.clone().ok_or_else(|| {
        let text = "Signing in to Outlook is not set up on this PiDash.";
        AppError::coded(StatusCode::NOT_FOUND, "outlook_off", text)
    })?;
    if let Some(id) = &account {
        // Does it still exist?
        state.calendar.accounts.edit_grant(id, |_| ())?;
    }
    let form = [("client_id", app.as_str()), ("scope", SCOPE)];
    let r = ms.post("devicecode", &form).await;
    let down = |e: Error| e.answer(StatusCode::SERVICE_UNAVAILABLE);
    let r = r.map_err(|_| down(Error::Offline))?;
    if r.status != 200 {
        LoginError::of(&r).log("no device code");
        return Err(down(match r.status {
            429 | 500..=599 => Error::Busy(None),
            _ => Error::Setup,
        }));
    }
    let d: DeviceCode = serde_json::from_slice(&r.body).map_err(|_| down(Error::Busy(None)))?;
    // The address becomes a link in the web UI.
    if !d.verification_uri.starts_with("https://") {
        return Err(down(Error::Busy(None)));
    }
    let lifetime = Duration::from_secs(d.expires_in.clamp(60, 3600));
    let mut flow = ms.flow.lock();
    *flow = Some(Flow {
        state: State::Waiting,
        code: d.user_code.clone(),
        url: d.verification_uri.clone(),
        until: Instant::now() + lifetime,
        task: None,
    });
    let work = wait_for_owner(state.clone(), app, d, lifetime, account);
    let task = tokio::spawn(work).abort_handle();
    if let Some(f) = flow.as_mut() {
        f.task = Some(task);
    }
    drop(flow);
    let gone = || {
        AppError::coded(
            StatusCode::CONFLICT,
            "outlook_cancelled",
            "The sign-in was cancelled.",
        )
    };
    ms.progress().ok_or_else(gone)
}

/// Polls until the owner has decided. Keeps running when the browser is closed.
async fn wait_for_owner(
    state: Ctx,
    app: String,
    d: DeviceCode,
    lifetime: Duration,
    account: Option<String>,
) {
    let ms = &state.calendar.accounts.microsoft;
    let ask = ask(ms, &app, &d);
    let answer = tokio::time::timeout(lifetime, ask).await;
    // Cancelled while the answer was arriving: do not connect any more.
    let mut flow = ms.flow.lock();
    let Some(flow) = flow.as_mut() else {
        return;
    };
    flow.state = match answer {
        Err(_) => State::Expired,
        Ok(Err(end)) => end,
        Ok(Ok(tokens)) => connect(&state, app, tokens, account).unwrap_or_else(|e| {
            tracing::error!(error = %e, "outlook: could not save the connection");
            State::Failed
        }),
    };
}

async fn ask(ms: &Microsoft, app: &str, d: &DeviceCode) -> Result<Tokens, State> {
    let form = [
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ("client_id", app),
        ("device_code", &d.device_code),
    ];
    let mut interval = d.interval.clamp(1, 60) as u32;
    loop {
        tokio::time::sleep(ms.second * interval).await;
        let r = match ms.post("token", &form).await {
            Ok(r) if r.status == 429 || r.status >= 500 => continue,
            Ok(r) => r,
            // Network briefly gone: the code is still valid.
            Err(_) => continue,
        };
        if r.status == 200 {
            return serde_json::from_slice(&r.body).map_err(|_| State::Failed);
        }
        let e = LoginError::of(&r);
        match e.error.as_str() {
            "authorization_pending" => continue,
            // RFC 8628: wait five seconds longer from now on.
            "slow_down" => interval += 5,
            _ if e.blocked() => return Err(State::Blocked),
            "authorization_declined" | "access_denied" => return Err(State::Declined),
            "expired_token" | "bad_verification_code" => return Err(State::Expired),
            _ => {
                e.log("sign-in failed");
                return Err(State::Failed);
            }
        }
    }
}

fn connect(
    state: &Ctx,
    client_id: String,
    tokens: Tokens,
    account: Option<String>,
) -> Result<State, AppError> {
    let accounts = &state.calendar.accounts;
    let Some(refresh_token) = tokens.refresh_token.clone() else {
        tracing::error!("outlook: response without a refresh token");
        return Ok(State::Failed);
    };
    let mut grant = Grant {
        sub: String::new(),
        client_id,
        refresh_token,
        saved: Utc::now().timestamp(),
        off: Vec::new(),
    };
    let fresh = grant.refresh_token.clone();
    let id = match account {
        Some(id) => {
            accounts.edit_grant(&id, |g| {
                grant.off = std::mem::take(&mut g.off);
                *g = grant;
            })?;
            id
        }
        None => accounts.add(Provider::Outlook, String::new(), Access::Microsoft(grant))?,
    };
    let (access, secs) = (&tokens.access_token, tokens.expires_in);
    accounts.tokens.keep(&id, &fresh, access, secs);
    // A different account has different calendars.
    changed(state, &id, |f| f.listed_at = None);
    Ok(State::Connected)
}

// ------------------------------ Access ------------------------------

async fn access_token(state: &Ctx, id: &str, grant: &Grant) -> Result<String, Error> {
    let accounts = &state.calendar.accounts;
    let ms = &accounts.microsoft;
    if grant.refresh_token.is_empty() {
        return Err(Error::Reconnect);
    }
    if let Some(token) = accounts.tokens.get(id, &grant.refresh_token) {
        return Ok(token);
    }
    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", grant.client_id.as_str()),
        ("refresh_token", &grant.refresh_token),
        ("scope", SCOPE),
    ];
    let r = ms.post("token", &form).await?;
    match r.status {
        200 => {}
        429 | 500..=599 => return Err(Error::Busy(r.retry_after)),
        _ => {
            let e = LoginError::of(&r);
            e.log("access token not renewed");
            if e.blocked() {
                return Err(Error::Blocked);
            }
            if !matches!(e.error.as_str(), "invalid_grant" | "interaction_required") {
                return Err(Error::Setup);
            }
            accounts.renew(id, &grant.refresh_token, "");
            return Err(Error::Reconnect);
        }
    }
    let t: Tokens = serde_json::from_slice(&r.body).map_err(|_| Error::Busy(None))?;
    let mut refresh = grant.refresh_token.clone();
    if let Some(new) = &t.refresh_token {
        if Utc::now().timestamp() - grant.saved >= SAVE_EVERY {
            accounts.renew(id, &grant.refresh_token, new);
            refresh.clone_from(new);
        }
    }
    accounts
        .tokens
        .keep(id, &refresh, &t.access_token, t.expires_in);
    Ok(t.access_token)
}

// ------------------------------ Events ------------------------------

/// One pass: the calendar list if needed, then the events.
pub(super) async fn round(
    state: &Ctx,
    id: &str,
    grant: &Grant,
    known: Known,
    now: DateTime<Utc>,
) -> Round {
    let ms = &state.calendar.accounts.microsoft;
    let token = match access_token(state, id, grant).await {
        Ok(t) => t,
        Err(e) => return e.into(),
    };
    let tz = state.settings.read().tz();
    let (token, list) = (token.as_str(), calendars(ms, &token));
    known
        .round(grant, list, |c| async move {
            events(ms, token, &c, tz, now).await
        })
        .await
}

#[derive(Deserialize)]
struct Page<T> {
    value: Vec<T>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
}

/// All pages starting at `url`, about `keep` entries.
async fn pages<T: DeserializeOwned>(
    ms: &Microsoft,
    token: &str,
    url: Url,
    keep: usize,
) -> Result<Vec<T>, Error> {
    let mut url = String::from(url);
    let mut out = Vec::new();
    for _ in 0..MAX_PAGES {
        let page: Page<T> = ms.get(&url, token).await?;
        out.extend(page.value);
        match page.next {
            Some(next) if out.len() < keep => {
                // The token only goes to Microsoft Graph.
                if !next.starts_with(&ms.graph) {
                    return Err(Error::Calendar);
                }
                url = next;
            }
            _ => break,
        }
    }
    Ok(out)
}

fn graph_url(ms: &Microsoft, path: &[&str], query: &[(&str, &str)]) -> Result<Url, Error> {
    let mut url = Url::parse(&ms.graph).map_err(|_| Error::Calendar)?;
    // `extend` encodes each id as a SINGLE path segment.
    url.path_segments_mut()
        .map_err(|()| Error::Calendar)?
        .pop_if_empty()
        .extend(path);
    url.query_pairs_mut().extend_pairs(query);
    Ok(url)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CalendarItem {
    id: String,
    name: Option<String>,
    hex_color: Option<String>,
    is_default_calendar: Option<bool>,
    owner: Option<Owner>,
}

#[derive(Deserialize)]
struct Owner {
    address: Option<String>,
}

/// The account address (from the primary calendar) and all calendars, the primary one first.
async fn calendars(ms: &Microsoft, token: &str) -> Result<(Option<String>, Vec<Listed>), Error> {
    let query = [
        ("$select", "id,name,hexColor,isDefaultCalendar,owner"),
        ("$top", "100"),
    ];
    let url = graph_url(ms, &["me", "calendars"], &query)?;
    let items: Vec<CalendarItem> = pages(ms, token, url, usize::MAX).await?;
    let mut account = None;
    let listed = items.into_iter().map(|c| {
        let primary = c.is_default_calendar == Some(true);
        if primary {
            let address = c.owner.and_then(|o| o.address);
            account = address.map(|a| clean(&a)).filter(|a| !a.is_empty());
        }
        let name = c.name.map(|n| clean(&n)).filter(|n| !n.is_empty());
        Listed {
            id: c.id,
            name: name.unwrap_or_else(|| "Calendar".into()),
            color: c.hex_color.filter(|c| is_color(c)),
            primary,
        }
    });
    let mut list: Vec<Listed> = listed.collect();
    list.sort_by_key(|c| !c.primary);
    Ok((account, list))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    subject: Option<String>,
    start: Option<When>,
    end: Option<When>,
    #[serde(default)]
    is_all_day: bool,
    #[serde(default)]
    is_cancelled: bool,
    sensitivity: Option<String>,
    i_cal_u_id: Option<String>,
    response_status: Option<Answer>,
}

#[derive(Deserialize)]
struct Answer {
    response: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct When {
    date_time: String,
    time_zone: String,
}

/// The next events of a calendar (at most [`KEEP`]); series are expanded.
async fn events(
    ms: &Microsoft,
    token: &str,
    id: &str,
    tz: Tz,
    now: DateTime<Utc>,
) -> Result<Vec<Ev>, Error> {
    let at = |t: DateTime<Utc>| t.to_rfc3339_opts(SecondsFormat::Secs, true);
    let query = [
        ("startDateTime", at(now).as_str()),
        ("endDateTime", &at(now + HORIZON)),
        ("$orderby", "start/dateTime"),
        ("$top", "50"),
        (
            "$select",
            "subject,start,end,isAllDay,isCancelled,sensitivity,iCalUId,responseStatus",
        ),
    ]
    .map(|(k, v)| (k, v.to_string()));
    let query: Vec<_> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let url = graph_url(ms, &["me", "calendars", id, "calendarView"], &query)?;
    let items: Vec<Item> = pages(ms, token, url, KEEP).await?;
    let events = items.into_iter().filter_map(|i| event(i, tz));
    Ok(events.take(KEEP).collect())
}

/// `None` = do not show: cancelled, declined by the owner or without a time.
fn event(i: Item, tz: Tz) -> Option<Ev> {
    let declined = i.response_status.and_then(|r| r.response);
    if i.is_cancelled || declined.as_deref() == Some("declined") {
        return None;
    }
    let at = |w: When| {
        let t = NaiveDateTime::parse_from_str(&w.date_time, "%Y-%m-%dT%H:%M:%S%.f")
            .ok()
            .filter(sane)?;
        if i.is_all_day {
            // Midnight in the calendar's zone; what is meant is the day.
            return day_start(t.date(), tz);
        }
        let t = zone(&w.time_zone)?.from_local_datetime(&t).earliest()?;
        Some(t.with_timezone(&Utc))
    };
    let start = at(i.start?)?;
    let end = i.end.and_then(at).unwrap_or(start);
    let least = match i.is_all_day {
        true => days_later(start, 1, tz)?,
        false => start,
    };
    let private = matches!(i.sensitivity.as_deref(), Some("private" | "confidential"));
    let title = i.subject.map(|s| clean(&s)).filter(|s| !s.is_empty());
    let untitled = if private { BUSY } else { "(no title)" };
    Some(Ev {
        start,
        end: end.max(least),
        summary: title.unwrap_or_else(|| untitled.into()),
        all_day: i.is_all_day,
        uid: short_uid(&i.i_cal_u_id.unwrap_or_default()),
    })
}

#[cfg(test)]
mod tests;
