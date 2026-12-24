//! Plugins: features that can be switched off. The contract ([`Plugin`]) and the set of this
//! device ([`Plugins`]). The modules are private: nothing outside can name a plugin. Design: docs/architecture/plugins.md.

mod calendar;
mod desk;
mod displays;
mod hue;
mod ikea;
mod livetv;
mod mecca;
mod prayer;
mod snapcast;
mod sunrise;
mod weather;
mod youtube;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use axum::http::HeaderValue;
use axum::Router;
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use serde::Serialize;
use tokio::sync::Mutex;

use crate::announce::{Announcement, Sound};
use crate::audio::Record;
use crate::config::Settings;
use crate::error::AppError;
use crate::library::fetch::TrackFetcher;
use crate::lights::Hub;
use crate::live::{OnWall, Part, Wall};
use crate::media::feed::Feeds;
use crate::media::MediaSource;
use crate::output::Output;
use crate::problems::{Problem, Report};
use crate::tools::Tools;
use crate::{db, helper, AppState};

/// The only list of plugins.
pub(crate) fn all() -> Vec<Arc<dyn Plugin>> {
    vec![
        Arc::new(calendar::Calendar::from_env()),
        Arc::new(desk::Desk::default()),
        Arc::new(displays::Displays::default()),
        Arc::new(hue::Hue),
        Arc::new(ikea::Ikea::default()),
        Arc::new(livetv::LiveTv::from_env()),
        Arc::new(mecca::Mecca::from_env()),
        Arc::new(prayer::Prayer::default()),
        Arc::new(snapcast::Snapcast::from_env()),
        Arc::new(sunrise::Sunrise::default()),
        Arc::new(weather::Weather::default()),
        Arc::new(youtube::Youtube::from_env()),
    ]
}

#[cfg(test)]
pub(crate) use calendar::{feeds::tests as calendar_tests, of as calendar_of, Ev};
#[cfg(test)]
pub(crate) use displays::of as displays_of;
#[cfg(test)]
pub(crate) use ikea::prepare as ikea_prepare;
#[cfg(test)]
pub(crate) use livetv::{of as livetv_of, stations as livetv_stations};
#[cfg(test)]
pub(crate) use mecca::set_status as mecca_set_status;
#[cfg(test)]
pub(crate) use prayer::compute_for_settings;
#[cfg(all(test, feature = "audio"))]
pub(crate) use snapcast::open_fifo as snapcast_open_fifo;
#[cfg(test)]
pub(crate) use sunrise::{of as sunrise_of, open as sunrise_open};

/// The plugins of [`all`], with `own` in the place of the one with its id.
#[cfg(test)]
pub(crate) fn all_with(own: Arc<dyn Plugin>) -> Vec<Arc<dyn Plugin>> {
    let swap = |p: Arc<dyn Plugin>| if p.id() == own.id() { own.clone() } else { p };
    all().into_iter().map(swap).collect()
}

/// An endless background task, restarted with backoff when it ends.
pub(crate) struct Task {
    pub name: &'static str,
    pub start: Box<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>,
}

impl Task {
    pub fn new<F, Fut>(name: &'static str, start: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let start = Box::new(move || Box::pin(start()) as Pin<Box<_>>);
        Self { name, start }
    }
}

/// Where a plugin erases what belongs to the previous owner.
#[derive(Clone, Copy)]
pub(crate) enum Forget<'a> {
    /// In the running service: also in memory and on the screens.
    Running(&'a Arc<AppState>),
    /// `pidash login-reset`, a process of its own next to the service: the files next to this
    /// database.
    Offline(&'a Path),
}

/// What a plugin adds to the backup file. The names end up in SQL: only `a-z`, `0-9`, `-` and `_`.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Backup {
    /// Tables that belong in it, parents before children.
    pub tables: Vec<&'static str>,
    /// Keys in `kv` that start like this never leave the device and never come from outside:
    /// secrets, personal data and short-lived state. All others are in the backup.
    pub private: Vec<&'static str>,
}

/// Order at start-up: `start`, `routes`, `tasks`. A hook that gets the state comes after `start`.
/// The others (`sounds`, `announcements`, `time_of`, `media_source`, `output`, `fetcher`,
/// `lamp_hub`, `framed_by`, `needs`, `unavailable`, `backup`, `check_restored`, `forget_owner`,
/// `now_playing_key`)
/// may be asked earlier, and while the plugin is off where they say so: they answer from what is
/// fixed or handed in, never from what `start` loaded. The engine runs before `start` and asks
/// only these. Only `start` reads stored data. A panic in a hook
/// stays inside the plugin: it is logged once and the hook's default stands in.
pub(crate) trait Plugin: std::any::Any + Send + Sync + 'static {
    /// Stable: stored in the database and written in the pages. Never reused.
    fn id(&self) -> &'static str;
    /// Who may call them is decided in `login.rs`; its tests cover these routes too.
    fn routes(self: Arc<Self>, _state: &Arc<AppState>) -> Router<Arc<AppState>> {
        Router::new()
    }
    /// Before the first request and before every other hook: loads what is stored.
    fn start(self: Arc<Self>, _state: &Arc<AppState>) {}
    fn tasks(self: Arc<Self>, _state: &Arc<AppState>) -> Vec<Task> {
        Vec::new()
    }
    /// Ends what it plays or shows and stores that at once: for the sleep timer, and before the
    /// restart that switches the plugin off. Otherwise it would come back by itself when it is
    /// switched on again.
    fn stop(self: Arc<Self>, _state: &Arc<AppState>) {}
    /// Erases personal files: the account was removed or replaced. Also runs while the plugin is
    /// off (then without `start`), and it may run twice.
    fn forget_owner(self: Arc<Self>, _at: Forget) -> std::io::Result<()> {
        Ok(())
    }
    /// Fixed; also asked while the plugin is off.
    fn backup(&self) -> Backup {
        Backup::default()
    }
    /// Is something set up? Decides whether the setup wizard still shows the step of this name.
    fn set_up(&self, _state: &AppState) -> bool {
        false
    }
    /// Something the owner should know about.
    fn problem(&self, _state: &AppState) -> Option<Problem> {
        None
    }
    /// Has someone put its picture on the screens? Then nothing else covers it by itself.
    fn showing(&self, _state: &AppState) -> bool {
        false
    }
    /// Event and data for a wall display that has just connected.
    fn greeting(&self, _state: &AppState) -> Option<(&'static str, String)> {
        None
    }
    /// A restored backup is a file from outside: removes what the plugin would never have stored
    /// itself and returns how many entries that were. Also called while the plugin is off.
    fn check_restored(&self, _copy: &rusqlite::Connection) -> rusqlite::Result<usize> {
        Ok(0)
    }
    /// What this one wall display shows, unlike the others: name of the event and its source. Asked
    /// when it connects and dropped when it is gone.
    fn on_wall(&self, _state: &AppState, _wall: &Wall) -> Option<(&'static str, Box<dyn OnWall>)> {
        None
    }
    /// The hub that the lamp service may talk to while the plugin is on.
    fn lamp_hub(&self) -> Option<Hub> {
        None
    }
    /// Every sound file that `announcements` may name. Not empty: the plugin plays at set times,
    /// so nothing plays while the clock cannot be trusted.
    fn sounds(&self) -> &'static [Sound] {
        &[]
    }
    /// What to announce yesterday, today and tomorrow, in order. The audio engine asks every two
    /// seconds in its own thread: compute only, never wait. Yesterday matters after midnight and
    /// after a restart, when a running one is joined in the middle.
    fn announcements(&self, _s: &Settings, _now: DateTime<Utc>) -> Vec<Announcement> {
        Vec::new()
    }
    /// The engine has started, played or failed to play an announcement.
    fn announced(&self, _state: &AppState, _record: &Record) {}
    /// For the list of problems.
    fn report(&self, _state: &AppState, _now: DateTime<Utc>) -> Report {
        Report::default()
    }
    /// A named time of the day that others may follow.
    fn time_of(&self, _s: &Settings, _date: NaiveDate, _name: &str) -> Option<DateTime<Tz>> {
        None
    }
    /// Why a restart or an update must wait, and until when, as a sentence. `margin`: seconds that
    /// have to stay free around everything it plays.
    fn busy_until(&self, _state: &AppState, _now: DateTime<Utc>, _margin: i64) -> Option<String> {
        None
    }
    /// Its package is not installed: it is off whatever its switch says, and the switch cannot be
    /// turned on. Asked once at start, also while the plugin is off. Looks, starts nothing.
    fn unavailable(&self, _tools: &Tools) -> bool {
        false
    }
    /// Id of the plugin without which this one is off too.
    fn needs(&self) -> Option<&'static str> {
        None
    }
    /// A source of the player with sound of its own. The audio engine starts before the state
    /// exists, so this hook and the next two get none. Also asked while the plugin is off: a
    /// stored source of this kind then gives way at start.
    fn media_source(&self) -> Option<Arc<dyn MediaSource>> {
        None
    }
    /// Where the sound goes instead of the device's own speaker.
    fn output(&self) -> Option<Arc<dyn Output>> {
        None
    }
    /// Fetches tracks from an address into the library.
    fn fetcher(&self) -> Option<Arc<dyn TrackFetcher>> {
        None
    }
    /// The site that may show this address in a frame, as the value of `Content-Security-Policy`.
    /// Every other page refuses frames.
    fn framed_by(&self, _path: &str, _query: Option<&str>) -> Option<HeaderValue> {
        None
    }
    /// The key of its part of the now-playing answer. Fixed; also asked while the plugin is off:
    /// the key stays and says `null`.
    fn now_playing_key(&self) -> Option<&'static str> {
        None
    }
    /// Its part of the now-playing answer under that key; `null` while it has nothing to show.
    /// When the part changes by itself, the plugin says so with `live::push_now_playing`.
    fn now_playing(&self, _state: &AppState, _now_ms: i64) -> Part {
        None
    }
}

/// One hook of one plugin. A panic concerns nobody else: it is logged once for this plugin and
/// hook, and `instead` stands in.
fn guarded<T>(
    p: &Arc<dyn Plugin>,
    hook: &'static str,
    instead: T,
    run: impl FnOnce(&Arc<dyn Plugin>) -> T,
) -> T {
    static LOGGED: parking_lot::Mutex<BTreeSet<(&str, &str)>> =
        parking_lot::Mutex::new(BTreeSet::new());
    let run = std::panic::AssertUnwindSafe(|| run(p));
    std::panic::catch_unwind(run).unwrap_or_else(|_| {
        if LOGGED.lock().insert((p.id(), hook)) {
            tracing::error!(plugin = p.id(), "{hook} panicked");
        }
        instead
    })
}

/// [`Plugin::check_restored`] of every plugin, on or off. The device may be stopped, so there is
/// no [`Plugins`] to ask. A plugin that cannot check refuses the file: unchecked rows from outside
/// are worse than no restore.
pub(crate) fn check_restored(copy: &rusqlite::Connection) -> rusqlite::Result<usize> {
    let one = |p: &Arc<dyn Plugin>| {
        let failed = || Err(rusqlite::Error::InvalidQuery);
        guarded(p, "check_restored", failed(), |p| p.check_restored(copy))
    };
    all().iter().map(one).sum()
}

/// kv: `{"<id>": false}`. A missing entry means on.
const KV: &str = "plugins";

/// Directory next to the database; the units name it in `ConditionPathExists=!`.
const MARKERS: &str = "plugins-off";

type Switches = BTreeMap<String, serde_json::Value>;

fn parse(stored: Option<String>) -> Switches {
    let stored = stored.unwrap_or_else(|| "{}".into());
    serde_json::from_str(&stored).unwrap_or_else(|e| {
        tracing::error!(error = %e, "plugin switches unreadable, all plugins are on");
        Switches::new()
    })
}

fn needs(p: &Arc<dyn Plugin>) -> Option<&'static str> {
    guarded(p, "needs", None, |p| p.needs())
}

fn is_on(switches: &Switches, id: &str) -> bool {
    let switch = switches.get(id).and_then(|v| v.as_bool());
    switch.unwrap_or(true)
}

/// Does `p` run with these switches? Not without its package or the plugin it needs.
fn runs(p: &Arc<dyn Plugin>, switches: &Switches, missing: &[&'static str]) -> bool {
    let works = |id: &str| is_on(switches, id) && !missing.contains(&id);
    works(p.id()) && needs(p).is_none_or(works)
}

/// For the temporary database, which takes the place of `file` and knows no switches: takes them
/// from the markers of the last normal start ([`Plugins::mark_units`]). If those cannot be read
/// either, every plugin is off: better no call to prayer and no lamps for a while than in a
/// household that switched them off. The dashboard says what is wrong, and PiDash restarts as
/// soon as the file is usable again.
pub(crate) fn recall_switches(db: &db::Db, file: &Path) {
    let dir = file.with_file_name(MARKERS);
    let marked = match std::fs::read_dir(&dir) {
        Ok(entries) => entries.map(|e| e.map(|e| e.file_name())).collect(),
        // Not one normal start yet, so nobody has switched anything off.
        Err(e) if e.kind() == ErrorKind::NotFound && has_directory(file) => Ok(Vec::new()),
        Err(e) => Err(e),
    };
    if let Err(e) = &marked {
        tracing::error!(error = %e, "switches of the plugins unknown, all plugins are off");
    }
    let off = |id: &str| marked.as_ref().map_or(true, |m| m.iter().any(|n| n == id));
    let all = all();
    let ids = all.iter().map(|p| p.id()).filter(|id| off(id));
    let switches: Switches = ids.map(|id| (id.into(), false.into())).collect();
    db::kv_set(db, KV, &serde_json::json!(switches).to_string());
}

fn has_directory(file: &Path) -> bool {
    file.parent()
        .is_some_and(|d| d.as_os_str().is_empty() || d.is_dir())
}

/// One line of the settings.
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Switch {
    pub id: &'static str,
    /// As stored: applies from the next start.
    pub on: bool,
    /// Id of a plugin that is off and without which this one is off too.
    pub needs: Option<&'static str>,
    /// Its package is not installed, so it is off.
    pub missing: bool,
}

/// All plugins and which of them are on. Fixed at start-up.
#[derive(Clone, Default)]
pub struct Plugins {
    /// Including those that are off: they too have files of the previous owner.
    all: Vec<Arc<dyn Plugin>>,
    /// Held while a switch is changed. Contains the time of the last change if the service is
    /// about to restart for it.
    pub(crate) switched: Arc<Mutex<Option<Instant>>>,
    on: Vec<Arc<dyn Plugin>>,
    /// Ids switched off since the start. They run until the restart, but their routes are closed
    /// at once, so that nothing opens again what `stop` has just ended.
    leaving: Arc<parking_lot::Mutex<BTreeSet<&'static str>>>,
    /// Ids of the plugins that are off, separated by spaces: by their switch, or because their
    /// package or the plugin they need is missing.
    off: String,
    /// Ids of the plugins whose package is not installed.
    missing: Vec<&'static str>,
}

impl Plugins {
    /// `tools`: what is installed on this device.
    pub(crate) fn new(all: Vec<Arc<dyn Plugin>>, db: &db::Db, tools: &Tools) -> Self {
        let switches = parse(db::kv_get(db, KV));
        let lacks =
            |p: &&Arc<dyn Plugin>| guarded(p, "unavailable", false, |p| p.unavailable(tools));
        let missing: Vec<_> = all.iter().filter(lacks).map(|p| p.id()).collect();
        let runs = |p: &Arc<dyn Plugin>| runs(p, &switches, &missing);
        let (on, off): (Vec<_>, Vec<_>) = all.iter().cloned().partition(runs);
        let off: Vec<_> = off.iter().map(|p| p.id()).collect();
        Self {
            all,
            switched: Default::default(),
            on,
            leaving: Default::default(),
            off: off.join(" "),
            missing,
        }
    }

    /// Every plugin with its stored switch.
    pub(crate) fn switches(&self, db: &db::Db) -> db::DbResult<Vec<Switch>> {
        let switches = parse(db::try_kv_get(db, KV)?);
        let works = |id: &str| is_on(&switches, id) && !self.missing.contains(&id);
        let ids = self.all.iter().map(|p| Switch {
            id: p.id(),
            on: is_on(&switches, p.id()),
            needs: needs(p).filter(|needed| !works(needed)),
            missing: self.missing.contains(&p.id()),
        });
        Ok(ids.collect())
    }

    /// Stores the switch of plugin `id`; it applies from the next start. Going off, the plugin's
    /// routes close first, then the switch is stored, and only then the plugin ends what it plays
    /// or shows: a switch that could not be stored changes nothing.
    pub(crate) fn switch(&self, state: &Arc<AppState>, id: &str, on: bool) -> db::DbResult<()> {
        let known = self.all.iter().map(|p| p.id()).find(|known| *known == id);
        if let (false, Some(id)) = (on, known) {
            self.leaving.lock().insert(id);
        }
        let stored = db::try_kv_update(&state.db, KV, |stored| {
            let mut switches = parse(stored);
            switches.insert(id.into(), on.into());
            vec![(KV.into(), serde_json::json!(switches).to_string())]
        });
        if on || stored.is_err() {
            self.leaving.lock().remove(id);
        }
        stored?;
        if !on {
            self.each("stop", |p| {
                if p.id() == id {
                    p.stop(state);
                }
            });
        }
        Ok(())
    }

    pub(crate) fn off(&self) -> &str {
        &self.off
    }

    /// Would the next start differ from this run with the switch of `id` at `on`? Not for a
    /// plugin that is off anyway, without its package or the plugin it needs.
    pub(crate) fn changes(&self, db: &db::Db, id: &str, on: bool) -> db::DbResult<bool> {
        let mut switches = parse(db::try_kv_get(db, KV)?);
        switches.insert(id.into(), on.into());
        let off = |p: &&Arc<dyn Plugin>| !runs(p, &switches, &self.missing);
        let off: Vec<_> = self.all.iter().filter(off).map(|p| p.id()).collect();
        Ok(off.join(" ") != self.off)
    }

    /// For the units of plugins, which run outside the service: one empty marker per plugin that
    /// is off in `plugins-off` next to the database, then the request to the helper to stop and
    /// start them. Not on the temporary database: it knows no switches.
    pub(crate) fn mark_units(&self, db: &db::Db, requests: Option<&Path>) {
        let file = db.lock().path().map(PathBuf::from);
        let Some(file) = file.filter(|f| !f.as_os_str().is_empty()) else {
            return;
        };
        if let Err(e) = self.mark(&file.with_file_name(MARKERS)) {
            tracing::error!(error = %e, "markers of the plugins that are off not written");
            return;
        }
        let asked = requests.map(|dir| helper::ask(dir, helper::Request::PluginsChanged));
        if let Some(Err(e)) = asked {
            tracing::warn!(error = %e, "units of the plugins keep running as they are");
        }
    }

    /// Afterwards `dir` holds exactly the ids that are off, whatever was there.
    fn mark(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let off: Vec<_> = self.off.split(' ').filter(|id| !id.is_empty()).collect();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            if !off.iter().any(|id| entry.file_name() == *id) {
                let path = entry.path();
                std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir_all(&path))?;
            }
        }
        off.iter()
            .try_for_each(|id| std::fs::write(dir.join(id), ""))
    }

    pub(crate) fn router(&self, state: &Arc<AppState>) -> Router<Arc<AppState>> {
        use axum::response::IntoResponse;
        let routes = self.on.iter().map(|p| {
            let (id, leaving) = (p.id(), self.leaving.clone());
            let closed = move |req: axum::extract::Request, next: axum::middleware::Next| {
                let gone = leaving.lock().contains(id);
                async move {
                    match gone {
                        true => axum::http::StatusCode::NOT_FOUND.into_response(),
                        false => next.run(req).await,
                    }
                }
            };
            let own = guarded(p, "routes", Router::new(), |p| p.clone().routes(state));
            own.layer(axum::middleware::from_fn(closed))
        });
        routes.fold(Router::new(), Router::merge)
    }

    pub(crate) fn tasks(&self, state: &Arc<AppState>) -> Vec<Task> {
        let of = |p| guarded(p, "tasks", Vec::new(), |p| p.clone().tasks(state));
        self.on.iter().flat_map(of).collect()
    }

    /// What every plugin that is on answers to `hook`, without those that panic.
    fn ask<'a, T: 'a>(
        &'a self,
        hook: &'static str,
        run: impl Fn(&Arc<dyn Plugin>) -> Option<T> + 'a,
    ) -> impl Iterator<Item = T> + 'a {
        let one = move |p| guarded(p, hook, None, &run);
        self.on.iter().filter_map(one)
    }

    fn each(&self, hook: &'static str, f: impl Fn(Arc<dyn Plugin>)) {
        for p in &self.on {
            guarded(p, hook, (), |p| f(p.clone()));
        }
    }

    pub(crate) fn start(&self, state: &Arc<AppState>) {
        self.each("start", |p| p.start(state));
    }

    pub(crate) fn stop(&self, state: &Arc<AppState>) {
        self.each("stop", |p| p.stop(state));
    }

    pub(crate) fn forget_owner(&self, state: &Arc<AppState>) -> std::io::Result<()> {
        forget_owner(&self.all, Forget::Running(state))
    }

    /// `false` also for a plugin that is off.
    pub(crate) fn set_up(&self, id: &str, state: &AppState) -> bool {
        let found = self.ask("set_up", |p| {
            (p.id() == id && p.set_up(state)).then_some(())
        });
        found.count() > 0
    }

    pub(crate) fn problems(&self, state: &AppState) -> Vec<Problem> {
        self.ask("problem", |p| p.problem(state)).collect()
    }

    pub(crate) fn showing(&self, state: &AppState) -> bool {
        let found = self.ask("showing", |p| p.showing(state).then_some(()));
        found.count() > 0
    }

    pub(crate) fn greetings(&self, state: &AppState) -> Vec<(&'static str, String)> {
        self.ask("greeting", |p| p.greeting(state)).collect()
    }

    pub(crate) fn on_wall(
        &self,
        state: &AppState,
        wall: &Wall,
    ) -> Vec<(&'static str, Box<dyn OnWall>)> {
        self.ask("on_wall", |p| p.on_wall(state, wall)).collect()
    }

    pub(crate) fn lamp_hubs(&self) -> impl Iterator<Item = Hub> + '_ {
        self.ask("lamp_hub", |p| p.lamp_hub())
    }

    pub(crate) fn sounds(&self) -> Vec<Sound> {
        let all = self.ask("sounds", |p| Some(p.sounds()));
        all.flatten().copied().collect()
    }

    /// The announcements of all plugins in order.
    pub(crate) fn announcements(&self, s: &Settings, now: DateTime<Utc>) -> Vec<Announcement> {
        let all = parking_lot::Mutex::new(Vec::new());
        self.each("announcements", |p| {
            let list = p.announcements(s, now);
            all.lock().extend(list);
        });
        let mut all = all.into_inner();
        all.sort_by_key(|a| a.epoch);
        all
    }

    pub(crate) fn announced(&self, state: &AppState, record: &Record) {
        self.each("announced", |p| p.announced(state, record));
    }

    pub(crate) fn report(&self, state: &AppState, now: DateTime<Utc>) -> Report {
        let mut all = Report::default();
        for r in self.ask("report", |p| Some(p.report(state, now))) {
            all.unheard = all.unheard.or(r.unheard);
            all.causes.extend(r.causes);
            all.missed.extend(r.missed);
        }
        all
    }

    pub(crate) fn time_of(
        &self,
        s: &Settings,
        date: NaiveDate,
        name: &str,
    ) -> Option<DateTime<Tz>> {
        self.ask("time_of", |p| p.time_of(s, date, name)).next()
    }

    /// May the service be interrupted now? `Some(reason)` = no.
    pub(crate) fn busy_until(&self, state: &AppState, margin: i64) -> Option<String> {
        let now = Utc::now();
        let mut busy = self.ask("busy_until", |p| p.busy_until(state, now, margin));
        busy.next()
    }

    /// The feeds of all sources with sound of their own.
    pub(crate) fn feeds(&self) -> Feeds {
        let sources = self.ask("media_source", |p| p.media_source());
        sources.map(|m| (m.prefix(), m.feed())).collect()
    }

    /// The source that `source` belongs to, and the id within it.
    pub(crate) fn media_source<'a>(
        &self,
        source: &'a str,
    ) -> Option<(Arc<dyn MediaSource>, &'a str)> {
        let mut sources = self.ask("media_source", |p| p.media_source());
        sources.find_map(|m| Some((m.clone(), crate::media::id_in(m.prefix(), source)?)))
    }

    /// Does `source` belong to a plugin that is off? Nothing can play it.
    pub(crate) fn media_gone(&self, source: &str) -> bool {
        let off = |p: &&Arc<dyn Plugin>| self.off.split(' ').any(|id| id == p.id());
        let off = self.all.iter().filter(off);
        let mut sources =
            off.filter_map(|p| guarded(p, "media_source", None, |p| p.media_source()));
        sources.any(|m| crate::media::id_in(m.prefix(), source).is_some())
    }

    /// Where the sound goes: the first plugin that has a way of its own.
    pub(crate) fn output(&self) -> Option<Arc<dyn Output>> {
        self.ask("output", |p| p.output()).next()
    }

    /// Who fetches the tracks at `url`. The error is a 400 and says why nobody does: the reason of
    /// the last one asked, or that no feature fetches at all.
    pub(crate) fn fetcher(&self, url: &str) -> Result<Arc<dyn TrackFetcher>, AppError> {
        let mut why = "No feature can fetch this address.".to_string();
        for fetcher in self.ask("fetcher", |p| p.fetcher()) {
            match fetcher.accepts(url) {
                Ok(()) => return Ok(fetcher),
                Err(e) => why = e,
            }
        }
        Err(AppError::BadRequest(why))
    }

    /// Who fetches again what the playlists already hold: for a sync and a retry. Without one the
    /// answer is a 409.
    pub(crate) fn fetching(&self) -> Result<Arc<dyn TrackFetcher>, AppError> {
        let first = self.ask("fetcher", |p| p.fetcher()).next();
        let off = || AppError::Conflict("The feature that fetches songs is switched off.".into());
        first.ok_or_else(off)
    }

    /// There may be new tracks to fetch.
    pub(crate) fn wake_fetchers(&self) {
        for fetcher in self.ask("fetcher", |p| p.fetcher()) {
            fetcher.wake();
        }
    }

    /// The parts of the now-playing answer that belong to plugins, by key. The key of a plugin
    /// that is off stays, as `null`.
    pub(crate) fn now_playing(
        &self,
        state: &AppState,
        now_ms: i64,
    ) -> BTreeMap<&'static str, Part> {
        let key =
            |p: &Arc<dyn Plugin>| guarded(p, "now_playing_key", None, |p| p.now_playing_key());
        let keys = self.all.iter().filter_map(key);
        let mut parts: BTreeMap<_, _> = keys.map(|key| (key, None)).collect();
        let part = |p: &Arc<dyn Plugin>| Some((p.now_playing_key()?, p.now_playing(state, now_ms)));
        parts.extend(self.ask("now_playing", part));
        parts
    }

    /// The value of `Content-Security-Policy` for a page that another site may show in a frame.
    pub(crate) fn framed_by(&self, path: &str, query: Option<&str>) -> Option<HeaderValue> {
        self.ask("framed_by", |p| p.framed_by(path, query)).next()
    }

    #[cfg(test)]
    pub(crate) fn find<P: Plugin>(&self) -> Arc<P> {
        let any = |p: &Arc<dyn Plugin>| p.clone() as Arc<dyn std::any::Any + Send + Sync>;
        let found = self.all.iter().find_map(|p| any(p).downcast().ok());
        found.expect("no such plugin")
    }
}

/// For `pidash login-reset`: erases the personal files next to the database `db`.
pub(crate) fn forget_owner_offline(db: &Path) -> std::io::Result<()> {
    forget_owner(&all(), Forget::Offline(db))
}

/// Every plugin gets its turn, even if one before it fails; returns the first error.
fn forget_owner(all: &[Arc<dyn Plugin>], at: Forget) -> std::io::Result<()> {
    let one = |p: &Arc<dyn Plugin>| {
        let run = std::panic::AssertUnwindSafe(|| p.clone().forget_owner(at));
        std::panic::catch_unwind(run).unwrap_or_else(|_| {
            let text = format!("the personal files of {} could not be deleted", p.id());
            Err(std::io::Error::other(text))
        })
    };
    let done: Vec<_> = all.iter().map(one).collect();
    done.into_iter().collect()
}

/// What all plugins together add to the backup file, whether they are on or off. Not guarded on
/// purpose: without the list of a plugin its private keys would leave the device, so a panic here
/// fails the backup.
pub(crate) fn backup() -> Backup {
    let mut out = Backup::default();
    for part in all().iter().map(|p| p.backup()) {
        out.tables.extend(part.tables);
        out.private.extend(part.private);
    }
    out
}

/// Start and end of a part of a page that belongs to a plugin: `<!--plugin weather-->` …
/// `<!--/plugin-->`. With `without` instead of `plugin` it stands in for the plugin while that is
/// off, such as another title.
const OPEN: &str = "<!--plugin ";
const INSTEAD: &str = "<!--without ";
const CLOSE: &str = "<!--/plugin-->";

/// Leaves out the parts of plugins that are off and names those in `<html data-off="…">` for the
/// scripts. With everything on, only the marks disappear.
pub(crate) fn page(html: &str, off: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = [OPEN, INSTEAD].iter().filter_map(|m| rest.find(m)).min() {
        out += &rest[..at];
        let (mark, part) = rest[at..].split_once("-->").expect("mark is closed");
        let (inner, after) = part.split_once(CLOSE).expect("part is closed");
        let is_off = |id| off.split(' ').any(|o| o == id);
        let shown = match mark.strip_prefix(OPEN) {
            Some(id) => !is_off(id),
            None => is_off(&mark[INSTEAD.len()..]),
        };
        if shown {
            out += inner;
        }
        rest = after;
    }
    out += rest;
    match off {
        "" => out,
        off => out.replacen("<html ", &format!("<html data-off=\"{off}\" "), 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::parts;
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};
    use parking_lot::Mutex;

    /// Notes who was asked to forget, and fails in the given way.
    struct Owned(
        &'static str,
        fn() -> std::io::Result<()>,
        Arc<Mutex<Vec<String>>>,
    );

    impl Plugin for Owned {
        fn id(&self) -> &'static str {
            self.0
        }
        fn forget_owner(self: Arc<Self>, at: Forget) -> std::io::Result<()> {
            let how = match at {
                Forget::Running(_) => "running",
                Forget::Offline(_) => "offline",
            };
            self.2.lock().push(format!("{} {how}", self.0));
            self.1()
        }
    }

    #[test]
    fn every_plugin_forgets_the_owner_even_if_it_is_off_or_another_one_fails() {
        let (state, _rx) = crate::test_support::test_state();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let plugin = |id, end| Arc::new(Owned(id, end, asked.clone())) as Arc<dyn Plugin>;
        let every = vec![
            plugin("off", || Ok(())),
            plugin("panics", || panic!("simulated")),
            plugin("fails", || Err(std::io::Error::other("disk"))),
            plugin("on", || Ok(())),
        ];
        let db = db::open_in_memory();
        db::kv_set(&db, KV, r#"{"off":false}"#);
        let e = forget_owner(&every, Forget::Offline(Path::new("x.db"))).unwrap_err();
        assert!(e.to_string().contains("panics"), "the first error: {e}");
        let plugins = Plugins::new(every, &db, &Tools::default());
        assert!(plugins.forget_owner(&state).is_err());
        let ids = ["off", "panics", "fails", "on"];
        let want = ["offline", "running"].map(|how| ids.map(|id| format!("{id} {how}")));
        assert_eq!(*asked.lock(), want.concat());
    }

    /// What was in the backup before a table or key moved here must not change.
    #[test]
    fn the_backup_knows_the_tables_and_private_keys_of_all_plugins() {
        let b = backup();
        let (tables, private) = (&["livetv_channels"][..], &["google"][..]);
        assert_eq!((&b.tables[..], &b.private[..]), (tables, private));
        // They become part of SQL.
        let plain = |c: u8| c.is_ascii_alphanumeric() || b"-_".contains(&c);
        let names = b.tables.iter().chain(&b.private);
        for name in names {
            assert!(!name.is_empty() && name.bytes().all(plain), "{name}");
        }
    }

    fn ids(p: &Plugins) -> Vec<&'static str> {
        p.on.iter().map(|p| p.id()).collect()
    }

    #[test]
    fn a_missing_or_unreadable_switch_means_on() {
        let db = db::open_in_memory();
        let tools = crate::test_support::tools();
        let every = ids(&Plugins::new(all(), &db, &tools));
        assert!(!every.is_empty());
        for stored in ["{}", "nonsense", r#"{"unknown":false}"#] {
            db::kv_set(&db, KV, stored);
            let p = Plugins::new(all(), &db, &tools);
            assert_eq!((ids(&p), p.off()), (every.clone(), ""), "{stored}");
        }
        db::kv_set(&db, KV, r#"{"weather":false}"#);
        let p = Plugins::new(all(), &db, &tools);
        assert!(!ids(&p).contains(&"weather"));
        assert_eq!(p.off(), "weather");
        // One unusable value does not concern the others.
        db::kv_set(&db, KV, r#"{"weather":false,"sunrise":null}"#);
        assert_eq!(Plugins::new(all(), &db, &tools).off(), "weather");
    }

    /// Neither the first account, which also forgets, nor a trial run next to another database
    /// asks for the keys of the lamp hubs: a device that is upgraded and gets its first account
    /// keeps its lamps.
    #[test]
    fn the_first_account_keeps_the_lamp_hubs() {
        let (state, _rx) = crate::test_support::test_state();
        crate::lights::hub::forget_all(Forget::Running(&state)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        forget_owner_offline(&dir.path().join("broker.db")).unwrap();
        assert!(!dir.path().join("forget-hubs").exists());
    }

    /// The file could not be opened: what the household switched off stays off.
    #[test]
    fn on_the_temporary_database_the_markers_say_what_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("broker.db");
        let off = |file: &Path| {
            let db = db::open_in_memory();
            recall_switches(&db, file);
            let p = Plugins::new(all(), &db, &crate::test_support::tools());
            let shown = p.switches(&db).unwrap();
            let down = |s: &&Switch| !s.on || s.needs.is_some() || s.missing;
            let shown: Vec<_> = shown.iter().filter(down).map(|s| s.id).collect();
            assert_eq!(shown.join(" "), p.off(), "the settings show the same");
            p.off().to_owned()
        };
        // Never started properly, so nothing was ever switched off.
        assert_eq!(off(&file), "");
        std::fs::create_dir(dir.path().join(MARKERS)).unwrap();
        assert_eq!(off(&file), "");
        for id in ["prayer", "ikea", "from-later"] {
            std::fs::write(dir.path().join(MARKERS).join(id), "").unwrap();
        }
        let mut found: Vec<_> = off(&file).split(' ').map(String::from).collect();
        found.sort();
        // Mecca needs the prayer times, so it is off with them.
        assert_eq!(found, ["ikea", "mecca", "prayer"]);

        // Nothing is known: everything is off.
        let every: Vec<_> = all().iter().map(|p| p.id()).collect();
        assert_eq!(
            off(&dir.path().join("gone").join("broker.db")),
            every.join(" ")
        );
        std::fs::remove_dir_all(dir.path().join(MARKERS)).unwrap();
        std::fs::write(dir.path().join(MARKERS), "no folder").unwrap();
        assert_eq!(off(&file), every.join(" "));
    }

    /// The temporary database decides nothing about the speaker either: with Snapcast switched
    /// off at the last normal start, the output stays the one of the device.
    #[test]
    fn on_the_temporary_database_the_output_follows_the_markers() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("broker.db");
        std::fs::create_dir(dir.path().join(MARKERS)).unwrap();
        let output = || {
            let db = db::open_in_memory();
            recall_switches(&db, &file);
            Plugins::new(all(), &db, &crate::test_support::tools()).output()
        };
        assert!(output().is_some(), "Snapcast is on");
        std::fs::write(dir.path().join(MARKERS).join("snapcast"), "").unwrap();
        assert!(output().is_none(), "Snapcast is off and stays off");

        // `main` recalls the switches before it builds the set and asks it for the output.
        let main = include_str!("main.rs");
        let at = |text: &str| main.find(text).unwrap_or_else(|| panic!("{text} is gone"));
        let recalled = at("plugins::recall_switches(&db, &db::db_path());");
        let built = at("plugins::Plugins::new(");
        assert!(recalled < built && built < at("plugins.output()"));
        assert!(main[..recalled].ends_with("if db_temporary {\n        "));
    }

    /// What the units outside the service go by.
    #[test]
    fn markers_name_exactly_the_plugins_that_are_off_and_the_helper_is_asked() {
        let dir = tempfile::tempdir().unwrap();
        let (data, run) = (dir.path().join("data"), dir.path().join("run"));
        std::fs::create_dir_all(data.join(MARKERS).join("a-folder")).unwrap();
        std::fs::create_dir(&run).unwrap();
        std::fs::write(data.join(MARKERS).join("from-later"), "").unwrap();
        std::fs::write(data.join(MARKERS).join("hue"), "").unwrap();
        let db: db::Db = Arc::new(Mutex::new(db::open_fresh(&data.join("broker.db")).unwrap()));
        let marked = || {
            let all = std::fs::read_dir(data.join(MARKERS)).unwrap();
            let mut names: Vec<_> = all.map(|e| e.unwrap().file_name()).collect();
            names.sort();
            names
        };
        let asked = run.join("plugins-changed");

        db::kv_set(&db, KV, r#"{"weather":false,"ikea":false}"#);
        Plugins::new(all(), &db, &crate::test_support::tools()).mark_units(&db, Some(&run));
        assert_eq!(marked(), ["ikea", "weather"]);
        assert!(asked.exists());

        // Everything on again: the units must hear that too. Without systemd nobody is asked.
        std::fs::remove_file(&asked).unwrap();
        db::kv_set(&db, KV, "{}");
        Plugins::new(all(), &db, &crate::test_support::tools()).mark_units(&db, None);
        assert_eq!(marked(), [""; 0]);
        assert!(!asked.exists());
        Plugins::new(all(), &db, &crate::test_support::tools()).mark_units(&db, Some(&run));
        assert!(asked.exists());
    }

    /// The temporary database has no switches: whatever was off stays off outside.
    #[test]
    fn the_temporary_database_changes_no_marker_and_asks_nobody() {
        let dir = tempfile::tempdir().unwrap();
        let db = db::open_in_memory();
        db::kv_set(&db, KV, r#"{"weather":false}"#);
        Plugins::new(all(), &db, &crate::test_support::tools()).mark_units(&db, Some(dir.path()));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(!Path::new(MARKERS).exists());
    }

    /// Off is what is switched off, what has no package, and what needs one of those. The
    /// settings say which of the three it is, and the stored switch stays as it was.
    #[test]
    fn a_plugin_is_off_without_its_package_or_the_plugin_it_needs() {
        let dir = tempfile::tempdir().unwrap();
        let none = Tools::for_test(dir.path().join("yt-dlp"), dir.path().to_path_buf());
        let program = dir.path().join("there");
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let there = Tools::for_test(program, dir.path().to_path_buf());
        let db = db::open_in_memory();
        let line = |s: &Switch| {
            let needs = s.needs.map_or(String::new(), |n| format!(" needs {n}"));
            let missing = if s.missing { " missing" } else { "" };
            format!("{}={}{needs}{missing}", s.id, s.on)
        };
        let seen = |stored: &str, tools: &Tools| {
            db::kv_set(&db, KV, stored);
            let p = Plugins::new(parts(), &db, tools);
            let list: Vec<_> = p.switches(&db).unwrap().iter().map(line).collect();
            (ids(&p).join(" "), p.off().to_string(), list.join(", "))
        };
        let all_there = seen("{}", &there);
        assert_eq!(all_there.0, "base child packaged on-top");
        assert_eq!(all_there.1, "");
        assert_eq!(
            all_there.2,
            "base=true, child=true, packaged=true, on-top=true"
        );
        let no_package = seen("{}", &none);
        assert_eq!(no_package.0, "base child");
        assert_eq!(no_package.1, "packaged on-top");
        assert_eq!(
            no_package.2,
            "base=true, child=true, packaged=true missing, on-top=true needs packaged"
        );
        let base_off = seen(r#"{"base":false}"#, &there);
        assert_eq!(base_off.0, "packaged on-top");
        assert_eq!(base_off.1, "base child");
        assert_eq!(
            base_off.2,
            "base=false, child=true needs base, packaged=true, on-top=true"
        );
    }

    /// Without any plugin that brings one, the core has no feed, no way out of its own and
    /// nobody who fetches; the last says so as a 400.
    #[test]
    fn without_plugins_the_core_has_no_source_no_output_and_no_fetcher() {
        let db = db::open_in_memory();
        let p = Plugins::new(parts(), &db, &Tools::default());
        assert!(p.feeds().is_empty());
        assert!(p.media_source("livetv:tv-a").is_none());
        assert!(p.output().is_none());
        let (state, _rx) = crate::test_support::test_state();
        assert!(p.now_playing(&state, 0).is_empty());
        match p.fetcher("https://example.org/list") {
            Err(AppError::BadRequest(why)) => {
                assert_eq!(why, "No feature can fetch this address.")
            }
            _ => panic!("a fetcher out of nowhere"),
        }
        assert!(matches!(p.fetching(), Err(AppError::Conflict(_))));
        p.wake_fetchers();
        // Of the built-in plugins one fetches, Snapcast brings the output and live TV a feed.
        let built_in = Plugins::new(all(), &db, &crate::test_support::tools());
        let prefixes: Vec<_> = built_in.feeds().iter().map(|(prefix, _)| *prefix).collect();
        assert_eq!(prefixes, ["livetv:"]);
        assert!(built_in.output().is_some());
        assert!(built_in.fetching().is_ok());
        let video = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        assert!(built_in.fetcher(video).is_ok());
        match built_in.fetcher("https://example.org/list") {
            Err(AppError::BadRequest(why)) => assert!(why.contains("only YouTube"), "{why}"),
            _ => panic!("fetched from anywhere"),
        }
        assert_eq!(built_in.off(), "");
        // Without yt-dlp the one that fetches is off, whatever its switch says.
        let bare = Plugins::new(
            all(),
            &db,
            &Tools::for_test("/none/yt-dlp".into(), "/none".into()),
        );
        assert!(bare.off().split(' ').any(|id| id == "youtube"));
        assert!(bare.fetching().is_err());
    }

    /// Panics in every hook.
    struct Broken;

    impl Plugin for Broken {
        fn id(&self) -> &'static str {
            "broken"
        }
        fn routes(self: Arc<Self>, _: &Arc<AppState>) -> Router<Arc<AppState>> {
            panic!("simulated")
        }
        fn start(self: Arc<Self>, _: &Arc<AppState>) {
            panic!("simulated: stored data is damaged");
        }
        fn tasks(self: Arc<Self>, _: &Arc<AppState>) -> Vec<Task> {
            panic!("simulated")
        }
        fn stop(self: Arc<Self>, _: &Arc<AppState>) {
            panic!("simulated");
        }
        fn set_up(&self, _: &AppState) -> bool {
            panic!("simulated")
        }
        fn problem(&self, _: &AppState) -> Option<Problem> {
            panic!("simulated")
        }
        fn showing(&self, _: &AppState) -> bool {
            panic!("simulated")
        }
        fn greeting(&self, _: &AppState) -> Option<(&'static str, String)> {
            panic!("simulated")
        }
        fn check_restored(&self, _: &rusqlite::Connection) -> rusqlite::Result<usize> {
            panic!("simulated")
        }
        fn on_wall(&self, _: &AppState, _: &Wall) -> Option<(&'static str, Box<dyn OnWall>)> {
            panic!("simulated")
        }
        fn lamp_hub(&self) -> Option<Hub> {
            panic!("simulated")
        }
        fn sounds(&self) -> &'static [Sound] {
            panic!("simulated")
        }
        fn announcements(&self, _: &Settings, _: DateTime<Utc>) -> Vec<Announcement> {
            panic!("simulated")
        }
        fn announced(&self, _: &AppState, _: &Record) {
            panic!("simulated")
        }
        fn report(&self, _: &AppState, _: DateTime<Utc>) -> Report {
            panic!("simulated")
        }
        fn time_of(&self, _: &Settings, _: NaiveDate, _: &str) -> Option<DateTime<Tz>> {
            panic!("simulated")
        }
        fn busy_until(&self, _: &AppState, _: DateTime<Utc>, _: i64) -> Option<String> {
            panic!("simulated")
        }
        fn unavailable(&self, _: &Tools) -> bool {
            panic!("simulated")
        }
        fn needs(&self) -> Option<&'static str> {
            panic!("simulated")
        }
        fn media_source(&self) -> Option<Arc<dyn MediaSource>> {
            panic!("simulated")
        }
        fn output(&self) -> Option<Arc<dyn Output>> {
            panic!("simulated")
        }
        fn fetcher(&self) -> Option<Arc<dyn TrackFetcher>> {
            panic!("simulated")
        }
        fn framed_by(&self, _: &str, _: Option<&str>) -> Option<HeaderValue> {
            panic!("simulated")
        }
        fn now_playing_key(&self) -> Option<&'static str> {
            panic!("simulated")
        }
        fn now_playing(&self, _: &AppState, _: i64) -> Part {
            panic!("simulated")
        }
    }

    /// Answers every hook that has a plain answer.
    struct Fine;

    const BEEP: [Sound; 1] = [Sound {
        file: "beep.mp3",
        substitute: None,
    }];

    impl Plugin for Fine {
        fn id(&self) -> &'static str {
            "fine"
        }
        fn routes(self: Arc<Self>, _: &Arc<AppState>) -> Router<Arc<AppState>> {
            Router::new().route("/api/v1/fine", axum::routing::get(|| async { "fine" }))
        }
        fn tasks(self: Arc<Self>, _: &Arc<AppState>) -> Vec<Task> {
            vec![Task::new("fine", || async {})]
        }
        fn set_up(&self, _: &AppState) -> bool {
            true
        }
        fn problem(&self, _: &AppState) -> Option<Problem> {
            Some(Problem {
                id: "fine",
                level: crate::problems::Level::Warn,
                text: "fine".into(),
                hint: None,
            })
        }
        fn showing(&self, _: &AppState) -> bool {
            true
        }
        fn greeting(&self, _: &AppState) -> Option<(&'static str, String)> {
            Some(("fine", "{}".into()))
        }
        fn sounds(&self) -> &'static [Sound] {
            &BEEP
        }
        fn report(&self, _: &AppState, _: DateTime<Utc>) -> Report {
            Report {
                unheard: Some("fine".into()),
                ..Report::default()
            }
        }
        fn time_of(&self, _: &Settings, d: NaiveDate, _: &str) -> Option<DateTime<Tz>> {
            Some(d.and_hms_opt(5, 0, 0)?.and_utc().with_timezone(&Tz::UTC))
        }
        fn busy_until(&self, _: &AppState, _: DateTime<Utc>, _: i64) -> Option<String> {
            Some("fine is busy".into())
        }
        fn framed_by(&self, _: &str, _: Option<&str>) -> Option<HeaderValue> {
            Some(HeaderValue::from_static(
                "frame-ancestors https://fine.example",
            ))
        }
        fn now_playing_key(&self) -> Option<&'static str> {
            Some("fine")
        }
        fn now_playing(&self, _: &AppState, _: i64) -> Part {
            crate::live::part(&1)
        }
    }

    /// The hooks that may be asked before `start` are exactly those that do not get the state,
    /// and nothing that runs before `start` asks another one.
    #[test]
    fn only_hooks_without_the_state_are_asked_before_start() {
        const EARLY: [&str; 14] = [
            "announcements",
            "backup",
            "check_restored",
            "fetcher",
            "forget_owner",
            "framed_by",
            "lamp_hub",
            "media_source",
            "needs",
            "now_playing_key",
            "output",
            "sounds",
            "time_of",
            "unavailable",
        ];
        let own = include_str!("plugins.rs");
        let from = own.find("pub(crate) trait Plugin").unwrap();
        let doc = own[..from].rsplit_once("/// Order at start-up").unwrap().1;
        let hooks = &own[from..from + own[from..].find("\n}\n").unwrap()];
        let mut without_state = Vec::new();
        for (at, _) in hooks.match_indices("    fn ") {
            let rest = &hooks[at + 7..];
            let name = &rest[..rest.find('(').unwrap()];
            let end = rest.find(['{', ';']).unwrap();
            if !rest[..end].contains("AppState") && name != "id" {
                without_state.push(name);
            }
        }
        without_state.sort_unstable();
        assert_eq!(without_state, EARLY);
        for name in EARLY {
            assert!(
                doc.contains(&format!("`{name}`")),
                "the contract omits {name}"
            );
        }

        // What calls a hook of the registry in `text`: the names behind `plugins.`.
        let asked = |text: &str| -> Vec<String> {
            let calls = text.match_indices("plugins.").filter_map(|(at, _)| {
                let rest = &text[at + 8..];
                let name = rest
                    .chars()
                    .take_while(|c| *c == '_' || c.is_alphanumeric());
                let name: String = name.collect();
                rest[name.len()..].starts_with('(').then_some(name)
            });
            calls.collect()
        };
        let early = |name: &String| {
            // Of the registry itself, no hook.
            let own = ["clone", "off", "mark_units", "feeds"].contains(&name.as_str());
            own || EARLY.contains(&name.as_str())
        };
        let main = include_str!("main.rs");
        let (before, after) = main.split_once("state.plugins.start(&state);").unwrap();
        let late: Vec<_> = asked(before).into_iter().filter(|n| !early(n)).collect();
        assert_eq!(late, [""; 0], "asked in main.rs before `start`");
        for later in ["spawn_background_tasks(", "build_router("] {
            assert!(!before.contains(later) && after.contains(later), "{later}");
        }
        // The engine has been running since before `start`.
        let engine = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/audio");
        let mut files = vec![engine.with_extension("rs")];
        let mut dirs = vec![engine];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                match path.is_dir() {
                    true => dirs.push(path),
                    false => files.push(path),
                }
            }
        }
        assert!(files.len() > 3);
        let mut seen = 0;
        for file in files {
            let name = file.display().to_string();
            if name.contains("test") {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            seen += asked(&text).len();
            let late: Vec<_> = asked(&text).into_iter().filter(|n| !early(n)).collect();
            assert_eq!(late, [""; 0], "{name} asks before `start`");
        }
        assert!(seen >= 2, "the scan no longer finds what the engine asks");
    }

    /// The impls of [`Plugin`] in `text` that answer `now_playing` but name no key for it: the
    /// registry would drop their part without a word.
    fn parts_without_a_key(text: &str) -> Vec<&str> {
        let mut found = Vec::new();
        for (at, _) in text.match_indices("\nimpl Plugin for ") {
            let rest = &text[at + 17..];
            let body = &rest[..rest.find("\n}\n").expect("the impl ends")];
            if body.contains("    fn now_playing(") && !body.contains("    fn now_playing_key(") {
                found.push(&body[..body.find(' ').unwrap()]);
            }
        }
        found
    }

    /// A part of the now-playing answer needs its key: without `now_playing_key` nobody would
    /// ever see what `now_playing` returns.
    #[test]
    fn every_part_of_the_now_playing_answer_has_a_key() {
        let bad = "\nimpl Plugin for Keyless {\n    fn id(&self) -> &'static str {\n        \"k\"\n    }\n                       fn now_playing(&self, _: &AppState, _: i64) -> Part {\n        None\n    }\n}\n\
                   \nimpl Plugin for Fine {\n    fn now_playing_key(&self) -> Option<&'static str> {\n        None\n    }\n                       fn now_playing(&self, _: &AppState, _: i64) -> Part {\n        None\n    }\n}\n";
        assert_eq!(parts_without_a_key(bad), ["Keyless"]);

        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/plugins");
        let (mut impls, mut with_part) = (0, 0);
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            impls += text.matches("\nimpl Plugin for ").count();
            with_part += text.matches("    fn now_playing(").count();
            assert_eq!(parts_without_a_key(&text), [""; 0], "{}", path.display());
        }
        // The scan sees every plugin, and those that have a part.
        assert_eq!(impls, all().len());
        assert!(with_part >= 2);
        // And at run time every key is there, each once.
        let keyed = all().iter().filter_map(|p| p.now_playing_key()).count();
        let (state, _rx) = crate::test_support::test_state();
        assert_eq!(state.plugins.now_playing(&state, 0).len(), keyed);
        assert_eq!(keyed, with_part);
    }

    /// Every hook: the broken plugin in front costs the next one nothing, and the core gets the
    /// answer it would get without the broken one.
    #[tokio::test]
    async fn a_panic_in_any_hook_stays_inside_its_plugin() {
        let db = db::open_in_memory();
        let both: Vec<Arc<dyn Plugin>> = vec![Arc::new(Broken), Arc::new(Fine)];
        // `unavailable` and `needs` are asked here.
        let plugins = Plugins::new(both, &db, &Tools::default());
        assert_eq!((ids(&plugins), plugins.off()), (vec!["broken", "fine"], ""));
        let app = TestApp::with_plugins(db, plugins);
        let (state, p) = (&app.state, &app.state.plugins);
        let line = |s: &Switch| (s.id, s.on, s.needs, s.missing);
        let listed: Vec<_> = p.switches(&state.db).unwrap().iter().map(line).collect();
        let on = |id| (id, true, None, false);
        assert_eq!(listed, [on("broken"), on("fine")]);
        // `routes`: the router of the test app was built from both.
        let (status, _) = request(&app.router, Method::GET, "/api/v1/fine", None).await;
        assert_eq!(status, StatusCode::OK);
        p.start(state);
        p.stop(state);
        assert_eq!(p.tasks(state).len(), 1);
        assert!(p.set_up("fine", state) && !p.set_up("broken", state));
        assert_eq!(p.problems(state).len(), 1);
        assert!(p.showing(state));
        assert_eq!(p.greetings(state), [("fine", "{}".to_string())]);
        let wall = Wall {
            address: [127, 0, 0, 1].into(),
            room: None,
        };
        assert!(p.on_wall(state, &wall).is_empty());
        assert_eq!(p.lamp_hubs().count(), 0);
        assert_eq!(p.sounds(), BEEP);
        let settings = state.settings.read().clone();
        assert!(p.announcements(&settings, Utc::now()).is_empty());
        let record = Record {
            epoch: 0,
            label: "x".into(),
            outcome: crate::audio::Outcome::Played,
        };
        p.announced(state, &record);
        assert_eq!(p.report(state, Utc::now()).unheard.as_deref(), Some("fine"));
        let day = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        assert!(p.time_of(&settings, day, "x").is_some());
        assert_eq!(p.busy_until(state, 0).as_deref(), Some("fine is busy"));
        assert!(p.feeds().is_empty() && p.media_source("x:1").is_none());
        assert!(p.output().is_none());
        assert!(matches!(
            p.fetcher("https://x.example"),
            Err(AppError::BadRequest(_))
        ));
        let parts = serde_json::to_string(&p.now_playing(state, 0)).unwrap();
        assert_eq!(parts, r#"{"fine":1}"#);
        let frame = p.framed_by("/", None).unwrap();
        assert_eq!(frame, "frame-ancestors https://fine.example");
        // A check that cannot run refuses the file.
        let copy = rusqlite::Connection::open_in_memory().unwrap();
        let broken: Arc<dyn Plugin> = Arc::new(Broken);
        let checked = guarded(
            &broken,
            "check_restored",
            Err(rusqlite::Error::InvalidQuery),
            |p| p.check_restored(&copy),
        );
        assert!(checked.is_err());
    }

    /// Going off: closed, stored, stopped, in this order. What could not be stored changes nothing.
    #[tokio::test]
    async fn a_switch_is_stored_before_the_plugin_stops() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open_fresh(&dir.path().join("broker.db")).unwrap();
        let app = TestApp::with_db(Arc::new(parking_lot::Mutex::new(conn)));
        let (state, p) = (&app.state, &app.state.plugins);
        let ctx = sunrise_of(state);
        let open = || request(&app.router, Method::POST, "/api/v1/sunrise/open", None);
        assert_eq!(open().await.0, StatusCode::NO_CONTENT);
        assert!(p.showing(state));

        // The store fails: still open, still reachable, nothing stopped.
        state
            .db
            .lock()
            .execute_batch("ALTER TABLE kv RENAME TO kv_away")
            .unwrap();
        assert!(p.switch(state, "sunrise", false).is_err());
        assert!(p.showing(state), "a failed switch must not stop the plugin");
        state
            .db
            .lock()
            .execute_batch("ALTER TABLE kv_away RENAME TO kv")
            .unwrap();
        let (status, _) = request(&app.router, Method::GET, "/api/v1/sunrise", None).await;
        assert_eq!(status, StatusCode::OK);

        // Off: closed for good until the restart, whatever asks in between.
        p.switch(state, "sunrise", false).unwrap();
        assert!(!p.showing(state));
        assert_eq!(open().await.0, StatusCode::NOT_FOUND);
        let (status, _) = request(&app.router, Method::GET, "/api/v1/sunrise", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!p.showing(state), "nothing opened it again");
        let (status, _) = request(&app.router, Method::GET, "/api/weather", None).await;
        assert_ne!(status, StatusCode::NOT_FOUND, "only its own routes");
        // The next start finds it closed.
        let again = Arc::new(sunrise::Sunrise::default());
        Plugins::new(vec![again.clone()], &state.db, &Tools::default()).start(state);
        assert!(!again.showing(state));

        // Changed one's mind before the restart: reachable again.
        p.switch(state, "sunrise", true).unwrap();
        assert_eq!(open().await.0, StatusCode::NO_CONTENT);
        drop(ctx);
    }

    #[tokio::test]
    async fn a_panic_does_not_concern_the_next_plugin() {
        let app = TestApp::new();
        let next = Arc::new(sunrise::Sunrise::default());
        let both: Vec<Arc<dyn Plugin>> = vec![Arc::new(Broken), next.clone()];
        let both = Plugins::new(both, &app.state.db, &Tools::default());
        let saved = r#"{"boot":"BOOT","open":1,"shared":{"rev":1,"path":null,"paused":false,"pos":null,"at":0,"failed":false},"volume":null,"resume":null}"#;
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        db::kv_set(
            &app.state.db,
            "sunrise-state",
            &saved.replace("BOOT", boot.trim()),
        );
        both.start(&app.state);
        assert!(next.showing(&app.state));
        both.stop(&app.state);
        assert!(!next.showing(&app.state));
        // Stopped is stored: it does not come back by itself.
        let again = Arc::new(sunrise::Sunrise::default());
        Plugins::new(vec![again.clone()], &app.state.db, &Tools::default()).start(&app.state);
        assert!(!again.showing(&app.state));
    }

    /// A typing error in a page would otherwise show a part forever or end a request.
    #[test]
    fn marks_in_all_pages_are_valid() {
        let ids: Vec<_> = all().iter().map(|p| p.id()).collect();
        let mut n = 0;
        for file in [
            "index.html",
            "login.html",
            "start.html",
            "settings/app.html",
            "manifest.webmanifest",
        ] {
            let html = std::fs::read_to_string(format!("web/{file}")).unwrap();
            let html = html.replace(INSTEAD, OPEN);
            for part in html.split(OPEN).skip(1) {
                let (id, part) = part.split_once("-->").expect(file);
                assert!(ids.contains(&id), "{file}: unknown plugin {id}");
                assert_eq!(
                    part.matches(CLOSE).count(),
                    1,
                    "{file}: {id} is not closed or nested"
                );
                n += 1;
            }
            assert_eq!(
                html.matches(OPEN).count(),
                html.matches(CLOSE).count(),
                "{file}"
            );
        }
        assert!(n > 0);
    }

    #[test]
    fn ids_are_unique_and_safe_in_a_page() {
        let mut all: Vec<_> = all().iter().map(|p| p.id()).collect();
        let plain = |id: &&str| id.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
        assert!(all.iter().all(plain), "{all:?}");
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), n);
    }

    #[test]
    fn only_the_parts_of_disabled_plugins_disappear() {
        let html =
            "<html lang=\"de\">a<!--plugin x-->b<!--/plugin-->c<!--plugin y-->d<!--/plugin-->";
        assert_eq!(page(html, ""), "<html lang=\"de\">abcd");
        assert_eq!(page(html, "x"), "<html data-off=\"x\" lang=\"de\">acd");
        assert_eq!(page(html, "x y"), "<html data-off=\"x y\" lang=\"de\">ac");
        let html = "a<!--without x-->b<!--/plugin--><!--plugin x-->c<!--/plugin-->d";
        assert_eq!(
            (page(html, ""), page(html, "x")),
            ("acd".into(), "abd".into())
        );
    }

    /// The core alone: no plugin, no display, no speaker, no hub.
    #[tokio::test]
    async fn without_plugins_every_page_opens() {
        let app = TestApp::without_plugins();
        for page in [
            "/",
            "/home",
            "/listen",
            "/devices",
            "/settings",
            "/start",
            "/login",
        ] {
            let (status, body) = request(&app.router, Method::GET, page, None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            let html = body.as_str().unwrap();
            assert!(html.contains("data-off=\""), "{page}");
            for mark in [OPEN, INSTEAD, CLOSE] {
                assert!(!html.contains(mark), "{page}");
            }
        }
        for path in [
            "/api/today",
            "/api/weather",
            "/api/v1/sunrise",
            "/api/appointments",
            "/api/v1/profile/connections",
            "/api/v1/profile/outlook",
            "/login/google/calendar",
            "/login/google/callback",
            "/api/v1/climate",
            "/api/v1/motion",
            "/api/v1/youtube/search?q=jazz",
        ] {
            let (status, _) = request(&app.router, Method::GET, path, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
        assert!(app.state.plugins.greetings(&app.state).is_empty());
        assert!(app.state.plugins.tasks(&app.state).is_empty());
        assert!(app.state.plugins.problems(&app.state).is_empty());
    }
}
