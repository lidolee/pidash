//! Shared test data of the live TV modules.

use super::ytdlp::Resolved;

/// Excerpt of a real googlevideo HLS segment URL (formats 270 and 234).
pub(super) const SEG_V: &str = "https://rr4---sn-example.googlevideo.com/videoplayback/id/gCNeDWCI0vo.5/itag/270/source/yt_live_broadcast/expire/1794891462/ei/x/sq/1902695/goap/x";
pub(super) const SEG_A: &str = "https://rr4---sn-example.googlevideo.com/videoplayback/id/gCNeDWCI0vo.5/itag/234/source/yt_live_broadcast/expire/1794891465/ei/x/sq/1902695/goap/x";

pub(super) fn resolved() -> Resolved {
    Resolved {
        video_url: "https://m.example/v/expire/1794891448/x.m3u8".into(),
        audio_url: "https://m.example/a/expire/1794891450/x.m3u8".into(),
        video_format: "270".into(),
        audio_format: "234".into(),
        height: Some(1080),
        is_live: true,
        video_headers: Vec::new(),
        audio_headers: Vec::new(),
        direct: false,
    }
}
