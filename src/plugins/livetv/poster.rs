//! Preview images of live TV: local at `/livetv/poster/{id}.jpg`, so that the dashboard shows a
//! picture right on click, independent of internet latency.
//!
//! Sources (the latest one wins, same file `<id>.jpg`):
//! - YouTube thumbnail via curl: for live streams `maxresdefault_live.jpg` (updated by YouTube
//!   continuously), otherwise `maxresdefault.jpg`, falling back to `hqdefault*.jpg` (4:3 with
//!   bars; the dashboard crops with `object-fit:cover`).
//! - A real picture from the running pipeline: ffmpeg decodes the first keyframe of the first
//!   (later: the latest) segment and writes a 1280 px wide JPEG.
//!
//! Everything is written to a temp file first and then renamed (never partial images).

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Largest image file served or stored.
pub const MAX_BYTES: u64 = 2 << 20;
/// Anything smaller is not a real thumbnail (YouTube placeholder ~1 KB).
const MIN_BYTES: u64 = 2048;
/// How old a preview image may get before it is fetched again.
pub const MAX_AGE: Duration = Duration::from_secs(6 * 3600);
/// Timeout for curl or ffmpeg per image.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// `<id>.jpg` with a valid YouTube id → id; everything else (paths, `..`, other extensions,
/// percent-encoding) → `None`, without file access.
pub fn poster_id(name: &str) -> Option<&str> {
    let id = name.strip_suffix(".jpg")?;
    crate::db::YtId::parse(id).ok().map(|_| id)
}

/// Path of the preview image of `id` in `dir` (id checked beforehand).
pub fn poster_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.jpg"))
}

/// YouTube thumbnails in order of preference. The `_live` variants exist only for live streams
/// (otherwise 404 -> next size), so no live flag is needed.
pub fn thumb_urls(id: &str) -> Vec<String> {
    [
        "maxresdefault_live",
        "hqdefault_live",
        "maxresdefault",
        "hqdefault",
    ]
    .iter()
    .map(|n| format!("https://i.ytimg.com/vi/{id}/{n}.jpg"))
    .collect()
}

/// curl arguments for a thumbnail: error status = failure (`-f`; for missing sizes YouTube
/// returns 404 with a placeholder), size and time limits.
pub fn curl_args(url: &str, out: &Path) -> Vec<String> {
    vec![
        "-sSf".into(),
        "--max-time".into(),
        FETCH_TIMEOUT.as_secs().to_string(),
        "--max-filesize".into(),
        MAX_BYTES.to_string(),
        "-A".into(),
        "pidash".into(),
        "-o".into(),
        out.to_string_lossy().into_owned(),
        "--".into(),
        url.into(),
    ]
}

/// ffmpeg arguments: first picture of a segment as JPEG (width 1280).
pub fn frame_args(segment: &Path, out: &Path) -> Vec<String> {
    // One decoder thread: no load spike next to the pipeline.
    [
        "-hide_banner",
        "-nostdin",
        "-loglevel",
        "error",
        "-y",
        "-threads",
        "1",
        "-i",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain([segment.to_string_lossy().into_owned()])
    .chain(
        [
            "-frames:v",
            "1",
            "-vf",
            "scale=1280:-2",
            "-q:v",
            "5",
            "-f",
            "mjpeg",
        ]
        .iter()
        .map(|s| s.to_string()),
    )
    .chain([out.to_string_lossy().into_owned()])
    .collect()
}

/// Is `bytes` a plausible JPEG (magic, size)?
pub fn plausible_jpeg(bytes: &[u8]) -> bool {
    let n = bytes.len() as u64;
    (MIN_BYTES..=MAX_BYTES).contains(&n) && bytes.starts_with(&[0xFF, 0xD8, 0xFF])
}

/// Last segment (file name) of a media playlist.
pub fn last_segment(playlist: &str) -> Option<&str> {
    playlist
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.starts_with('#'))
}

/// Is there an image younger than `max_age`?
pub fn fresh(path: &Path, max_age: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < max_age)
}

/// Checks the temp file and renames it to `dst`; otherwise removes it.
fn commit(tmp: &Path, dst: &Path) -> bool {
    let ok =
        std::fs::read(tmp).is_ok_and(|b| plausible_jpeg(&b)) && std::fs::rename(tmp, dst).is_ok();
    if !ok {
        let _ = std::fs::remove_file(tmp);
    }
    ok
}

/// Fetches a YouTube thumbnail (the first size that works). `true` = stored.
pub async fn fetch_thumbnail(curl: &Path, dir: &Path, id: &str) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let dst = poster_path(dir, id);
    let tmp = dir.join(format!(".{id}.thumb.tmp"));
    for url in thumb_urls(id) {
        let mut cmd = tokio::process::Command::new(curl);
        cmd.args(curl_args(&url, &tmp));
        let ok = crate::process::run(
            cmd,
            crate::process::RunOpts::new(FETCH_TIMEOUT + Duration::from_secs(2)),
        )
        .await
        .is_ok();
        if ok && commit(&tmp, &dst) {
            return true;
        }
        let _ = std::fs::remove_file(&tmp);
    }
    false
}

/// A picture from `segment` (using `ffmpeg_bin`) as the preview image of `id`.
pub async fn capture_frame(ffmpeg_bin: &Path, segment: &Path, dir: &Path, id: &str) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let tmp = dir.join(format!(".{id}.frame.tmp"));
    let mut cmd = tokio::process::Command::new(ffmpeg_bin);
    cmd.args(frame_args(segment, &tmp));
    let ok = crate::process::run(cmd, crate::process::RunOpts::new(FETCH_TIMEOUT))
        .await
        .is_ok();
    ok && commit(&tmp, &poster_path(dir, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_valid_id_with_jpg_extension() {
        assert_eq!(poster_id("gCNeDWCI0vo.jpg"), Some("gCNeDWCI0vo"));
        for bad in [
            "",
            ".jpg",
            "gCNeDWCI0vo",
            "gCNeDWCI0vo.png",
            "gCNeDWCI0vo.jpg.tmp",
            "../gCNeDWCI0vo.jpg",
            "..%2fx.jpg",
            "a/gCNeDWCI0vo.jpg",
            ".gCNeDWCI0vo.thumb.tmp",
            "gCNeDWCI0vo .jpg",
        ] {
            assert_eq!(poster_id(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn live_image_first_then_the_largest_then_the_small_size() {
        let l = thumb_urls("gCNeDWCI0vo");
        assert_eq!(
            l[0],
            "https://i.ytimg.com/vi/gCNeDWCI0vo/maxresdefault_live.jpg"
        );
        assert_eq!(l[2], "https://i.ytimg.com/vi/gCNeDWCI0vo/maxresdefault.jpg");
        assert!(l.last().unwrap().ends_with("/hqdefault.jpg"));
    }

    #[test]
    fn poster_arguments_are_unchanged() {
        let out = Path::new("/run/pidash/livetv-posters/gCNeDWCI0vo.jpg.tmp");
        let list = [
            ("addresses", thumb_urls("gCNeDWCI0vo")),
            ("curl", curl_args("https://i.ytimg.com/vi/x/hq.jpg", out)),
            (
                "ffmpeg",
                frame_args(Path::new("/run/pidash/livetv/seg000007.ts"), out),
            ),
        ];
        let text = list.map(|(name, args)| format!("# {name}\n{args:#?}\n"));
        crate::test_support::assert_golden("src/plugins/livetv/poster_args.txt", &text.concat());
    }

    #[test]
    fn curl_and_ffmpeg_arguments_with_limits() {
        let c = curl_args("https://i.ytimg.com/vi/x/hq.jpg", Path::new("/p/t")).join(" ");
        assert!(
            c.starts_with("-sSf --max-time 10 --max-filesize 2097152"),
            "{c}"
        );
        assert!(
            c.ends_with("-o /p/t -- https://i.ytimg.com/vi/x/hq.jpg"),
            "{c}"
        );
        let f = frame_args(Path::new("/h/seg000000.ts"), Path::new("/p/t")).join(" ");
        assert!(
            f.ends_with(
                "-threads 1 -i /h/seg000000.ts -frames:v 1 -vf scale=1280:-2 -q:v 5 -f mjpeg /p/t"
            ),
            "{f}"
        );
    }

    #[test]
    fn jpeg_check_and_last_segment() {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0];
        j.resize(4096, 0);
        assert!(plausible_jpeg(&j));
        assert!(!plausible_jpeg(&j[..1000]), "placeholder too small");
        let mut png = j.clone();
        png[0] = 0x89;
        assert!(!plausible_jpeg(&png));
        let pl = "#EXTM3U\n#EXTINF:5,\nseg000003.ts\n#EXTINF:5,\nseg000004.ts\n";
        assert_eq!(last_segment(pl), Some("seg000004.ts"));
        assert_eq!(last_segment("#EXTM3U\n"), None);
    }

    #[test]
    fn commit_drops_implausible_files() {
        let d = tempfile::tempdir().unwrap();
        let (tmp, dst) = (d.path().join("t"), d.path().join("x.jpg"));
        std::fs::write(&tmp, b"<html>nope</html>").unwrap();
        assert!(!commit(&tmp, &dst));
        assert!(!tmp.exists() && !dst.exists());
        let mut j = vec![0xFF, 0xD8, 0xFF];
        j.resize(5000, 1);
        std::fs::write(&tmp, &j).unwrap();
        assert!(commit(&tmp, &dst));
        assert!(fresh(&dst, MAX_AGE));
    }

    /// Real ffmpeg (if available): a picture from a small TS segment.
    #[tokio::test]
    async fn picture_from_a_segment_with_real_ffmpeg() {
        if std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let seg = d.path().join("seg000000.ts");
        let st = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1920x1080:rate=25",
                "-t",
                "1",
                "-c:v",
                "mpeg2video",
                "-q:v",
                "2",
                "-f",
                "mpegts",
            ])
            .arg(&seg)
            .status()
            .unwrap();
        assert!(st.success());
        assert!(capture_frame(Path::new("ffmpeg"), &seg, d.path(), "gCNeDWCI0vo").await);
        let b = std::fs::read(poster_path(d.path(), "gCNeDWCI0vo")).unwrap();
        assert!(plausible_jpeg(&b), "{} bytes", b.len());
    }
}
