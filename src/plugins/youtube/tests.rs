//! Integration tests: pipeline, worker and library with fake tools.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;

use crate::audio::AmbientPlan;
use crate::db::{self, Db, PlaylistId};
use crate::dl_progress::{DownloadTracker, Phase, TrackProgress};
use crate::test_support::write_script;

use super::worker::process_job;
use super::*;
use crate::library;
use crate::tools::Tools;

/// Fake yt-dlp and fake ffmpeg as shell scripts.
/// - yt-dlp `--flat-playlist`: lists the lines of `<media>/flat`.
/// - yt-dlp download: writes `<id>.webm` to the `-o` directory, prints two progress lines in
///   PiDash's template format and logs the call in `<media>/calls`; ids from `<media>/fail` fail
///   with an ERROR line.
/// - ffmpeg: copies `-i <src>` to the last argument and reports `out_time_us` 5 s/10 s like
///   `-progress pipe:1`.
fn fake_tools(media: &Path) -> Tools {
    let bin = media.join("fakebin");
    std::fs::create_dir_all(&bin).unwrap();
    let m = media.display();
    let ytdlp = bin.join("yt-dlp");
    write_script(
        &ytdlp,
        &format!(
            r#"#!/bin/sh
out=""; flat=0; url=""
while [ $# -gt 0 ]; do
  case "$1" in
    --flat-playlist) flat=1 ;;
    -o) shift; out="$1" ;;
    --) shift; url="$1" ;;
  esac
  shift
done
if [ "$flat" = 1 ]; then cat '{m}/flat'; [ ! -f '{m}/offline' ]; exit; fi
id="${{url##*v=}}"
echo "$id" >> '{m}/calls'
date +%s%N >> '{m}/times'
if grep -qx "$id" '{m}/bot' 2>/dev/null; then
  echo "ERROR: [youtube] $id: Sign in to confirm you're not a bot. Use --cookies-from-browser" >&2; exit 1
fi
if [ -f '{m}/offline' ]; then
  echo "ERROR: [youtube] $id: Unable to download API page: <urlopen error [Errno -3] Temporary failure in name resolution>" >&2; exit 1
fi
if grep -qx "$id" '{m}/fail' 2>/dev/null; then
  echo "ERROR: [youtube] $id: Video unavailable" >&2; exit 1
fi
echo "PIDASH-DL 5 10 NA 1 2"
sleep 0.3
echo "PIDASH-DL 10 10 NA 0 2"
printf 'audio-data' > "$(dirname "$out")/$id.webm"
"#
        ),
    );
    let ffmpeg = bin.join("ffmpeg");
    write_script(
        &ffmpeg,
        r#"#!/bin/sh
src=""; last=""
while [ $# -gt 0 ]; do
  [ "$1" = "-i" ] && { shift; src="$1"; }
  last="$1"; shift
done
cp "$src" "$last" || exit 1
printf 'out_time_us=5000000\nprogress=continue\nout_time_us=10000000\nprogress=end\n'
"#,
    );
    std::fs::write(
        media.join("flat"),
        "aaaaaaaaaaa\tTitle A\t10\nbbbbbbbbbbb\tTitle B\t20\n",
    )
    .unwrap();
    // There is no ffprobe in the fake directory -> the duration falls back to the flat one.
    Tools::for_test_with(ytdlp, bin, media.join("no-curl"))
}

fn ctx_for(db: &Db, media: &Path, tracker: Arc<DownloadTracker>) -> SyncCtx {
    SyncCtx::new(
        db.clone(),
        Arc::new(RwLock::new(AmbientPlan::default())),
        Arc::new(|_| {}),
        media.to_path_buf(),
        fake_tools(media),
        tracker,
        Arc::new(tokio::sync::Notify::new()),
    )
    .with_retry_base(Duration::from_millis(1))
    .with_own_gate()
    .with_download_gap(Duration::ZERO)
}

fn file_in(db: &Db, pl: &str, yt: &str) -> db::Track {
    db::try_get_track(db, pl, yt).unwrap().unwrap()
}

/// Waits (at most 10 s) until `cond` holds.
async fn wait_until(mut cond: impl FnMut() -> bool) {
    let t0 = std::time::Instant::now();
    while !cond() {
        assert!(t0.elapsed() < Duration::from_secs(10), "test timed out");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const URL: &str = "https://www.youtube.com/playlist?list=PLx";

#[tokio::test]
async fn worker_downloads_into_the_library_with_progress() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let tracker = Arc::new(DownloadTracker::new());
    let mut rx = tracker.subscribe();
    let ctx = ctx_for(&db, media, tracker.clone());

    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    assert_eq!(
        file_in(&db, "p", "aaaaaaaaaaa").file,
        "",
        "placeholders first"
    );
    let worker = tokio::spawn(download_worker(ctx));
    // Wait for the recount, too: it runs AFTER the DB entry of the last file; waiting only for
    // "nothing pending" would read the status too early.
    wait_until(|| {
        db::try_pending_downloads(&db).unwrap().is_empty()
            && db::try_get_playlist(&db, "p").unwrap().unwrap().status == "ready"
    })
    .await;
    worker.abort();

    for yt in ["aaaaaaaaaaa", "bbbbbbbbbbb"] {
        let t = file_in(&db, "p", yt);
        assert_eq!(t.file, format!("{yt}.mp3"));
        assert_eq!(
            std::fs::read(media.join("library").join(&t.file)).unwrap(),
            b"audio-data"
        );
    }
    assert_eq!(file_in(&db, "p", "aaaaaaaaaaa").duration, Some(10));
    let p = db::try_get_playlist(&db, "p").unwrap().unwrap();
    assert_eq!((p.status.as_str(), p.ready_count), ("ready", 2));
    assert!(
        std::fs::read_dir(media.join(".incoming")).map_or(true, |mut d| d.next().is_none()),
        "work directory cleaned up"
    );

    // Progress: download with a real percentage (the second line comes after > PUSH_MIN_GAP),
    // conversion, then done.
    let mut events: Vec<TrackProgress> = Vec::new();
    while let Ok(j) = rx.try_recv() {
        events.push(
            serde_json::from_str::<serde_json::Value>(&j)
                .map(|v| TrackProgress {
                    bytes: v["bytes"].as_u64(),
                    error: None,
                    eta_secs: None,
                    percent: v["percent"].as_f64(),
                    phase: serde_json::from_value(v["phase"].clone()).unwrap(),
                    total_bytes: None,
                    yt_id: v["yt_id"].as_str().unwrap().to_string(),
                })
                .unwrap(),
        );
    }
    let a: Vec<(Phase, Option<f64>)> = events
        .iter()
        .filter(|e| e.yt_id == "aaaaaaaaaaa")
        .map(|e| (e.phase, e.percent))
        .collect();
    assert!(a.contains(&(Phase::Downloading, Some(100.0))), "{a:?}");
    assert!(a.contains(&(Phase::Converting, Some(0.0))), "{a:?}");
    assert_eq!(a.last(), Some(&(Phase::Done, Some(100.0))), "{a:?}");
}

#[tokio::test]
async fn same_video_in_two_playlists_is_downloaded_once() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    for pl in ["p", "q"] {
        db::try_insert_playlist(&db, pl, pl, URL).unwrap();
    }
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    sync(ctx.clone(), PlaylistId::parse("q").unwrap()).await;
    let worker = tokio::spawn(download_worker(ctx));
    wait_until(|| db::try_pending_downloads(&db).unwrap().is_empty()).await;
    worker.abort();
    let calls = std::fs::read_to_string(media.join("calls")).unwrap();
    assert_eq!(
        calls.lines().filter(|l| *l == "aaaaaaaaaaa").count(),
        1,
        "{calls}"
    );
    assert_eq!(file_in(&db, "q", "aaaaaaaaaaa").file, "aaaaaaaaaaa.mp3");
}

#[tokio::test]
async fn failed_download_is_marked_and_retry_resets_it() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let tracker = Arc::new(DownloadTracker::new());
    let ctx = ctx_for(&db, media, tracker.clone());
    std::fs::write(media.join("fail"), "bbbbbbbbbbb\n").unwrap();
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    let worker = tokio::spawn(download_worker(ctx.clone()));
    // Wait for the error and the recount that follows (the statistics run after the DB entry of
    // the error).
    wait_until(|| {
        file_in(&db, "p", "bbbbbbbbbbb").dl_error.is_some()
            && db::try_get_playlist(&db, "p").unwrap().unwrap().status == "ready"
    })
    .await;

    let t = file_in(&db, "p", "bbbbbbbbbbb");
    assert_eq!(t.file, "", "the row stays");
    assert_eq!(
        t.dl_error.as_deref(),
        Some("[youtube] bbbbbbbbbbb: Video unavailable")
    );
    let calls = std::fs::read_to_string(media.join("calls")).unwrap();
    assert_eq!(
        calls.lines().filter(|l| *l == "bbbbbbbbbbb").count() as i64,
        db::MAX_DOWNLOAD_ATTEMPTS
    );
    let snap = tracker.snapshot();
    assert!(
        snap.iter()
            .any(|p| p.yt_id == "bbbbbbbbbbb" && p.phase == Phase::Failed),
        "{snap:?}"
    );
    let p = db::try_get_playlist(&db, "p").unwrap().unwrap();
    assert_eq!(
        p.status, "ready",
        "no endless \"syncing\" because of one error"
    );

    // Retry: error cleared, back in the queue; this time it works.
    std::fs::remove_file(media.join("fail")).unwrap();
    assert!(retry_track(&ctx, "bbbbbbbbbbb").unwrap());
    wait_until(|| file_in(&db, "p", "bbbbbbbbbbb").file == "bbbbbbbbbbb.mp3").await;
    worker.abort();
    assert!(
        !retry_track(&ctx, "bbbbbbbbbbb").unwrap(),
        "nothing left to do"
    );
}

#[tokio::test]
async fn replace_sync_releases_files_no_longer_used() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    let worker = tokio::spawn(download_worker(ctx.clone()));
    wait_until(|| db::try_pending_downloads(&db).unwrap().is_empty()).await;
    let b = media.join("library/bbbbbbbbbbb.mp3");
    assert!(b.exists());

    // The source no longer contains B -> its file is released, A stays.
    std::fs::write(media.join("flat"), "aaaaaaaaaaa\tTitle A\t10\n").unwrap();
    sync(ctx, PlaylistId::parse("p").unwrap()).await;
    worker.abort();
    assert!(!b.exists());
    assert!(media.join("library/aaaaaaaaaaa.mp3").exists());
}

/// Titles for the fake listing, one line per id.
fn list_songs(media: &Path, ids: &[&str]) {
    let lines: String = ids.iter().map(|id| format!("{id}\tTitle\t10\n")).collect();
    std::fs::write(media.join("flat"), lines).unwrap();
}

fn ids_in(db: &Db, pl: &str) -> Vec<String> {
    let tracks = db::try_tracks_for(db, pl).unwrap();
    tracks.into_iter().map(|t| t.yt_id).collect()
}

/// Reading the source again removes what left the source, never a song added by hand; that one
/// keeps its file and its place behind the song it followed.
#[tokio::test]
async fn sync_keeps_songs_added_by_hand() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    let p = PlaylistId::parse("p").unwrap();
    sync(ctx.clone(), p.clone()).await;
    list_songs(media, &["hhhhhhhhhhh"]);
    let video = "https://www.youtube.com/watch?v=hhhhhhhhhhh";
    add_url(ctx.clone(), p.clone(), video.into()).await;
    let worker = tokio::spawn(download_worker(ctx.clone()));
    wait_until(|| db::try_pending_downloads(&db).unwrap().is_empty()).await;
    worker.abort();
    let order = ["aaaaaaaaaaa", "hhhhhhhhhhh", "bbbbbbbbbbb"].map(String::from);
    db::try_set_track_order(&db, "p", &order).unwrap();

    list_songs(media, &["ccccccccccc", "aaaaaaaaaaa"]);
    sync(ctx, p).await;
    assert_eq!(
        ids_in(&db, "p"),
        ["ccccccccccc", "aaaaaaaaaaa", "hhhhhhhhhhh"]
    );
    assert!(media.join("library/hhhhhhhhhhh.mp3").exists());
    assert!(!media.join("library/bbbbbbbbbbb.mp3").exists());
}

/// The limit is for adding: a song that slid behind it is still in the source and stays.
#[tokio::test]
async fn sync_keeps_a_song_that_slid_behind_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    db::try_kv_set(&db, "ambient_max_tracks", "2").unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    let p = PlaylistId::parse("p").unwrap();
    sync(ctx.clone(), p.clone()).await;
    let (a, b) = ("aaaaaaaaaaa", "bbbbbbbbbbb");
    list_songs(media, &["ccccccccccc", a, "ddddddddddd", b]);
    sync(ctx, p).await;
    assert_eq!(ids_in(&db, "p"), ["ccccccccccc", a, b]);
}

/// A listing that broke off removes nothing, but what it added belongs to the source: once that
/// drops the song, the next complete listing removes it.
#[tokio::test]
async fn songs_of_an_incomplete_listing_belong_to_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    let p = PlaylistId::parse("p").unwrap();
    std::fs::write(media.join("offline"), "").unwrap();
    sync(ctx.clone(), p.clone()).await;
    list_songs(media, &["aaaaaaaaaaa"]);
    sync(ctx.clone(), p.clone()).await;
    assert_eq!(ids_in(&db, "p"), ["aaaaaaaaaaa", "bbbbbbbbbbb"]);
    std::fs::remove_file(media.join("offline")).unwrap();
    sync(ctx, p).await;
    assert_eq!(ids_in(&db, "p"), ["aaaaaaaaaaa"]);
}

/// If a track is deleted WHILE it is being downloaded, the file stored afterwards must not stay
/// in the library as an orphan.
#[tokio::test]
async fn track_deleted_during_download_leaves_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    let job = db::try_pending_downloads(&db).unwrap().remove(0);
    // The user deletes the track after the worker has picked it up.
    db::try_delete_track(&db, "p", &job.yt_id).unwrap();
    let mut nb = HashMap::new();
    process_job(&ctx, &job, &mut nb).await.unwrap();
    assert!(
        !media
            .join("library")
            .join(format!("{}.mp3", job.yt_id))
            .exists(),
        "the unreferenced file was released"
    );
}

fn calls_of(media: &Path, yt: &str) -> usize {
    std::fs::read_to_string(media.join("calls"))
        .unwrap_or_default()
        .lines()
        .filter(|l| *l == yt)
        .count()
}

/// Bot check during a download: the gate closes, the WHOLE worker rests (the next track does
/// not start either), and the track loses no attempt.
#[tokio::test]
async fn bot_check_pauses_the_worker_without_counting_an_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    std::fs::write(media.join("bot"), "aaaaaaaaaaa\n").unwrap();
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    let worker = tokio::spawn(download_worker(ctx.clone()));
    wait_until(|| ctx.tools.gate().blocked_until_ms().is_some()).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(calls_of(media, "aaaaaaaaaaa"), 1, "no second attempt");
    assert_eq!(
        calls_of(media, "bbbbbbbbbbb"),
        0,
        "the worker rests completely"
    );
    let t = file_in(&db, "p", "aaaaaaaaaaa");
    assert!(
        t.dl_error.is_none(),
        "not a failed attempt: {:?}",
        t.dl_error
    );
    assert_eq!(db::try_pending_downloads(&db).unwrap().len(), 2);

    // Every waiting track states the reason.
    for id in ["aaaaaaaaaaa", "bbbbbbbbbbb"] {
        let p = ctx.progress.snapshot().into_iter().find(|p| p.yt_id == id);
        let e = p.and_then(|p| p.error).unwrap_or_default();
        assert!(e.contains("YouTube paused"), "{id}: {e}");
    }

    // Gate open again (e.g. a click on live TV worked): the worker carries on.
    std::fs::remove_file(media.join("bot")).unwrap();
    ctx.tools.gate().report_success();
    ctx.wake();
    wait_until(|| db::try_pending_downloads(&db).unwrap().is_empty()).await;
    worker.abort();
    assert_eq!(calls_of(media, "aaaaaaaaaaa"), 2);
    assert_eq!(calls_of(media, "bbbbbbbbbbb"), 1);
}

/// A permanently rejected video does not hold up the others: once the gate reopens, the next
/// track goes first.
#[tokio::test]
async fn rejected_video_does_not_block_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    std::fs::write(media.join("bot"), "aaaaaaaaaaa\n").unwrap();
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    let worker = tokio::spawn(download_worker(ctx.clone()));
    wait_until(|| ctx.tools.gate().blocked_until_ms().is_some()).await;
    // The block expires, `a` is still rejected.
    ctx.tools.gate().report_success();
    ctx.wake();
    wait_until(|| calls_of(media, "bbbbbbbbbbb") == 1).await;
    wait_until(|| db::try_pending_downloads(&db).unwrap().len() == 1).await;
    worker.abort();
    assert!(file_in(&db, "p", "aaaaaaaaaaa").dl_error.is_none());
}

/// Gate closed: no yt-dlp for listing or downloads, and a clear message.
#[tokio::test]
async fn blocked_starts_no_yt_dlp() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    ctx.tools.gate().trip_now();
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    let p = db::try_get_playlist(&db, "p").unwrap().unwrap();
    assert_eq!(p.status, "error");
    assert!(
        p.message
            .as_deref()
            .unwrap_or("")
            .contains("YouTube paused"),
        "{:?}",
        p.message
    );
    assert!(db::try_pending_downloads(&db).unwrap().is_empty());
    assert!(!media.join("calls").exists());
}

/// A song whose file is already there is playable at once, however long YouTube is paused, and it
/// does not wait behind one that has to be downloaded.
#[tokio::test]
async fn songs_in_the_library_do_not_wait_for_youtube() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    std::fs::create_dir_all(media.join("library")).unwrap();
    std::fs::write(media.join("library/bbbbbbbbbbb.mp3"), "audio-data").unwrap();
    ctx.tools.gate().trip_now();
    let worker = tokio::spawn(download_worker(ctx));
    wait_until(|| file_in(&db, "p", "bbbbbbbbbbb").file == "bbbbbbbbbbb.mp3").await;
    worker.abort();
    assert_eq!(file_in(&db, "p", "aaaaaaaaaaa").file, "");
    assert!(!media.join("calls").exists(), "nothing was downloaded");
}

/// Titles are asked for on the side: while that request hangs, a song that is added later and is in
/// the library already becomes playable all the same.
#[tokio::test]
async fn a_hanging_title_request_does_not_hold_up_the_library() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", "").unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    let asked = media.join("asked");
    let curl = format!("#!/bin/sh\ntouch '{}'\nexec sleep 60\n", asked.display());
    write_script(&media.join("no-curl"), &curl);
    std::fs::create_dir_all(media.join("library")).unwrap();
    let add = |id: &str| {
        std::fs::write(media.join(format!("library/{id}.mp3")), "audio-data").unwrap();
        db::try_upsert_track(&db, "p", id, None, "", 0, None).unwrap();
        ctx.wake();
    };
    add("aaaaaaaaaaa");
    let worker = tokio::spawn(download_worker(ctx.clone()));
    wait_until(|| asked.exists()).await;
    add("bbbbbbbbbbb");
    wait_until(|| !file_in(&db, "p", "bbbbbbbbbbb").file.is_empty()).await;
    worker.abort();
}

/// Syncing again changes nothing for songs that stay: the plan keeps its files, whether the
/// playlist itself or the favorites are playing, and a favorite that is gone leaves the plan.
#[tokio::test]
async fn sync_again_keeps_the_music_playing() {
    // The plan reads the library of the process, not that of the fake tools.
    let library = library::library_dir(&audio::media_dir());
    std::fs::create_dir_all(&library).unwrap();
    let ids = [
        format!("keep{}", std::process::id()),
        format!("gone{}", std::process::id()),
    ];
    let files = ids.clone().map(|id| library.join(format!("{id}.mp3")));
    files.iter().for_each(|f| std::fs::write(f, "mp3").unwrap());
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    for source in ["p", audio::FAVORITES_SOURCE] {
        let db = db::open_in_memory();
        db::try_insert_playlist(&db, "p", "P", URL).unwrap();
        let listed = ids.clone().map(|yt_id| db::PlaceholderTrack {
            yt_id,
            title: None,
            duration: None,
        });
        let origin = db::Origin::Source { complete: true };
        db::sync_playlist_tracks(&db, "p", origin, &listed).unwrap();
        for id in &ids {
            let file = format!("{id}.mp3");
            db::try_upsert_track(&db, "p", id, Some("T"), &file, 3, Some(9)).unwrap();
            db::try_set_track_favorite(&db, "p", id, true).unwrap();
        }
        db::kv_set(&db, db::AMBIENT_SOURCE, source);
        let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
        audio::rebuild_plan(&db, &ctx.plan);
        assert_eq!(ctx.plan.read().files, files, "{source}");
        let list = |ids: &[String]| {
            let lines = ids.iter().map(|id| format!("{id}\tT\t9\n"));
            std::fs::write(media.join("flat"), lines.collect::<String>()).unwrap();
        };
        list(&ids);
        sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
        assert_eq!(ctx.plan.read().files, files, "{source}: nothing changed");
        let p = db::try_get_playlist(&db, "p").unwrap().unwrap();
        assert_eq!((p.status.as_str(), p.ready_count), ("ready", 2));
        list(&ids[..1]);
        sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
        assert_eq!(ctx.plan.read().files, files[..1], "{source}: one is gone");
    }
    files.iter().for_each(|f| drop(std::fs::remove_file(f)));
}

/// The service ended while a playlist was waiting for its listing, or was being listed again.
#[test]
fn an_interrupted_listing_is_made_up_for_at_the_start() {
    let db = db::open_in_memory();
    for (id, url, status) in [
        ("fresh", URL, "new"),
        ("listing", URL, "syncing"),
        ("again", URL, "syncing"),
        ("by-hand", "", "new"),
        // Waited for the listing of the first song added to it.
        ("by-hand-interrupted", "", "syncing"),
        ("empty", URL, "error"),
    ] {
        db::try_insert_playlist(&db, id, id, url).unwrap();
        db::try_set_status(&db, id, status, None).unwrap();
    }
    db::try_upsert_track(&db, "again", "a", None, "a.mp3", 3, None).unwrap();
    let waiting = never_synced(&db).unwrap();
    let waiting: Vec<_> = waiting.iter().map(PlaylistId::as_str).collect();
    assert_eq!(waiting, ["fresh", "listing"]);
    let status = |id: &str| db::try_get_playlist(&db, id).unwrap().unwrap().status;
    assert_eq!(status("again"), "ready", "it has its songs");
    assert_eq!(status("by-hand"), "new");
    assert_eq!(status("by-hand-interrupted"), "ready", "nothing is loading");
}

/// Two downloads are at least the minimum gap apart.
#[tokio::test]
async fn downloads_keep_the_minimum_gap() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let gap = Duration::from_millis(1200);
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new())).with_download_gap(gap);
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    let t0 = std::time::SystemTime::now();
    let worker = tokio::spawn(download_worker(ctx));
    wait_until(|| db::try_pending_downloads(&db).unwrap().is_empty()).await;
    worker.abort();
    let times: Vec<u128> = std::fs::read_to_string(media.join("times"))
        .unwrap()
        .lines()
        .map(|l| l.trim().parse().unwrap())
        .collect();
    assert_eq!(times.len(), 2);
    // Measured from before the worker exists, which is before the first start. The time the
    // first yt-dlp notes is too late by however long it took to get going, so the distance
    // between the two notes can be shorter than the gap that was kept.
    let t0 = t0.duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let d = Duration::from_nanos((times[1] - t0) as u64);
    assert!(d >= gap - Duration::from_millis(50), "{d:?}");
}

/// Without internet: no attempt counts, and afterwards it carries on.
#[tokio::test]
async fn nothing_fails_for_good_without_internet() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    std::fs::write(media.join("offline"), "").unwrap();
    let job = db::try_pending_downloads(&db).unwrap().remove(0);
    let mut nb = HashMap::new();
    for _ in 0..5 {
        let next = process_job(&ctx, &job, &mut nb).await.unwrap();
        assert_eq!(next, super::worker::Job::Offline);
    }
    std::fs::remove_file(media.join("offline")).unwrap();
    process_job(&ctx, &job, &mut nb).await.unwrap();
    assert!(!file_in(&db, "p", &job.yt_id).file.is_empty());
}

/// If listing is cut short, the sync deletes nothing.
#[tokio::test]
async fn incomplete_list_deletes_no_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    let url = "https://www.youtube.com/watch?v=aaaaaaaaaaa&list=PLx";
    db::try_insert_playlist(&db, "p", "P", url).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    let id = PlaylistId::parse("p").unwrap();
    sync(ctx.clone(), id.clone()).await;
    let n = db::try_pending_downloads(&db).unwrap().len();
    assert!(n >= 2);
    std::fs::write(media.join("offline"), "").unwrap();
    for flat in ["", "aaaaaaaaaaa\tTitle A\t10\n"] {
        std::fs::write(media.join("flat"), flat).unwrap();
        sync(ctx.clone(), id.clone()).await;
        assert_eq!(db::try_pending_downloads(&db).unwrap().len(), n, "{flat:?}");
    }
}

/// While the worker recovers from a database error, a sync may list its playlist.
#[tokio::test]
async fn database_error_does_not_keep_the_permit() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path();
    let db = db::open_in_memory();
    db::try_insert_playlist(&db, "p", "P", URL).unwrap();
    let ctx = ctx_for(&db, media, Arc::new(DownloadTracker::new()));
    sync(ctx.clone(), PlaylistId::parse("p").unwrap()).await;
    db.lock()
        .execute_batch(
            "CREATE TRIGGER broken BEFORE UPDATE ON tracks BEGIN SELECT RAISE(ABORT, 'full'); END",
        )
        .unwrap();
    let gate = ctx.gate;
    let worker = tokio::spawn(download_worker(ctx));
    wait_until(|| media.join("library/aaaaaaaaaaa.mp3").exists()).await;
    let free = tokio::time::timeout(Duration::from_secs(5), gate.acquire()).await;
    assert!(free.is_ok(), "the worker sleeps with the permit");
    worker.abort();
}
