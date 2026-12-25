//! The contract of a plugin: what a feature that can be switched off may do ([`Plugin`]). Every hook
//! has a default, so a plugin writes only those it needs; `id` is the only one without.
//!
//! To write one: a module in `src/plugins/` that implements the trait, and a line in
//! `plugins::all`. That module also decides which plugins are on and asks them; here is only what
//! both sides agree on. Design and rules, also for its routes and its parts of the pages:
//! docs/architecture/plugins.md.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use axum::http::HeaderValue;
use axum::Router;
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;

use crate::announce::{Announcement, Sound};
use crate::audio::Record;
use crate::config::Settings;
use crate::library::fetch::TrackFetcher;
use crate::lights::Hub;
use crate::live::{OnWall, Wall};
use crate::media::MediaSource;
use crate::now_playing::Part;
use crate::output::Output;
use crate::problems::{Problem, Report};
use crate::tools::Tools;
use crate::AppState;

/// Order at start-up: `start`, `routes`, `tasks`. A hook that gets the state comes after `start`.
/// The others (`sounds`, `announcements`, `time_of`, `media_source`, `output`, `fetcher`,
/// `lamp_hub`, `framed_by`, `needs`, `unavailable`, `backup`, `check_restored`, `forget_owner`,
/// `now_playing_key`) may be asked earlier, and while the plugin is off where they say so: they
/// answer from what is fixed or handed in, never from what `start` loaded. The engine runs before
/// `start` and asks only these. Only `start` reads stored data. A panic in a hook stays inside the
/// plugin: it is logged once and the hook's default stands in.
pub(crate) trait Plugin: std::any::Any + Send + Sync + 'static {
    // ---------- Which one it is, and whether it can run ----------

    /// Stable: stored in the database and written in the pages. Never reused.
    fn id(&self) -> &'static str;
    /// Id of the plugin without which this one is off too.
    fn needs(&self) -> Option<&'static str> {
        None
    }
    /// Its package is not installed: it is off whatever its switch says, and the switch cannot be
    /// turned on. Asked once at start, also while the plugin is off. Looks, starts nothing.
    fn unavailable(&self, _tools: &Tools) -> bool {
        false
    }

    // ---------- Its life ----------

    /// Before the first request and before every other hook: loads what is stored.
    fn start(self: Arc<Self>, _state: &Arc<AppState>) {}
    /// Who may call them is decided in `login/rules.rs`; its tests cover these routes too.
    fn routes(self: Arc<Self>, _state: &Arc<AppState>) -> Router<Arc<AppState>> {
        Router::new()
    }
    fn tasks(self: Arc<Self>, _state: &Arc<AppState>) -> Vec<Task> {
        Vec::new()
    }
    /// Ends what it plays or shows and stores that at once: for the sleep timer, and before the
    /// restart that switches the plugin off. Otherwise it would come back by itself when it is
    /// switched on again.
    fn stop(self: Arc<Self>, _state: &Arc<AppState>) {}

    // ---------- For the owner: setup, problems, backup ----------

    /// Is something set up? Decides whether the setup wizard still shows the step of this name.
    fn set_up(&self, _state: &AppState) -> bool {
        false
    }
    /// Something the owner should know about.
    fn problem(&self, _state: &AppState) -> Option<Problem> {
        None
    }
    /// Fixed; also asked while the plugin is off.
    fn backup(&self) -> Backup {
        Backup::default()
    }
    /// A restored backup is a file from outside: removes what the plugin would never have stored
    /// itself and returns how many entries that were. Also called while the plugin is off.
    fn check_restored(&self, _copy: &rusqlite::Connection) -> rusqlite::Result<usize> {
        Ok(0)
    }
    /// Erases personal files: the account was removed or replaced. Also runs while the plugin is
    /// off (then without `start`), and it may run twice.
    fn forget_owner(self: Arc<Self>, _at: Forget) -> std::io::Result<()> {
        Ok(())
    }

    // ---------- On the screens and in the pages ----------

    /// Has someone put its picture on the screens? Then nothing else covers it by itself.
    fn showing(&self, _state: &AppState) -> bool {
        false
    }
    /// Event and data for a wall display that has just connected.
    fn greeting(&self, _state: &AppState) -> Option<(&'static str, String)> {
        None
    }
    /// What this one wall display shows, unlike the others: name of the event and its source. Asked
    /// when it connects and dropped when it is gone.
    fn on_wall(&self, _state: &AppState, _wall: &Wall) -> Option<(&'static str, Box<dyn OnWall>)> {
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
    /// When the part changes by itself, the plugin says so with `now_playing::push`.
    fn now_playing(&self, _state: &AppState, _now_ms: i64) -> Part {
        None
    }

    // ---------- What it plays at set times ----------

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

    /// Does it play on this Bluetooth speaker, besides the one the owner chose for the device? Then
    /// the speaker stays paired when another one takes that place.
    fn uses_speaker(&self, _state: &AppState, _address: &str) -> bool {
        false
    }

    // ---------- What it lends to the core: sources, sound, lamps ----------

    /// A source of the player with sound of its own. The audio engine starts before the state
    /// exists, so this hook, `output` and `fetcher` get none. Also asked while the plugin is off: a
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
    /// The hub that the lamp service may talk to while the plugin is on.
    fn lamp_hub(&self) -> Option<Hub> {
        None
    }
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
