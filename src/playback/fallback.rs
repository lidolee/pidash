//! A station or a source with a feed that fails for good is a problem for the owner at once
//! ([`problem`]), and gives way to what played before it once that has lasted [`GRACE`].
//!
//! "For good" is what the retries themselves say, nothing is counted here: a station once its
//! restarts wait the longest there is ([`crate::audio::NowPlaying::gave_up`]), a source with a
//! feed once its fast attempts are used up ([`crate::media::MediaSource::gave_up`]). Both keep
//! trying slowly, and nothing here stops them while the source is selected: within [`GRACE`] it
//! is heard again by itself, as after a restart of the router.
//!
//! It never goes in circles. A source with a feed gives way to what [`super::start_feed`]
//! remembered, which has no feed; a station to what [`super::set_source`] remembered, which
//! plays from files; and files do not fail in this way. So at most two steps lead back, and what
//! is broken as well ends them: silence, and the problem.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{has_feed, plays_files, switch_source_from, KV_PREV_SOURCE};
use crate::error::AppError;
use crate::problems::{Level, Problem};
use crate::{audio, db, radio, AppState};

/// kv: the source that played from files before a station was chosen.
pub(crate) const KV_BEFORE_STATION: &str = "radio_prev_source";
/// Time between two looks.
const EVERY: Duration = Duration::from_secs(2);
/// For how long the selected source must have failed for good, without a break, before it gives
/// way. Twice the longest slow interval of live TV (`Timing::slow_retry`, 300 s), so that it had at
/// least two more attempts to come back by itself; a station, which is called once a minute
/// ([`crate::audio`]: `RADIO_BACKOFF_MAX`), had about ten. Leaving earlier is worse than a short
/// silence: the picture is gone, and nothing returns to the station.
const GRACE: Duration = Duration::from_secs(600);

/// What one look found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Look {
    /// The source plays, or nobody wants to hear it right now.
    Fine,
    /// This source failed for good, not yet for [`GRACE`]: it stays and keeps trying.
    Waiting(String),
    /// `from` failed for good for [`GRACE`], and `to` plays in its place.
    FellBack { from: String, to: String },
    /// This source failed for good for [`GRACE`] and nothing took over.
    Silent(String),
}

/// Since when the selected source has failed for good, without a break. In memory: after a
/// restart of PiDash the wait starts anew, so nothing happens earlier than it would have.
#[derive(Debug, Default)]
pub(crate) struct Watch(Option<(String, Instant)>);

impl Watch {
    /// `failed` has failed for good at `now`: for how long by now. Another source than the last
    /// time starts at zero.
    fn lasting(&mut self, failed: &str, now: Instant) -> Duration {
        match &self.0 {
            Some((source, since)) if source == failed => now.saturating_duration_since(*since),
            _ => {
                self.0 = Some((failed.to_string(), now));
                Duration::ZERO
            }
        }
    }

    /// The break: whatever fails next starts at zero.
    fn reset(&mut self) {
        self.0 = None;
    }
}

/// The selected source, if it failed for good while it is meant to be heard. A paused one is not:
/// its silence is wanted.
pub(crate) fn given_up(state: &AppState) -> Option<String> {
    let source = state.plan.read().source.clone();
    let (paused, engine_gave_up) = {
        let np = state.now_playing.read();
        (np.user_paused, np.gave_up && np.source == source)
    };
    let gone = match state.plugins.media_source(&source) {
        Some((media, id)) => media.gave_up(id),
        None => radio::station(&source).is_some() && engine_gave_up,
    };
    (gone && !paused).then_some(source)
}

/// `before`, or the owner's own file if `before` played from files and is gone by now (a deleted
/// playlist), as [`super::stop_feed`] does.
fn still_there(state: &AppState, before: String) -> Result<String, AppError> {
    let fixed = [db::LOCAL_SOURCE, audio::FAVORITES_SOURCE].contains(&before.as_str());
    if fixed || !plays_files(state, &before) {
        return Ok(before);
    }
    Ok(match db::try_get_playlist(&state.db, &before)? {
        Some(_) => before,
        None => db::LOCAL_SOURCE.into(),
    })
}

/// Can `before` take over from `failed`? Files if one of them exists. A station only from a
/// source with a feed: whether it plays shows when it is tried, and its own way back leads to
/// files. A source with a feed never.
fn can_take_over(
    state: &AppState,
    media: &Path,
    failed: &str,
    before: &str,
) -> Result<bool, AppError> {
    if has_feed(state, before) {
        return Ok(false);
    }
    if radio::station(before).is_some() {
        return Ok(has_feed(state, failed));
    }
    Ok(audio::try_has_file(&state.db, media, before)?)
}

/// What played before `failed` and can play again, if anything.
fn previous(state: &AppState, media: &Path, failed: &str) -> Result<Option<String>, AppError> {
    let key = match has_feed(state, failed) {
        true => KV_PREV_SOURCE,
        false => KV_BEFORE_STATION,
    };
    let before = db::try_kv_get(&state.db, key)?.filter(|b| !b.is_empty() && b != failed);
    let Some(before) = before else {
        return Ok(None);
    };
    let before = still_there(state, before)?;
    Ok(can_take_over(state, media, failed, &before)?.then_some(before))
}

/// What became of giving way.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// This source plays now.
    Back(String),
    /// There is nothing to return to.
    Nowhere,
    /// Someone chose another source in the meantime: theirs stays.
    Overtaken,
}

/// Selects what played before `failed`. A change of source like any other: the engine empties the
/// queue and starts the list anew. It is stored only while `failed` is still the stored source,
/// looked up in the transaction that stores the new one ([`super::set_source_from`]): a choice
/// made up to that moment stays, and one made after it replaces this one as it would any other.
fn fall_back(state: &AppState, media: &Path, failed: &str) -> Result<Step, AppError> {
    let Some(before) = previous(state, media, failed)? else {
        return Ok(Step::Nowhere);
    };
    if !switch_source_from(state, &before, "automatic", Some(failed))? {
        return Ok(Step::Overtaken);
    }
    // Its pipeline ends now, not at its next look.
    if let Some((media, _)) = state.plugins.media_source(failed) {
        media.selected(None);
    }
    Ok(Step::Back(before))
}

/// One look at `now`: a source that has failed for good for [`GRACE`] without a break gives way.
/// The break is whatever ends the failing: sound, a pause, another source. An announcement is one
/// too: no source is heard or judged while it plays, so the wait starts anew after it and nothing
/// changes right when it ends. `media`: where the music files are ([`audio::media_dir`]).
pub(crate) fn look(state: &AppState, media: &Path, watch: &mut Watch, now: Instant) -> Look {
    let Some(failed) = given_up(state) else {
        watch.reset();
        return Look::Fine;
    };
    if state.now_playing.read().announcing() {
        watch.reset();
        return Look::Waiting(failed);
    }
    if watch.lasting(&failed, now) < GRACE {
        return Look::Waiting(failed);
    }
    match fall_back(state, media, &failed) {
        Ok(Step::Back(to)) => {
            watch.reset();
            Look::FellBack { from: failed, to }
        }
        Ok(Step::Overtaken) => {
            watch.reset();
            Look::Fine
        }
        Ok(Step::Nowhere) => Look::Silent(failed),
        Err(e) => {
            tracing::debug!(source = %failed, error = %e, "Could not return to the previous source");
            Look::Silent(failed)
        }
    }
}

/// The entry for the list of problems while the selected source stays silent. Not during an
/// announcement: something is heard then.
pub(crate) fn problem(state: &AppState) -> Option<Problem> {
    let source = given_up(state)?;
    if state.now_playing.read().announcing() {
        return None;
    }
    let name = match state.plugins.media_source(&source) {
        Some((media, id)) => media.title(state, id),
        None => radio::name_of(&source).map(str::to_string),
    };
    Some(silent(name.as_deref()))
}

fn silent(name: Option<&str>) -> Problem {
    let text = match name {
        Some(name) => format!(
            "“{name}” cannot be played right now, so nothing is heard. PiDash keeps trying."
        ),
        None => {
            "What you chose cannot be played right now, so nothing is heard. PiDash keeps trying."
                .into()
        }
    };
    Problem {
        id: "source",
        level: Level::Warn,
        text,
        hint: Some("Choose something else to listen to, or check the internet connection."),
    }
}

/// Writes down what changed and has the problems checked at once.
fn report(state: &AppState, look: &Look) {
    match look {
        Look::Fine => tracing::info!("Source: plays again, or another one was chosen"),
        Look::Waiting(source) => {
            tracing::warn!(%source, "Source failed for good: it stays for now and keeps trying")
        }
        Look::FellBack { from, to } => {
            tracing::warn!(%from, %to, "Source failed for good: the previous one plays again")
        }
        Look::Silent(source) => {
            tracing::warn!(%source, "Source failed for good and nothing took over: silence")
        }
    }
    state.infra.audio_status.changed.notify_one();
}

/// Endless task: looks every [`EVERY`].
pub(crate) async fn run(state: Arc<AppState>) {
    run_in(state, audio::media_dir(), Instant::now).await
}

/// `clock`: the time of a look.
async fn run_in(state: Arc<AppState>, media: PathBuf, clock: impl Fn() -> Instant) {
    let mut tick = tokio::time::interval(EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last = Look::Fine;
    let mut watch = Watch::default();
    loop {
        tick.tick().await;
        // Database and files: not on the Tokio workers.
        let (st, dir, now) = (state.clone(), media.clone(), clock());
        let looked = tokio::task::spawn_blocking(move || {
            let found = look(&st, &dir, &mut watch, now);
            (found, watch)
        });
        let found = match looked.await {
            Ok((found, kept)) => {
                watch = kept;
                found
            }
            // The look panicked and took its memory along: the wait starts anew.
            Err(_) => {
                watch = Watch::default();
                continue;
            }
        };
        if found != last {
            report(&state, &found);
            last = found;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::audio::AudioCmd;
    use crate::media::pipeline::Status;
    use crate::playback::{set_source, start_feed, switch_source};
    use crate::test_support::TestApp;

    const STATION: &str = "radio:srf1";
    const OTHER_STATION: &str = "radio:ch-srf3";
    const VIDEO: &str = "dQw4w9WgXcQ";
    const TV: &str = "livetv:dQw4w9WgXcQ";
    /// [`GRACE`] in seconds.
    const G: u64 = 600;

    /// An app, a media directory of its own and a clock that only moves when told to.
    struct Rig {
        app: TestApp,
        media: tempfile::TempDir,
        watch: Watch,
        start: Instant,
    }

    impl Rig {
        fn new() -> Self {
            let app = TestApp::new();
            let address = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
            db::try_livetv_insert(&app.state.db, VIDEO, address, "A video", true).unwrap();
            Self {
                app,
                media: tempfile::tempdir().unwrap(),
                watch: Watch::default(),
                start: Instant::now(),
            }
        }

        /// With the playlist "jazz" and one downloaded song of it.
        fn with_jazz() -> Self {
            let rig = Self::new();
            let library = crate::library::library_dir(rig.media.path());
            std::fs::create_dir_all(&library).unwrap();
            std::fs::write(library.join("song.mp3"), "mp3").unwrap();
            let db = &rig.app.state.db;
            assert!(db::try_insert_playlist(db, "jazz", "Jazz", "").unwrap());
            db::try_upsert_track(db, "jazz", "song", Some("T"), "song.mp3", 3, Some(9)).unwrap();
            rig
        }

        /// The owner's own music file is there.
        fn with_local_file(self) -> Self {
            std::fs::write(self.media.path().join("ambient.mp3"), "mp3").unwrap();
            self
        }

        /// One look, `secs` after the start of the test.
        fn look_at(&mut self, secs: u64) -> Look {
            let now = self.start + Duration::from_secs(secs);
            look(&self.app.state, self.media.path(), &mut self.watch, now)
        }

        fn select(&self, source: &str) {
            switch_source(&self.app.state, source, "manual").unwrap();
        }

        /// What the engine reports for a station: it plays, or it gave up.
        fn engine_says(&self, source: &str, gave_up: bool) {
            let mut np = self.app.state.now_playing.write();
            np.source = source.into();
            np.gave_up = gave_up;
        }

        /// What the pipeline of live TV reports for the video.
        fn tv_says(&self, halted: bool) {
            let status = Status {
                id: VIDEO.into(),
                last_error: halted.then(|| "no audio from ffmpeg (stall)".into()),
                halted,
                ..Status::default()
            };
            let tv = crate::plugins::livetv_of(&self.app.state);
            tv.tv.set_status(Some(status));
        }

        fn announcing(&self, label: Option<&str>) {
            self.app.state.now_playing.write().event = label.map(Into::into);
        }

        fn paused(&self, paused: bool) {
            self.app.state.now_playing.write().user_paused = paused;
        }

        fn selected(&self) -> String {
            db::ambient_source(&self.app.state.db).unwrap()
        }

        fn problem(&self) -> Option<Problem> {
            problem(&self.app.state)
        }
    }

    fn waiting(source: &str) -> Look {
        Look::Waiting(source.into())
    }

    fn fell_back(from: &str, to: &str) -> Look {
        Look::FellBack {
            from: from.into(),
            to: to.into(),
        }
    }

    /// The case this is for: a playlist played, a station was chosen, and its address is dead.
    /// The silence is a problem at once; the station stays for ten minutes, then gives way.
    #[tokio::test]
    async fn a_station_that_failed_for_good_gives_way_after_ten_minutes() {
        let mut r = Rig::with_jazz();
        r.select("jazz");
        r.select(STATION);
        r.engine_says(STATION, false);
        assert_eq!(r.look_at(0), Look::Fine, "it plays");
        assert_eq!(r.problem(), None);

        r.engine_says(STATION, true);
        for secs in [10, 12, 300, 10 + G - 1] {
            assert_eq!(r.look_at(secs), waiting(STATION), "{secs} s");
            assert_eq!(r.selected(), STATION, "{secs} s");
            assert!(r.problem().is_some(), "{secs} s: silent, and said so");
        }
        let mut events = r.app.state.infra.live.subscribe();
        assert_eq!(r.look_at(10 + G), fell_back(STATION, "jazz"));
        assert_eq!(r.selected(), "jazz", "stored: a restart plays it too");
        let plan = r.app.state.plan.read().clone();
        assert_eq!((plan.source.as_str(), plan.stream), ("jazz", None));
        let told = events.recv().await.unwrap();
        assert_eq!(told, crate::bus::LiveEvent::Playlists("ambient"));
        // The engine has not caught up yet and still names the station: nothing more happens.
        assert_eq!(r.look_at(12 + G), Look::Fine);
        assert_eq!(r.problem(), None, "sound again, the message is gone");
    }

    /// Ten minutes without a break: sound, a pause, another source and an announcement each start
    /// the wait anew, so a router that restarts never costs the station.
    #[tokio::test]
    async fn every_break_starts_the_ten_minutes_anew() {
        type Break = fn(&Rig);
        let breaks: [(&str, Break, Break); 4] = [
            (
                "sound came back",
                |r| r.engine_says(STATION, false),
                |r| r.engine_says(STATION, true),
            ),
            ("paused", |r| r.paused(true), |r| r.paused(false)),
            (
                "another station was tried",
                |r| {
                    r.select(OTHER_STATION);
                    r.engine_says(OTHER_STATION, true);
                },
                |r| {
                    r.select(STATION);
                    r.engine_says(STATION, true);
                },
            ),
            (
                "a call to prayer played",
                |r| r.announcing(Some("Asr")),
                |r| r.announcing(None),
            ),
        ];
        for (what, begin, end) in breaks {
            let mut r = Rig::with_jazz();
            r.select("jazz");
            r.select(STATION);
            r.engine_says(STATION, true);
            assert_eq!(r.look_at(0), waiting(STATION), "{what}");
            begin(&r);
            // Even with the ten minutes over while it lasts, nothing changes.
            assert!(!matches!(r.look_at(G - 1), Look::FellBack { .. }), "{what}");
            assert!(!matches!(r.look_at(G + 5), Look::FellBack { .. }), "{what}");
            end(&r);
            // Nor right when it ends: the full wait comes first.
            assert_eq!(r.look_at(G + 10), waiting(STATION), "{what}");
            assert_eq!(r.look_at(2 * G + 9), waiting(STATION), "{what}");
            assert_eq!(r.selected(), STATION, "{what}");
            assert_eq!(r.look_at(2 * G + 10), fell_back(STATION, "jazz"), "{what}");
        }
    }

    /// Silence that is wanted is no problem, and during an announcement something is heard.
    #[tokio::test]
    async fn no_problem_while_paused_or_during_an_announcement() {
        let r = Rig::with_jazz();
        r.select(STATION);
        r.engine_says(STATION, true);
        assert!(r.problem().is_some());
        r.paused(true);
        assert_eq!(r.problem(), None, "paused");
        r.paused(false);
        r.announcing(Some("Asr"));
        assert_eq!(r.problem(), None, "the call to prayer is heard");
        r.announcing(None);
        r.app.state.now_playing.write().event_next = Some("Salawat".into());
        assert_eq!(r.problem(), None, "the silence between two sounds");
        r.app.state.now_playing.write().event_next = None;
        assert!(r.problem().is_some());
        // What the engine says belongs to the station it played before.
        r.engine_says(OTHER_STATION, true);
        assert_eq!(r.problem(), None, "another station gave up");
    }

    /// Nothing played before, or what did cannot play either: the station stays, silent.
    #[tokio::test]
    async fn without_something_to_return_to_the_station_stays_and_is_a_problem() {
        type Before = fn(&Rig);
        let cases: [(&str, Before); 4] = [
            ("the first choice ever, without a music file", |_| {}),
            ("a playlist without a downloaded song", |r| {
                assert!(db::try_insert_playlist(&r.app.state.db, "empty", "Empty", "").unwrap());
                r.select("empty");
            }),
            ("a playlist that was deleted since", |r| {
                db::try_kv_set(&r.app.state.db, KV_BEFORE_STATION, "deleted").unwrap();
            }),
            ("another station", |r| r.select(OTHER_STATION)),
        ];
        for (case, before) in cases {
            let mut r = Rig::new();
            before(&r);
            r.select(STATION);
            r.engine_says(STATION, true);
            assert_eq!(r.look_at(0), waiting(STATION), "{case}");
            for secs in [G, G + 2, 3 * G] {
                assert_eq!(r.look_at(secs), Look::Silent(STATION.into()), "{case}");
            }
            assert_eq!(r.selected(), STATION, "{case}");
            assert_eq!(r.app.state.plan.read().source, STATION, "{case}");
            let p = r.problem().unwrap();
            assert_eq!((p.id, p.level), ("source", Level::Warn), "{case}");
            assert!(p.text.starts_with("“SRF 1” cannot be played"), "{}", p.text);
            // It plays again: the message goes.
            r.engine_says(STATION, false);
            assert_eq!(r.look_at(3 * G + 2), Look::Fine, "{case}");
            assert_eq!(r.problem(), None, "{case}");
        }
    }

    /// The playlist that played before was deleted: the owner's own file plays, as after a stop
    /// of live TV.
    #[tokio::test]
    async fn a_deleted_playlist_gives_way_to_the_local_file() {
        let mut r = Rig::new().with_local_file();
        assert!(db::try_insert_playlist(&r.app.state.db, "gone", "Gone", "").unwrap());
        r.select("gone");
        r.select(STATION);
        db::try_delete_playlist(&r.app.state.db, "gone").unwrap();
        r.engine_says(STATION, true);
        assert_eq!(r.look_at(0), waiting(STATION));
        assert_eq!(r.look_at(G), fell_back(STATION, "local"));
        assert_eq!(r.selected(), "local");

        // The same after live TV.
        let mut r = Rig::new().with_local_file();
        start_feed(&r.app.state, TV).unwrap();
        db::try_kv_set(&r.app.state.db, KV_PREV_SOURCE, "gone").unwrap();
        r.tv_says(true);
        assert_eq!(r.look_at(0), waiting(TV));
        assert_eq!(r.look_at(G), fell_back(TV, "local"));
    }

    /// Someone chooses another source just as the station is about to give way: theirs stays.
    #[tokio::test]
    async fn a_choice_made_in_the_meantime_is_not_overwritten() {
        let r = Rig::with_jazz();
        r.select("jazz");
        r.select(STATION);
        // The look has decided for the station; the click arrives before it is stored.
        set_source(&r.app.state, OTHER_STATION, "manual").unwrap();
        let step = fall_back(&r.app.state, r.media.path(), STATION).unwrap();
        assert_eq!(step, Step::Overtaken);
        assert_eq!(r.selected(), OTHER_STATION);
        // Without the click it gives way.
        set_source(&r.app.state, STATION, "manual").unwrap();
        let step = fall_back(&r.app.state, r.media.path(), STATION).unwrap();
        assert_eq!(step, Step::Back("jazz".into()));
    }

    /// Live TV waits its ten minutes too, then gives way to the station before it, and that one,
    /// dead as well, after ten minutes of its own to the playlist before it. There it ends.
    #[tokio::test]
    async fn live_tv_leads_back_step_by_step_and_never_in_circles() {
        let mut r = Rig::with_jazz();
        r.select("jazz");
        r.select(STATION);
        start_feed(&r.app.state, TV).unwrap();
        r.tv_says(false);
        assert_eq!(r.look_at(0), Look::Fine);

        r.tv_says(true);
        let p = r.problem().unwrap();
        assert!(
            p.text.starts_with("“A video” cannot be played"),
            "{}",
            p.text
        );
        assert_eq!(r.look_at(2), waiting(TV));
        assert_eq!(r.look_at(G + 1), waiting(TV));
        assert_eq!(
            r.app.state.plan.read().source,
            TV,
            "its pipeline keeps trying"
        );
        assert_eq!(r.look_at(G + 2), fell_back(TV, STATION));
        assert_eq!(r.app.state.plan.read().source, STATION);

        r.engine_says(STATION, true);
        assert_eq!(r.look_at(G + 4), waiting(STATION), "a wait of its own");
        assert_eq!(r.look_at(2 * G + 4), fell_back(STATION, "jazz"));
        // Whatever is still reported about the two: files play, and nothing leads away from them.
        assert_eq!(r.look_at(4 * G), Look::Fine);
        assert_eq!(r.selected(), "jazz");
        // Unlike a click on stop, giving way does not stop the music: the plan alone tells the
        // engine, which changes source as after any other choice.
        while let Ok(cmd) = r.app.audio_rx.try_recv() {
            let stops = matches!(cmd, AudioCmd::AmbientStop | AudioCmd::AmbientPause(true));
            assert!(!stops, "the music was stopped");
        }
    }

    /// Live TV after something that cannot play.
    #[tokio::test]
    async fn live_tv_without_something_to_return_to_stays_and_is_a_problem() {
        for before in ["", "local", TV, "deleted"] {
            let mut r = Rig::new();
            start_feed(&r.app.state, TV).unwrap();
            db::try_kv_set(&r.app.state.db, KV_PREV_SOURCE, before).unwrap();
            r.tv_says(true);
            assert_eq!(r.look_at(0), waiting(TV), "{before:?}");
            assert_eq!(r.look_at(G), Look::Silent(TV.into()), "{before:?}");
            assert_eq!(r.selected(), TV, "{before:?}");
            assert_eq!(r.problem().unwrap().id, "source", "{before:?}");
            // A silent attempt worked.
            r.tv_says(false);
            assert_eq!(r.look_at(G + 2), Look::Fine, "{before:?}");
            assert_eq!(r.problem(), None, "{before:?}");
        }
    }

    /// Choosing a station remembers the files that played before, also across live TV; a station
    /// after a station keeps what the first remembered.
    #[tokio::test]
    async fn a_station_remembers_the_files_that_played_before_it() {
        let r = Rig::new();
        let state = &r.app.state;
        let before = || db::try_kv_get(&state.db, KV_BEFORE_STATION).unwrap();
        assert!(db::try_insert_playlist(&state.db, "jazz", "Jazz", "").unwrap());
        assert!(db::try_insert_playlist(&state.db, "rock", "Rock", "").unwrap());
        set_source(state, "jazz", "manual").unwrap();
        assert_eq!(before(), None, "not a station");
        set_source(state, STATION, "manual").unwrap();
        assert_eq!(before().as_deref(), Some("jazz"));
        set_source(state, OTHER_STATION, "manual").unwrap();
        assert_eq!(before().as_deref(), Some("jazz"), "station after station");
        set_source(state, "rock", "manual").unwrap();
        start_feed(state, TV).unwrap();
        assert_eq!(before().as_deref(), Some("jazz"), "live TV is no station");
        set_source(state, STATION, "manual").unwrap();
        assert_eq!(
            before().as_deref(),
            Some("rock"),
            "what played before live TV"
        );
        // Live TV after a station, then another station: the files before the first one stay.
        start_feed(state, TV).unwrap();
        set_source(state, OTHER_STATION, "manual").unwrap();
        assert_eq!(before().as_deref(), Some("rock"));
    }

    /// The app can say the problem in its language.
    #[test]
    fn the_problem_names_the_source_in_both_languages() {
        let cases = [
            (Some("SRF 1"), "source_silent"),
            (None, "source_silent_plain"),
        ];
        for (name, code) in cases {
            let p = silent(name);
            let found = crate::i18n::find(&p.text).unwrap();
            assert_eq!(found["code"], code);
            if let Some(name) = name {
                assert_eq!(found["values"]["name"], name);
            }
            let hint = crate::i18n::find(p.hint.unwrap()).unwrap();
            assert_eq!(hint["code"], "source_silent_hint");
            for lang in crate::i18n::LANGUAGES {
                let said = crate::i18n::server_text(lang, code);
                assert_ne!(said, code, "{lang}");
                assert_eq!(said.contains("{name}"), name.is_some(), "{lang}");
            }
        }
    }

    /// The task has the problems checked as soon as the source fails, keeps the wait between its
    /// looks, and switches once the wait is over. Its clock: ten minutes go by per look.
    #[tokio::test]
    async fn the_task_reports_at_once_and_switches_after_the_wait() {
        let r = Rig::with_jazz();
        r.select("jazz");
        r.select(STATION);
        r.engine_says(STATION, true);
        let (start, looks) = (r.start, AtomicU64::new(0));
        let clock = move || start + GRACE * looks.fetch_add(1, Ordering::SeqCst) as u32;
        let state = r.app.state.clone();
        let task = tokio::spawn(run_in(state, r.media.path().into(), clock));
        let changed = r.app.state.infra.audio_status.changed.notified();
        let told = tokio::time::timeout(Duration::from_secs(10), changed).await;
        assert!(told.is_ok(), "the problem check was not woken");
        assert_eq!(r.selected(), STATION, "the first look only waits");
        let changed = r.app.state.infra.audio_status.changed.notified();
        let told = tokio::time::timeout(Duration::from_secs(10), changed).await;
        task.abort();
        assert!(told.is_ok(), "nothing changed at the second look");
        assert_eq!(r.selected(), "jazz");
    }
}
