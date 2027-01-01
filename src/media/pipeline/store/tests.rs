use super::*;
use crate::test_support::write_script;

const VIDEO: &str = "M7lc1UVf-VE";
const DAY: Duration = Duration::from_secs(24 * 3600);

fn from_youtube() -> Resolved {
    Resolved {
        video_url: "https://example.invalid/v.m3u8".into(),
        audio_url: "https://example.invalid/a.m3u8".into(),
        video_format: "301".into(),
        audio_format: "234".into(),
        height: Some(1080),
        is_live: false,
        video_headers: vec![("User-Agent".into(), "UA".into())],
        audio_headers: Vec::new(),
        direct: false,
    }
}

/// A store in `dir`, and an "ffmpeg" that writes `body` into the file it is asked for.
fn store_in(dir: &Path, body: &str) -> (Arc<Store>, PathBuf) {
    let ffmpeg = dir.join("ffmpeg");
    let script = format!("#!/bin/sh\nfor out; do :; done\n{body}\n");
    write_script(&ffmpeg, &script);
    (Arc::new(Store::new(dir.join("videos"))), ffmpeg)
}

async fn settled(store: &Store) {
    for _ in 0..200 {
        if store.busy.lock().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the copy never ended");
}

#[test]
fn the_copy_takes_picture_and_sound_as_they_are() {
    let args = copy_args(&from_youtube(), Path::new("/v/x.part"));
    let line = args.join(" ");
    assert_eq!(
        line,
        "-hide_banner -nostdin -loglevel error -y -user_agent UA -rw_timeout 15000000 \
         -i https://example.invalid/v.m3u8 -rw_timeout 15000000 -i https://example.invalid/a.m3u8 \
         -map 0:v:0 -map 1:a:0 -c copy -fs 8589934592 -movflags +faststart -f mp4 /v/x.part"
    );
    let one = Resolved {
        audio_url: "https://example.invalid/v.m3u8".into(),
        ..from_youtube()
    };
    let line = copy_args(&one, Path::new("/v/x.part")).join(" ");
    assert!(line.contains("-map 0:v:0 -map 0:a:0") && line.matches("-i ").count() == 1);
}

#[tokio::test]
async fn a_video_is_kept_once_and_then_plays_from_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let (store, ffmpeg) = store_in(dir.path(), "printf video > \"$out\"");
    assert!(store.stored(VIDEO).is_none());
    store.keep(ffmpeg.clone(), VIDEO, &from_youtube());
    settled(&store).await;
    let file = dir.path().join("videos").join(format!("{VIDEO}.mp4"));
    assert_eq!(std::fs::read(&file).unwrap(), b"video");
    assert!(!part(&file).exists());

    let r = store.stored(VIDEO).expect("it is there");
    assert_eq!(r.video_url, file.to_str().unwrap());
    assert_eq!(
        (&r.audio_url, r.is_live, r.direct),
        (&r.video_url, false, false)
    );
    // Plays without the options of an address on the web.
    let play = crate::media::pipeline::ffmpeg::pipeline_args(&r, dir.path(), Some(5.0));
    let play = play.join(" ");
    assert!(
        play.contains(&format!("-ss 5.000 -i {}", file.display())),
        "{play}"
    );
    assert!(!play.contains("rw_timeout") && play.contains("-map 0:a:0"));

    // Not fetched a second time.
    write_script(&ffmpeg, "#!/bin/sh\nexit 1\n");
    store.keep(ffmpeg, VIDEO, &from_youtube());
    settled(&store).await;
    assert_eq!(std::fs::read(&file).unwrap(), b"video");
}

#[tokio::test]
async fn nothing_is_kept_of_a_live_stream_a_station_or_a_failed_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (store, ffmpeg) = store_in(dir.path(), "printf half > \"$out\"; exit 1");
    let live = Resolved {
        is_live: true,
        ..from_youtube()
    };
    let station = Resolved {
        direct: true,
        ..from_youtube()
    };
    for r in [&live, &station, &from_youtube()] {
        store.keep(ffmpeg.clone(), VIDEO, r);
        settled(&store).await;
    }
    store.keep(ffmpeg.clone(), "../../etc", &from_youtube());
    let videos = dir.path().join("videos");
    let left = std::fs::read_dir(&videos).map_or(0, |d| d.count());
    assert_eq!(left, 0, "the half copy is gone too");
    assert!(store.stored(VIDEO).is_none() && store.stored("../x").is_none());

    // An empty file is no video.
    let (store, ffmpeg) = store_in(dir.path(), ": > \"$out\"");
    store.keep(ffmpeg, VIDEO, &from_youtube());
    settled(&store).await;
    assert!(store.stored(VIDEO).is_none());
}

#[test]
fn what_nobody_played_for_half_a_year_goes_and_playing_counts() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().to_path_buf());
    let file = |name: &str| dir.path().join(name);
    let (old, fresh, other) = ("aaaaaaaaaaa.mp4", "bbbbbbbbbbb.mp4", "notes.txt");
    for name in [old, fresh, other, "ccccccccccc.part", "ddddddddddd.part"] {
        std::fs::write(file(name), "x").unwrap();
    }
    store.busy.lock().insert("ddddddddddd".into());
    let now = SystemTime::now();
    assert_eq!(store.sweep(now, KEEP), 1, "only the copy nobody writes");

    // Half a year later: both videos are old, but one is played just before.
    let later = now + KEEP + DAY;
    let played = std::fs::File::options().append(true).open(file(fresh));
    played.unwrap().set_modified(later - DAY).unwrap();
    assert_eq!(store.sweep(later, KEEP), 1);
    let left = |name: &str| file(name).exists();
    assert_eq!(
        [
            left(old),
            left(fresh),
            left(other),
            left("ddddddddddd.part")
        ],
        [false, true, true, true]
    );
    // Playing is what keeps it: `stored` notes the time.
    let before = std::fs::metadata(file(fresh)).unwrap().modified().unwrap();
    assert!(store.stored("bbbbbbbbbbb").is_some());
    let after = std::fs::metadata(file(fresh)).unwrap().modified().unwrap();
    assert!(
        after < before,
        "back to the present, from the future this test set"
    );
}
