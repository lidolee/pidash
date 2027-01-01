use std::path::Path as FsPath;
use std::time::Duration;

use axum::http::{Method, StatusCode};

use super::*;
use crate::plugins::Plugins;
use crate::test_support::{calls, noting_tools, request, run_tasks, TestApp};

const VIDEO: &str = "dQw4w9WgXcQ";

#[test]
fn source_and_id_only_with_a_valid_video_id() {
    assert_eq!(source_for("gCNeDWCI0vo"), "livetv:gCNeDWCI0vo");
    assert_eq!(id_of("livetv:gCNeDWCI0vo"), Some("gCNeDWCI0vo"));
    assert_eq!(id_of("livetv:../etc"), None);
    assert_eq!(id_of("livetv:"), None);
    assert_eq!(id_of("radio:srf1"), None);
}

/// A device that has a video saved and selected, with radio before it. `switches`: kv `plugins`.
fn device(root: &FsPath, switches: &str, source: &str, before: Option<&str>) -> TestApp {
    let db = db::open_in_memory();
    db::kv_set(&db, "plugins", switches);
    let address = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
    db::try_livetv_insert(&db, VIDEO, address, "A video", false).unwrap();
    db::try_kv_set(&db, db::AMBIENT_SOURCE, source).unwrap();
    if let Some(before) = before {
        db::try_kv_set(&db, playback::KV_PREV_SOURCE, before).unwrap();
    }
    db::try_kv_set(&db, view::KV_TRIM, "-120").unwrap();
    let tools = noting_tools(root);
    let own = Arc::new(LiveTv::new(root.join("hls"), tools.clone(), false));
    let plugins = Plugins::new(crate::plugins::all_with(own), &db, &tools);
    TestApp::with_plugins(db, plugins)
}

const ROUTES: [(Method, &str); 9] = [
    (Method::GET, "/api/v1/livetv"),
    (Method::POST, "/api/v1/livetv"),
    (Method::GET, "/api/v1/livetv/stations"),
    (Method::POST, "/api/v1/livetv/stop"),
    (Method::POST, "/api/v1/livetv/trim"),
    (Method::POST, "/api/v1/livetv/dQw4w9WgXcQ/play"),
    (Method::DELETE, "/api/v1/livetv/bNyUyrR0PHo"),
    (Method::GET, "/livetv/hls/live.m3u8"),
    (Method::GET, "/livetv/poster/dQw4w9WgXcQ.jpg"),
];

/// Switched on, the same device does all of this: the proof that the test below can tell.
#[tokio::test]
async fn on_means_routes_a_part_a_task_and_a_process() {
    let tmp = tempfile::tempdir().unwrap();
    let source = source_for(VIDEO);
    let app = device(tmp.path(), "{}", &source, Some("radio:srf1"));
    for (method, path) in ROUTES {
        let body = (method == Method::POST).then(|| serde_json::json!({ "ms": 0 }));
        // A file that is not there yet and an unknown channel are a 404 of the plugin's own.
        let own = path.starts_with("/livetv/") || method == Method::DELETE;
        let (status, _) = request(&app.router, method, path, body).await;
        assert!(status != StatusCode::NOT_FOUND || own, "{path}: {status}");
    }
    let (_, np) = request(&app.router, Method::GET, "/api/v1/audio/nowplaying", None).await;
    assert_eq!(np["livetv"]["id"], VIDEO);
    assert_eq!(app.state.plan.read().stream.as_deref(), Some(&*source));
    let names = run_tasks(&app, "livetv", Duration::from_secs(10), || {
        calls(tmp.path()) > 0
    })
    .await;
    assert!(names.contains(&"livetv") && names.contains(&"livetv-now"));
    assert!(calls(tmp.path()) > 0, "the pipeline asked yt-dlp");
}

/// Switched off: its routes are gone, its part of the now-playing answer is `null`, no task runs
/// and no tool is started. What it stored stays for the day it is switched on again.
#[tokio::test]
async fn off_means_no_routes_no_part_no_task_and_no_process() {
    let tmp = tempfile::tempdir().unwrap();
    let source = source_for(VIDEO);
    let app = device(
        tmp.path(),
        r#"{"livetv":false}"#,
        &source,
        Some("radio:srf1"),
    );
    let plugins = &app.state.plugins;
    assert_eq!(plugins.off(), "livetv");
    let switch = plugins.switches(&app.state.db).unwrap();
    let switch = switch.iter().find(|s| s.id == "livetv").unwrap();
    assert!(!switch.on && !switch.missing && switch.needs.is_none());

    for (method, path) in ROUTES {
        let body = (method == Method::POST).then(|| serde_json::json!({ "ms": 0 }));
        let (status, _) = request(&app.router, method, path, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    // The engine gets no feed, and the stored source is no stream: nothing waits for sound.
    let prefixes: Vec<_> = plugins.feeds().iter().map(|(prefix, _)| *prefix).collect();
    assert!(!prefixes.contains(&super::SOURCE_PREFIX), "{prefixes:?}");
    assert!(plugins.media_source(&source).is_none() && plugins.media_gone(&source));
    assert!(!plugins.media_gone("radio:srf1") && !plugins.media_gone("livetv:../x"));
    assert_eq!(app.state.plan.read().stream, None);
    let (_, np) = request(&app.router, Method::GET, "/api/v1/audio/nowplaying", None).await;
    assert!(
        np.as_object().unwrap().contains_key("livetv"),
        "the key stays"
    );
    assert!(np["livetv"].is_null());
    assert_ne!(np["title"], "A video");

    let names = run_tasks(&app, "livetv", Duration::from_millis(300), || false).await;
    assert!(!names.iter().any(|n| n.starts_with("livetv")), "{names:?}");
    // Nobody can select it, and the sleep timer and a switch find nothing to stop.
    let select = playback::switch_source(&app.state, &source, "manual");
    assert!(select.is_err());
    assert!(playback::start_feed(&app.state, &source).is_err());
    plugins.stop(&app.state);
    assert_eq!(calls(tmp.path()), 0, "no tool was started");

    let saved = db::try_livetv_list(&app.state.db).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(view::trim_ms(&app.state.db), -120);
    assert_eq!(db::ambient_source(&app.state.db).unwrap(), source);
    assert!(crate::plugins::backup().tables.contains(&"livetv_channels"));
}

/// At start-up a stored live TV source gives way while the plugin is off, a station too: to what
/// played before it, otherwise to the local music; paused.
#[tokio::test]
async fn off_at_start_the_stored_source_gives_way() {
    let station = source_for(&stations()[0].id);
    let video = source_for(VIDEO);
    for (stored, before, then) in [
        (video.as_str(), Some("radio:srf1"), "radio:srf1"),
        (station.as_str(), Some("radio:srf1"), "radio:srf1"),
        (video.as_str(), None, "local"),
        (station.as_str(), Some(""), "local"),
        (station.as_str(), Some(video.as_str()), "local"),
        (video.as_str(), Some("no-such-playlist"), "local"),
        ("livetv:bNyUyrR0PHo", Some("radio:srf1"), "radio:srf1"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let app = device(tmp.path(), r#"{"livetv":false}"#, stored, before);
        let case = format!("{stored} after {before:?}");
        assert!(playback::stop_feed_at_start(&app.state), "{case}");
        assert_eq!(db::ambient_source(&app.state.db).unwrap(), then, "{case}");
        let now = app.state.now_playing.read().clone();
        assert_eq!((now.source.as_str(), now.paused), (then, true), "{case}");
        assert_eq!(app.state.plan.read().source, then, "{case}");
        assert_eq!(calls(tmp.path()), 0, "{case}");
    }
    // Everything else stays, also what only looks like live TV.
    for stored in ["local", "radio:srf1", "livetv:../x"] {
        let tmp = tempfile::tempdir().unwrap();
        let app = device(
            tmp.path(),
            r#"{"livetv":false}"#,
            stored,
            Some("radio:srf1"),
        );
        assert!(!playback::stop_feed_at_start(&app.state), "{stored}");
        assert_eq!(db::ambient_source(&app.state.db).unwrap(), stored);
    }
}

/// Switching off while it plays ends it at once and stores that: it does not come back by itself
/// when the plugin is switched on again.
#[tokio::test]
async fn switching_off_stops_what_plays() {
    let tmp = tempfile::tempdir().unwrap();
    let app = device(tmp.path(), "{}", "radio:srf1", None);
    playback::start_feed(&app.state, &source_for(VIDEO)).unwrap();
    app.state.plugins.stop(&app.state);
    assert_eq!(db::ambient_source(&app.state.db).unwrap(), "radio:srf1");
    assert!(app.state.now_playing.read().paused);
    // Another kind of source is none of its business.
    app.state.plugins.stop(&app.state);
    assert_eq!(db::ambient_source(&app.state.db).unwrap(), "radio:srf1");
}

/// A restored backup is a file from outside: channels with an address that is not on the web or
/// an id that is none go, also while the plugin is off.
#[test]
fn restored_channels_are_checked() {
    let copy = rusqlite::Connection::open_in_memory().unwrap();
    copy.execute_batch(
        "CREATE TABLE livetv_channels(id TEXT, url TEXT, title TEXT, created_at INTEGER);
         INSERT INTO livetv_channels VALUES('dQw4w9WgXcQ','https://www.youtube.com/watch?v=dQw4w9WgXcQ','ok',1);
         INSERT INTO livetv_channels VALUES('tv','file:///etc/passwd','x',1);
         INSERT INTO livetv_channels VALUES('../../etc','https://example.org/a','x',1);
         INSERT INTO livetv_channels VALUES('bNyUyrR0PHo','ftp://example.org/a','x',1);",
    )
    .unwrap();
    let plugin = LiveTv::new("/does/not/exist".into(), Tools::default(), false);
    assert_eq!(plugin.check_restored(&copy).unwrap(), 3);
    let left: String = copy
        .query_row("SELECT group_concat(id) FROM livetv_channels", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(left, VIDEO);
}
