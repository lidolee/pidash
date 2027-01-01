//! yt-dlp for live TV: metadata when adding, resolution of the stream URLs and their expiry
//! time.

use std::time::Duration;

use crate::process::{self, RunOpts};
use crate::tools::ytgate::Purpose;
use crate::tools::{Tools, IN_REQUEST};

/// Format selection for yt-dlp: the best avc1 HLS video up to 1080p (without 1080p, yt-dlp
/// picks the next smaller one) plus the best HLS audio; fallback for normal videos without HLS:
/// avc1 video + AAC audio. Only avc1/AAC because hls.js repackages MPEG-TS segments to fMP4 and
/// needs H.264 for that (no transcoding).
pub const FORMAT: &str =
    "bestvideo[height<=1080][protocol^=m3u8][vcodec^=avc1]+bestaudio[protocol^=m3u8]\
/bestvideo[height<=1080][vcodec^=avc1]+bestaudio[acodec^=mp4a]\
/best[height<=1080][protocol^=m3u8][vcodec^=avc1][acodec^=mp4a]";

/// Timeout for resolving the URLs, which happens in the background.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(60);

/// Metadata when adding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    pub id: String,
    pub title: String,
    pub is_live: bool,
}

/// yt-dlp arguments for the metadata (id, live?, title; download nothing).
pub fn meta_args(url: &str) -> Vec<String> {
    [
        "--no-warnings",
        "--no-playlist",
        "--skip-download",
        "--socket-timeout",
        "30",
        "--print",
        "%(id)s\t%(is_live)s\t%(title)s",
        "--",
        url,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// First valid line `id\tis_live\ttitle` of the yt-dlp output.
pub fn parse_meta(stdout: &str) -> Option<Meta> {
    stdout.lines().find_map(|line| {
        let mut it = line.splitn(3, '\t');
        let id = it.next()?.trim();
        let live = it.next()?.trim();
        let title = it.next()?.trim();
        crate::db::YtId::parse(id).ok()?;
        let title = if title.is_empty() || title == "NA" {
            id
        } else {
            title
        };
        Some(Meta {
            id: id.to_string(),
            title: title.to_string(),
            is_live: live == "True",
        })
    })
}

/// Most videos taken from one playlist.
const LIST_MAX: &str = "200";

/// yt-dlp arguments that name the videos of a playlist (id, live?, title; one quick question,
/// nothing is downloaded).
pub fn list_args(url: &str) -> Vec<String> {
    [
        "--no-warnings",
        "--flat-playlist",
        "--playlist-end",
        LIST_MAX,
        "--socket-timeout",
        "30",
        "--print",
        "%(id)s\t%(live_status)s\t%(title)s",
        "--",
        url,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Every valid line `id\tlive_status\ttitle`, in the order of the playlist. Entries without a
/// name (deleted or private videos) are left out.
pub fn parse_list(stdout: &str) -> Vec<Meta> {
    let entry = |line: &str| {
        let mut it = line.splitn(3, '\t');
        let (id, live, title) = (it.next()?.trim(), it.next()?.trim(), it.next()?.trim());
        crate::db::YtId::parse(id).ok()?;
        let named =
            !title.is_empty() && !matches!(title, "NA" | "[Deleted video]" | "[Private video]");
        named.then(|| Meta {
            id: id.to_string(),
            title: title.to_string(),
            is_live: matches!(live, "is_live" | "is_upcoming"),
        })
    };
    stdout.lines().filter_map(entry).collect()
}

/// The videos of a playlist. Counts as a download for the gate: while YouTube refuses the device
/// it is not asked.
pub async fn fetch_list(tools: &Tools, url: &str) -> Result<Vec<Meta>, String> {
    let opts = RunOpts::new(RESOLVE_TIMEOUT).max_output(4 << 20);
    let out = run_gated(tools, Purpose::Download, list_args(url), opts)
        .await
        .map_err(|e| own_words(&e).to_string())?;
    Ok(parse_list(&String::from_utf8_lossy(&out.stdout)))
}

/// Starts yt-dlp through the gate and reports the result to it (a bot check outside live TV
/// closes the gate, a success opens it again). Refused = no process.
async fn run_gated(
    tools: &Tools,
    purpose: Purpose,
    args: Vec<String>,
    opts: RunOpts,
) -> Result<std::process::Output, String> {
    let mut cmd = tools.ytdlp(purpose).map_err(|d| d.to_string())?;
    cmd.args(args);
    let res = process::run(cmd, opts).await.map_err(|e| e.to_string());
    match &res {
        Ok(_) => tools.gate().report_success(),
        Err(e) => {
            tools.gate().report_failure(e, purpose);
        }
    }
    res
}

/// What yt-dlp itself says about a failure, without the program path and exit code in front: this
/// text is shown to the user.
fn own_words(error: &str) -> &str {
    error.rsplit("ERROR: ").next().unwrap_or(error).trim()
}

/// Metadata via yt-dlp (with a timeout, without a shell; `--` before the URL). Counts as an
/// ordinary call (not under the live TV cap, no exemption from the gate).
pub async fn fetch_meta(tools: &Tools, url: &str) -> Result<Meta, String> {
    // Whoever adds a video waits for this.
    let opts = RunOpts::new(IN_REQUEST).max_output(1 << 20);
    let out = run_gated(tools, Purpose::Other, meta_args(url), opts)
        .await
        .map_err(|e| own_words(&e).to_string())?;
    parse_meta(&String::from_utf8_lossy(&out.stdout))
        .ok_or_else(|| "yt-dlp returned no video metadata".to_string())
}

/// Resolved stream URLs of a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub video_url: String,
    pub audio_url: String,
    pub video_format: String,
    pub audio_format: String,
    /// Height of the selected video format (e.g. 1080).
    pub height: Option<u32>,
    pub is_live: bool,
    /// HTTP headers specified by yt-dlp per format (`http_headers`, including User-Agent);
    /// ffmpeg sends them along (otherwise it uses its own default UA).
    pub video_headers: Vec<(String, String)>,
    pub audio_headers: Vec<(String, String)>,
    /// Directly from the broadcaster ([`super::direct`]): one input with picture and sound.
    pub direct: bool,
}

/// yt-dlp arguments for resolving the URLs (one JSON line).
pub fn resolve_args(url: &str) -> Vec<String> {
    [
        "--no-warnings",
        "--no-playlist",
        "--socket-timeout",
        "30",
        "-f",
        FORMAT,
        "-j",
        "--",
        url,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Reads `requested_formats` (video first, then audio) from `yt-dlp -j`.
pub fn parse_resolved(stdout: &str) -> Option<Resolved> {
    let v: serde_json::Value = stdout
        .lines()
        .find_map(|l| serde_json::from_str(l.trim()).ok())?;
    let s = |f: &serde_json::Value, k: &str| f.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let Some(fmts) = v.get("requested_formats").and_then(|f| f.as_array()) else {
        // One format with picture and sound (HLS 91–96). This is how YouTube serves live
        // streams to signed-in clients (tv_downgraded/web with cookies).
        let has = |k: &str| {
            v.get(k)
                .and_then(|c| c.as_str())
                .is_some_and(|c| c != "none")
        };
        if !has("vcodec") || !has("acodec") {
            return None;
        }
        let url = s(&v, "url")?;
        let format = s(&v, "format_id").unwrap_or_default();
        let headers = http_headers(&v);
        return Some(Resolved {
            video_url: url.clone(),
            audio_url: url,
            video_format: format.clone(),
            audio_format: format,
            height: v.get("height").and_then(|h| h.as_u64()).map(|h| h as u32),
            is_live: v.get("is_live").and_then(|x| x.as_bool()).unwrap_or(false),
            video_headers: headers.clone(),
            audio_headers: headers,
            direct: false,
        });
    };
    let video = fmts.iter().find(|f| {
        f.get("vcodec")
            .and_then(|c| c.as_str())
            .is_some_and(|c| c != "none")
    })?;
    // Audio = a format other than the video that is not explicitly "no audio". For HLS audio,
    // yt-dlp returns `acodec: null` (format 234), so null or missing counts as audio.
    let audio = fmts.iter().find(|f| {
        !std::ptr::eq(*f, video) && f.get("acodec").and_then(|c| c.as_str()) != Some("none")
    })?;
    Some(Resolved {
        video_url: s(video, "url")?,
        audio_url: s(audio, "url")?,
        video_format: s(video, "format_id").unwrap_or_default(),
        audio_format: s(audio, "format_id").unwrap_or_default(),
        height: video
            .get("height")
            .and_then(|h| h.as_u64())
            .map(|h| h as u32),
        is_live: v.get("is_live").and_then(|x| x.as_bool()).unwrap_or(false),
        video_headers: http_headers(video),
        audio_headers: http_headers(audio),
        direct: false,
    })
}

/// `http_headers` of a yt-dlp format. Safe headers only: names of letters, digits and `-`,
/// values without control characters (no CR/LF -> no header injection in `-headers`), at most
/// 1024 characters.
fn http_headers(f: &serde_json::Value) -> Vec<(String, String)> {
    let Some(map) = f.get("http_headers").and_then(|h| h.as_object()) else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(k, v)| Some((k, v.as_str()?)))
        .filter(|(k, v)| {
            !k.is_empty()
                && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && v.len() <= 1024
                && !v.chars().any(char::is_control)
        })
        .map(|(k, v)| (k.clone(), v.to_string()))
        .collect()
}

/// Expiry time (epoch seconds) of a googlevideo URL: path form `/expire/<n>/` (HLS manifests)
/// or query `expire=<n>`.
pub fn url_expiry(url: &str) -> Option<i64> {
    if let Some(i) = url.find("/expire/") {
        let rest = &url[i + "/expire/".len()..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(n) = digits.parse() {
            return Some(n);
        }
    }
    let u = url::Url::parse(url).ok()?;
    u.query_pairs()
        .find(|(k, _)| k == "expire")
        .and_then(|(_, v)| v.parse().ok())
}

/// When to resolve again: `margin` before the earliest expiry of both URLs (`None` = no expiry
/// known, resolve again only after an abort).
pub fn refresh_deadline(r: &Resolved, margin_secs: i64) -> Option<i64> {
    [url_expiry(&r.video_url), url_expiry(&r.audio_url)]
        .into_iter()
        .flatten()
        .min()
        .map(|e| e - margin_secs)
}

/// Stream URLs via yt-dlp (live TV cap; the YouTube block never applies here).
pub(super) async fn resolve(tools: &Tools, url: &str) -> Result<Resolved, String> {
    resolve_as(tools, Purpose::LiveTv, url).await
}

/// Stream URLs for `purpose`: a video fetched for later ([`super::store`]) is a download, which
/// waits while YouTube refuses the device.
pub(super) async fn resolve_as(
    tools: &Tools,
    purpose: Purpose,
    url: &str,
) -> Result<Resolved, String> {
    let opts = RunOpts::new(RESOLVE_TIMEOUT).max_output(16 << 20);
    let out = run_gated(tools, purpose, resolve_args(url), opts).await?;
    parse_resolved(&String::from_utf8_lossy(&out.stdout))
        .ok_or_else(|| "yt-dlp returned no suitable formats".to_string())
}

#[cfg(test)]
mod tests {
    use super::super::testdata::{resolved, SEG_V};
    use super::*;

    #[test]
    fn a_failure_is_told_without_path_and_exit_code() {
        let e = "/opt/x/yt-dlp: exit code Some(1): ERROR: [youtube] abc: Video unavailable\n";
        assert_eq!(own_words(e), "[youtube] abc: Video unavailable");
        assert_eq!(own_words("yt-dlp: timed out"), "yt-dlp: timed out");
    }

    #[test]
    fn meta_line_is_read_and_a_title_with_a_tab_stays_whole() {
        let m = parse_meta("WARNING: x\ngCNeDWCI0vo\tTrue\tAl Jazeera English | Live\twith tab\n")
            .unwrap();
        assert_eq!(m.id, "gCNeDWCI0vo");
        assert!(m.is_live);
        assert_eq!(m.title, "Al Jazeera English | Live\twith tab");
        let vod = parse_meta("aaaaaaaaaaa\tFalse\tClip\n").unwrap();
        assert!(!vod.is_live);
        // Title NA -> the id as title; invalid id -> nothing.
        assert_eq!(
            parse_meta("aaaaaaaaaaa\tNA\tNA").unwrap().title,
            "aaaaaaaaaaa"
        );
        assert_eq!(parse_meta("../x\tTrue\tT"), None);
        assert_eq!(parse_meta(""), None);
    }

    #[test]
    fn yt_dlp_arguments_are_unchanged() {
        let url = "https://www.youtube.com/watch?v=gCNeDWCI0vo";
        let list = [("title", meta_args(url)), ("streams", resolve_args(url))];
        let text = list.map(|(name, args)| format!("# {name}\n{args:#?}\n"));
        crate::test_support::assert_golden("src/media/pipeline/ytdlp_args.txt", &text.concat());
    }

    #[test]
    fn yt_dlp_arguments_separate_the_url_with_a_double_dash() {
        for args in [
            meta_args("https://youtu.be/x"),
            resolve_args("https://youtu.be/x"),
        ] {
            let n = args.len();
            assert_eq!(args[n - 2], "--");
            assert_eq!(args[n - 1], "https://youtu.be/x");
        }
        let r = resolve_args("u");
        let f = r.iter().position(|a| a == "-f").unwrap();
        assert!(r[f + 1].starts_with("bestvideo[height<=1080][protocol^=m3u8]"));
    }

    /// For the HLS audio format 234, yt-dlp returns `"acodec": null` (not "mp4a…"), and the
    /// video 270 has `"acodec": "none"`. Audio = the format that is not the video.
    #[test]
    fn hls_audio_with_null_acodec_is_recognized() {
        let json = serde_json::json!({
            "id": "gCNeDWCI0vo", "is_live": true, "format_id": "270+234",
            "requested_formats": [
                {"format_id": "270", "url": "https://v/expire/100/a", "vcodec": "avc1.640028", "acodec": "none", "height": 1080},
                {"format_id": "234", "url": "https://a/expire/90/b", "vcodec": "none", "acodec": null}
            ]
        });
        let r = parse_resolved(&format!("{json}\n")).expect("audio 234 recognized");
        assert_eq!(r.audio_url, "https://a/expire/90/b");
        assert_eq!(
            (r.video_format.as_str(), r.audio_format.as_str()),
            ("270", "234")
        );
        // Also without any acodec field.
        let j = json.to_string().replace(r#","acodec":null"#, "");
        assert_eq!(parse_resolved(&j).unwrap().audio_format, "234");
    }

    #[test]
    fn requested_formats_provide_video_audio_and_height() {
        let json = serde_json::json!({
            "id": "gCNeDWCI0vo", "is_live": true, "height": 1080,
            "requested_formats": [
                {"format_id": "270", "url": "https://v/expire/100/a", "vcodec": "avc1.640028", "acodec": "none", "height": 1080},
                {"format_id": "234", "url": "https://a/expire/90/b", "vcodec": "none", "acodec": "mp4a.40.2"}
            ]
        });
        let r = parse_resolved(&format!("{json}\n")).unwrap();
        assert_eq!(r.video_url, "https://v/expire/100/a");
        assert_eq!(r.audio_url, "https://a/expire/90/b");
        assert_eq!(
            (r.video_format.as_str(), r.audio_format.as_str()),
            ("270", "234")
        );
        assert_eq!(r.height, Some(1080));
        assert!(r.is_live);
        // Fallback to 720p: the height comes from the video format.
        let j720 = json.to_string().replace("1080", "720");
        assert_eq!(parse_resolved(&j720).unwrap().height, Some(720));
        // Without audio -> None.
        assert_eq!(
            parse_resolved(
                r#"{"requested_formats":[{"url":"x","vcodec":"avc1","acodec":"none"}]}"#
            ),
            None
        );
        assert_eq!(parse_resolved("not json"), None);
    }

    #[test]
    fn expiry_from_path_or_query_and_re_resolution_before_it() {
        assert_eq!(url_expiry(SEG_V), Some(1794891462));
        assert_eq!(
            url_expiry("https://x/videoplayback?expire=1700000000&ei=y"),
            Some(1700000000)
        );
        assert_eq!(url_expiry("https://x/no-expiry"), None);
        // Earliest expiry of both URLs minus the margin.
        assert_eq!(refresh_deadline(&resolved(), 300), Some(1794891448 - 300));
        let mut without = resolved();
        without.video_url = "file:///v.m3u8".into();
        without.audio_url = "file:///a.m3u8".into();
        assert_eq!(refresh_deadline(&without, 300), None);
    }

    /// Whoever adds a video gets an answer before the request is cut off.
    #[tokio::test(start_paused = true)]
    async fn metadata_that_never_comes_fails_in_time() {
        let dir = tempfile::tempdir().unwrap();
        let ytdlp = dir.path().join("yt-dlp");
        crate::test_support::write_script(&ytdlp, "#!/bin/sh\nexec sleep 600\n");
        let tools = Tools::for_test(ytdlp, dir.path().into());
        let start = tokio::time::Instant::now();
        assert!(fetch_meta(&tools, "https://youtu.be/x").await.is_err());
        assert!(start.elapsed() < crate::router::REQUEST_LIMIT);
    }

    #[test]
    fn one_format_with_picture_and_sound_is_used_for_both_tracks() {
        let j = r#"{"is_live":true,"format_id":"96","url":"https://m.example/96.m3u8","vcodec":"avc1.640028","acodec":"mp4a.40.2","height":1080,"http_headers":{"User-Agent":"UA"}}"#;
        let r = parse_resolved(j).expect("muxed");
        assert_eq!(r.video_url, r.audio_url);
        assert_eq!(r.video_format, "96");
        assert_eq!(r.height, Some(1080));
        assert!(r.is_live);
        // A picture without sound is not usable.
        let only_video = j.replace(r#""acodec":"mp4a.40.2""#, r#""acodec":"none""#);
        assert!(parse_resolved(&only_video).is_none());
    }
}
