//! What is playing, as the pages show it: the answer of `GET /api/v1/audio/nowplaying` ([`dto`]) and
//! the task that notices when it changes ([`watch`]).
//!
//! The engine writes `state.now_playing`; here it gets a title, a picture and the parts of the
//! plugins. [`watch`] compares the state (in memory, cheap) every 100 ms and publishes only changes
//! on the [`crate::bus::LiveHub`]; [`crate::live`] carries them to the pages.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::value::RawValue;

use crate::audio::NowPlaying;
use crate::bus::LiveEvent;
use crate::{db, AppState};

/// How often `now_playing` is compared.
const WATCH_INTERVAL: Duration = Duration::from_millis(100);

/// Beyond this deviation from the expected position, a change counts as a jump (seek) and not
/// as normal progress.
pub const SEEK_THRESHOLD_MS: i64 = 1_500;

/// Response of `GET /api/v1/audio/nowplaying` (fields in alphabetical order).
/// `position`/`duration` in seconds, `yt_id` for the thumbnail; radio/local have neither
/// `yt_id` nor duration.
#[derive(serde::Serialize, Debug)]
pub struct NowPlayingDto {
    pub duration: Option<i64>,
    /// Prayer audio playing right now (label), otherwise `null`.
    pub event: Option<String>,
    /// `event` is the test adhan.
    pub event_test: bool,
    /// The current source was set by "Friday after Dhuhr" (dashboard: "Friday Nasheed"), until
    /// someone switches.
    pub friday_playlist: bool,
    /// Language of the displays (setting `screen_language`).
    pub lang: String,
    /// What plugins add under their own keys (`livetv`, `mecca`): `null` while there is nothing
    /// to show or the plugin is off. The keys sort between `lang` and `paused`.
    #[serde(flatten)]
    pub parts: BTreeMap<&'static str, Part>,
    pub paused: bool,
    pub position: f64,
    /// Counts changes to "Up next" (the client loads `GET /api/v1/audio/queue` only when the
    /// value is new).
    pub queue_rev: u64,
    pub source: String,
    /// Radio without sound: the station is gone, PiDash is reconnecting.
    pub stalled: bool,
    /// Sleep timer "end of the title" is active.
    pub stop_after_current: bool,
    /// Radio: current song according to the stream (ICY), otherwise `null`.
    pub stream_title: Option<String>,
    pub title: String,
    /// Revision of the dashboard files ([`crate::assets::ui_rev`]): a new value after an update
    /// makes the dashboard reload itself.
    pub ui_rev: &'static str,
    /// Paused by the user; during the call to prayer `paused` is `true` anyway.
    pub user_paused: bool,
    pub yt_id: String,
}

/// What a plugin adds to the now-playing answer, as the JSON it writes itself; `None` is `null`.
pub(crate) type Part = Option<Box<RawValue>>;

/// `value` as a part of the now-playing answer.
pub(crate) fn part(value: &impl serde::Serialize) -> Part {
    serde_json::value::to_raw_value(value).ok()
}

/// Resolves the current now-playing state to the DTO (title from the radio registry or the
/// track table).
pub fn dto(state: &AppState) -> NowPlayingDto {
    let mut np = state.now_playing.read().clone();
    // A source with a feed follows the active source (plan), not the engine state: the video
    // then appears even before the engine reports the first sound.
    let plan_source = state.plan.read().source.clone();
    let fed = state.plugins.media_source(&plan_source);
    let fed = fed.and_then(|(media, id)| Some((media.prefix(), id, media.title(state, id)?)));
    if fed.is_some() && (np.source.is_empty() || np.source == plan_source) {
        np.source.clone_from(&plan_source);
        np.position_ms = 0;
    }
    let parts = state
        .plugins
        .now_playing(state, chrono::Utc::now().timestamp_millis());
    let position = np.position_ms as f64 / 1000.0;
    let fed = fed.filter(|(prefix, id, _)| crate::media::id_in(prefix, &np.source) == Some(*id));
    let (title, yt_id, duration) = match fed {
        Some((_, _, title)) => (title, String::new(), None),
        None => track_of(state, &np),
    };
    let is_radio = crate::radio::name_of(&np.source).is_some();
    let stream_title = if is_radio && np.stream_title_for == np.source {
        np.stream_title.clone()
    } else {
        None
    };
    NowPlayingDto {
        duration,
        friday_playlist: !np.source.is_empty()
            && db::kv_get(&state.db, crate::playback::KV_FRIDAY).as_deref()
                == Some(np.source.as_str()),
        event: np.event,
        event_test: np.event_test,
        lang: state.settings.read().screen_language.clone(),
        parts,
        paused: np.paused,
        position: if is_radio { 0.0 } else { position },
        queue_rev: np.queue_rev,
        source: np.source,
        stalled: np.stalled,
        stop_after_current: np.stop_after_current,
        stream_title,
        title,
        ui_rev: crate::assets::ui_rev(state.plugins.off()),
        user_paused: np.user_paused,
        yt_id,
    }
}

/// Title, YouTube id and duration of what the engine plays, unless it comes from a feed.
fn track_of(state: &AppState, np: &NowPlaying) -> (String, String, Option<i64>) {
    let plain = |title: &str| (title.to_string(), String::new(), None);
    if let Some(name) = crate::radio::name_of(&np.source) {
        return plain(name);
    }
    if np.source.is_empty() {
        return plain(""); // nothing is playing, e.g. without a music file
    }
    // The second also is what an empty playlist falls back to.
    let local = crate::audio::local_file();
    if np.source == "local" || local.file_name() == Some(np.file.as_ref()) {
        return plain("Local ambient");
    }
    let stem = std::path::Path::new(&np.file).file_stem();
    let stem = stem.and_then(|s| s.to_str()).unwrap_or("");
    let found = match db::try_track_by_file(&state.db, &np.source, &np.file, stem) {
        // Favorites source or a title from the queue (another playlist): resolve the yt_id in any
        // playlist.
        Ok(None) => db::try_track_any(&state.db, stem).unwrap_or_default(),
        Ok(found) => found,
        Err(e) => {
            tracing::warn!(error = %e, "nowplaying: track query failed");
            None
        }
    };
    match found {
        Some(t) => (
            t.title.unwrap_or_else(|| np.file.clone()),
            t.yt_id,
            t.duration,
        ),
        None => plain(&np.file),
    }
}

/// [`dto`] as JSON text.
pub fn json(state: &AppState) -> String {
    serde_json::to_string(&dto(state)).unwrap_or_else(|_| "{}".to_string())
}

// ---------- Change detection ----------

/// The part of [`NowPlaying`] that matters for the comparison.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Observed {
    pub source: String,
    /// Chosen source (plan): changes with the click, `source` only with the engine.
    pub plan_source: String,
    /// Current prayer audio and whether it is the test.
    pub event: Option<String>,
    pub event_test: bool,
    /// Radio song and the station it belongs to.
    pub stream_title: Option<String>,
    pub stream_title_for: String,
    pub file: String,
    pub paused: bool,
    /// What applies after a call to prayer, which sets `paused` itself.
    pub user_paused: bool,
    /// Radio: the station is gone.
    pub stalled: bool,
    pub position_ms: u64,
    pub queue_rev: u64,
    pub stop_after_current: bool,
    /// Language of the displays.
    pub lang: String,
}

impl From<&NowPlaying> for Observed {
    fn from(n: &NowPlaying) -> Self {
        Self {
            source: n.source.clone(),
            plan_source: String::new(),
            event: n.event.clone(),
            event_test: n.event_test,
            stream_title: n.stream_title.clone(),
            stream_title_for: n.stream_title_for.clone(),
            file: n.file.clone(),
            paused: n.paused,
            user_paused: n.user_paused,
            stalled: n.stalled,
            position_ms: n.position_ms,
            queue_rev: n.queue_rev,
            stop_after_current: n.stop_after_current,
            lang: String::new(),
        }
    }
}

/// Why a `nowplaying` event is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Source or file changed (new track, other source, stop).
    Track,
    /// Pause/resume, or a radio station went away or came back.
    Paused,
    /// The position is off the expected one by more than [`SEEK_THRESHOLD_MS`].
    Seek,
    /// Prayer audio begins or ends.
    Event,
    /// Radio: new song.
    StreamTitle,
    /// "Up next" or the sleep timer "end of the title" changed.
    Queue,
    /// Another language was chosen for the displays.
    Language,
}

/// Pure change detection. `elapsed` is the time since `prev`; during playback
/// (`!prev.paused`) the expected position advances by it, otherwise it stands still. Normal
/// progress therefore causes **no** event (that would be 10 events/s), but a seek does.
pub fn detect_change(prev: &Observed, cur: &Observed, elapsed: Duration) -> Option<Change> {
    if prev.source != cur.source || prev.plan_source != cur.plan_source || prev.file != cur.file {
        return Some(Change::Track);
    }
    if prev.event != cur.event || prev.event_test != cur.event_test {
        return Some(Change::Event);
    }
    if prev.stream_title != cur.stream_title || prev.stream_title_for != cur.stream_title_for {
        return Some(Change::StreamTitle);
    }
    if prev.paused != cur.paused
        || prev.user_paused != cur.user_paused
        || prev.stalled != cur.stalled
    {
        return Some(Change::Paused);
    }
    if prev.queue_rev != cur.queue_rev || prev.stop_after_current != cur.stop_after_current {
        return Some(Change::Queue);
    }
    if prev.lang != cur.lang {
        return Some(Change::Language);
    }
    let advance = if prev.paused {
        0
    } else {
        elapsed.as_millis() as i64
    };
    let expected = prev.position_ms as i64 + advance;
    let diff = (cur.position_ms as i64 - expected).abs();
    (diff > SEEK_THRESHOLD_MS).then_some(Change::Seek)
}

/// Sends the now-playing answer to everyone who listens. For what changes without the engine:
/// a plugin calls this when its part of the answer is another one.
pub(crate) fn push(state: &AppState) {
    if state.infra.live.has_subscribers() {
        let json = json(state);
        state.infra.live.publish(LiveEvent::NowPlaying(json.into()));
    }
}

/// Background task: detects changes in `state.now_playing` and publishes a `nowplaying` event.
/// Endless; the supervisor restarts it after a panic.
pub async fn watch(state: Arc<AppState>) {
    let mut tick = tokio::time::interval(WATCH_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut prev: Option<(Observed, Instant)> = None;
    loop {
        tick.tick().await;
        let now = Instant::now();
        let mut cur = Observed::from(&*state.now_playing.read());
        cur.plan_source.clone_from(&state.plan.read().source);
        cur.lang.clone_from(&state.settings.read().screen_language);
        if let Some((p, at)) = &prev {
            if let Some(change) = detect_change(p, &cur, now.saturating_duration_since(*at)) {
                tracing::debug!(?change, "nowplaying: change -> push");
                push(&state);
            }
        }
        prev = Some((cur, now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_state;
    use serde_json::{json, Value};

    /// The whole now-playing answer in every state of live TV and of the picture from Mecca.
    /// Keys are compared in alphabetical order, at every depth.
    #[tokio::test]
    async fn now_playing_answer_is_unchanged() {
        let (state, _rx) = test_state();
        let status = |id: &str| crate::media::pipeline::Status {
            id: id.into(),
            generation: 3,
            height: Some(1080),
            video_format: "270".into(),
            audio_format: "234".into(),
            is_live: true,
            ready: true,
            p0_ms: Some(1_700_000_000_000),
            restarts: 0,
            last_error: None,
            retry_at_ms: None,
            halted: false,
            cached: true,
        };
        let tv = |s: Option<crate::media::pipeline::Status>| {
            crate::plugins::livetv_of(&state).tv.set_status(s)
        };
        let mecca = |s| crate::plugins::mecca_set_status(&state, s);
        let select = |source: &str| {
            db::try_kv_set(&state.db, db::AMBIENT_SOURCE, source).unwrap();
            crate::audio::rebuild_plan(&state.db, &state.plan);
        };
        let call = |label: Option<&str>| {
            state.now_playing.write().event = label.map(Into::into);
        };
        let answer = |name: &str| {
            let mut v: Value = serde_json::from_str(&json(&state)).unwrap();
            v["ui_rev"] = json!("…");
            if let Some(at) = v.pointer_mut("/livetv/sync/server_ms") {
                *at = json!(0);
            }
            if let Some(wait) = v.pointer_mut("/livetv/retry_in_ms") {
                *wait = json!(wait.as_i64().map(|ms| ms > 50_000));
            }
            format!("# {name}\n{}\n", serde_json::to_string_pretty(&v).unwrap())
        };
        let video = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        db::try_livetv_insert(&state.db, "dQw4w9WgXcQ", video, "A video", false).unwrap();
        let mut text = answer("nothing");

        select("livetv:dQw4w9WgXcQ");
        text += &answer("a video, starting");
        tv(Some(crate::media::pipeline::Status {
            is_live: false,
            ..status("dQw4w9WgXcQ")
        }));
        text += &answer("a video, playing");
        tv(Some(crate::media::pipeline::Status {
            ready: false,
            video_format: String::new(),
            restarts: 5,
            last_error: Some("ERROR: Sign in to confirm you’re not a bot".into()),
            retry_at_ms: Some(chrono::Utc::now().timestamp_millis() + 60_000),
            ..status("dQw4w9WgXcQ")
        }));
        text += &answer("a video, failed and waiting");
        tv(Some(crate::media::pipeline::Status {
            ready: false,
            p0_ms: None,
            last_error: Some("no audio from ffmpeg (stall)".into()),
            halted: true,
            ..status("dQw4w9WgXcQ")
        }));
        text += &answer("a video, given up");
        // The engine still reports the radio station it played before.
        state.now_playing.write().source = "radio:srf1".into();
        text += &answer("a video, the engine not there yet");
        state.now_playing.write().source = "livetv:dQw4w9WgXcQ".into();
        tv(Some(status("dQw4w9WgXcQ")));
        text += &answer("a video, the engine plays it");

        let station = &crate::plugins::livetv_stations()[0].id;
        select(&format!("livetv:{station}"));
        *state.now_playing.write() = NowPlaying::default();
        tv(None);
        text += &answer("a station, starting");
        tv(Some(status(station)));
        text += &answer("a station, playing");

        mecca(Some(crate::media::pipeline::Status {
            ready: false,
            ..status("tv-mecca")
        }));
        text += &answer("a station, Mecca not ready");
        mecca(Some(status("tv-mecca")));
        text += &answer("a station, Mecca loaded");
        call(Some("Dhuhr"));
        text += &answer("a station, Mecca shown");

        select("radio:srf1");
        tv(None);
        state.now_playing.write().source = "radio:srf1".into();
        text += &answer("radio, Mecca shown");
        call(Some("Friday morning"));
        text += &answer("radio, Mecca loaded during the Friday programme");
        call(None);
        text += &answer("radio, Mecca loaded");
        crate::test_support::assert_golden("tests/snapshots/nowplaying.txt", &text);
    }

    fn obs(source: &str, file: &str, paused: bool, pos_ms: u64) -> Observed {
        Observed {
            source: source.into(),
            file: file.into(),
            paused,
            position_ms: pos_ms,
            ..Default::default()
        }
    }

    const SEC: Duration = Duration::from_secs(1);

    /// The wall only polls when the push is missing: everything it shows must be an event.
    #[test]
    fn everything_the_wall_shows_is_an_event() {
        let a = obs("radio:srf1", "", false, 0);
        let with = |f: fn(&mut Observed)| {
            let mut b = a.clone();
            f(&mut b);
            detect_change(&a, &b, SEC)
        };
        assert_eq!(with(|o| o.event = Some("Fajr".into())), Some(Change::Event));
        assert_eq!(with(|o| o.event_test = true), Some(Change::Event));
        assert_eq!(with(|o| o.stalled = true), Some(Change::Paused));
        assert_eq!(with(|o| o.user_paused = true), Some(Change::Paused));
        assert_eq!(
            with(|o| o.stream_title = Some("Song".into())),
            Some(Change::StreamTitle)
        );
        assert_eq!(
            with(|o| o.plan_source = "livetv:tv-a".into()),
            Some(Change::Track),
            "click on live TV before the engine switches"
        );
    }

    #[test]
    fn normal_progress_is_not_an_event() {
        let p = obs("pl", "a.mp3", false, 10_000);
        // 100 ms later, position +100 ms.
        assert_eq!(
            detect_change(
                &p,
                &obs("pl", "a.mp3", false, 10_100),
                Duration::from_millis(100)
            ),
            None
        );
        // Jitter within the threshold (the engine reports a coarse position).
        assert_eq!(
            detect_change(&p, &obs("pl", "a.mp3", false, 11_400), SEC),
            None
        );
    }

    #[test]
    fn track_source_and_pause_changes_are_events() {
        let p = obs("pl", "a.mp3", false, 10_000);
        assert_eq!(
            detect_change(&p, &obs("pl", "b.mp3", false, 0), SEC),
            Some(Change::Track)
        );
        assert_eq!(
            detect_change(&p, &obs("radio:srf1", "a.mp3", false, 10_000), SEC),
            Some(Change::Track)
        );
        assert_eq!(
            detect_change(&p, &obs("pl", "a.mp3", true, 10_000), SEC),
            Some(Change::Paused)
        );
        assert_eq!(
            detect_change(
                &obs("pl", "a.mp3", true, 5),
                &obs("pl", "a.mp3", false, 5),
                SEC
            ),
            Some(Change::Paused)
        );
    }

    #[test]
    fn seek_forward_and_back_is_detected() {
        let p = obs("pl", "a.mp3", false, 10_000);
        // Expected 11_000, actually 60_000: jump forward.
        assert_eq!(
            detect_change(&p, &obs("pl", "a.mp3", false, 60_000), SEC),
            Some(Change::Seek)
        );
        // Back to 2 s.
        assert_eq!(
            detect_change(&p, &obs("pl", "a.mp3", false, 2_000), SEC),
            Some(Change::Seek)
        );
        // Right at the threshold: 1_500 ms off is not a seek yet, 1_501 is.
        assert_eq!(
            detect_change(&p, &obs("pl", "a.mp3", false, 12_500), SEC),
            None
        );
        assert_eq!(
            detect_change(&p, &obs("pl", "a.mp3", false, 12_501), SEC),
            Some(Change::Seek)
        );
    }

    #[test]
    fn position_does_not_advance_while_paused() {
        let p = obs("pl", "a.mp3", true, 10_000);
        // Paused: waiting 10 s does not move the expected position.
        assert_eq!(
            detect_change(&p, &obs("pl", "a.mp3", true, 10_000), 10 * SEC),
            None
        );
        // A seek during the pause (dragging the slider) is detected.
        assert_eq!(
            detect_change(&p, &obs("pl", "a.mp3", true, 40_000), SEC),
            Some(Change::Seek)
        );
    }

    #[test]
    fn radio_at_position_zero_stays_quiet() {
        // Radio never reports a position (always 0): at a 100 ms interval the deviation is
        // 100 ms and stays below the threshold, so there is no constant push.
        let p = obs("radio:srf1", "", false, 0);
        assert_eq!(
            detect_change(
                &p,
                &obs("radio:srf1", "", false, 0),
                Duration::from_millis(100)
            ),
            None
        );
    }

    #[test]
    fn nowplaying_json_has_all_fields() {
        let (state, _rx) = test_state();
        {
            let mut np = state.now_playing.write();
            np.source = "pl".into();
            np.file = "abc.mp3".into();
            np.position_ms = 61_500;
        }
        db::try_insert_playlist(&state.db, "pl", "PL", "").unwrap();
        db::try_upsert_track(
            &state.db,
            "pl",
            "abc",
            Some("Title"),
            "abc.mp3",
            1,
            Some(252),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&json(&state)).unwrap();
        assert_eq!(
            v,
            json!({"duration":252,"event":null,"event_test":false,"friday_playlist":false,"lang":"en","livetv":null,"mecca":null,"paused":false,"position":61.5,"queue_rev":0,
                   "source":"pl","stalled":false,"stop_after_current":false,"stream_title":null,"title":"Title","ui_rev":crate::assets::ui_rev(""),"user_paused":false,"yt_id":"abc"})
        );
    }

    #[test]
    fn nowplaying_json_reports_current_prayer_audio() {
        let (state, _rx) = test_state();
        {
            let mut np = state.now_playing.write();
            np.source = "radio:srf1".into();
            np.event = Some("Salawat".into());
        }
        let v: Value = serde_json::from_str(&json(&state)).unwrap();
        assert_eq!(v["event"], "Salawat");
        assert_eq!(v["event_test"], false);
    }

    #[test]
    fn nowplaying_json_radio_song_only_for_the_current_source() {
        let (state, _rx) = test_state();
        {
            let mut np = state.now_playing.write();
            np.source = "radio:srf1".into();
            np.stream_title = Some("SCORPIONS - WIND OF CHANGE".into());
            np.stream_title_for = "radio:srf1".into();
        }
        let v: Value = serde_json::from_str(&json(&state)).unwrap();
        assert_eq!(v["stream_title"], "SCORPIONS - WIND OF CHANGE");
        assert_eq!(v["title"], "SRF 1");
        state.now_playing.write().stream_title_for = "radio:other".into();
        let v: Value = serde_json::from_str(&json(&state)).unwrap();
        assert_eq!(
            v["stream_title"],
            Value::Null,
            "outdated title of another station"
        );
    }

    #[test]
    fn nowplaying_json_radio_and_local() {
        let (state, _rx) = test_state();
        state.now_playing.write().source = "radio:srf1".into();
        state.now_playing.write().position_ms = 9_000;
        let v: Value = serde_json::from_str(&json(&state)).unwrap();
        assert_eq!(v["title"], "SRF 1");
        assert_eq!(v["position"], 0.0);
        assert_eq!(v["duration"], Value::Null);

        for (source, title) in [("local", "Local ambient"), ("", "")] {
            state.now_playing.write().source = source.into();
            let v: Value = serde_json::from_str(&json(&state)).unwrap();
            assert_eq!(v["title"], title, "{source}");
        }
    }

    /// A playlist without songs plays the music file of the device: nobody knows its file name.
    #[test]
    fn the_fallback_of_an_empty_playlist_has_a_name() {
        let (state, _rx) = test_state();
        let title = |file: &str| {
            let mut np = state.now_playing.write();
            np.source = "mix".into();
            np.file = file.into();
            drop(np);
            dto(&state).title
        };
        assert_eq!(title("ambient.mp3"), "Local ambient");
        assert_eq!(title("song.mp3"), "song.mp3");
        assert_eq!(title(""), "", "not known yet");
    }

    #[tokio::test]
    async fn watcher_publishes_on_track_change() {
        let (state, _rx) = test_state();
        let mut rx = state.infra.live.subscribe();
        let task = tokio::spawn(watch(state.clone()));
        // The first tick only sets the reference; then switch.
        tokio::time::sleep(Duration::from_millis(250)).await;
        {
            let mut np = state.now_playing.write();
            np.source = "radio:srf1".into();
        }
        let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("event within 3 s")
            .unwrap();
        match ev {
            LiveEvent::NowPlaying(json) => {
                let v: Value = serde_json::from_str(&json).unwrap();
                assert_eq!(v["source"], "radio:srf1");
            }
            other => panic!("unexpected: {other:?}"),
        }
        task.abort();
    }
}
