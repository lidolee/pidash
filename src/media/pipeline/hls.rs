//! HLS directory of a pipeline: name check of the route, and reading and normalizing the playlist.

use super::PLAYLIST;

/// Kind of an allowed file in the HLS directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HlsFile {
    Playlist,
    Segment,
}

impl HlsFile {
    pub fn content_type(self) -> &'static str {
        match self {
            HlsFile::Playlist => "application/vnd.apple.mpegurl",
            HlsFile::Segment => "video/mp2t",
        }
    }
}

/// Strict name check for the HLS route: exactly `live.m3u8` or `seg<1..9 digits>.ts`.
/// Everything else (path separators, `..`, other extensions, percent-encoding) is `None`; no
/// file is ever accessed under a free-form name.
pub fn hls_file(name: &str) -> Option<HlsFile> {
    if name == PLAYLIST {
        return Some(HlsFile::Playlist);
    }
    let digits = name.strip_prefix("seg")?.strip_suffix(".ts")?;
    ((1..=9).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(HlsFile::Segment)
}

/// PDT timestamp (`2026-11-17T00:04:06.541+0100`, also `+01:00`/`Z`) as Unix milliseconds.
pub fn parse_pdt(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    chrono::DateTime::parse_from_rfc3339(raw)
        .or_else(|_| chrono::DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .ok()
        .map(|d| d.timestamp_millis())
}

/// Key data of a media playlist.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaylistInfo {
    pub media_sequence: u64,
    /// PDT of the first listed segment (ms).
    pub first_pdt_ms: Option<i64>,
    pub segments: usize,
}

/// Reads `#EXT-X-MEDIA-SEQUENCE`, the first PDT and the number of segments.
pub fn parse_playlist(text: &str) -> PlaylistInfo {
    let mut info = PlaylistInfo::default();
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            info.media_sequence = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
            if info.first_pdt_ms.is_none() && info.segments == 0 {
                info.first_pdt_ms = parse_pdt(v);
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            info.segments += 1;
        }
    }
    info
}

/// Writes every PDT as ISO 8601 in UTC with `Z` (ffmpeg writes `+0100` without a colon; that is
/// not an ECMAScript date format, and `Date.parse` does not handle it reliably in every
/// browser). Everything else stays byte for byte the same.
pub fn normalize_playlist(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let (body, nl) = match line.strip_suffix('\n') {
            Some(b) => (b, "\n"),
            None => (line, ""),
        };
        let fixed = body
            .strip_prefix("#EXT-X-PROGRAM-DATE-TIME:")
            .and_then(parse_pdt)
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|d| {
                format!(
                    "#EXT-X-PROGRAM-DATE-TIME:{}",
                    d.format("%Y-%m-%dT%H:%M:%S%.3fZ")
                )
            });
        out.push_str(fixed.as_deref().unwrap_or(body));
        out.push_str(nl);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_route_allows_only_playlist_and_segments() {
        assert_eq!(hls_file("live.m3u8"), Some(HlsFile::Playlist));
        assert_eq!(hls_file("seg000000.ts"), Some(HlsFile::Segment));
        assert_eq!(hls_file("seg1.ts"), Some(HlsFile::Segment));
        for bad in [
            "",
            "..",
            "../live.m3u8",
            "/etc/passwd",
            "live.m3u8/",
            "LIVE.M3U8",
            "other.m3u8",
            "seg.ts",
            "seg0000000000.ts",
            "seg00a.ts",
            "seg001.ts.bak",
            "seg001.mp4",
            "seg-1.ts",
            "seg%30.ts",
            "..%2fseg1.ts",
            "seg1.ts\0",
            "x/seg1.ts",
            "seg 1.ts",
        ] {
            assert_eq!(hls_file(bad), None, "{bad:?}");
        }
        assert_eq!(
            HlsFile::Playlist.content_type(),
            "application/vnd.apple.mpegurl"
        );
        assert_eq!(HlsFile::Segment.content_type(), "video/mp2t");
    }

    /// A playlist as written by ffmpeg 7.1: PDT per segment = predecessor + EXTINF, even after
    /// `delete_segments`.
    const FFMPEG_PLAYLIST: &str = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:4\n#EXTINF:5.000000,\n#EXT-X-PROGRAM-DATE-TIME:2026-11-17T00:04:06.541+0100\ns00004.ts\n#EXTINF:5.000000,\n#EXT-X-PROGRAM-DATE-TIME:2026-11-17T00:04:11.541+0100\ns00005.ts\n";

    #[test]
    fn pdt_formats_are_read() {
        let ms = 1_794_870_246_541; // 2026-11-16T23:04:06.541Z
        assert_eq!(parse_pdt("2026-11-17T00:04:06.541+0100"), Some(ms));
        assert_eq!(parse_pdt("2026-11-17T00:04:06.541+01:00"), Some(ms));
        assert_eq!(parse_pdt("2026-11-16T23:04:06.541Z"), Some(ms));
        assert_eq!(parse_pdt("yesterday"), None);
    }

    #[test]
    fn playlist_info_and_normalization_to_utc() {
        let i = parse_playlist(FFMPEG_PLAYLIST);
        assert_eq!(i.media_sequence, 4);
        assert_eq!(i.segments, 2);
        assert_eq!(i.first_pdt_ms, Some(1_794_870_246_541));

        let n = normalize_playlist(FFMPEG_PLAYLIST);
        assert!(
            n.contains("#EXT-X-PROGRAM-DATE-TIME:2026-11-16T23:04:06.541Z\n"),
            "{n}"
        );
        assert!(
            n.contains("#EXT-X-PROGRAM-DATE-TIME:2026-11-16T23:04:11.541Z\n"),
            "{n}"
        );
        assert!(!n.contains("+0100"));
        // Everything but the PDT lines stays the same.
        let strip = |t: &str| {
            t.lines()
                .filter(|l| !l.starts_with("#EXT-X-PROGRAM"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(strip(&n), strip(FFMPEG_PLAYLIST));
        assert_eq!(parse_playlist(&n).first_pdt_ms, i.first_pdt_ms);
    }
}
