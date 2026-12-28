//! What is playing: change the music source, start and stop a source that brings its own sound
//! and picture. Used by the API and by everything that switches on its own (Friday, sleep timer,
//! end of video).
//!
//! Exactly one source plays at any time ([`db::AMBIENT_SOURCE`]); one with a feed
//! ([`crate::media::MediaSource`]) is one of them. A station or a source with a feed that fails
//! for good gives way to what played before it ([`fallback`]).

pub(crate) mod fallback;

use crate::error::AppError;
use crate::plugins::Plugins;
use crate::{audio, db, radio, AppState};

/// kv: source before one with a feed was started (for stop). Named after the first of them.
pub(crate) const KV_PREV_SOURCE: &str = "livetv_prev_source";
/// kv: playlist chosen by "Friday after Dhuhr"; empty as soon as someone switches.
pub(crate) const KV_FRIDAY: &str = "friday_playlist_active";

/// Changes the source. Valid are "local", the favorites, a known playlist, a built-in radio station
/// (radio:…) and what a source with a feed knows. A playlist activates its stored shuffle/repeat
/// modes; the others have none, so the global state stays. Does NOT rebuild the plan; the caller
/// does that once at the end.
pub(crate) fn set_source(state: &AppState, src: &str, actor: &'static str) -> Result<(), AppError> {
    set_source_from(state, src, actor, None).map(|_| ())
}

/// [`set_source`], with `from` only while that is still the stored source: looked up in the
/// transaction that stores the new one, so a choice someone made in between is never overwritten.
/// `false`: another source is stored by now, and nothing was changed.
fn set_source_from(
    state: &AppState,
    src: &str,
    actor: &'static str,
    from: Option<&str>,
) -> Result<bool, AppError> {
    let playlist = db::try_get_playlist(&state.db, src)?;
    if src != "local"
        && src != audio::FAVORITES_SOURCE
        && playlist.is_none()
        && radio::station(src).is_none()
        && !is_known_feed(state, src)?
    {
        return Err(AppError::BadRequest("unknown source".into()));
    }
    // Every source change ends "Friday Nasheed"; the Friday task sets the mark again after its own
    // change (src/plugins/prayer/friday.rs). All of it is stored or nothing, and durably (the one
    // sync also covers the source to return to that `start_feed` wrote before): after a power
    // cut, the source just chosen is the one that plays.
    let flag = |on: bool| if on { "1" } else { "0" };
    let before = before_station(state, src)?;
    let mut writes = vec![(db::AMBIENT_SOURCE, src), (KV_FRIDAY, "")];
    if let Some(before) = &before {
        writes.push((fallback::KV_BEFORE_STATION, before));
    }
    if let Some(p) = &playlist {
        writes.push(("ambient_shuffle", flag(p.shuffle)));
        writes.push(("ambient_loop", flag(p.loop_on)));
    }
    let still = from.map(|from| (db::AMBIENT_SOURCE, from));
    if !db::try_kv_set_all_durable_if(&state.db, still, &writes)? {
        return Ok(false);
    }
    if let Some(p) = playlist {
        state.audio.ambient_loop(p.loop_on);
    }
    db::log_event(
        &state.db,
        actor,
        "ambient",
        "ambient_source",
        Some(src),
        Some("ok"),
        "intern",
    );
    Ok(true)
}

/// Does `src` play from files (the device's own file, the favorites, a playlist)?
fn plays_files(state: &AppState, src: &str) -> bool {
    radio::station(src).is_none() && !has_feed(state, src)
}

/// What to remember for the station `src` that is being chosen: the source that plays now, or,
/// if that has a feed, the one before it. Only one that plays from files counts, so a station
/// chosen after another station keeps what was remembered for the first. `None`: nothing to store.
fn before_station(state: &AppState, src: &str) -> Result<Option<String>, AppError> {
    if radio::station(src).is_none() {
        return Ok(None);
    }
    let current = db::ambient_source(&state.db)?;
    let before = match has_feed(state, &current) {
        true => db::try_kv_get(&state.db, KV_PREV_SOURCE)?.unwrap_or_default(),
        false => current,
    };
    Ok(Some(before).filter(|b| !b.is_empty() && plays_files(state, b)))
}

/// Changes the source as the API does (rebuild the plan, notify clients); also for background
/// tasks.
pub(crate) fn switch_source(
    state: &AppState,
    src: &str,
    actor: &'static str,
) -> Result<(), AppError> {
    switch_source_from(state, src, actor, None).map(|_| ())
}

/// [`switch_source`], with `from` only while that is still the stored source
/// ([`set_source_from`]). `false`: nothing was changed.
fn switch_source_from(
    state: &AppState,
    src: &str,
    actor: &'static str,
    from: Option<&str>,
) -> Result<bool, AppError> {
    if !set_source_from(state, src, actor, from)? {
        return Ok(false);
    }
    audio::try_rebuild_plan(&state.db, &state.plan)?;
    state.notify_playlists_changed("ambient");
    Ok(true)
}

/// Something that a source with a feed can play?
fn is_known_feed(state: &AppState, src: &str) -> Result<bool, AppError> {
    match state.plugins.media_source(src) {
        Some((media, id)) => Ok(media.knows(state, id)?),
        None => Ok(false),
    }
}

/// Does `src` belong to a source with a feed, whether its plugin is on or off?
fn has_feed(state: &AppState, src: &str) -> bool {
    state.plugins.media_source(src).is_some() || state.plugins.media_gone(src)
}

/// Plays `source`, which brings its own sound; the previous source returns after stop.
pub(crate) fn start_feed(state: &AppState, source: &str) -> Result<(), AppError> {
    let cur = db::ambient_source(&state.db)?;
    if !has_feed(state, &cur) {
        db::try_kv_set(&state.db, KV_PREV_SOURCE, &cur)?;
    }
    switch_source(state, source, "manual")?;
    // Like clicking play in the list: cancel an earlier pause.
    state.audio.ambient_pause(false);
    // A click is a fresh attempt (even on the source that is already active, after an error); wakes
    // the supervisor at once instead of on its next tick.
    if let Some((media, id)) = state.plugins.media_source(source) {
        media.selected(Some(id));
    }
    Ok(())
}

/// Stops the source with a feed if `only` (or any such source for `None`) is running: restores
/// the previous source and pauses ambient. Returns `true` if it was stopped.
pub(crate) fn stop_feed(state: &AppState, only: Option<&str>) -> Result<bool, AppError> {
    let running = db::ambient_source(&state.db)?;
    if !has_feed(state, &running) || only.is_some_and(|o| o != running) {
        return Ok(false);
    }
    let prev = db::try_kv_get(&state.db, KV_PREV_SOURCE)?
        .filter(|p| !p.is_empty() && !has_feed(state, p))
        .unwrap_or_else(|| "local".into());
    // The previous source may have been deleted in the meantime -> local.
    if switch_source(state, &prev, "manual").is_err() {
        switch_source(state, "local", "manual")?;
    }
    state.audio.ambient_stop();
    if let Some((media, _)) = state.plugins.media_source(&running) {
        media.selected(None);
    }
    // The paused engine does not update the status until it plays again, so it would keep showing
    // the stopped source. Enter the restored source here (same fields as the engine).
    let src = db::ambient_source(&state.db)?;
    {
        let mut n = state.now_playing.write();
        n.source = src;
        n.file.clear();
        n.paused = true;
        n.position_ms = 0;
    }
    Ok(true)
}

/// Does the stored source give way at startup? One with a feed does unless it may go on by
/// itself: nothing is fetched from elsewhere without a click, and a source whose plugin is off
/// has nobody to play it.
fn gives_way_at_start(db: &db::Db, plugins: &Plugins) -> bool {
    let src = db::ambient_source(db).unwrap_or_default();
    match plugins.media_source(&src) {
        // A station with its own stream keeps running like radio.
        Some((media, id)) => !media.resumes(db, id),
        None => plugins.media_gone(&src),
    }
}

/// Does the engine start paused? It plays before [`stop_feed_at_start`] can put the previous
/// source back, and what the plan holds until then must not be heard: for a source whose plugin
/// is off that is the file of the device.
pub(crate) fn starts_paused(db: &db::Db, plugins: &Plugins) -> bool {
    crate::player::saved_pause(db) || gives_way_at_start(db, plugins)
}

/// At startup: a stored source that gives way ([`gives_way_at_start`]) is stopped like
/// [`stop_feed`]. The previous source returns, paused. `true` = stopped.
pub(crate) fn stop_feed_at_start(state: &AppState) -> bool {
    let src = db::ambient_source(&state.db).unwrap_or_default();
    if !gives_way_at_start(&state.db, &state.plugins) {
        return false;
    }
    match stop_feed(state, None) {
        Ok(stopped) => {
            tracing::info!(
                source = %src,
                now = %db::ambient_source(&state.db).unwrap_or_default(),
                "Source not resumed at startup (nothing is fetched without a click): previous source restored, paused"
            );
            stopped
        }
        Err(e) => {
            tracing::error!(source = %src, error = %e, "Could not stop the source at startup");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestApp;

    const VIDEO: &str = "dQw4w9WgXcQ";

    fn app_with(source: &str, before: Option<&str>) -> TestApp {
        let app = TestApp::new();
        let db = &app.state.db;
        let address = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        db::try_livetv_insert(db, VIDEO, address, "A video", true).unwrap();
        db::try_kv_set(db, db::AMBIENT_SOURCE, source).unwrap();
        if let Some(before) = before {
            db::try_kv_set(db, KV_PREV_SOURCE, before).unwrap();
        }
        app
    }

    fn tv(id: &str) -> String {
        format!("livetv:{id}")
    }

    fn outcome(app: &TestApp) -> (String, bool) {
        let source = db::ambient_source(&app.state.db).unwrap();
        (source, app.state.now_playing.read().paused)
    }

    /// At start-up a video from YouTube gives way to what played before it, paused; everything
    /// else stays.
    #[tokio::test]
    async fn at_start_only_a_youtube_video_gives_way() {
        let station = crate::plugins::livetv_stations()[0].id.as_str();
        let on_station = format!("livetv:{station}");
        let video = format!("livetv:{VIDEO}");
        for (stored, before, stopped, then) in [
            ("local", None, false, "local"),
            ("radio:srf1", None, false, "radio:srf1"),
            (
                on_station.as_str(),
                Some("radio:srf1"),
                false,
                on_station.as_str(),
            ),
            (video.as_str(), Some("radio:srf1"), true, "radio:srf1"),
            (video.as_str(), None, true, "local"),
            (video.as_str(), Some(""), true, "local"),
            // What played before is gone, or was live TV itself.
            (video.as_str(), Some("no-such-playlist"), true, "local"),
            (video.as_str(), Some(on_station.as_str()), true, "local"),
            // A video that is no longer saved.
            ("livetv:bNyUyrR0PHo", Some("radio:srf1"), true, "radio:srf1"),
        ] {
            let app = app_with(stored, before);
            let case = format!("{stored} after {before:?}");
            // The engine, which starts earlier, is told the same.
            let known = starts_paused(&app.state.db, &app.state.plugins);
            assert_eq!(known, stopped, "{case}");
            assert_eq!(stop_feed_at_start(&app.state), stopped, "{case}");
            assert_eq!(outcome(&app), (then.to_string(), stopped), "{case}");
        }
    }

    /// Live TV is off and its source is still stored. The plan knows no feed then and falls back
    /// to the file of the device, and the engine starts before the source is put back: it must
    /// start paused, or that file is heard for a moment.
    #[tokio::test]
    async fn the_source_of_a_plugin_that_is_off_starts_paused() {
        let station = crate::plugins::livetv_stations()[0].id.as_str();
        for stored in [tv(VIDEO), tv(station)] {
            let db = db::open_in_memory();
            db::kv_set(&db, "plugins", r#"{"livetv":false}"#);
            db::try_kv_set(&db, db::AMBIENT_SOURCE, &stored).unwrap();
            db::try_kv_set(&db, KV_PREV_SOURCE, "radio:srf1").unwrap();
            let app = TestApp::with_db(db);
            let state = &app.state;
            // What `main` does before the engine exists.
            let plan = state.plan.read().clone();
            assert_eq!((plan.stream, plan.files.len()), (None, 1), "the fallback");
            assert!(!crate::player::saved_pause(&state.db));
            assert!(starts_paused(&state.db, &state.plugins), "{stored}");
            // And afterwards, with the state.
            assert!(stop_feed_at_start(state));
            assert_eq!(outcome(&app), ("radio:srf1".to_string(), true));
        }
        // Someone paused before the restart: paused, whatever the source.
        let app = app_with("radio:srf1", None);
        assert!(!starts_paused(&app.state.db, &app.state.plugins));
        db::kv_set(&app.state.db, crate::player::PAUSED_KEY, "1");
        assert!(starts_paused(&app.state.db, &app.state.plugins));
    }

    /// Starting remembers what played before, once; stopping returns to it and pauses.
    #[tokio::test]
    async fn live_tv_remembers_and_restores_the_source_before_it() {
        let app = app_with("radio:srf1", None);
        let kv = |key| db::try_kv_get(&app.state.db, key).unwrap();
        assert!(start_feed(&app.state, "livetv:unknown").is_err());
        assert_eq!(outcome(&app).0, "radio:srf1");

        start_feed(&app.state, &tv(VIDEO)).unwrap();
        assert_eq!(outcome(&app).0, "livetv:dQw4w9WgXcQ");
        assert_eq!(kv(KV_PREV_SOURCE).as_deref(), Some("radio:srf1"));
        // A second start keeps the first memory.
        start_feed(&app.state, &tv(VIDEO)).unwrap();
        assert_eq!(kv(KV_PREV_SOURCE).as_deref(), Some("radio:srf1"));
        assert_eq!(
            app.state.plan.read().stream.as_deref(),
            Some("livetv:dQw4w9WgXcQ")
        );

        assert!(
            !stop_feed(&app.state, Some("livetv:bNyUyrR0PHo")).unwrap(),
            "another one runs"
        );
        assert_eq!(outcome(&app).0, "livetv:dQw4w9WgXcQ");
        assert!(stop_feed(&app.state, Some(&tv(VIDEO))).unwrap());
        assert_eq!(outcome(&app), ("radio:srf1".to_string(), true));
        let now = app.state.now_playing.read().clone();
        assert_eq!(
            (now.source.as_str(), now.file.as_str(), now.position_ms),
            ("radio:srf1", "", 0)
        );
        assert!(!stop_feed(&app.state, None).unwrap(), "nothing runs");
    }

    /// The database refuses the source (a trigger stands in for a write that fails): nothing of
    /// the change is stored, neither the end of "Friday" nor the modes of the new playlist.
    #[tokio::test]
    async fn a_source_that_cannot_be_stored_changes_nothing() {
        let app = app_with("radio:srf1", None);
        let db = &app.state.db;
        assert!(db::try_insert_playlist(db, "jazz", "Jazz", "").unwrap());
        db::try_set_playlist_modes(db, "jazz", Some(false), Some(false)).unwrap();
        db::try_kv_set(db, KV_FRIDAY, "nasheed").unwrap();
        let stored = || {
            let get = |key| db::try_kv_get(db, key).unwrap().unwrap_or_default();
            [
                KV_FRIDAY,
                "ambient_shuffle",
                "ambient_loop",
                db::AMBIENT_SOURCE,
            ]
            .map(get)
        };
        db::try_kv_set_flag(db, "ambient_shuffle", true).unwrap();
        db::try_kv_set_flag(db, "ambient_loop", true).unwrap();
        let before = stored();
        assert_eq!(before, ["nasheed", "1", "1", "radio:srf1"]);
        let refuse = "CREATE TEMP TRIGGER refuse BEFORE UPDATE ON main.kv
                      WHEN NEW.key = 'ambient_source' BEGIN SELECT RAISE(ABORT, 'refused'); END";
        db.lock().execute_batch(refuse).unwrap();
        assert!(set_source(&app.state, "jazz", "manual").is_err());
        assert_eq!(stored(), before);
        // And once it can be stored, all of it is.
        db.lock().execute_batch("DROP TRIGGER refuse").unwrap();
        set_source(&app.state, "jazz", "manual").unwrap();
        assert_eq!(stored(), ["", "0", "0", "jazz"]);
    }

    /// A change that is meant for one source only does nothing once another one is stored.
    #[tokio::test]
    async fn a_change_meant_for_one_source_never_overwrites_another() {
        let app = app_with("radio:srf1", None);
        let db = &app.state.db;
        assert!(db::try_insert_playlist(db, "jazz", "Jazz", "").unwrap());
        db::try_kv_set(db, KV_FRIDAY, "nasheed").unwrap();
        let version = app.state.plan.read().version;
        // Someone chose live TV in the meantime.
        let done = switch_source_from(&app.state, "jazz", "automatic", Some("livetv:x"));
        assert!(!done.unwrap());
        assert_eq!(outcome(&app).0, "radio:srf1");
        assert_eq!(
            db::try_kv_get(db, KV_FRIDAY).unwrap().as_deref(),
            Some("nasheed")
        );
        assert_eq!(app.state.plan.read().version, version, "the plan stays");
        let done = switch_source_from(&app.state, "jazz", "automatic", Some("radio:srf1"));
        assert!(done.unwrap());
        assert_eq!(outcome(&app).0, "jazz");
        assert_eq!(app.state.plan.read().source, "jazz");
    }

    #[tokio::test]
    async fn only_known_sources_can_be_selected() {
        let app = app_with("local", None);
        let station = tv(&crate::plugins::livetv_stations()[0].id);
        for (source, known) in [
            ("local", true),
            (audio::FAVORITES_SOURCE, true),
            ("radio:srf1", true),
            ("radio:no-such-station", false),
            ("livetv:dQw4w9WgXcQ", true),
            ("livetv:bNyUyrR0PHo", false),
            ("livetv:../x", false),
            (station.as_str(), true),
            ("no-such-playlist", false),
            ("", false),
        ] {
            let done = switch_source(&app.state, source, "manual");
            assert_eq!(done.is_ok(), known, "{source:?}");
        }
    }
}
