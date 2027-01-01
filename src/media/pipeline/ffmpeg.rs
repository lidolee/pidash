//! The ffmpeg pipeline: arguments and the check of the start segments (pure functions;
//! the supervisor starts it).

use std::path::Path;

use super::ytdlp::Resolved;
use super::PLAYLIST;

/// `-rw_timeout` (µs) per input: a half-open request is aborted after 15 s.
const RW_TIMEOUT_US: &str = "15000000";

/// Segments in the window (5 s segments of the source -> ≈ 30 s of RAM under /run).
const HLS_LIST_SIZE: &str = "6";

/// ffmpeg arguments of the pipeline: remux the video (no transcoding) as HLS with
/// `#EXT-X-PROGRAM-DATE-TIME`, audio as f32le 48 kHz stereo on stdout. `-loglevel info` because
/// at that level the HLS demuxer reports "Opening '…' for reading" for each segment
/// ([`opened_segment`]).
pub fn pipeline_args(r: &Resolved, dir: &Path, start_secs: Option<f64>) -> Vec<String> {
    let seg = dir.join("seg%06d.ts");
    let pl = dir.join(PLAYLIST);
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "info"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    // Per input: optionally the start position (a normal video after a restart; as an input
    // option before `-i` so that video and audio start at the same point), timeout, URL. A
    // format with both picture and sound uses a single input for both.
    let muxed = r.video_url == r.audio_url;
    let inputs: &[(&String, &Vec<(String, String)>)] = if muxed {
        &[(&r.video_url, &r.video_headers)]
    } else {
        &[
            (&r.video_url, &r.video_headers),
            (&r.audio_url, &r.audio_headers),
        ]
    };
    for &(url, headers) in inputs {
        if let Some(ss) = start_secs.filter(|s| *s > 0.0) {
            a.push("-ss".into());
            a.push(format!("{ss:.3}"));
        }
        if r.direct && url.starts_with('/') {
            // Our own small playlist (stations with separate audio): a local file containing
            // https addresses. Only the HTTP input knows `-rw_timeout`; if something hangs
            // here, the supervisor's stall limit applies.
            let list = [
                "-protocol_whitelist",
                "file,http,https,tcp,tls,crypto",
                "-i",
            ];
            a.extend(list.iter().map(|s| s.to_string()));
            a.push(url.clone());
        } else {
            a.extend(input_args(url, headers));
        }
    }
    a.extend(
        [
            "-map",
            "0:v:0",
            "-c:v",
            "copy",
            "-f",
            "hls",
            "-hls_time",
            "2",
            "-hls_list_size",
            HLS_LIST_SIZE,
            "-hls_flags",
            "program_date_time+delete_segments+independent_segments+temp_file",
            "-hls_segment_filename",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    a.push(seg.to_string_lossy().into_owned());
    a.push(pl.to_string_lossy().into_owned());
    a.extend(
        ["-map", if muxed { "0:a:0" } else { "1:a:0" }]
            .iter()
            .map(|s| s.to_string()),
    );
    if r.direct {
        // With stations, the audio starts up to 0.16 s after the picture (measured on the Pi).
        // Pad with silence so that PCM frame 0 belongs to picture time 0.
        a.extend(["-af".to_string(), "aresample=first_pts=0".to_string()]);
    }
    a.extend(
        ["-f", "f32le", "-ar", "48000", "-ac", "2", "pipe:1"]
            .iter()
            .map(|s| s.to_string()),
    );
    a
}

/// One input: the headers from yt-dlp and the timeout for an address on the web, neither for a
/// file of the device (a stored video, [`super::store`]): a local input does not know these
/// options.
pub fn input_args(url: &str, headers: &[(String, String)]) -> Vec<String> {
    let mut a = Vec::new();
    if url.starts_with("https://") || url.starts_with("http://") {
        let mut extra = String::new();
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("user-agent") {
                a.push("-user_agent".into());
                a.push(v.clone());
            } else {
                extra.push_str(&format!("{k}: {v}\r\n"));
            }
        }
        if !extra.is_empty() {
            a.push("-headers".into());
            a.push(extra);
        }
        a.extend(["-rw_timeout".to_string(), RW_TIMEOUT_US.to_string()]);
    }
    a.push("-i".into());
    a.push(url.to_owned());
    a
}

/// `(itag, sq)` from an ffmpeg line `[hls @ …] Opening '<url>' for reading` with a googlevideo
/// URL (`…/itag/<n>/…/sq/<n>/…`).
pub fn opened_segment(line: &str) -> Option<(String, u64)> {
    let start = line.find("Opening '")? + "Opening '".len();
    let rest = &line[start..];
    let url = &rest[..rest.find('\'')?];
    let seg = |key: &str| -> Option<String> {
        let i = url.find(key)? + key.len();
        Some(
            url[i..]
                .chars()
                .take_while(|c| *c != '/' && *c != '?' && *c != '&')
                .collect(),
        )
    };
    let itag = seg("/itag/")?;
    let sq = seg("/sq/")?.parse().ok()?;
    Some((itag, sq))
}

/// Result of checking whether video and audio start at the same segment number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    /// Not both seen yet.
    Pending,
    Aligned,
    /// Different start segments: A/V would be off by whole segments -> restart.
    Misaligned {
        video: u64,
        audio: u64,
    },
}

/// First segment number per format (from [`opened_segment`] lines).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartSeq {
    pub video: Option<u64>,
    pub audio: Option<u64>,
}

impl StartSeq {
    /// Processes a stderr line; only the FIRST number per format counts.
    pub fn feed(&mut self, line: &str, video_itag: &str, audio_itag: &str) {
        if let Some((itag, sq)) = opened_segment(line) {
            if itag == video_itag && itag == audio_itag {
                // One format with picture and sound: always in step.
                self.video.get_or_insert(sq);
                self.audio.get_or_insert(sq);
            } else if itag == video_itag && self.video.is_none() {
                self.video = Some(sq);
            } else if itag == audio_itag && self.audio.is_none() {
                self.audio = Some(sq);
            }
        }
    }

    pub fn verdict(&self) -> Alignment {
        match (self.video, self.audio) {
            (Some(v), Some(a)) if v == a => Alignment::Aligned,
            (Some(video), Some(audio)) => Alignment::Misaligned { video, audio },
            _ => Alignment::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testdata::{resolved, SEG_A, SEG_V};
    use super::super::ytdlp::parse_resolved;
    use super::*;

    #[test]
    fn pipeline_remuxes_video_without_transcoding_and_writes_pcm_to_stdout() {
        let a = pipeline_args(&resolved(), Path::new("/run/pidash/livetv"), None);
        let s = a.join(" ");
        assert!(s.contains("-map 0:v:0 -c:v copy -f hls"), "{s}");
        // temp_file: ffmpeg writes the playlist and segments under temp names first and renames
        // them when complete -> the server never serves partial files.
        assert!(
            s.contains(
                "-hls_flags program_date_time+delete_segments+independent_segments+temp_file"
            ),
            "{s}"
        );
        assert!(
            s.contains(
                "-hls_segment_filename /run/pidash/livetv/seg%06d.ts /run/pidash/livetv/live.m3u8"
            ),
            "{s}"
        );
        assert!(
            s.ends_with("-map 1:a:0 -f f32le -ar 48000 -ac 2 pipe:1"),
            "{s}"
        );
        assert!(
            !s.contains("libx264") && !s.contains("-c:v lib"),
            "no transcoding"
        );
        // Inputs in a fixed order: 0 = video, 1 = audio.
        let i: Vec<usize> = a
            .iter()
            .enumerate()
            .filter(|(_, x)| *x == "-i")
            .map(|(n, _)| n)
            .collect();
        assert_eq!(a[i[0] + 1], resolved().video_url);
        assert_eq!(a[i[1] + 1], resolved().audio_url);
    }

    /// yt-dlp specifies `http_headers` per format (measured on the Pi: User-Agent, Accept,
    /// Accept-Language, Sec-Fetch-Mode). They go before the respective input as `-user_agent`
    /// and `-headers`: safe characters only, http(s) only.
    #[test]
    fn http_headers_from_yt_dlp_are_passed_to_ffmpeg() {
        let json = serde_json::json!({
            "is_live": true,
            "requested_formats": [
                {"format_id": "270", "url": "https://v.test/a", "vcodec": "avc1", "acodec": "none", "height": 1080,
                 "http_headers": {"User-Agent": "Mozilla/5.0 X", "Accept-Language": "en-us,en;q=0.5", "Sec-Fetch-Mode": "navigate"}},
                {"format_id": "234", "url": "https://a.test/b", "vcodec": "none", "acodec": "mp4a.40.2",
                 "http_headers": {"User-Agent": "Mozilla/5.0 X", "X-Bad": "a\r\nInjected: 1"}}
            ]
        });
        let r = parse_resolved(&json.to_string()).unwrap();
        assert!(r
            .video_headers
            .contains(&("User-Agent".into(), "Mozilla/5.0 X".into())));
        assert!(
            !r.audio_headers.iter().any(|(k, _)| k == "X-Bad"),
            "header with CR/LF is dropped: {:?}",
            r.audio_headers
        );
        let a = pipeline_args(&r, Path::new("/d"), None);
        let iv = a.iter().position(|x| x == "https://v.test/a").unwrap();
        let ia = a.iter().position(|x| x == "https://a.test/b").unwrap();
        let before_v = &a[..iv];
        let before_a = &a[iv + 1..ia];
        let ua = before_v.iter().position(|x| x == "-user_agent").unwrap();
        assert_eq!(before_v[ua + 1], "Mozilla/5.0 X");
        let h = before_v.iter().position(|x| x == "-headers").unwrap();
        assert_eq!(
            before_v[h + 1],
            "Accept-Language: en-us,en;q=0.5\r\nSec-Fetch-Mode: navigate\r\n"
        );
        assert!(
            before_a.iter().any(|x| x == "-user_agent"),
            "also before the audio input"
        );
        assert!(
            !before_a.iter().any(|x| x == "-headers"),
            "nothing safe left"
        );
        // Local inputs (tests, file:): no HTTP options (ffmpeg rejects them there).
        let mut local = r.clone();
        local.video_url = "/tmp/v.m3u8".into();
        local.audio_url = "/tmp/a.m3u8".into();
        let s = pipeline_args(&local, Path::new("/d"), None).join(" ");
        assert!(!s.contains("-user_agent") && !s.contains("-headers"), "{s}");
    }

    #[test]
    fn start_position_precedes_both_inputs() {
        let mut vod = resolved();
        vod.is_live = false;
        let s = pipeline_args(&vod, Path::new("/d"), Some(12.5)).join(" ");
        assert_eq!(
            s.matches("-ss 12.500 -rw_timeout 15000000 -i ").count(),
            2,
            "{s}"
        );
        let s0 = pipeline_args(&vod, Path::new("/d"), None).join(" ");
        assert!(!s0.contains("-ss"));
    }

    #[test]
    fn start_segments_are_compared() {
        let line = |u: &str| format!("[hls @ 0x56222d23acc0] Opening '{u}' for reading");
        assert_eq!(opened_segment(&line(SEG_V)), Some(("270".into(), 1902695)));
        assert_eq!(
            opened_segment("[hls @ 0x1] Opening 'src/v000.ts' for reading"),
            None
        );

        let mut s = StartSeq::default();
        assert_eq!(s.verdict(), Alignment::Pending);
        s.feed(&line(SEG_V), "270", "234");
        assert_eq!(s.verdict(), Alignment::Pending);
        s.feed(&line(SEG_A), "270", "234");
        assert_eq!(s.verdict(), Alignment::Aligned);
        // Later segments do not change the start number.
        s.feed(&line(&SEG_A.replace("1902695", "1902696")), "270", "234");
        assert_eq!(s.verdict(), Alignment::Aligned);

        let mut m = StartSeq::default();
        m.feed(&line(SEG_V), "270", "234");
        m.feed(&line(&SEG_A.replace("1902695", "1902696")), "270", "234");
        assert_eq!(
            m.verdict(),
            Alignment::Misaligned {
                video: 1902695,
                audio: 1902696
            }
        );
    }

    /// Every argument of the pipeline, for a live stream, a video continued at a position, a
    /// single format and a station's own stream.
    #[test]
    fn pipeline_arguments_are_unchanged() {
        let dir = Path::new("/run/pidash/livetv");
        let mut live = resolved();
        live.video_headers = vec![
            ("User-Agent".into(), "Mozilla/5.0 X".into()),
            ("Accept-Language".into(), "en-us,en;q=0.5".into()),
        ];
        live.audio_headers = vec![("User-Agent".into(), "Mozilla/5.0 X".into())];
        let mut video = resolved();
        video.is_live = false;
        let mut one = resolved();
        one.audio_url = one.video_url.clone();
        one.audio_format = one.video_format.clone();
        let mut station = one.clone();
        station.direct = true;
        let list = [
            ("live stream", pipeline_args(&live, dir, None)),
            ("video from 12.5 s", pipeline_args(&video, dir, Some(12.5))),
            ("one format", pipeline_args(&one, dir, None)),
            ("station", pipeline_args(&station, dir, None)),
        ];
        let text = list.map(|(name, args)| format!("# {name}\n{args:#?}\n"));
        crate::test_support::assert_golden("src/media/pipeline/pipeline_args.txt", &text.concat());
    }

    #[test]
    fn one_format_with_picture_and_sound_uses_one_input() {
        let mut r = resolved();
        r.audio_url = r.video_url.clone();
        r.audio_format = r.video_format.clone();
        let a = pipeline_args(&r, Path::new("/run/pidash/livetv"), None);
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 1);
        let s = a.join(" ");
        assert!(
            s.ends_with("-map 0:a:0 -f f32le -ar 48000 -ac 2 pipe:1"),
            "{s}"
        );
        let mut st = StartSeq::default();
        let line = format!("[hls @ 0x1] Opening 'https://x.googlevideo.com/videoplayback/itag/{}/sq/42/x' for reading", r.video_format);
        st.feed(&line, &r.video_format, &r.audio_format);
        assert_eq!(st.verdict(), Alignment::Aligned);
    }
}
