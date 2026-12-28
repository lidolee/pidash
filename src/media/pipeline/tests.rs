//! Supervisor tests with a fake yt-dlp and a fake ffmpeg (same pattern as `downloader.rs`).

use std::time::Instant;

use super::running::{after_exit, After};
use super::supervisor::{resolve_retry_delay, RESOLVE_RETRIES};
use super::*;
use crate::test_support::write_script;
use crate::tools::ytgate::error_kind;

#[test]
fn clean_end_only_for_a_normal_video() {
    assert_eq!(after_exit(true, false), After::Ended);
    assert_eq!(
        after_exit(false, false),
        After::Retry,
        "error exit: continue with backoff"
    );
    assert_eq!(
        after_exit(true, true),
        After::Retry,
        "live never ends regularly"
    );
    assert_eq!(after_exit(false, true), After::Retry);
}

/// Fake tools in `<root>/bin`, controlled by files in `<root>/ctl`:
/// - yt-dlp: counts calls (`ctl/ytcalls`, one line per call with the time in ns), returns JSON
///   with a video and an audio URL; expiry time from `ctl/expire` (otherwise none). The first
///   `ctl/ytfail` calls fail.
/// - ffmpeg: writes its PID to `ctl/pids`, creates `live.m3u8` + a segment in the target
///   directory, prints "Opening" lines with `ctl/sqv`/`ctl/sqa` and streams PCM to stdout;
///   `ctl/mode`: `run` (default), `exit` (aborts after 0.2 s) or `silent` (no PCM, hangs).
fn fake(root: &Path) -> Tools {
    let bin = root.join("bin");
    let ctl = root.join("ctl");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&ctl).unwrap();
    let c = ctl.display();
    let ytdlp = bin.join("yt-dlp");
    write_script(
        &ytdlp,
        &format!(
            r#"#!/bin/sh
date +%s%N >> '{c}/ytcalls'
[ -f '{c}/ytsleep' ] && sleep "$(cat '{c}/ytsleep')"
if [ -f '{c}/ytfail' ] && [ "$(wc -l < '{c}/ytcalls')" -le "$(cat '{c}/ytfail')" ]; then echo "ERROR: [youtube] gCNeDWCI0vo: Sign in to confirm you're not a bot." >&2; exit 1; fi
exp=""; [ -f '{c}/expire' ] && exp="/expire/$(cat '{c}/expire')"
live=true; [ -f '{c}/live' ] && live=$(cat '{c}/live')
printf '{{"id":"gCNeDWCI0vo","is_live":'"$live"',"requested_formats":[{{"format_id":"270","url":"https://v.test/itag/270%s/v.m3u8","vcodec":"avc1.640028","acodec":"none","height":1080}},{{"format_id":"234","url":"https://a.test/itag/234%s/a.m3u8","vcodec":"none","acodec":"mp4a.40.2"}}]}}\n' "$exp" "$exp"
"#
        ),
    );
    let ffmpeg = bin.join("ffmpeg");
    write_script(
        &ffmpeg,
        &format!(
            r#"#!/bin/sh
echo $$ >> '{c}/pids'
echo "$*" >> '{c}/args'
pl=""
for a in "$@"; do case "$a" in *live.m3u8) pl="$a" ;; esac; done
# Not a pipeline call (e.g. a preview image from the stream): write nothing.
[ -z "$pl" ] && exit 1
d=$(dirname "$pl")
if [ ! -f '{c}/nosegment' ] || [ "$(wc -l < '{c}/pids')" -gt 2 ]; then
printf '#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:5.000000,\n#EXT-X-PROGRAM-DATE-TIME:2026-11-17T00:04:06.541+0100\nseg000000.ts\n' > "$pl"
printf 'ts' > "$d/seg000000.ts"
fi
sqv=7; sqa=7
[ -f '{c}/sqv' ] && sqv=$(cat '{c}/sqv'); [ -f '{c}/sqa' ] && sqa=$(cat '{c}/sqa')
echo "[hls @ 0x1] Opening 'https://v.test/itag/270/sq/$sqv/x' for reading" >&2
echo "[hls @ 0x2] Opening 'https://a.test/itag/234/sq/$sqa/x' for reading" >&2
mode=run; [ -f '{c}/mode' ] && mode=$(cat '{c}/mode')
case "$mode" in
  exit) sleep 0.2; exit 1 ;;
  end) head -c 65536 /dev/zero; sleep 0.2; exit 0 ;;
  vodblock) head -c 8388608 /dev/zero; exit 0 ;;
  vodfail) head -c 327680 /dev/zero; sleep 0.1; exit 1 ;;
  silent) exec sleep 30 ;;
esac
while :; do head -c 32768 /dev/zero || exit 0; sleep 0.05; done
"#
        ),
    );
    // The real curl: the stations of these tests are served from this machine.
    Tools::for_test_with(ytdlp, bin, "curl".into())
}

/// For `ctl/ytfail`: every call fails.
const ALWAYS: &str = "999";

fn timing() -> Timing {
    Timing {
        poll: Duration::from_millis(20),
        backoff_min: Duration::from_millis(50),
        backoff_max: Duration::from_millis(200),
        // From the point of view of the other tests: never reached.
        stable: Duration::from_secs(60),
        slow_retry: Duration::from_secs(60),
        stall: Duration::from_millis(600),
        picture_stall: Duration::from_secs(60),
        refresh_margin_secs: 1,
        finish_timeout: Duration::from_secs(5),
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    live: Arc<Pipeline>,
    want: Arc<Mutex<Option<Want>>>,
    ended: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Fixture {
    fn start() -> Self {
        Self::start_with(false)
    }
    /// `engine`: PCM goes to the feed (as in the audio build) instead of being discarded.
    fn start_with(engine: bool) -> Self {
        Self::start_timed(engine, timing())
    }
    fn start_timed(engine: bool, timing: Timing) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let live = Arc::new(Pipeline::new(
            Arc::new(Feed::new()),
            root.join("hls"),
            fake(&root),
            engine,
            timing,
        ));
        let want: Arc<Mutex<Option<Want>>> = Arc::new(Mutex::new(None));
        let w = want.clone();
        let ended: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (w2, e2) = (want.clone(), ended.clone());
        // Like main: end of a video = POST /livetv/stop (source gone -> want() = None).
        let on_ended = move |id: &str| {
            e2.lock().push(id.to_string());
            *w2.lock() = None;
        };
        let task = tokio::spawn(live.clone().run(move || w.lock().clone(), on_ended));
        Fixture {
            _tmp: tmp,
            root,
            live,
            want,
            ended,
            task,
        }
    }
    fn ctl(&self, name: &str, v: &str) {
        std::fs::write(self.root.join("ctl").join(name), v).unwrap();
    }
    fn count(&self, name: &str) -> usize {
        std::fs::read_to_string(self.root.join("ctl").join(name))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }
    fn pids(&self) -> Vec<u32> {
        std::fs::read_to_string(self.root.join("ctl/pids"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect()
    }
    fn play(&self) {
        *self.want.lock() = Some(Want {
            id: "gCNeDWCI0vo".into(),
            url: "https://www.youtube.com/watch?v=gCNeDWCI0vo".into(),
            direct: false,
        });
    }
    /// Click on play (like `api_play`): set the source and report the click.
    fn click(&self) {
        self.play();
        self.live.user_click("gCNeDWCI0vo");
    }
    fn gate(&self) -> Arc<crate::tools::ytgate::YtGate> {
        self.live.tools().gate().clone()
    }
    /// Waits for "no automatic attempt left" and checks that nothing is called after that.
    async fn wait_halted(&self) -> Status {
        wait_until("waiting for a click", || {
            self.live.status().is_some_and(|s| s.halted)
        })
        .await;
        let n = self.count("ytcalls");
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(self.count("ytcalls"), n, "no yt-dlp after the halt");
        let s = self.live.status().unwrap();
        assert!(s.halted);
        assert!(s.retry_at_ms.is_none(), "no attempt planned");
        assert!(s.last_error.is_some());
        s
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn alive(pid: u32) -> bool {
    // A zombie counts as dead: /proc/<pid>/stat field 3 == 'Z'.
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => s.rsplit(')').next().map(|r| r.trim_start().chars().next()) != Some(Some('Z')),
        Err(_) => false,
    }
}

fn zombie_or_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

async fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !cond() {
        assert!(t0.elapsed() < Duration::from_secs(10), "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn play_starts_the_pipeline_with_hls_height_and_p0() {
    let f = Fixture::start();
    assert!(f.live.status().is_none());
    f.play();
    wait_until("ready", || f.live.status().is_some_and(|s| s.ready)).await;
    let s = f.live.status().unwrap();
    assert_eq!(s.id, "gCNeDWCI0vo");
    assert_eq!(s.height, Some(1080));
    assert_eq!(s.video_format, "270");
    assert!(s.is_live);
    // P0 = PDT of segment 0 (media sequence 0).
    assert_eq!(s.p0_ms, Some(1_794_870_246_541));
    assert!(f.root.join("hls").join(PLAYLIST).is_file());
    assert_eq!(f.count("ytcalls"), 1);
}

#[tokio::test]
async fn cleanup_removes_temp_leftovers_but_nothing_foreign() {
    let f = Fixture::start();
    let d = f.root.join("hls");
    std::fs::create_dir_all(&d).unwrap();
    for n in ["live.m3u8.tmp", "seg000003.ts.tmp", "note.txt"] {
        std::fs::write(d.join(n), "x").unwrap();
    }
    f.live.clean_dir();
    assert!(!d.join("live.m3u8.tmp").exists());
    assert!(!d.join("seg000003.ts.tmp").exists());
    assert!(d.join("note.txt").exists(), "foreign file stays");
}

/// Switched during the resolution: the discarded start cleans up (no HLS leftovers, no open
/// audio generation).
#[tokio::test]
async fn discarded_start_cleans_up_directory_and_tap() {
    let f = Fixture::start_with(true);
    f.ctl("ytsleep", "0.4");
    f.play();
    wait_until("yt-dlp is running", || f.count("ytcalls") >= 1).await;
    *f.want.lock() = None;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(
        !f.root.join("hls").join(PLAYLIST).exists(),
        "HLS leftovers of the discarded start"
    );
    assert!(f.live.feed().take().is_none(), "no open audio generation");
    assert!(f.live.status().is_none());
}

#[tokio::test]
async fn stop_ends_ffmpeg_without_a_zombie_and_cleans_up() {
    let f = Fixture::start();
    f.play();
    wait_until("ready", || f.live.status().is_some_and(|s| s.ready)).await;
    let pid = f.pids()[0];
    assert!(alive(pid));
    *f.want.lock() = None;
    wait_until("stopped", || f.live.status().is_none()).await;
    wait_until("process reaped", || !zombie_or_alive(pid)).await;
    assert!(
        !f.root.join("hls").join(PLAYLIST).exists(),
        "HLS directory emptied"
    );
}

/// The pipeline dies: exactly ONE automatic re-resolution, then the error state until the next
/// click; the click grants another attempt (+ one in reserve).
#[tokio::test]
async fn abort_is_resolved_again_with_backoff() {
    let f = Fixture::start();
    f.ctl("mode", "exit");
    f.play();
    let s = f.wait_halted().await;
    assert_eq!(f.count("ytcalls"), 2, "one attempt + one re-resolution");
    assert_eq!(s.restarts, 2);
    // Every aborted pipeline has been reaped (no zombies).
    for p in f.pids() {
        wait_until("process gone", || !zombie_or_alive(p)).await;
    }
    // Click on the same, already active source: a fresh attempt.
    f.click();
    wait_until("new attempt", || f.count("ytcalls") >= 3).await;
    f.wait_halted().await;
    assert_eq!(f.count("ytcalls"), 4);
}

/// 2 s until the re-resolution; a failed resolution is retried after 2, 4, 8, 16 s.
#[test]
fn waits_2_4_8_16_s() {
    let t = Timing::default();
    assert_eq!(t.backoff_min, Duration::from_secs(2));
    assert!(t.backoff_max >= t.backoff_min);
    let d: Vec<u64> = (1..=RESOLVE_RETRIES)
        .map(|n| resolve_retry_delay(t.backoff_min, n).as_secs())
        .collect();
    assert_eq!(d, vec![2, 4, 8, 16]);
}

#[tokio::test]
async fn urls_are_resolved_again_before_they_expire() {
    let f = Fixture::start();
    // The URLs expire in 3 s, margin 1 s -> resolve again after ≤ 2 s although ffmpeg is still
    // running. The second resolution returns URLs with a long validity.
    f.ctl("expire", &(chrono::Utc::now().timestamp() + 3).to_string());
    f.play();
    wait_until("first pipeline", || !f.pids().is_empty()).await;
    let first = f.pids()[0];
    f.ctl(
        "expire",
        &(chrono::Utc::now().timestamp() + 3600).to_string(),
    );
    wait_until("resolved again", || f.count("ytcalls") >= 2).await;
    wait_until("old pipeline ended", || !zombie_or_alive(first)).await;
    wait_until("new one is running", || {
        f.pids().len() >= 2 && alive(*f.pids().last().unwrap())
    })
    .await;
}

#[tokio::test]
async fn nearly_expired_urls_restart_with_backoff_instead_of_looping() {
    let f = Fixture::start();
    // yt-dlp returns URLs whose re-resolution time has already passed.
    f.ctl("expire", &(chrono::Utc::now().timestamp() - 10).to_string());
    f.play();
    // Pipelines that ran only briefly count as failed: one re-resolution, then a halt instead
    // of a loop.
    f.wait_halted().await;
    assert_eq!(f.count("ytcalls"), 2);
}

/// Normal video (is_live=false): end = stop (idle), no loop.
#[tokio::test]
async fn normal_video_ends_with_stop_instead_of_resolving_again() {
    let f = Fixture::start();
    f.ctl("live", "false");
    f.ctl("mode", "end");
    f.play();
    wait_until("end of the video reported", || !f.ended.lock().is_empty()).await;
    wait_until("status empty", || f.live.status().is_none()).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(f.count("ytcalls"), 1, "exactly one resolution");
    assert_eq!(*f.ended.lock(), vec!["gCNeDWCI0vo".to_string()]);
    assert!(f.live.status().is_none());
    let pid = f.pids()[0];
    assert!(!zombie_or_alive(pid), "ffmpeg reaped");
}

/// Normal video, engine paused (audio held, nothing taken): ffmpeg is blocked on the full
/// channel. That is NOT a stall and NOT the end of the video, no matter how long it lasts (here
/// 3 times the stall limit).
#[tokio::test]
async fn paused_video_is_neither_a_stall_nor_the_end() {
    let f = Fixture::start_with(true);
    f.ctl("live", "false");
    f.ctl("mode", "vodblock");
    f.play();
    wait_until("pipeline is running", || !f.pids().is_empty()).await;
    wait_until("channel ready", || {
        f.live.status().is_some_and(|s| s.generation > 0)
    })
    .await;
    // The engine takes the channel and holds the audio (pause).
    let (gen, _rx) = f.live.feed().take().expect("channel");
    f.live.feed().set_held(gen, true);
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert_eq!(f.count("ytcalls"), 1, "no restart while paused");
    assert!(
        f.ended.lock().is_empty(),
        "a pause is not the end of the video"
    );
    assert!(alive(f.pids()[0]), "ffmpeg waits on the full channel");
}

/// End of a video with the engine: stop only once the engine has played the channel (~8 s of
/// audio) empty, otherwise the last seconds are missing.
#[tokio::test]
async fn end_of_video_waits_until_the_channel_has_been_played() {
    let f = Fixture::start_with(true);
    f.ctl("live", "false");
    f.ctl("mode", "end");
    f.play();
    wait_until("channel ready", || {
        f.live.status().is_some_and(|s| s.generation > 0)
    })
    .await;
    let (gen, rx) = f.live.feed().take().expect("channel");
    // ffmpeg is done (exit 0), but the engine is still playing.
    wait_until("ffmpeg exited", || {
        !f.pids().is_empty() && !zombie_or_alive(f.pids()[0])
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        f.ended.lock().is_empty(),
        "end reported although there is still audio in the channel"
    );
    assert!(
        f.root.join("hls").join(PLAYLIST).exists(),
        "video visible until the very end"
    );
    // The engine plays everything and reports it.
    while rx.try_recv().is_ok() {}
    f.live.feed().mark_drained(gen);
    wait_until("end reported", || !f.ended.lock().is_empty()).await;
    wait_until("cleaned up", || !f.root.join("hls").join(PLAYLIST).exists()).await;
    assert_eq!(f.count("ytcalls"), 1);
}

/// A normal video aborts: the restart continues at the position played so far (`-ss` before
/// both inputs) instead of starting at 0.
#[tokio::test]
async fn normal_video_continues_at_its_position_after_an_abort() {
    let f = Fixture::start();
    f.ctl("live", "false");
    f.ctl("mode", "vodfail");
    f.play();
    wait_until("second start", || f.count("args") >= 2).await;
    let args = std::fs::read_to_string(f.root.join("ctl/args")).unwrap();
    let lines: Vec<&str> = args.lines().collect();
    assert!(!lines[0].contains("-ss "), "first start at 0: {}", lines[0]);
    // 10 chunks of 4096 frames read = 40960/48000 s.
    assert_eq!(
        lines[1].matches("-ss 0.853 -rw_timeout").count(),
        2,
        "{}",
        lines[1]
    );
    if lines.len() >= 3 {
        assert!(
            lines[2].contains("-ss 1.707 "),
            "position keeps growing: {}",
            lines[2]
        );
    }
}

/// A live stream whose ffmpeg exits cleanly is still resolved again.
#[tokio::test]
async fn live_stream_with_exit_0_is_resolved_again() {
    let f = Fixture::start();
    f.ctl("mode", "end");
    f.play();
    wait_until("resolved again", || f.count("ytcalls") >= 2).await;
    assert!(f.ended.lock().is_empty());
}

#[tokio::test]
async fn hanging_pipeline_without_pcm_is_restarted() {
    let f = Fixture::start();
    f.ctl("mode", "silent");
    f.play();
    wait_until("restart after a stall", || f.count("ytcalls") >= 2).await;
    let first = f.pids()[0];
    wait_until("hanging process ended", || !zombie_or_alive(first)).await;
}

#[tokio::test]
async fn misaligned_start_segments_force_a_restart() {
    let f = Fixture::start();
    f.ctl("sqa", "8");
    f.play();
    f.wait_halted().await;
    assert_eq!(
        f.count("ytcalls"),
        2,
        "one restart because of the A/V offset"
    );
    f.ctl("sqa", "7");
    f.click();
    wait_until("stable afterwards", || {
        f.live.status().is_some_and(|s| s.ready)
    })
    .await;
}

#[tokio::test]
async fn switching_to_another_id_starts_anew() {
    let f = Fixture::start();
    f.play();
    wait_until("ready", || f.live.status().is_some_and(|s| s.ready)).await;
    let first = f.pids()[0];
    *f.want.lock() = Some(Want {
        id: "aaaaaaaaaaa".into(),
        url: "https://www.youtube.com/watch?v=aaaaaaaaaaa".into(),
        direct: false,
    });
    wait_until("different source", || {
        f.live.status().is_some_and(|s| s.id == "aaaaaaaaaaa")
    })
    .await;
    wait_until("old process gone", || !zombie_or_alive(first)).await;
}

/// A station with its own stream: starts without yt-dlp, and a failure at the broadcaster is
/// retried like any other.
#[tokio::test]
async fn station_starts_directly_without_yt_dlp() {
    use axum::{http::StatusCode, routing::get, Router};
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = calls.clone();
    let app = Router::new().route(
        "/m.m3u8",
        get(move || async move {
            // The first request fails.
            if c.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                return Err(StatusCode::BAD_GATEWAY);
            }
            Ok("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=5,CODECS=\"avc1.64,mp4a.40.2\",RESOLUTION=1920x1080\n01.m3u8\n")
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await });
    let f = Fixture::start();
    *f.want.lock() = Some(Want {
        id: "tv-example".into(),
        url: format!("http://{addr}/m.m3u8"),
        direct: true,
    });
    wait_until("ready", || f.live.status().is_some_and(|s| s.ready)).await;
    let s = f.live.status().unwrap();
    assert_eq!((s.height, s.is_live, s.cached), (Some(1080), true, true));
    assert_eq!(f.count("ytcalls"), 0, "no yt-dlp");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let args = std::fs::read_to_string(f.root.join("ctl/args")).unwrap();
    assert!(
        args.contains(&format!("-i http://{addr}/01.m3u8 ")),
        "{args}"
    );
    assert!(
        args.contains("-map 0:a:0 -af aresample=first_pts=0 "),
        "{args}"
    );
}

/// Switching back to a source that has already been resolved starts without yt-dlp (on the Pi
/// the resolution takes ~2.5 s before the pipeline starts).
#[tokio::test]
async fn playing_again_uses_the_stored_resolution() {
    let f = Fixture::start();
    f.play();
    wait_until("ready", || f.live.status().is_some_and(|s| s.ready)).await;
    *f.want.lock() = None;
    wait_until("stopped", || f.live.status().is_none()).await;
    f.play();
    wait_until("ready again", || f.live.status().is_some_and(|s| s.ready)).await;
    assert_eq!(f.count("ytcalls"), 1, "second start from the cache");
    assert_eq!(f.pids().len(), 2, "but a new pipeline");
}

/// If a pipeline with stored URLs fails, they are dropped and resolved again, without a backoff
/// before the first fresh attempt.
#[tokio::test]
async fn failed_stored_urls_are_resolved_again_immediately() {
    let f = Fixture::start();
    f.play();
    wait_until("ready", || f.live.status().is_some_and(|s| s.ready)).await;
    *f.want.lock() = None;
    wait_until("stopped", || f.live.status().is_none()).await;
    // The stored URLs are "dead": ffmpeg delivers neither audio nor a segment.
    f.ctl("mode", "silent");
    f.ctl("nosegment", "1");
    f.play();
    wait_until("resolved again", || f.count("ytcalls") >= 2).await;
    let s = f.live.status().unwrap();
    assert!(s.restarts >= 1);
}

impl Fixture {
    /// Times of the yt-dlp calls (ns).
    fn call_times(&self) -> Vec<u128> {
        std::fs::read_to_string(self.root.join("ctl/ytcalls"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect()
    }
}

/// Bot check while resolving: retries after 2, 4, 8, 16 s (here 50, 100, 200, 400 ms), so five
/// attempts, then the error state until a click.
#[tokio::test]
async fn failed_resolution_is_retried_after_2_4_8_16_then_halts() {
    let f = Fixture::start();
    f.ctl("ytfail", ALWAYS);
    f.play();
    let s = f.wait_halted().await;
    assert_eq!(
        f.count("ytcalls"),
        1 + RESOLVE_RETRIES as usize,
        "one attempt + four retries"
    );
    assert!(!s.ready);
    assert!(
        s.last_error.as_deref().unwrap().contains("not a bot"),
        "{:?}",
        s.last_error
    );
    // The gaps grow 50, 100, 200, 400 ms (backoff_min · 1, 2, 4, 8).
    let t = f.call_times();
    for (k, w) in t.windows(2).enumerate() {
        let gap_ms = (w[1] - w[0]) / 1_000_000;
        let want = 50u128 << k;
        assert!(gap_ms + 5 >= want, "gap {k}: {gap_ms} ms < {want} ms");
    }
}

/// PiDash never gives up on a selected source: after the fast attempts it continues silently
/// and starts without a click as soon as it can.
#[tokio::test]
async fn silent_attempts_continue_after_the_fast_ones() {
    let f = Fixture::start_timed(
        false,
        Timing {
            slow_retry: Duration::from_millis(900),
            ..timing()
        },
    );
    f.ctl("ytfail", ALWAYS);
    f.play();
    wait_until("fast series used up", || {
        f.live.status().is_some_and(|s| s.halted)
    })
    .await;
    let s = f.live.status().unwrap();
    assert_eq!(s.retry_at_ms, None, "the UI does not announce a start");
    let n = 1 + RESOLVE_RETRIES as usize;
    assert_eq!(f.count("ytcalls"), n);
    wait_until("silent attempt", || f.count("ytcalls") > n).await;
    std::fs::remove_file(f.root.join("ctl/ytfail")).unwrap();
    wait_until("running without a click", || {
        f.live.status().is_some_and(|s| s.ready)
    })
    .await;
    assert!(!f.live.status().unwrap().halted);
    let t = f.call_times();
    assert!((t[n] - t[n - 1]) / 1_000_000 >= 895, "slow interval");
}

/// While the owner calls it urgent, the silent attempts follow sooner, also in a wait that has
/// already begun; afterwards the slow interval is back.
#[tokio::test]
async fn silent_attempts_follow_sooner_while_it_is_urgent() {
    let f = Fixture::start();
    f.ctl("ytfail", ALWAYS);
    f.play();
    f.wait_halted().await;
    let n = f.count("ytcalls");
    f.live.retry_within(Some(Duration::from_millis(300)));
    wait_until("sooner", || f.count("ytcalls") >= n + 3).await;
    let t = f.call_times();
    for w in t[n..].windows(2) {
        assert!((w[1] - w[0]) / 1_000_000 >= 295, "not without a pause");
    }
    assert!(f.live.status().unwrap().halted, "still silent");
    f.live.retry_within(None);
    // An attempt may just have begun.
    tokio::time::sleep(Duration::from_millis(200)).await;
    f.wait_halted().await;
}

/// Urgent never means later than usual.
#[test]
fn urgent_only_shortens_the_slow_interval() {
    let tools = Tools::default();
    let p = Pipeline::new(
        Arc::new(Feed::new()),
        PathBuf::new(),
        tools,
        false,
        timing(),
    );
    let slow = timing().slow_retry;
    assert_eq!(p.slow_retry(), slow);
    p.retry_within(Some(slow / 2));
    assert_eq!(p.slow_retry(), slow / 2);
    p.retry_within(Some(slow * 2));
    assert_eq!(p.slow_retry(), slow);
    p.retry_within(None);
    assert_eq!(p.slow_retry(), slow);
}

/// A station that ran stably restarts immediately after EVERY abort, not only after the first
/// one since the click.
#[tokio::test]
async fn fast_restart_is_available_again_after_a_stable_run() {
    let f = Fixture::start_timed(
        false,
        Timing {
            stable: Duration::from_millis(150),
            ..timing()
        },
    );
    f.play();
    for n in 1..=3 {
        wait_until("pipeline is running", || {
            f.pids().len() == n && f.live.status().is_some_and(|s| s.ready)
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!f.live.status().unwrap().halted, "abort {n}");
        let pid = *f.pids().last().unwrap();
        std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .unwrap();
    }
    wait_until("fourth pipeline", || f.pids().len() == 4).await;
}

/// A bot check in live TV blocks nothing: downloads stay open, another station starts
/// immediately.
#[tokio::test]
async fn bot_check_in_live_tv_blocks_neither_downloads_nor_other_stations() {
    let f = Fixture::start();
    f.ctl("ytfail", ALWAYS);
    f.play();
    f.wait_halted().await;
    assert_eq!(f.gate().blocked_until_ms(), None, "no block");
    assert_eq!(
        f.gate().closed(crate::tools::ytgate::Purpose::Other),
        None,
        "downloads open"
    );
    std::fs::remove_file(f.root.join("ctl/ytfail")).unwrap();
    *f.want.lock() = Some(Want {
        id: "aaaaaaaaaaa".into(),
        url: "https://www.youtube.com/watch?v=aaaaaaaaaaa".into(),
        direct: false,
    });
    wait_until("other station is running", || {
        f.live
            .status()
            .is_some_and(|s| s.id == "aaaaaaaaaaa" && s.ready)
    })
    .await;
}

/// A block caused by downloads does not apply to live TV (neither to a click nor to a retry).
#[tokio::test]
async fn download_block_does_not_apply_to_live_tv() {
    let f = Fixture::start();
    f.gate().trip_now();
    f.play();
    wait_until("ready", || f.live.status().is_some_and(|s| s.ready)).await;
    assert_eq!(f.count("ytcalls"), 1);
    assert_eq!(f.gate().blocked_until_ms(), None, "success lifts it");
}

/// After the halt, a click on the same station starts a fresh series; if it works, everything
/// is reset.
#[tokio::test]
async fn click_starts_a_new_series_of_attempts() {
    let f = Fixture::start();
    let n = 1 + RESOLVE_RETRIES as usize;
    f.ctl("ytfail", ALWAYS);
    f.click();
    f.wait_halted().await;
    assert_eq!(f.count("ytcalls"), n);
    f.click();
    wait_until("new series", || f.count("ytcalls") > n).await;
    f.wait_halted().await;
    assert_eq!(f.count("ytcalls"), 2 * n, "five attempts again");
    std::fs::remove_file(f.root.join("ctl/ytfail")).unwrap();
    f.click();
    wait_until("ready", || f.live.status().is_some_and(|s| s.ready)).await;
    let s = f.live.status().unwrap();
    assert!(!s.halted && s.last_error.is_none() && s.retry_at_ms.is_none());
}

/// A success within the series resets it: the second attempt works.
#[tokio::test]
async fn success_within_the_series_starts_playback() {
    let f = Fixture::start();
    f.ctl("ytfail", "1");
    f.play();
    wait_until("ready", || f.live.status().is_some_and(|s| s.ready)).await;
    assert_eq!(f.count("ytcalls"), 2);
    assert_eq!(f.live.status().unwrap().restarts, 1);
}

/// Live TV cap (40 per hour): only catches an endless loop; after that no process starts any
/// more.
#[tokio::test]
async fn cap_limits_live_tv_resolutions() {
    let f = Fixture::start();
    let cap = crate::tools::ytgate::MAX_PER_HOUR;
    for _ in 0..cap - 1 {
        f.gate()
            .admit(crate::tools::ytgate::Purpose::LiveTv)
            .unwrap();
    }
    f.ctl("ytfail", ALWAYS);
    f.click();
    let s = f.wait_halted().await;
    assert_eq!(f.count("ytcalls"), 1, "only one call left");
    assert_eq!(
        error_kind(s.last_error.as_deref().unwrap()),
        Some("rate_limited")
    );
}

/// From a YouTube video that is still loading to a station: the station does not wait for
/// yt-dlp, and the video never comes back afterwards.
#[tokio::test]
async fn switching_while_youtube_loads_starts_the_station_immediately() {
    let app = axum::Router::new().route(
        "/m.m3u8",
        axum::routing::get(|| async {
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=5,CODECS=\"avc1.64,mp4a.40.2\",RESOLUTION=1920x1080\n01.m3u8\n"
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await });
    let f = Fixture::start();
    f.ctl("ytsleep", "4");
    f.click();
    wait_until("yt-dlp is running", || f.count("ytcalls") == 1).await;
    let t0 = std::time::Instant::now();
    *f.want.lock() = Some(Want {
        id: "tv-example".into(),
        url: format!("http://{addr}/m.m3u8"),
        direct: true,
    });
    f.live.user_click("tv-example");
    let on_air = || {
        f.live
            .status()
            .is_some_and(|s| s.ready && s.id == "tv-example")
    };
    wait_until("station ready", on_air).await;
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    // Longer than yt-dlp would have taken.
    while t0.elapsed() < Duration::from_millis(4500) {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(on_air(), "{:?}", f.live.status());
    }
    assert_eq!((f.count("ytcalls"), f.count("pids")), (1, 1));
}

/// Picture and sound often come from separate streams: if only the picture breaks off, the
/// sound continues and ffmpeg does not exit.
#[tokio::test]
async fn frozen_picture_with_running_sound_restarts() {
    let f = Fixture::start_timed(
        false,
        Timing {
            picture_stall: Duration::from_millis(400),
            ..timing()
        },
    );
    f.play();
    wait_until("restarted", || f.count("pids") >= 2).await;
}

/// After an abort the new pipeline is loading first: not an error, otherwise the wall display
/// shows the prayer times in between.
#[tokio::test]
async fn restart_after_an_abort_is_loading_not_an_error() {
    let f = Fixture::start();
    f.ctl("nosegment", "1");
    f.ctl("mode", "exit");
    f.play();
    wait_until("aborted", || {
        f.live.status().is_some_and(|s| s.last_error.is_some())
    })
    .await;
    f.ctl("mode", "run");
    wait_until("starting again", || f.count("pids") >= 2).await;
    wait_until("loading", || {
        f.live
            .status()
            .is_some_and(|s| !s.ready && s.last_error.is_none())
    })
    .await;
}

#[tokio::test]
async fn play_at_the_end_of_a_video_starts_from_the_beginning() {
    let f = Fixture::start_with(true);
    f.ctl("live", "false");
    f.ctl("mode", "end");
    f.click();
    wait_until("read to the end", || {
        f.pids().first().is_some_and(|p| !alive(*p))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.click();
    wait_until("once more", || f.count("pids") >= 2).await;
    assert!(f.ended.lock().is_empty(), "not ended");
}

/// An engine that never reports the end does not keep a finished video forever. Time in which it
/// holds the audio (pause, adhan) does not count.
#[tokio::test]
async fn end_of_video_does_not_wait_for_the_engine_forever() {
    let f = Fixture::start_timed(
        true,
        Timing {
            finish_timeout: Duration::from_millis(400),
            ..timing()
        },
    );
    f.ctl("live", "false");
    f.ctl("mode", "end");
    f.play();
    wait_until("channel ready", || {
        f.live.status().is_some_and(|s| s.generation > 0)
    })
    .await;
    let (gen, _rx) = f.live.feed().take().expect("channel");
    f.live.feed().set_held(gen, true);
    wait_until("ffmpeg exited", || {
        !f.pids().is_empty() && !zombie_or_alive(f.pids()[0])
    })
    .await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(f.ended.lock().is_empty(), "held");
    f.live.feed().set_held(gen, false);
    wait_until("given up", || !f.ended.lock().is_empty()).await;
    wait_until("cleaned up", || !f.root.join("hls").join(PLAYLIST).exists()).await;
}
