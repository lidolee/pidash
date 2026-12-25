//! All connections (links from `calendars.txt`, links and accounts from the web UI), each with
//! its own last known state: if one fails, its events stay and the others carry on.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde::Serialize;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::accounts::{already, unknown, Access, Account, Grant, Provider};
use super::fetch::Error;
use super::ics::{calendar_name, parse_ics};
use super::{google, link, microsoft, Ctx, Ev, Now, ParseStats, BUSY, KEEP};
use crate::backoff::Backoff;
use crate::bus::LiveEvent;
use crate::error::AppError;

/// New events show up within a minute, plus the delay of the calendar service itself.
const EVERY: Duration = Duration::from_secs(60);
/// A calendar that takes longer than [`HEAVY`] to compute is polled less often: every minute,
/// it would be a permanent load.
const HEAVY: Duration = Duration::from_secs(1);
const HEAVY_EVERY: Duration = Duration::from_secs(900);
/// First delay after a failure (the network may not be up right after boot).
const RETRY_MIN: Duration = Duration::from_secs(20);
const RETRY_MAX: Duration = Duration::from_secs(900);
const LIST_EVERY: Duration = Duration::from_secs(600);
/// Each calendar costs one curl process and one request. If an account has more than this, the
/// ones waiting longest go first; new ones take precedence, at most [`MAX_NEW`] at once.
const PER_ROUND: usize = 10;
const MAX_NEW: usize = 50;

#[derive(Clone)]
pub(super) enum Source {
    /// Link from `calendars.txt`.
    File(String),
    Account(Account),
}

impl Source {
    fn key(&self) -> &str {
        match self {
            Self::File(url) => url,
            Self::Account(a) => &a.id,
        }
    }
}

/// One calendar of an account.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Listed {
    pub id: String,
    pub name: String,
    /// `#rrggbb`
    pub color: Option<String>,
    pub primary: bool,
}

/// Last known state of a connection.
pub(super) struct Feed {
    pub source: Source,
    /// The name the calendar gives itself.
    name: Option<String>,
    pub calendars: Vec<Listed>,
    pub listed_at: Option<Instant>,
    /// When the events of each calendar were last requested.
    tried: HashMap<String, Instant>,
    /// Calendars that failed to load on that request.
    broken: HashSet<String>,
    /// Last events per calendar; `None` = never loaded.
    events: Option<Vec<(String, Vec<Ev>)>>,
    problem: Option<Error>,
    failing_since: Option<Instant>,
    last_sync: Option<i64>,
    stats: ParseStats,
    /// Whether the last computation took longer than [`HEAVY`].
    heavy: bool,
    /// Counts outside changes: a fetch started before one must not store its result.
    generation: u64,
}

/// Result of a fetch.
#[derive(Default)]
pub(super) struct Round {
    pub name: Option<String>,
    pub calendars: Option<Vec<Listed>>,
    /// All calendars that should be visible; those without events keep their last state. `None`
    /// = nothing was reached.
    pub parts: Option<Vec<(String, Option<Vec<Ev>>)>>,
    /// Calendars that were requested, and those of them that failed.
    pub tried: Vec<String>,
    pub broken: Vec<String>,
    pub stats: ParseStats,
    /// Computation time without waiting; `None` = nothing was computed.
    pub took: Option<Duration>,
    pub error: Option<Error>,
}

impl From<Error> for Round {
    fn from(e: Error) -> Self {
        Self {
            error: Some(e),
            ..Self::default()
        }
    }
}

/// What is already known about an account.
pub(super) struct Known {
    /// The calendar list, while it is fresh enough.
    listed: Option<Vec<Listed>>,
    tried: HashMap<String, Instant>,
}

impl Known {
    /// One pass over an account. `list` fetches its name and all calendars, `load` the events
    /// of one calendar. A broken calendar does not hold up the others.
    pub(super) async fn round<F>(
        self,
        grant: &Grant,
        list: impl Future<Output = Result<(Option<String>, Vec<Listed>), Error>>,
        load: impl Fn(String) -> F,
    ) -> Round
    where
        F: Future<Output = Result<Vec<Ev>, Error>>,
    {
        let mut round = Round::default();
        let list = match self.listed {
            Some(list) => list,
            None => match list.await {
                Ok((name, list)) => {
                    round.name = name;
                    round.calendars = Some(list.clone());
                    list
                }
                Err(e) => return e.into(),
            },
        };
        let ids = list.into_iter().map(|c| c.id);
        let on: Vec<String> = ids.filter(|id| !grant.off.contains(id)).collect();
        let mut due = on.clone();
        // Calendars never requested (`None`) sort first.
        due.sort_by_key(|id| self.tried.get(id).copied());
        let new = due.iter().filter(|id| !self.tried.contains_key(*id));
        due.truncate(new.count().clamp(PER_ROUND, MAX_NEW));

        let mut loaded = HashMap::new();
        let mut down = Vec::new();
        for id in due {
            round.tried.push(id.clone());
            match load(id.clone()).await {
                Ok(events) => {
                    loaded.insert(id, events);
                    continue;
                }
                // Is it the calendar or the provider? Stop only on the second failure.
                Err(e @ (Error::Offline | Error::Busy(None))) => down.push(e),
                Err(Error::Calendar | Error::TooBig) => {}
                // Affects all calendars.
                Err(e) => {
                    round.error = Some(e);
                    break;
                }
            }
            round.broken.push(id);
            if down.len() == 2 {
                break;
            }
        }
        if loaded.is_empty() && round.error.is_none() && !down.is_empty() {
            round.error = down.pop();
            round.broken.clear();
        }
        let parts = on.into_iter().map(|id| {
            let events = loaded.remove(&id);
            (id, events)
        });
        round.parts = Some(parts.collect());
        round
    }
}

impl Feed {
    pub(super) fn new(source: Source) -> Self {
        Self {
            source,
            name: None,
            calendars: Vec::new(),
            listed_at: None,
            tried: HashMap::new(),
            broken: HashSet::new(),
            events: None,
            problem: None,
            failing_since: None,
            last_sync: None,
            stats: ParseStats::default(),
            heavy: false,
            generation: 0,
        }
    }

    pub(super) fn waiting(&self) -> bool {
        self.events.is_none()
    }

    /// Interval until the next fetch while everything works.
    fn every(&self) -> Duration {
        match self.heavy {
            true => HEAVY_EVERY,
            false => EVERY,
        }
    }

    pub(super) fn events(&self) -> impl Iterator<Item = &Ev> {
        self.events.iter().flatten().flat_map(|(_, list)| list)
    }

    pub(super) fn failing_since(&self) -> Option<Instant> {
        self.failing_since
    }

    /// Applies a fetch; `true` = the events changed.
    pub(super) fn apply(&mut self, r: Round, now: DateTime<Utc>) -> bool {
        self.name = r.name.or(self.name.take());
        self.heavy = r.took.map_or(self.heavy, |t| t > HEAVY);
        if let Some(list) = r.calendars {
            self.calendars = list;
            self.listed_at = Some(Instant::now());
        }
        let mut changed = false;
        if let Some(parts) = r.parts {
            let at = Instant::now();
            for id in r.tried {
                self.broken.remove(&id);
                self.tried.insert(id, at);
            }
            self.broken.extend(r.broken);
            // A calendar switched off and on again counts as new.
            let on: HashSet<&String> = parts.iter().map(|(id, _)| id).collect();
            self.tried.retain(|id, _| on.contains(id));
            self.broken.retain(|id| on.contains(id));
            let mut old = self.events.take();
            let known = old.is_some();
            let mut keep = |id: &str| {
                let (_, list) = old.iter_mut().flatten().find(|(k, _)| k == id)?;
                Some(std::mem::take(list))
            };
            let new: Vec<(String, Vec<Ev>)> = parts
                .into_iter()
                .filter_map(|(id, events)| {
                    let events = match events {
                        Some(e) => {
                            changed |= keep(&id).as_ref() != Some(&e);
                            e
                        }
                        None => keep(&id)?,
                    };
                    Some((id, events))
                })
                .collect();
            // What is left no longer exists.
            changed |= old.iter().flatten().any(|(_, list)| !list.is_empty());
            if !new.is_empty() || r.error.is_none() || known {
                self.events = Some(new);
            }
        }
        if r.error != self.problem {
            match r.error {
                Some(e) => tracing::warn!("calendar: {}", e.text()),
                None => tracing::info!("calendar: fetching works again"),
            }
        }
        self.problem = r.error;
        if r.error.is_some() {
            self.failing_since.get_or_insert_with(Instant::now);
            return changed;
        }
        self.failing_since = None;
        self.last_sync = Some(now.timestamp());
        // Log on change only, and only counters.
        if self.stats != r.stats {
            self.stats = r.stats;
            tracing::warn!(
                "calendar: dropped {} events without a readable start and {} series without a readable rule",
                self.stats.dropped_dtstart,
                self.stats.dropped_rrule
            );
        }
        changed
    }
}

/// The links of `calendars.txt`, read on every pass.
fn file_links(state: &Ctx) -> Vec<String> {
    let config = crate::env_config::global();
    links_or_known(state, read_links(Path::new(config.calendars_file())))
}

/// If the file cannot be read, the links known so far stay. Logged once per failure.
fn links_or_known(state: &Ctx, read: std::io::Result<Vec<String>>) -> Vec<String> {
    static FAILING: AtomicBool = AtomicBool::new(false);
    let failed_before = FAILING.swap(read.is_err(), Ordering::Relaxed);
    read.unwrap_or_else(|e| {
        if !failed_before {
            tracing::error!(error = %e, "could not read the file with the calendar links");
        }
        let cal = state.calendar.now.read();
        let link = |f: &Feed| match &f.source {
            Source::File(url) => Some(url.clone()),
            Source::Account(_) => None,
        };
        cal.feeds.iter().filter_map(link).collect()
    })
}

/// One link per line (`#` = comment). A missing file has none; a stray byte, e.g. in a comment of
/// an old encoding, does not cost the others.
fn read_links(path: &Path) -> std::io::Result<Vec<String>> {
    let bytes = match std::fs::read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
        read => read?,
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut links: Vec<String> = Vec::new();
    for l in text.lines().map(str::trim) {
        if !l.is_empty() && !l.starts_with('#') && !links.iter().any(|k| k == l) {
            links.push(l.into());
        }
    }
    Ok(links)
}

/// Syncs the connections with both files. Those that remain keep their state.
fn sync(state: &Ctx, links: Vec<String>) {
    let mut cal = state.calendar.now.write();
    let accounts = state.calendar.accounts.all();
    let mut old = std::mem::take(&mut cal.feeds);
    let known = |f: &Feed| match &f.source {
        Source::Account(a) => Some(a.clone()),
        Source::File(_) => None,
    };
    let accounts = accounts.unwrap_or_else(|e| {
        tracing::error!(error = %e, "could not read the calendar connections");
        old.iter().filter_map(known).collect()
    });
    let sources = links.into_iter().map(Source::File);
    let sources = sources.chain(accounts.into_iter().map(Source::Account));
    cal.feeds = sources
        .map(
            |source| match old.iter().position(|f| f.source.key() == source.key()) {
                Some(i) => Feed {
                    source,
                    ..old.swap_remove(i)
                },
                None => Feed::new(source),
            },
        )
        .collect();
    cal.ready = true;
    drop(cal);
    if old.iter().any(|f| f.events().next().is_some()) {
        publish(state);
    }
}

fn publish(state: &Ctx) {
    let live = &state.infra.live;
    live.publish(LiveEvent::Refreshed("appointments"));
}

struct Plan {
    at: tokio::time::Instant,
    generation: u64,
    backoff: Backoff,
}

impl Plan {
    /// `every`: [`Feed::every`].
    fn done(&mut self, error: Option<Error>, every: Duration) {
        let wait = match error {
            None => {
                self.backoff.reset();
                every
            }
            // Once the network is back, the calendar should follow soon.
            Some(Error::Offline) => self.backoff.next_delay().min(EVERY),
            Some(Error::Busy(Some(wait))) => self
                .backoff
                .next_delay()
                .max(wait.min(Duration::from_secs(3600))),
            // It was computing until it was aborted, too.
            Some(Error::TooComplex) => self.backoff.next_delay().max(every),
            Some(_) => self.backoff.next_delay(),
        };
        self.at = tokio::time::Instant::now() + wait;
    }
}

pub(super) async fn run(state: &Ctx) {
    run_with(state, |state, key| async move { poll(&state, &key).await }).await;
}

/// Each connection runs on its own: if one hangs or fails, the others stay current.
async fn run_with<F>(state: &Ctx, poll: impl Fn(Ctx, String) -> F)
where
    F: Future<Output = Option<Error>> + Send + 'static,
{
    let mut plans: HashMap<String, Plan> = HashMap::new();
    let mut running: HashMap<tokio::task::Id, (String, u64)> = HashMap::new();
    let mut jobs = JoinSet::new();
    loop {
        sync(state, file_links(state));
        let now = tokio::time::Instant::now();
        let mut next = now + EVERY;
        let feeds: Vec<(String, u64, Option<Duration>)> = {
            let cal = state.calendar.now.read();
            let feed = |f: &Feed| {
                // A new link was already loaded by the check when it was added.
                let loaded = f.last_sync.map(|_| f.every());
                (f.source.key().into(), f.generation, loaded)
            };
            cal.feeds.iter().map(feed).collect()
        };
        plans.retain(|key, _| feeds.iter().any(|(k, ..)| k == key));
        for (key, generation, loaded) in feeds {
            let first = now + loaded.unwrap_or_default();
            let plan = plans.entry(key.clone()).or_insert_with(|| Plan {
                at: first,
                generation,
                backoff: Backoff::new(RETRY_MIN, RETRY_MAX),
            });
            if running.values().any(|(k, _)| *k == key) {
                continue;
            }
            if plan.generation == generation && plan.at > now {
                next = next.min(plan.at);
                continue;
            }
            plan.generation = generation;
            let job = jobs.spawn(poll(state.clone(), key.clone()));
            running.insert(job.id(), (key, generation));
        }
        tokio::select! {
            () = tokio::time::sleep_until(next) => {}
            () = state.calendar.accounts.wake.notified() => {}
            Some(done) = jobs.join_next_with_id() => {
                let id = done.as_ref().map_or_else(|e| e.id(), |(id, _)| *id);
                let Some((key, generation)) = running.remove(&id) else {
                    continue;
                };
                // A panic affects only this connection.
                let error = done.map_or_else(|_| {
                    let e = Error::Unreadable;
                    finish(state, &key, generation, e.into(), Utc::now());
                    Some(e)
                }, |(_, error)| error);
                if let Some(plan) = plans.get_mut(&key) {
                    let cal = state.calendar.now.read();
                    let feed = cal.feeds.iter().find(|f| f.source.key() == key);
                    plan.done(error, feed.map_or(EVERY, Feed::every));
                }
            }
        }
    }
}

/// Fetches a connection once and stores the result.
pub(super) async fn poll(state: &Ctx, key: &str) -> Option<Error> {
    poll_at(state, key, Utc::now()).await
}

pub(super) async fn poll_at(state: &Ctx, key: &str, now: DateTime<Utc>) -> Option<Error> {
    let (source, generation, known) = {
        let cal = state.calendar.now.read();
        let f = cal.feeds.iter().find(|f| f.source.key() == key)?;
        (f.source.clone(), f.generation, f.known())
    };
    let round = match &source {
        Source::File(url) => link_round(state, url, link::TRUSTED, now).await,
        Source::Account(a) => match &a.access {
            Access::Link { url } => link_round(state, url, link::PUBLIC, now).await,
            // On the heap: these futures are large.
            Access::Microsoft(grant) => {
                Box::pin(microsoft::round(state, &a.id, grant, known, now)).await
            }
            Access::Google(grant) => Box::pin(google::round(state, &a.id, grant, known, now)).await,
        },
    };
    let error = round.error;
    if error == Some(Error::Unauthorized) {
        state.calendar.accounts.tokens.forget(key);
    }
    // Keep the account name so that it is still shown once access is lost.
    if let (Source::Account(a), Some(name)) = (&source, &round.name) {
        if a.access.grant().is_some() && *name != a.name {
            state.calendar.accounts.rename(key, name);
        }
    }
    finish(state, key, generation, round, now);
    error
}

/// Stores a fetch if the connection has not changed since.
fn finish(state: &Ctx, key: &str, generation: u64, round: Round, now: DateTime<Utc>) {
    let changed = {
        let mut cal = state.calendar.now.write();
        let mut feeds = cal.feeds.iter_mut();
        let f = feeds.find(|f| f.source.key() == key && f.generation == generation);
        f.is_some_and(|f| f.apply(round, now))
    };
    if changed {
        publish(state);
    }
}

impl Feed {
    fn known(&self) -> Known {
        let fresh = self.listed_at.is_some_and(|t| t.elapsed() < LIST_EVERY);
        Known {
            listed: fresh.then(|| self.calendars.clone()),
            tried: self.tried.clone(),
        }
    }
}

async fn link_round(state: &Ctx, url: &str, guard: link::Guard, now: DateTime<Utc>) -> Round {
    let text = match link::load(url, guard).await {
        Ok(text) => text,
        Err(e) => return e.into(),
    };
    let tz = state.settings.read().tz();
    aside(move || ics_round(&text, tz, now)).await
}

/// Computes a calendar. A panic counts as an error of this calendar.
async fn aside(work: impl FnOnce() -> Result<Round, Error> + Send + 'static) -> Round {
    // Off the async threads so the web UI keeps responding; one at a time so heavy calendars do
    // not occupy every core.
    static ONE: Semaphore = Semaphore::const_new(1);
    let turn = ONE.acquire().await;
    let work = tokio::task::spawn_blocking(move || {
        let _turn = turn;
        let started = Instant::now();
        let round = work().unwrap_or_else(Round::from);
        Round {
            took: Some(started.elapsed()),
            ..round
        }
    });
    work.await.unwrap_or_else(|_| Error::Unreadable.into())
}

/// The next [`KEEP`] events. Duplicates are dropped first, by the same rule as in
/// [`Now::merged`]; otherwise they would crowd out others.
fn next(mut events: Vec<Ev>) -> Vec<Ev> {
    events.sort_by_key(|e| (e.start, e.summary == BUSY));
    let mut kept: Vec<Ev> = Vec::new();
    for e in events {
        if kept.len() == KEEP {
            break;
        }
        let same = |k: &Ev| k.start == e.start && k.uid == e.uid;
        if e.uid.is_empty() || !kept.iter().any(same) {
            kept.push(e);
        }
    }
    kept
}

fn ics_round(text: &str, tz: Tz, now: DateTime<Utc>) -> Result<Round, Error> {
    let mut events = Vec::new();
    let stats = parse_ics(text, tz, now, &mut events)?;
    events.retain(|e| e.end >= now);
    Ok(Round {
        name: calendar_name(text),
        parts: Some(vec![(String::new(), Some(next(events)))]),
        stats,
        ..Round::default()
    })
}

// ------------------------------ For the web UI ------------------------------

/// A connection, without link or token.
#[derive(Serialize)]
pub struct Connection {
    /// `None`: listed in `calendars.txt`, cannot be disconnected here.
    id: Option<String>,
    provider: Provider,
    kind: &'static str,
    name: String,
    /// Code from [`Error::code`].
    problem: Option<&'static str>,
    /// Whether only a new consent helps.
    reconnect: bool,
    /// Last complete fetch (epoch seconds).
    last_sync: Option<i64>,
    calendars: Vec<Choice>,
}

#[derive(Serialize)]
struct Choice {
    #[serde(flatten)]
    calendar: Listed,
    selected: bool,
    /// Failed to load last time.
    problem: bool,
}

pub fn connections(cal: &Now) -> Vec<Connection> {
    let view = |f: &Feed| {
        let (id, provider, kind, name, off) = match &f.source {
            Source::File(_) => (None, Provider::Other, "file", "", &[][..]),
            Source::Account(a) => {
                let (kind, off) = match a.access.grant() {
                    None => ("link", &[][..]),
                    Some(g) => ("account", &g.off[..]),
                };
                (Some(a.id.clone()), a.provider, kind, a.name.as_str(), off)
            }
        };
        let choice = |c: &Listed| Choice {
            calendar: c.clone(),
            selected: !off.contains(&c.id),
            problem: f.broken.contains(&c.id),
        };
        Connection {
            id,
            provider,
            kind,
            name: f.name.clone().unwrap_or_else(|| name.into()),
            problem: f.problem.map(Error::code),
            reconnect: f.problem == Some(Error::Reconnect),
            last_sync: f.last_sync,
            calendars: f.calendars.iter().map(choice).collect(),
        }
    };
    cal.feeds.iter().map(view).collect()
}

/// Forgets everything the owner connected.
pub(super) fn forget(state: &Ctx) -> std::io::Result<()> {
    let accounts = &state.calendar.accounts;
    microsoft::cancel(state);
    let gone = accounts.clear();
    let file = |f: &Feed| matches!(f.source, Source::File(_));
    let mut had_events = false;
    state.calendar.now.write().feeds.retain(|f| {
        had_events |= !file(f) && f.events().next().is_some();
        file(f)
    });
    if had_events {
        publish(state);
    }
    gone
}

/// Adds a link if there is a calendar behind it; its events are available immediately.
/// `allowed`: is the owner still there after loading?
pub async fn add_link(
    state: &Ctx,
    provider: Provider,
    text: &str,
    allowed: impl Fn() -> Result<(), AppError>,
) -> Result<(), AppError> {
    let url = link::address(text)?;
    store_link(state, provider, url.into(), link::PUBLIC, allowed).await
}

async fn store_link(
    state: &Ctx,
    provider: Provider,
    url: String,
    guard: link::Guard,
    allowed: impl Fn() -> Result<(), AppError>,
) -> Result<(), AppError> {
    if file_links(state).contains(&url) {
        return Err(already());
    }
    let now = Utc::now();
    let round = link_round(state, &url, guard, now).await;
    if let Some(e) = round.error {
        return Err(e.answer(match e {
            Error::Offline | Error::Busy(_) => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::BAD_REQUEST,
        }));
    }
    allowed()?;
    let name = round.name.clone().unwrap_or_default();
    let accounts = &state.calendar.accounts;
    let id = accounts.add(provider, name, Access::Link { url })?;
    let changed = changed(state, &id, |f| f.apply(round, now));
    if changed == Some(true) {
        publish(state);
    }
    Ok(())
}

/// After a change to the file: sync, apply `f` to connection `id` and trigger a fetch. Fetches
/// already running for this connection become invalid.
pub(super) fn changed<T>(state: &Ctx, id: &str, f: impl FnOnce(&mut Feed) -> T) -> Option<T> {
    sync(state, file_links(state));
    let mut cal = state.calendar.now.write();
    let feed = cal.feeds.iter_mut().find(|f| f.source.key() == id);
    let out = feed.map(|feed| {
        feed.generation += 1;
        f(feed)
    });
    state.calendar.accounts.wake.notify_one();
    out
}

/// Forgets a connection and its events, and returns it one last time.
pub(super) fn remove(state: &Ctx, id: &str) -> Result<Account, AppError> {
    let accounts = &state.calendar.accounts;
    let gone = accounts.edit(|all| {
        let i = all.iter().position(|a| a.id == id).ok_or_else(unknown)?;
        Ok(all.remove(i))
    })?;
    accounts.tokens.forget(id);
    sync(state, file_links(state));
    Ok(gone)
}

/// Switches off exactly the calendars `off` of an account. They disappear immediately.
pub fn turn_off(state: &Ctx, id: &str, off: Vec<String>) -> Result<(), AppError> {
    let known: HashSet<String> = {
        let cal = state.calendar.now.read();
        let feed = cal.feeds.iter().find(|f| f.source.key() == id);
        let list = &feed.ok_or_else(unknown)?.calendars;
        list.iter().map(|c| c.id.clone()).collect()
    };
    if known.is_empty() {
        return Err(AppError::coded(
            StatusCode::SERVICE_UNAVAILABLE,
            "calendar_not_loaded",
            "Your calendars have not been loaded yet. Try again in a moment.",
        ));
    }
    if !off.iter().all(|c| known.contains(c)) {
        return Err(AppError::coded(
            StatusCode::BAD_REQUEST,
            "calendar_unknown",
            "This calendar is not in your account.",
        ));
    }
    let off = state.calendar.accounts.edit_grant(id, |g| {
        // Calendars missing from the list right now stay off when they come back.
        g.off.retain(|c| !known.contains(c));
        g.off.extend(known.into_iter().filter(|c| off.contains(c)));
        g.off.clone()
    })?;
    changed(state, id, |f| {
        if let Some(events) = &mut f.events {
            events.retain(|(c, _)| !off.contains(c));
        }
    });
    publish(state);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
