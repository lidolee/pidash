//! A station's own openly served HLS stream: starts without YouTube, whose bot check often
//! rejects the resolution. The streams come from the broadcasters' servers (no login, no copy
//! protection) and were ready to play on the Pi in under 1.5 s.
//!
//! Steps per start: fetch the channel list (master playlist), pick the best H.264 variant up to
//! 1080p, and give ffmpeg only that one. Opening the whole list directly took 2–3 s on the Pi
//! because ffmpeg then probes every variant. If the audio is in a separate track (ARD), PiDash
//! writes a small playlist with exactly one video and one audio: a single input, so that both
//! start in step.

use std::path::Path;
use std::time::Duration;

use url::Url;

use super::ytdlp::Resolved;
use crate::process::{self, RunOpts};

/// Largest variant PiDash serves: Full HD, which some broadcasters state rounded up to whole
/// blocks (1084, 1088).
const MAX_HEIGHT: u32 = 1088;
/// Timeout for the channel list.
const FETCH_TIMEOUT: Duration = Duration::from_secs(6);
/// Largest channel list (measured: under 10 KB).
const MAX_PLAYLIST: usize = 256 << 10;
/// Name of the playlist we write ourselves in the HLS directory (not served, see
/// [`super::hls_file`]).
const SOURCE_PLAYLIST: &str = "source.m3u8";

/// The selected variant of a channel list.
#[derive(Debug, PartialEq, Eq)]
struct Choice {
    video: Url,
    /// Separate audio track, if picture and sound are split.
    audio: Option<Url>,
    bandwidth: u64,
    codecs: String,
    height: Option<u32>,
}

/// Attribute of an `#EXT-X-…:` line (quoted values may contain commas).
fn attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = attrs;
    while let Some((k, v)) = rest.split_once('=') {
        let (val, next) = match v.strip_prefix('"') {
            Some(q) => {
                let (val, tail) = q.split_once('"')?;
                (val, tail.strip_prefix(',').unwrap_or(tail))
            }
            None => v.split_once(',').unwrap_or((v, "")),
        };
        if k.trim() == key {
            return Some(val);
        }
        rest = next;
    }
    None
}

/// Address from the list: http(s) only, and never from https back to http.
fn join(base: &Url, uri: &str) -> Option<Url> {
    let u = base.join(uri.trim()).ok()?;
    (u.scheme() == base.scheme() || u.scheme() == "https").then_some(u)
}

/// Best H.264 variant up to [`MAX_HEIGHT`] (height, then bandwidth; variants without a height
/// only if none states one), along with the first default audio track of its group. A list
/// without variants is itself the stream.
fn choose(base: &Url, text: &str) -> Result<Choice, String> {
    if !text.trim_start().starts_with("#EXTM3U") {
        return Err("channel list is not an HLS playlist".into());
    }
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut best: Option<((u32, u64), &str, &str)> = None;
    let mut variants = 0;
    for (i, l) in lines.iter().enumerate() {
        let Some(a) = l.strip_prefix("#EXT-X-STREAM-INF:") else {
            continue;
        };
        variants += 1;
        let height = attr(a, "RESOLUTION")
            .and_then(|r| r.split_once('x')?.1.parse().ok())
            .unwrap_or(0);
        let h264 = attr(a, "CODECS").is_none_or(|c| c.contains("avc1"));
        let uri = lines[i + 1..]
            .iter()
            .find(|l| !l.is_empty() && !l.starts_with('#'));
        let (Some(uri), true) = (uri, h264 && height <= MAX_HEIGHT) else {
            continue;
        };
        let bandwidth = attr(a, "BANDWIDTH")
            .and_then(|b| b.parse().ok())
            .unwrap_or(0);
        let rank = (height, bandwidth);
        // On a tie the first one wins (the others are fallback servers).
        if best.as_ref().is_none_or(|(r, ..)| rank > *r) {
            best = Some((rank, a, uri));
        }
    }
    if variants == 0 {
        return Ok(Choice {
            video: base.clone(),
            audio: None,
            bandwidth: 0,
            codecs: String::new(),
            height: None,
        });
    }
    let ((height, bandwidth), attrs, uri) =
        best.ok_or("channel list without a suitable H.264 variant up to 1080p")?;
    let audio = attr(attrs, "AUDIO").and_then(|group| {
        let mut tracks = lines
            .iter()
            .filter_map(|l| l.strip_prefix("#EXT-X-MEDIA:"))
            .filter(|a| attr(a, "TYPE") == Some("AUDIO") && attr(a, "GROUP-ID") == Some(group))
            // Without a URI, the audio is inside the video stream.
            .filter_map(|a| Some((attr(a, "DEFAULT") == Some("YES"), attr(a, "URI")?)));
        let first = tracks.next()?;
        if first.0 {
            return Some(first.1);
        }
        Some(tracks.find(|t| t.0).unwrap_or(first).1)
    });
    let bad = || "channel list with an invalid address".to_string();
    Ok(Choice {
        video: join(base, uri).ok_or_else(bad)?,
        audio: match audio {
            Some(a) => Some(join(base, a).ok_or_else(bad)?),
            None => None,
        },
        bandwidth,
        codecs: attr(attrs, "CODECS").unwrap_or_default().to_string(),
        height: (height > 0).then_some(height),
    })
}

/// Playlist with exactly one video and one audio. Addresses from [`Url`] contain neither quotes
/// nor line breaks.
fn source_playlist(c: &Choice, audio: &Url) -> String {
    let codecs = if c.codecs.is_empty() {
        String::new()
    } else {
        format!(",CODECS=\"{}\"", c.codecs)
    };
    format!(
        "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"a\",DEFAULT=YES,URI=\"{audio}\"\n\
         #EXT-X-STREAM-INF:BANDWIDTH={}{codecs},AUDIO=\"a\"\n{}\n",
        c.bandwidth.max(1),
        c.video
    )
}

/// Fetches the channel list; also returns the address after redirects (relative addresses in
/// the list are resolved against it).
async fn fetch(curl: &Path, url: &str) -> Result<(Url, String), String> {
    let mut cmd = tokio::process::Command::new(curl);
    cmd.args(["-sSfL", "--proto", "=http,https", "--max-redirs", "5"])
        .args(["--max-time", &FETCH_TIMEOUT.as_secs().to_string()])
        .args(["-A", "pidash", "-w", "\n%{url_effective}", "--", url]);
    let out = process::run(
        cmd,
        RunOpts::new(FETCH_TIMEOUT + Duration::from_secs(2)).max_output(MAX_PLAYLIST),
    )
    .await
    .map_err(|e| e.to_string())?;
    let body = String::from_utf8_lossy(&out.stdout).into_owned();
    let (text, last) = body
        .rsplit_once('\n')
        .ok_or("empty response from the broadcaster")?;
    let base = Url::parse(last.trim()).map_err(|e| format!("channel list: {e}"))?;
    Ok((base, text.to_string()))
}

/// Opens a station's stream. `dir`: where the small playlist is created if the audio is
/// separate.
pub(super) async fn resolve(curl: &Path, url: &str, dir: &Path) -> Result<Resolved, String> {
    let (base, text) = fetch(curl, url).await?;
    let c = choose(&base, &text)?;
    let input = match &c.audio {
        None => c.video.to_string(),
        Some(audio) => {
            let path = dir.join(SOURCE_PLAYLIST);
            std::fs::create_dir_all(dir)
                .and_then(|()| std::fs::write(&path, source_playlist(&c, audio)))
                .map_err(|e| format!("{}: {e}", path.display()))?;
            path.to_string_lossy().into_owned()
        }
    };
    Ok(Resolved {
        video_url: input.clone(),
        audio_url: input,
        video_format: "direct".into(),
        audio_format: "direct".into(),
        height: c.height,
        is_live: true,
        video_headers: Vec::new(),
        audio_headers: Vec::new(),
        direct: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shortened real list of NDR: two audio tracks are marked as default, the first one wins;
    /// I-frame lines are not variants.
    pub(crate) const NDR: &str = r#"#EXTM3U
#EXT-X-VERSION:4
#EXT-X-STREAM-INF:BANDWIDTH=1034000,CODECS="avc1.4d401e,mp4a.40.2",RESOLUTION=480x270,FRAME-RATE=50.000,AUDIO="program_audio",SUBTITLES="subs"
master-270p-700.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5790400,CODECS="avc1.64002a,mp4a.40.2",RESOLUTION=1920x1080,FRAME-RATE=50.000,AUDIO="program_audio",SUBTITLES="subs"
master-1080p-5000.m3u8
#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=9041600,CODECS="avc1.640020",RESOLUTION=1280x720,URI="master-720p-3200_I-Frame.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,LANGUAGE="de",NAME="Deutsch",AUTOSELECT=YES,DEFAULT=YES,GROUP-ID="program_audio",URI="master-audio1-128.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,LANGUAGE="klare sprache",NAME="Klare Sprache",AUTOSELECT=YES,DEFAULT=YES,GROUP-ID="program_audio",URI="master-audio2-128.m3u8"
"#;

    fn base() -> Url {
        Url::parse("https://ndrint.akamaized.net/hls/live/2020766/ndr_int/master.m3u8").unwrap()
    }

    #[test]
    fn full_hd_rounded_up_to_whole_blocks_counts() {
        let base = Url::parse("https://x.test/m.m3u8").unwrap();
        let text = |h: u32| {
            format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION=1920x{h}\nv.m3u8\n")
        };
        assert_eq!(choose(&base, &text(1084)).unwrap().height, Some(1084));
        assert!(choose(&base, &text(1440)).is_err());
    }

    /// Many broadcasters state no resolution: then bandwidth decides, but a stated height
    /// always takes precedence.
    #[test]
    fn variants_without_a_resolution() {
        let base = Url::parse("https://s.test/a/m.m3u8").unwrap();
        let none = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=9\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=90\nhigh.m3u8\n";
        let c = choose(&base, none).unwrap();
        assert_eq!(
            (c.video.as_str(), c.height),
            ("https://s.test/a/high.m3u8", None)
        );
        let mixed = format!("{none}#EXT-X-STREAM-INF:BANDWIDTH=5,RESOLUTION=1280x720\nhd.m3u8\n");
        let c = choose(&base, &mixed).unwrap();
        assert_eq!((c.video.path(), c.height), ("/a/hd.m3u8", Some(720)));
        let uhd = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=5,RESOLUTION=3840x2160\nuhd.m3u8\n";
        assert!(choose(&base, uhd).is_err());
    }

    #[test]
    fn best_variant_with_first_default_audio_track_relative_to_the_redirect() {
        let c = choose(&base(), NDR).unwrap();
        let p = "https://ndrint.akamaized.net/hls/live/2020766/ndr_int/";
        assert_eq!(c.video.as_str(), format!("{p}master-1080p-5000.m3u8"));
        assert_eq!(
            c.audio.as_ref().unwrap().as_str(),
            format!("{p}master-audio1-128.m3u8")
        );
        assert_eq!(c.height, Some(1080));
        let pl = source_playlist(&c, c.audio.as_ref().unwrap());
        // Our own playlist can be read back the same way.
        assert!(pl.contains("CODECS=\"avc1.64002a,mp4a.40.2\",AUDIO=\"a\"\nhttps://"));
        assert_eq!(pl.lines().count(), 4, "{pl}");
    }

    #[test]
    fn muxed_stream_hevc_and_oversize() {
        let t = "#EXTM3U\n\
            #EXT-X-STREAM-INF:BANDWIDTH=9,CODECS=\"hvc1.1,mp4a.40.2\",RESOLUTION=1920x1080\nhevc.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=8,CODECS=\"avc1.64,mp4a.40.2\",RESOLUTION=3840x2160\nuhd.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5,CODECS=\"avc1.64,mp4a.40.2\",RESOLUTION=1280x720\n02.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5,CODECS=\"avc1.64,mp4a.40.2\",RESOLUTION=1280x720\nfallback.m3u8\n";
        let c = choose(&base(), t).unwrap();
        assert!(
            c.video.as_str().ends_with("/ndr_int/02.m3u8"),
            "{}",
            c.video
        );
        assert_eq!((c.audio, c.height), (None, Some(720)));
    }

    #[test]
    fn list_without_variants_is_itself_the_stream() {
        let c = choose(&base(), "#EXTM3U\n#EXTINF:10,\na.ts\n").unwrap();
        assert_eq!((c.video, c.audio), (base(), None));
    }

    #[test]
    fn unusable_lists_are_rejected() {
        for t in [
            "<html>Blocked</html>",
            "",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION=1920x1080\n",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION=1920x1080\nfile:///etc/passwd\n",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION=1920x1080\nhttp://x/y.m3u8\n",
        ] {
            assert!(choose(&base(), t).is_err(), "{t:?}");
        }
    }

    #[test]
    fn attributes_with_a_comma_in_quotes() {
        let a = r#"BANDWIDTH=5,CODECS="avc1,mp4a",RESOLUTION=1x2"#;
        assert_eq!(attr(a, "CODECS"), Some("avc1,mp4a"));
        assert_eq!(attr(a, "RESOLUTION"), Some("1x2"));
        assert_eq!(attr(a, "AUDIO"), None);
        assert_eq!(attr("X=\"open", "X"), None);
    }

    /// Redirect, relative addresses and the small playlist over real HTTP.
    #[tokio::test]
    async fn open_over_http_with_a_redirect() {
        use axum::{response::Redirect, routing::get, Router};
        let app = Router::new()
            .route(
                "/de/m.m3u8",
                get(|| async { Redirect::temporary("/int/m.m3u8") }),
            )
            .route("/int/m.m3u8", get(|| async { NDR }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await });
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("hls");
        let r = resolve(Path::new("curl"), &format!("http://{addr}/de/m.m3u8"), &dir)
            .await
            .unwrap();
        assert!(r.direct && r.is_live && r.video_url == r.audio_url);
        let pl = std::fs::read_to_string(&r.video_url).unwrap();
        assert!(
            pl.contains(&format!("http://{addr}/int/master-1080p-5000.m3u8")),
            "{pl}"
        );
        let e = resolve(Path::new("curl"), &format!("http://{addr}/missing"), &dir)
            .await
            .unwrap_err();
        assert!(e.contains("404"), "{e}");
    }
}
