//! What the routes that fetch from YouTube answer and start, end to end with fake tools: the
//! answers, the arguments of every tool, and what is in the database and the library afterwards.

use std::path::Path;
use std::time::Duration;

use axum::http::Method;
use serde_json::{json, Value};

use crate::bus::LiveEvent;
use crate::db;
use crate::plugins::Plugins;
use crate::test_support::{build_request, request, send, write_script, TestApp};
use crate::tools::Tools;

/// One script for every tool. Each call is a line `<tool> <arguments>` in `<dir>/argv`.
/// - yt-dlp `-J`: a search answer, or an error while `<dir>/down` exists. `--flat-playlist`: for a list the lines of `<dir>/flat`, for
///   a single video one line with its id. Otherwise a download like the real one: progress
///   lines, then `<id>.webm` next to `-o`; ids in `<dir>/fail` fail.
/// - ffprobe: 12.4 seconds. ffmpeg: copies `-i <src>` to the last argument.
/// - curl: the title that YouTube's oEmbed would give.
fn tools(dir: &Path) -> Tools {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let d = dir.display();
    let script = format!(
        r#"#!/bin/sh
tool="$(basename "$0")"
echo "$tool $*" >> '{d}/argv'
case "$tool" in
  ffprobe) echo 12.4; exit ;;
  curl) echo '{{"title":"Real title"}}'; exit ;;
esac
out=""; flat=0; json=0; url=""; src=""; last=""
while [ $# -gt 0 ]; do
  case "$1" in
    --flat-playlist) flat=1 ;;
    -J) json=1 ;;
    -o) shift; out="$1" ;;
    -i) shift; src="$1" ;;
    --) shift; url="$1" ;;
  esac
  last="$1"; shift
done
if [ "$tool" = ffmpeg ]; then
  cp "$src" "$last" || exit 1
  printf 'out_time_us=6200000\nprogress=continue\nout_time_us=12400000\nprogress=end\n'
  exit
fi
if [ "$json" = 1 ]; then
  [ -f '{d}/down' ] && {{ echo "ERROR: unable to download API page" >&2; exit 1; }}
  echo '{{"entries":[{{"id":"hhhhhhhhhhh","title":"Hit","duration":61.0,"channel":"Ch","view_count":5}},{{"id":"lllllllllll","title":"Live","live_status":"is_live"}}]}}'
  exit
fi
id="${{url##*v=}}"
if [ "$flat" = 1 ]; then
  case "$url" in
    *list=*) cat '{d}/flat' ;;
    *) printf '%s\tFlat %s\tNA\n' "$id" "$id" ;;
  esac
  exit
fi
if grep -qx "$id" '{d}/fail' 2>/dev/null; then
  echo "ERROR: [youtube] $id: Video unavailable" >&2; exit 1
fi
echo "PIDASH-DL 5 10 NA 1 2"
echo "PIDASH-DL 10 10 NA 0 2"
printf 'audio-data' > "$(dirname "$out")/$id.webm"
"#
    );
    for tool in ["yt-dlp", "ffmpeg", "ffprobe", "curl"] {
        write_script(&bin.join(tool), &script);
    }
    Tools::for_test_with(bin.join("yt-dlp"), bin.clone(), bin.join("curl"))
}

/// An app whose only plugin is YouTube, with the fake tools and a library in `<dir>/media`.
fn app(dir: &Path) -> TestApp {
    let tools = tools(dir);
    let db = db::open_in_memory();
    let youtube = super::Youtube::for_test(tools.clone(), dir.join("media"));
    let plugins = Plugins::new(vec![std::sync::Arc::new(youtube)], &db, &tools);
    TestApp::with_plugins(db, plugins)
}

/// The download worker, as the service starts it: the first of the two tasks of the plugin.
fn worker(app: &TestApp) -> tokio::task::JoinHandle<()> {
    let mut tasks = app.state.plugins.tasks(&app.state);
    assert_eq!(tasks.len(), 3);
    let task = tasks.remove(0);
    assert_eq!(task.name, "download-worker");
    tokio::spawn((task.start)())
}

/// The lines the tools have logged since the last call, with the folder as `<dir>`.
fn argv(dir: &Path, seen: &mut usize) -> Vec<String> {
    let all = std::fs::read_to_string(dir.join("argv")).unwrap_or_default();
    let dir = dir.display().to_string();
    let lines: Vec<_> = all.lines().map(|l| l.replace(&dir, "<dir>")).collect();
    let new = lines[*seen..].to_vec();
    *seen = lines.len();
    new
}

/// Playlists with their tracks, as stored, and the files of the library.
fn stored(app: &TestApp, dir: &Path) -> String {
    let mut out = Vec::new();
    for p in db::try_list_playlists(&app.state.db).unwrap() {
        let message = p.message.as_deref().unwrap_or("-");
        out.push(format!("{} [{}] {} ({message})", p.id, p.url, p.status));
        for t in db::try_tracks_for(&app.state.db, &p.id).unwrap() {
            let title = t.title.as_deref().unwrap_or("-");
            let file = if t.file.is_empty() { "-" } else { &t.file };
            let error = t.dl_error.as_deref().unwrap_or("-");
            out.push(format!(
                "  {} {title} | {file} | {:?} | {error}",
                t.yt_id, t.duration
            ));
        }
    }
    let mut files: Vec<_> = std::fs::read_dir(dir.join("media/library"))
        .map(|d| d.map(|e| e.unwrap().file_name().into_string().unwrap()))
        .map_or(Vec::new(), Iterator::collect);
    files.sort();
    out.push(format!("library: {}", files.join(" ")));
    out.join("\n").trim().to_string()
}

/// Waits until the stored state is `want` and the tools are quiet.
async fn settle(app: &TestApp, dir: &Path, want: &str) {
    let t0 = std::time::Instant::now();
    let quiet = || std::fs::read_to_string(dir.join("argv")).unwrap_or_default();
    loop {
        let before = quiet();
        tokio::time::sleep(Duration::from_millis(150)).await;
        let now = stored(app, dir);
        if now == want.trim() && before == quiet() {
            return;
        }
        if t0.elapsed() > Duration::from_secs(20) {
            assert_eq!(now, want.trim(), "the tools ran:\n{}", quiet());
            panic!("the tools never got quiet");
        }
    }
}

/// Waits until the tools were started once more than the `seen` times read by [`argv`].
async fn started_again(dir: &Path, seen: usize) {
    let t0 = std::time::Instant::now();
    let lines = || std::fs::read_to_string(dir.join("argv")).map_or(0, |s| s.lines().count());
    while lines() <= seen {
        assert!(t0.elapsed() < Duration::from_secs(20), "no tool started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn post(app: &TestApp, uri: &str, body: Value) -> String {
    let (status, answer) = request(&app.router, Method::POST, uri, Some(body)).await;
    said(status, &answer)
}

fn said(status: axum::http::StatusCode, answer: &Value) -> String {
    let error = &answer["error"];
    let said = [&error["code"], &error["message"], answer];
    let said = said.into_iter().find(|v| !v.is_null()).unwrap();
    format!("{} {said}", status.as_u16())
}

const LIST: &str = "https://www.youtube.com/playlist?list=PLx";
const VIDEO: &str = "https://www.youtube.com/watch?v=";

const DOWNLOAD: &str = "yt-dlp --ffmpeg-location <dir>/bin -f bestaudio/best --no-playlist --newline --progress-template download:PIDASH-DL %(progress.downloaded_bytes|NA)s %(progress.total_bytes|NA)s %(progress.total_bytes_estimate|NA)s %(progress.eta|NA)s %(progress.speed|NA)s --max-filesize 300M --socket-timeout 30 --retries 3 --no-warnings -o <dir>/media/.incoming/@/%(id)s.%(ext)s -- https://www.youtube.com/watch?v=@";
const PROBE: &str = "ffprobe -v error -show_entries format=duration -of default=nw=1:nk=1 <dir>/media/.incoming/@/@.webm";
const CONVERT: &str = "ffmpeg -hide_banner -nostdin -nostats -loglevel error -y -i <dir>/media/.incoming/@/@.webm -vn -c:a libmp3lame -q:a 5 -progress pipe:1 <dir>/media/.incoming/@/@.mp3";
const TITLE: &str = "curl -q -s --max-time 12 --max-filesize 262144 -S -f https://www.youtube.com/oembed?url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3D@&format=json";

fn listing(url: &str) -> String {
    format!("yt-dlp --ffmpeg-location <dir>/bin --flat-playlist --no-warnings --socket-timeout 30 --print %(id)s\t%(title)s\t%(duration)s -- {url}")
}

/// What one download starts, in order.
fn download(id: &str) -> Vec<String> {
    let lines = [DOWNLOAD, PROBE, CONVERT, TITLE];
    lines.iter().map(|l| l.replace('@', id)).collect()
}

#[tokio::test]
async fn the_fetching_routes_answer_and_start_exactly_this() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("flat"), "aaaaaaaaaaa\tFlat A\t10\n").unwrap();
    let app = app(dir);
    let mut live = app.state.infra.live.subscribe();
    let mut seen = 0;
    let a = "aaaaaaaaaaa";

    // A playlist from an address: listed, downloaded, title polished.
    let run = worker(&app);
    let body = json!({"name": "Jazz", "url": LIST});
    assert_eq!(
        post(&app, "/api/v1/playlists", body).await,
        r#"200 {"id":"jazz"}"#
    );
    let jazz = format!("jazz [{LIST}] ready (1 songs)\n  {a} Real title | {a}.mp3 | Some(12) | -");
    settle(&app, dir, &format!("{jazz}\nlibrary: {a}.mp3")).await;
    assert_eq!(
        argv(dir, &mut seen),
        [vec![listing(LIST)], download(a)].concat()
    );
    run.abort();

    // One more video for it.
    let b = "bbbbbbbbbbb";
    let run = worker(&app);
    let body = json!({"url": format!("{VIDEO}{b}")});
    assert_eq!(
        post(&app, "/api/v1/playlists/jazz/add?actor=manual", body).await,
        r#"200 "added (downloading …)""#
    );
    let two = format!(
        "jazz [{LIST}] ready (2 songs)\n  {a} Real title | {a}.mp3 | Some(12) | -\n  {b} Real title | {b}.mp3 | Some(12) | -"
    );
    settle(&app, dir, &format!("{two}\nlibrary: {a}.mp3 {b}.mp3")).await;
    let list_b = listing(&format!("{VIDEO}{b}"));
    assert_eq!(argv(dir, &mut seen), [vec![list_b], download(b)].concat());
    run.abort();

    // Sync reads the address again: the video added by hand stays, although the address does not
    // list it. What stays keeps its file, so no other tool runs.
    let run = worker(&app);
    assert_eq!(
        post(&app, "/api/v1/playlists/jazz/sync", json!({})).await,
        r#"200 "sync started""#
    );
    started_again(dir, seen).await;
    settle(&app, dir, &format!("{two}\nlibrary: {a}.mp3 {b}.mp3")).await;
    assert_eq!(argv(dir, &mut seen), [listing(LIST)]);
    run.abort();

    // A track that failed for good is tried again; one that has not failed is not.
    let c = "ccccccccccc";
    db::try_upsert_track(&app.state.db, "jazz", c, Some("C"), "", 0, None).unwrap();
    for _ in 0..db::MAX_DOWNLOAD_ATTEMPTS {
        db::try_record_download_failure(&app.state.db, c, "Video unavailable").unwrap();
    }
    let retry = |id: &str| format!("/api/v1/playlists/jazz/tracks/{id}/retry");
    assert_eq!(
        post(&app, &retry(a), json!({})).await,
        r#"409 "song_not_failed""#
    );
    let run = worker(&app);
    assert_eq!(post(&app, &retry(c), json!({})).await, r#"200 {"ok":true}"#);
    let three = format!(
        "{}\n  {c} Real title | {c}.mp3 | Some(12) | -",
        two.replace("2 songs", "3 songs")
    );
    settle(
        &app,
        dir,
        &format!("{three}\nlibrary: {a}.mp3 {b}.mp3 {c}.mp3"),
    )
    .await;
    assert_eq!(argv(dir, &mut seen), download(c));
    run.abort();

    // A text file: a new playlist from an address, and one more video for the old one.
    let d = "ddddddddddd";
    let run = worker(&app);
    let file = format!("Jazz\n{VIDEO}{d}\n\nNew\n{LIST}2\n");
    let mut req = build_request(Method::POST, "/api/v1/library/import", None);
    *req.body_mut() = file.into();
    let r = send(&app.router, req).await;
    assert_eq!(
        said(r.status, &r.body),
        r#"200 {"added":2,"existing":0,"invalid":0,"playlists_created":1,"skipped":0}"#
    );
    let all = format!(
        "{}\n  {d} Real title | {d}.mp3 | Some(12) | -\nnew [{LIST}2] ready (1 songs)\n  {a} Real title | {a}.mp3 | Some(12) | -\nlibrary: {a}.mp3 {b}.mp3 {c}.mp3 {d}.mp3",
        three.replace("3 songs", "4 songs")
    );
    settle(&app, dir, &all).await;
    // The listing and the download run side by side. The new playlist holds a video that is in
    // the library already.
    let mut started = argv(dir, &mut seen);
    started.sort();
    let listed = vec![listing(&format!("{LIST}2"))];
    let probe = PROBE.split(" <dir>").next().unwrap();
    let kept = format!("{probe} <dir>/media/library/{a}.mp3");
    let reused = vec![kept, TITLE.replace('@', a)];
    let mut want = [listed, download(d), reused].concat();
    want.sort();
    assert_eq!(started, want);
    run.abort();

    // The search asks yt-dlp once and leaves out what is live.
    let (status, hits) = request(
        &app.router,
        Method::GET,
        "/api/v1/youtube/search?q=%20late%20jazz",
        None,
    )
    .await;
    assert_eq!(
        said(status, &hits),
        r#"200 [{"channel":"Ch","duration":61,"title":"Hit","views":5,"yt_id":"hhhhhhhhhhh"}]"#
    );
    assert_eq!(
        argv(dir, &mut seen),
        ["yt-dlp --ffmpeg-location <dir>/bin --flat-playlist -J --no-warnings ytsearch10:late jazz"]
    );
    let (status, downloads) = request(&app.router, Method::GET, "/api/v1/downloads", None).await;
    assert_eq!(said(status, &downloads), "200 []");

    // What the open pages were told, in no particular order.
    let mut told = std::collections::BTreeSet::new();
    while let Ok(event) = live.try_recv() {
        if let LiveEvent::Playlists(why) = event {
            told.insert(why);
        }
    }
    let told: Vec<_> = told.into_iter().collect();
    assert_eq!(
        told.join(" "),
        "created library_import retry sync sync_status track_added track_ready track_title tracks_added"
    );
}

/// A download that fails shows its reason on the track and in the list of downloads, and the
/// playlist does not stay "syncing" because of it.
#[tokio::test]
async fn a_failed_download_is_reported_by_the_routes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("fail"), "eeeeeeeeeee\n").unwrap();
    let app = app(dir);
    db::try_insert_playlist(&app.state.db, "p", "P", "").unwrap();
    let e = "eeeeeeeeeee";
    db::try_upsert_track(&app.state.db, "p", e, Some("E"), "", 0, None).unwrap();
    // Two attempts are behind it; the third is the last.
    for _ in 1..db::MAX_DOWNLOAD_ATTEMPTS {
        db::try_record_download_failure(&app.state.db, e, "Video unavailable").unwrap();
    }
    let run = worker(&app);
    let want = format!(
        "p [] error (no songs downloaded)\n  {e} E | - | None | [youtube] {e}: Video unavailable\nlibrary: "
    );
    settle(&app, dir, &want).await;
    run.abort();
    let mut seen = 0;
    assert_eq!(argv(dir, &mut seen), [DOWNLOAD.replace('@', e)]);
    let (status, downloads) = request(&app.router, Method::GET, "/api/v1/downloads", None).await;
    assert_eq!(
        said(status, &downloads),
        format!(
            r#"200 [{{"bytes":null,"error":"[youtube] {e}: Video unavailable","eta_secs":null,"percent":null,"phase":"failed","total_bytes":null,"yt_id":"{e}"}}]"#
        )
    );
    let (_, tracks) = request(&app.router, Method::GET, "/api/v1/playlists/p/tracks", None).await;
    assert_eq!(
        tracks[0]["dl_error"],
        format!("[youtube] {e}: Video unavailable")
    );
}

/// A search that yt-dlp cannot answer is a 503 in plain words, and a term that is none is a 400
/// before any tool starts.
#[tokio::test]
async fn a_search_that_fails_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("down"), "").unwrap();
    let app = app(dir);
    let search = |q: &'static str| {
        let router = app.router.clone();
        async move {
            let uri = format!("/api/v1/youtube/search?q={q}");
            let (status, answer) = request(&router, Method::GET, &uri, None).await;
            said(status, &answer)
        }
    };
    assert_eq!(
        search("jazz").await,
        r#"503 "YouTube did not answer. Please try again.""#
    );
    assert_eq!(search("%20").await, r#"400 "search_empty""#);
    assert_eq!(
        search(&*"x".repeat(101).leak()).await,
        r#"400 "search_long""#
    );
    let mut seen = 0;
    assert_eq!(argv(dir, &mut seen).len(), 1);
}

/// A library as a device has it: a playlist from an address with one song that is there, one
/// that waits and one that failed for good.
fn library(db: &db::Db) {
    db::try_insert_playlist(db, "jazz", "Jazz", LIST).unwrap();
    db::try_upsert_track(
        db,
        "jazz",
        "aaaaaaaaaaa",
        Some("A"),
        "aaaaaaaaaaa.mp3",
        9,
        Some(60),
    )
    .unwrap();
    db::try_upsert_track(db, "jazz", "bbbbbbbbbbb", Some("B"), "", 0, None).unwrap();
    db::try_upsert_track(db, "jazz", "ccccccccccc", Some("C"), "", 0, None).unwrap();
    for _ in 0..db::MAX_DOWNLOAD_ATTEMPTS {
        db::try_record_download_failure(db, "ccccccccccc", "Video unavailable").unwrap();
    }
}

/// What a restart keeps of a table: every row, into a database of its own.
fn copy(from: &db::Db, to: &db::Db, table: &str) {
    use rusqlite::types::Value;
    let from = from.lock();
    let mut read = from.prepare(&format!("SELECT * FROM {table}")).unwrap();
    let n = read.column_count();
    let rows = read.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect());
    let rows: Vec<Vec<Value>> = rows.unwrap().map(Result::unwrap).collect();
    let marks = vec!["?"; n].join(",");
    for row in rows {
        let insert = format!("INSERT INTO {table} VALUES ({marks})");
        let to = to.lock();
        to.execute(&insert, rusqlite::params_from_iter(row))
            .unwrap();
    }
}

/// YouTube off, by its switch or because yt-dlp is not installed: the search is gone, nothing is
/// fetched and no tool starts. Radio, the library, playlists, favourites and the queue answer as
/// always, and what was stored is still there when the plugin is on again.
#[tokio::test]
async fn off_means_no_search_and_no_fetching_and_the_library_stays() {
    for switched_off in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("flat"), "aaaaaaaaaaa\tFlat A\t10\n").unwrap();
        let there = tools(dir);
        let db = db::open_in_memory();
        library(&db);
        std::fs::create_dir_all(dir.join("media/library")).unwrap();
        std::fs::write(dir.join("media/library/aaaaaaaaaaa.mp3"), "audio-data").unwrap();
        let plugin = || {
            let youtube = super::Youtube::for_test(there.clone(), dir.join("media"));
            vec![std::sync::Arc::new(youtube) as std::sync::Arc<dyn crate::plugins::Plugin>]
        };
        let off = match switched_off {
            true => {
                db::kv_set(&db, "plugins", r#"{"youtube":false}"#);
                Plugins::new(plugin(), &db, &there)
            }
            // The switch is on, the package is not there.
            false => Plugins::new(
                plugin(),
                &db,
                &Tools::for_test(dir.join("none"), dir.into()),
            ),
        };
        assert_eq!(off.off(), "youtube");
        let switch = &off.switches(&db).unwrap()[0];
        assert_eq!((switch.on, switch.missing), (!switched_off, !switched_off));
        let mut app = TestApp::with_plugins(db.clone(), off);
        assert!(app.state.plugins.tasks(&app.state).is_empty());
        let before = stored(&app, dir);

        let mut lines = Vec::new();
        let get = ["/api/v1/youtube/search?q=jazz", "/api/v1/downloads"];
        for uri in get {
            let (status, answer) = request(&app.router, Method::GET, uri, None).await;
            let answer = if status.as_u16() == 404 {
                json!("")
            } else {
                answer
            };
            lines.push(format!("GET {uri} -> {}", said(status, &answer)));
        }
        let video = format!("{VIDEO}ddddddddddd");
        for (uri, body) in [
            ("/api/v1/playlists", json!({"name": "New", "url": LIST})),
            ("/api/v1/playlists/jazz/add", json!({"url": video})),
            ("/api/v1/playlists/jazz/sync", json!({})),
            ("/api/v1/playlists/jazz/tracks/ccccccccccc/retry", json!({})),
            ("/api/v1/playlists/jazz/tracks/aaaaaaaaaaa/retry", json!({})),
            ("/api/v1/playlists/none/sync", json!({})),
            ("/api/v1/playlists/jazz/tracks/zzzzzzzzzzz/retry", json!({})),
        ] {
            lines.push(format!("POST {uri} -> {}", post(&app, uri, body).await));
        }
        assert_eq!(lines.join("\n"), OFF.trim());
        assert_eq!(stored(&app, dir), before, "nothing was created or changed");

        // Everything that is not fetching works.
        let (status, radio) = request(&app.router, Method::GET, "/api/v1/radio", None).await;
        assert_eq!(status, 200);
        let station = radio[0]["id"].as_str().unwrap().to_string();
        assert!(station.starts_with("radio:"));
        for (uri, body) in [
            ("/api/v1/ambient", json!({"source": station})),
            ("/api/v1/ambient", json!({"source": "jazz"})),
            ("/api/v1/playlists", json!({"name": "By hand", "url": ""})),
            ("/api/v1/playlists/jazz/rename", json!({"name": "Jazz"})),
            ("/api/v1/playlists/jazz/modes", json!({"shuffle": false})),
            (
                "/api/v1/playlists/reorder",
                json!({"order": ["by-hand", "jazz"]}),
            ),
            (
                "/api/v1/playlists/jazz/order",
                json!({"order": ["aaaaaaaaaaa", "bbbbbbbbbbb", "ccccccccccc"]}),
            ),
            (
                "/api/v1/playlists/jazz/tracks/aaaaaaaaaaa/favorite",
                json!({"favorite": true}),
            ),
        ] {
            let answer = post(&app, uri, body).await;
            assert!(answer.starts_with("200 "), "{uri}: {answer}");
        }
        for uri in [
            "/api/v1/playlists",
            "/api/v1/playlists/jazz/tracks",
            "/api/v1/library",
            "/api/v1/library/export",
            "/api/v1/favorites",
            "/api/v1/audio/queue",
            "/api/v1/audio/recent",
            "/api/v1/audio/nowplaying",
            "/api/v1/ambient",
            "/listen",
        ] {
            let (status, _) = request(&app.router, Method::GET, uri, None).await;
            assert_eq!(status, 200, "{uri}");
        }
        let (_, favorites) = request(&app.router, Method::GET, "/api/v1/favorites", None).await;
        assert_eq!(favorites[0]["yt_id"], "aaaaaaaaaaa");
        let commands = std::iter::from_fn(|| app.audio_rx.try_recv().ok()).count();
        assert!(commands >= 2, "radio and the playlist were started");

        // A text file is taken in: its playlists and songs wait for the plugin. A second list
        // below one name has no place to wait in.
        let file = format!("Jazz\n{video}\n\nNew\n{LIST}2\n{LIST}3\n");
        let mut req = build_request(Method::POST, "/api/v1/library/import", None);
        *req.body_mut() = file.into();
        let r = send(&app.router, req).await;
        assert_eq!(
            said(r.status, &r.body),
            r#"200 {"added":2,"existing":0,"invalid":0,"playlists_created":1,"skipped":1}"#
        );
        let waiting = format!(
            "by-hand [] new (-)\njazz [{LIST}] new (-)\n  aaaaaaaaaaa A | aaaaaaaaaaa.mp3 | Some(60) | -\n  bbbbbbbbbbb B | - | None | -\n  ccccccccccc C | - | None | Video unavailable\n  ddddddddddd - | - | None | -\nnew [{LIST}2] new (-)\nlibrary: aaaaaaaaaaa.mp3"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(stored(&app, dir), waiting);
        assert!(!dir.join("argv").exists(), "no tool was started");

        // On again with what is stored: the waiting songs are fetched, the failed one stays
        // failed until someone retries it, and the new playlist is synced.
        let again = db::open_in_memory();
        for table in ["playlists", "tracks"] {
            copy(&db, &again, table);
        }
        let on = Plugins::new(plugin(), &again, &there);
        assert_eq!(on.off(), "");
        let on = TestApp::with_plugins(again, on);
        // Nobody asks for it: the playlist that came with its address gets its songs.
        on.state.plugins.start(&on.state);
        let run = worker(&on);
        let fetched = format!(
            "by-hand [] new (-)\njazz [{LIST}] ready (3 of 4 songs)\n  aaaaaaaaaaa A | aaaaaaaaaaa.mp3 | Some(60) | -\n  bbbbbbbbbbb Real title | bbbbbbbbbbb.mp3 | Some(12) | -\n  ccccccccccc C | - | None | Video unavailable\n  ddddddddddd Real title | ddddddddddd.mp3 | Some(12) | -\nnew [{LIST}2] ready (1 songs)\n  aaaaaaaaaaa Real title | aaaaaaaaaaa.mp3 | Some(12) | -\nlibrary: aaaaaaaaaaa.mp3 bbbbbbbbbbb.mp3 ddddddddddd.mp3"
        );
        settle(&on, dir, &fetched).await;
        run.abort();
    }
}

const OFF: &str = r#"
GET /api/v1/youtube/search?q=jazz -> 404 ""
GET /api/v1/downloads -> 200 []
POST /api/v1/playlists -> 400 "fetch_none"
POST /api/v1/playlists/jazz/add -> 400 "fetch_none"
POST /api/v1/playlists/jazz/sync -> 409 "fetch_off"
POST /api/v1/playlists/jazz/tracks/ccccccccccc/retry -> 409 "fetch_off"
POST /api/v1/playlists/jazz/tracks/aaaaaaaaaaa/retry -> 409 "fetch_off"
POST /api/v1/playlists/none/sync -> 404 "playlist_unknown"
POST /api/v1/playlists/jazz/tracks/zzzzzzzzzzz/retry -> 404 "song_unknown"
"#;
