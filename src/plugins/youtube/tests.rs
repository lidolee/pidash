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
