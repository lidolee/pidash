//! The core alone: every plugin switched off in the database and no yt-dlp on the device. What
//! must hold then stands here in one place, so that a core that starts to lean on a plugin shows
//! up as a failing test. The engine has its own part in `audio/engine/tests/core_alone.rs`, the
//! pages theirs in `tests/web/core-alone-pages.test.ts` and `core-alone-wall.test.ts`.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::http::{header, Method, StatusCode};
use serde_json::{json, Value};

use crate::audio::AudioCmd;
use crate::behaviour_snapshots::routes::{concrete, probe, routes_below, snapshot_routes};
use crate::db;
use crate::plugins::{self, Plugins};
use crate::test_support::{build_request, request, send, TestApp};
use crate::tools::Tools;

/// Every plugin there is, written out: one that joins or leaves the registry changes this list,
/// and with it the pages and the web test that name the same twelve.
const IDS: [&str; 12] = [
    "calendar", "desk", "displays", "hue", "ikea", "livetv", "mecca", "prayer", "snapcast",
    "sunrise", "weather", "youtube",
];

fn all_off() -> String {
    IDS.join(" ")
}

/// A device without yt-dlp and without ffmpeg.
fn no_tools() -> Tools {
    Tools::for_test("/nonexistent/yt-dlp".into(), "/nonexistent".into())
}

/// The switches as the settings store them, every one off.
fn switched_off(db: &db::Db) {
    let off: serde_json::Map<_, _> = IDS
        .iter()
        .map(|id| (id.to_string(), json!(false)))
        .collect();
    db::kv_set(db, "plugins", &Value::from(off).to_string());
}

/// The real router on a device with every switch off and no yt-dlp.
fn bare() -> TestApp {
    let db = db::open_in_memory();
    switched_off(&db);
    let plugins = Plugins::new(plugins::all(), &db, &no_tools());
    TestApp::with_plugins(db, plugins)
}

#[test]
fn the_registry_holds_these_twelve_and_all_of_them_are_off() {
    let ids: Vec<_> = plugins::all().iter().map(|p| p.id()).collect();
    assert_eq!(ids, IDS);
    assert_eq!(bare().state.plugins.off(), all_off());
}

/// Method and pattern of every route of the snapshot; a directory service counts as `GET`.
fn routes() -> Vec<(String, String)> {
    let split = |line: String| {
        let (method, pattern) = line.split_once(' ').expect("METHOD /path");
        match method {
            "SERVICE" => ("GET".to_string(), format!("{pattern}/{{*path}}")),
            _ => (method.to_string(), pattern.to_string()),
        }
    };
    snapshot_routes().into_iter().map(split).collect()
}

/// The routes that stay when every plugin is off.
fn core_routes() -> Vec<(String, String)> {
    let of_plugins = routes_below("plugins");
    let core = |(m, p): &(String, String)| !of_plugins.contains(&format!("{m} {p}"));
    let core: Vec<_> = routes().into_iter().filter(core).collect();
    assert!(core.len() > 100, "only {} core routes?", core.len());
    assert!(
        of_plugins.len() > 30,
        "only {} plugin routes?",
        of_plugins.len()
    );
    core
}

/// How well the route `pattern` fits `path`: `None` if it does not, otherwise the number of
/// segments it spells out. The router answers with the route that spells out most.
fn fits(pattern: &str, path: &str) -> Option<usize> {
    let (mut want, mut got, mut literal) = (pattern.split('/'), path.split('/'), 0);
    loop {
        match (want.next(), got.next()) {
            (None, None) => return Some(literal),
            (Some(w), Some(_)) if w.starts_with("{*") => return Some(literal),
            (Some(w), Some(g)) if w == g => literal += 1,
            (Some(w), Some(_)) if w.starts_with('{') => {}
            _ => return None,
        }
    }
}

/// The methods the core answers at `path`, without those of a plugin.
fn core_methods(core: &[(String, String)], path: &str) -> BTreeSet<String> {
    let fitting = core
        .iter()
        .filter_map(|(m, p)| Some((fits(p, path)?, p, m)));
    let fitting: Vec<_> = fitting.collect();
    let best = fitting.iter().map(|(n, ..)| *n).max();
    let chosen = fitting.iter().find(|(n, ..)| Some(*n) == best).map(|f| f.1);
    let of_chosen = fitting.iter().filter(|(_, p, _)| Some(*p) == chosen);
    let mut methods: BTreeSet<String> = of_chosen.map(|(.., m)| (*m).clone()).collect();
    // axum answers HEAD with the GET handler and names it in `Allow`.
    if methods.contains("GET") {
        methods.insert("HEAD".into());
    }
    methods
}

/// With every plugin off the router knows the core routes and nothing else: a route of a plugin
/// is a 404 unless a core route covers its address, and no core route went away with a plugin.
#[tokio::test]
async fn the_router_knows_exactly_the_core_routes() {
    let app = bare();
    let core = core_routes();
    let paths: BTreeSet<String> = routes().iter().map(|(_, p)| concrete(p)).collect();
    for path in paths {
        let want = core_methods(&core, &path);
        let (status, allowed) = probe(&app.router, &path).await;
        match want.is_empty() {
            true => assert_eq!(status, StatusCode::NOT_FOUND, "{path} belongs to a plugin"),
            false => {
                assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{path} is gone");
                assert_eq!(allowed, want, "methods of {path}");
            }
        }
    }
}

/// Every page: the `GET` routes outside the API that answer with HTML, each with what it
/// delivers. An old address that leads on must lead to one of them.
async fn pages(app: &TestApp) -> Vec<(String, String)> {
    let (mut found, mut lead_to) = (Vec::new(), Vec::new());
    for (method, pattern) in core_routes() {
        if method != "GET" || pattern.contains('{') || pattern.starts_with("/api/") {
            continue;
        }
        let r = send(&app.router, build_request(Method::GET, &pattern, None)).await;
        let kind = r.headers.get(header::CONTENT_TYPE);
        if let Some(to) = r.headers.get(header::LOCATION) {
            let to = to.to_str().expect("text");
            lead_to.push((pattern, to.split('#').next().unwrap_or(to).to_string()));
        } else if kind.is_some_and(|k| k.as_bytes().starts_with(b"text/html")) {
            assert_eq!(r.status, StatusCode::OK, "{pattern}");
            found.push((pattern, r.body.as_str().expect("text").to_string()));
        }
    }
    for (from, to) in lead_to {
        assert!(found.iter().any(|(page, _)| *page == to), "{from} -> {to}");
    }
    found
}

#[tokio::test]
async fn every_page_opens_and_names_all_twelve_as_off() {
    let app = bare();
    let pages = pages(&app).await;
    let paths: Vec<_> = pages.iter().map(|(path, _)| path.as_str()).collect();
    for path in [
        "/",
        "/home",
        "/listen",
        "/devices",
        "/settings",
        "/start",
        "/login",
    ] {
        assert!(paths.contains(&path), "{path} is no page: {paths:?}");
    }
    let off = format!("<html data-off=\"{}\"", all_off());
    for (path, html) in &pages {
        assert!(html.contains(&off), "{path}: {:?}", html.get(..200));
        for mark in ["<!--plugin ", "<!--without ", "<!--/plugin-->"] {
            assert!(!html.contains(mark), "{path} still has {mark}");
        }
    }
}

/// `GET` routes of the core whose answer cannot be compared here.
const NOT_COMPARED: &[(&str, &str)] = &[
    ("/api/v1/audio/events", "a stream that never ends"),
    ("/api/v1/geocode", "asks Open-Meteo"),
    ("/api/v1/start/locate", "asks the redirect page"),
    ("/api/time", "the time of the request"),
    ("/api/v1/system", "load and uptime of this machine"),
    ("/api/v1/plugins", "the switches themselves"),
];

/// What a core route answers differently with every plugin off, each one looked at: the route,
/// the field (empty: the whole answer) and why that is right.
const DIFFERENT: &[(&str, &str, &str)] = &[
    (
        "/api/audio",
        "events",
        "what the engine will announce: nothing without a plugin that announces",
    ),
    (
        "/api/v1/audio/nowplaying",
        "ui_rev",
        "the set of enabled plugins is part of the revision of the pages",
    ),
    (
        "/api/v1/start",
        "steps",
        "the wizard leaves out the steps of plugins that are off",
    ),
    (
        "/api/v1/devices/pairing",
        "",
        "404 instead of 503: no hub is enabled, so the lamp service is not even asked",
    ),
];

/// Drops the times of the requests and sign-ins, at any depth: the second may change between the
/// two devices.
fn without_moments(answer: &mut Value) {
    match answer {
        Value::Object(fields) => {
            for moment in ["server_epoch", "created", "last_used"] {
                fields.remove(moment);
            }
            fields.values_mut().for_each(without_moments);
        }
        Value::Array(items) => items.iter_mut().for_each(without_moments),
        _ => {}
    }
}

/// Every `GET` route of the core API answers with every plugin off as it does with all of them
/// on, except for what [`DIFFERENT`] lists.
#[tokio::test]
async fn the_core_api_answers_as_with_every_plugin_on() {
    let (on, off) = (TestApp::new(), bare());
    crate::test_support::far_from_busy(&on.state);
    let place = on.state.settings.read().clone();
    *off.state.settings.write() = place;
    let (mut compared, mut seen) = (0, BTreeSet::new());
    for (method, pattern) in core_routes() {
        let skipped = NOT_COMPARED.iter().any(|(route, _)| *route == pattern);
        if method != "GET" || !pattern.starts_with("/api/") || skipped {
            continue;
        }
        let path = concrete(&pattern);
        let mut with = request(&on.router, Method::GET, &path, None).await;
        let mut without = request(&off.router, Method::GET, &path, None).await;
        without_moments(&mut with.1);
        without_moments(&mut without.1);
        for (i, (_, field, _)) in DIFFERENT.iter().enumerate() {
            if DIFFERENT[i].0 != pattern {
                continue;
            }
            let apart = match field.is_empty() {
                true => with != without,
                false => with.1[field] != without.1[field],
            };
            assert!(
                apart,
                "{pattern} {field}: no longer different, take it off the list"
            );
            seen.insert(i);
            match (with.1.as_object_mut(), without.1.as_object_mut()) {
                (Some(a), Some(b)) if !field.is_empty() => {
                    a.remove(*field);
                    b.remove(*field);
                }
                _ => without = with.clone(),
            }
        }
        assert_eq!(
            with, without,
            "{pattern} answers differently without plugins"
        );
        compared += 1;
    }
    assert_eq!(
        seen.len(),
        DIFFERENT.len(),
        "a route of the list was not asked"
    );
    assert!(compared >= 30, "only {compared} routes compared");
}

/// Nothing of a plugin runs, shows or speaks: no task, no source, no way out of its own, nobody
/// who fetches, nothing to announce, no hub for the lamp service, nothing that holds a restart.
#[tokio::test]
async fn nothing_of_a_plugin_runs() {
    let app = bare();
    let (state, p) = (&app.state, &app.state.plugins);
    assert!(p.tasks(state).is_empty());
    assert!(p.problems(state).is_empty());
    assert!(p.greetings(state).is_empty());
    assert!(p.feeds().is_empty());
    assert!(p.output().is_none());
    assert!(p.fetching().is_err());
    assert!(p.sounds().is_empty());
    assert!(p.lamp_hubs().next().is_none());
    assert!(!p.showing(state));
    assert_eq!(p.busy_until(state, crate::update::INSTALL_MARGIN), None);
    let settings = state.settings.read().clone();
    let day = chrono::Duration::hours(1);
    let mut now = chrono::Utc::now();
    for _ in 0..48 {
        assert!(p.announcements(&settings, now).is_empty());
        now += day;
    }
    let parts = p.now_playing(state, 0);
    assert!(parts.iter().all(|(_, part)| part.is_none()), "{parts:?}");
}

/// The setup has only the steps where something can be done: the place and the screens.
#[tokio::test]
async fn the_setup_has_no_step_of_a_plugin_and_none_for_devices() {
    let app = bare();
    let (status, body) = request(&app.router, Method::GET, "/api/v1/start", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["steps"], json!(["place", "screens", "ready"]));
}

/// Radio and the library are the core's: a station is selected and becomes the plan of the engine
/// with its own address, a song of the library plays, and neither asks for a plugin or for yt-dlp.
#[tokio::test]
async fn radio_and_the_library_need_no_plugin() {
    let mut app = bare();
    let source = Some(json!({ "source": "radio:srf1" }));
    let (status, body) = request(&app.router, Method::POST, "/api/v1/ambient", source).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let plan = app.state.plan.read().clone();
    assert_eq!(plan.source, "radio:srf1");
    assert_eq!(
        plan.stream.as_deref(),
        crate::radio::stream_url("radio:srf1")
    );
    assert!(plan.feeds.is_empty() && plan.files.is_empty());
    let (status, stations) = request(&app.router, Method::GET, "/api/v1/radio", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        stations.as_array().map(Vec::len),
        Some(crate::radio::stations().count())
    );

    // A song that was fetched while YouTube was on stays in the library and can be queued.
    assert!(db::insert_playlist(&app.state.db, "mix", "Mix", ""));
    let song = "INSERT INTO tracks(playlist_id, yt_id, title, file, added_at) \
                VALUES('mix', 'aaaaaaaaaaa', 'Song', 'aaaaaaaaaaa.mp3', 1)";
    app.state.db.lock().execute(song, []).unwrap();
    let star = Some(json!({ "favorite": true }));
    let path = "/api/v1/playlists/mix/tracks/aaaaaaaaaaa/favorite";
    let (status, body) = request(&app.router, Method::POST, path, star).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, favorites) = request(&app.router, Method::GET, "/api/v1/favorites", None).await;
    assert_eq!(favorites[0]["yt_id"], "aaaaaaaaaaa", "{favorites}");
    let sleep = Some(json!({ "end_of_track": true }));
    let (status, body) = request(&app.router, Method::POST, "/api/v1/audio/sleep", sleep).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let off = Some(json!({ "off": true }));
    request(&app.router, Method::POST, "/api/v1/audio/sleep", off).await;
    let next = Some(json!({ "action": "next" }));
    let (status, _) = request(&app.router, Method::POST, "/api/v1/audio/transport", next).await;
    assert_eq!(status, StatusCode::OK);
    let mut sent = Vec::new();
    while let Ok(cmd) = app.audio_rx.try_recv() {
        sent.push(cmd);
    }
    let skipped = sent.iter().any(|c| matches!(c, AudioCmd::AmbientSkip));
    assert!(skipped, "{} commands, none of them the skip", sent.len());

    // What only a plugin can do says so, and the library stays as it is.
    let video = Some(json!({ "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ" }));
    let (status, _) = request(
        &app.router,
        Method::POST,
        "/api/v1/playlists/mix/add",
        video,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = request(
        &app.router,
        Method::POST,
        "/api/v1/playlists/mix/sync",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, tracks) = request(
        &app.router,
        Method::GET,
        "/api/v1/playlists/mix/tracks",
        None,
    )
    .await;
    assert_eq!(tracks.as_array().map(Vec::len), Some(1));
}

/// The switch of every plugin is offered and can be turned on again, except where its package is
/// missing: that one says so instead.
#[tokio::test]
async fn every_switch_is_listed_as_off_and_one_can_be_turned_on() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open_fresh(&dir.path().join("broker.db")).unwrap();
    let db: db::Db = Arc::new(parking_lot::Mutex::new(conn));
    switched_off(&db);
    let plugins = Plugins::new(plugins::all(), &db, &no_tools());
    let app = TestApp::with_plugins(db, plugins);
    crate::test_support::far_from_busy(&app.state);
    let (status, list) = request(&app.router, Method::GET, "/api/v1/plugins", None).await;
    assert_eq!(status, StatusCode::OK);
    let list = list["plugins"].as_array().unwrap();
    let ids: Vec<_> = list.iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, IDS);
    assert!(list.iter().all(|p| p["on"] == false), "{list:?}");
    let missing = |p: &&Value| p["missing"] == true;
    let missing: Vec<_> = list.iter().filter(missing).map(|p| &p["id"]).collect();
    assert_eq!(missing, ["mecca", "youtube"], "they need yt-dlp");

    let on = Some(json!({ "on": true }));
    let (status, body) = request(
        &app.router,
        Method::POST,
        "/api/v1/plugins/youtube",
        on.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = request(&app.router, Method::POST, "/api/v1/plugins/weather", on).await;
    assert_eq!(
        (status, &body["restarting"]),
        (StatusCode::OK, &json!(true))
    );
    let next = Plugins::new(plugins::all(), &app.state.db, &no_tools());
    let off: Vec<_> = IDS.into_iter().filter(|id| *id != "weather").collect();
    assert_eq!(next.off(), off.join(" "));
}

/// Core routes that hand out an address of YouTube which a person once entered: it is data that
/// stays stored while the feature is off, and no page follows it.
const STORED_ADDRESSES: &[(&str, &str)] = &[
    ("/api/settings", "the stream of the Mecca plugin, a setting"),
    (
        "/api/v1/library/export",
        "the playlists as a file: one address per song",
    ),
];

/// A song of the library with its star, as a device has it after years of use.
fn with_a_song(app: &TestApp) {
    assert!(db::insert_playlist(&app.state.db, "mix", "Mix", ""));
    let song = "INSERT INTO tracks(playlist_id, yt_id, title, file, added_at, favorite) \
                VALUES('mix', 'aaaaaaaaaaa', 'Song', 'aaaaaaaaaaa.mp3', 1, 1)";
    app.state.db.lock().execute(song, []).unwrap();
}

/// The library reaches for no host outside the device: the picture of a song comes from the
/// feature that fetched it, and without that feature there is none. With it nothing changes.
#[tokio::test]
async fn a_song_has_a_picture_only_from_the_feature_that_fetched_it() {
    let lists = ["/api/v1/playlists/mix/tracks", "/api/v1/favorites"];
    let (on, off) = (TestApp::new(), bare());
    for app in [&on, &off] {
        with_a_song(app);
    }
    for path in lists {
        let (_, with) = request(&on.router, Method::GET, path, None).await;
        let picture = "https://i.ytimg.com/vi/aaaaaaaaaaa/hqdefault.jpg";
        assert_eq!(with[0]["thumb"], picture, "{path}");
        let (_, without) = request(&off.router, Method::GET, path, None).await;
        assert_eq!(without[0]["thumb"], "", "{path}");
        assert_eq!(without[0]["yt_id"], "aaaaaaaaaaa", "{path}");
    }
    // Nothing the core says about this device names an address of YouTube.
    let mut asked = 0;
    for (method, pattern) in core_routes() {
        let skipped = NOT_COMPARED.iter().any(|(route, _)| *route == pattern);
        if method != "GET" || skipped || !pattern.starts_with("/api/") {
            continue;
        }
        let path = concrete(&pattern).replace("/playlists/zz9/", "/playlists/mix/");
        let r = send(&off.router, build_request(Method::GET, &path, None)).await;
        let text = r.body.to_string();
        let stored = STORED_ADDRESSES.iter().any(|(route, _)| *route == pattern);
        for host in ["ytimg", "youtube.com", "youtu.be"] {
            assert!(
                stored || !text.contains(host),
                "{path} names {host}: {text}"
            );
        }
        asked += 1;
    }
    assert!(asked >= 30, "only {asked} routes were asked");
}
