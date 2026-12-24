//! Lists a playlist or video URL without downloading (`--flat-playlist`).

use std::time::Duration;

use crate::db::{PlaceholderTrack, YtId};
use crate::process::{self, RunOpts};
use crate::tools::ytgate::Purpose;

use super::metadata::oembed_title;
use crate::media::link::extract_yt_id;
use crate::tools::Tools;

/// Timeout for the quick listing (`--flat-playlist`).
const FLAT_LIST_TIMEOUT: Duration = Duration::from_secs(60);

/// A track enumerated by `--flat-playlist`, in playlist order: video id, (rough) flat title and
/// rough duration. Fast, without a download or JS.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FlatEntry {
    pub(super) id: YtId,
    title: String,
    duration: Option<i64>,
}

impl FlatEntry {
    fn title_opt(&self) -> Option<&str> {
        (!self.title.is_empty()).then_some(self.title.as_str())
    }

    pub(super) fn placeholder(&self) -> PlaceholderTrack {
        PlaceholderTrack {
            yt_id: self.id.as_str().to_string(),
            title: self.title_opt().map(str::to_string),
            duration: self.duration,
        }
    }
}

/// Parses one `--print "%(id)s\t%(title)s\t%(duration)s"` line. The duration (last field) is
/// split off from the right, then the id from the title, so tabs in the title do not shift the
/// duration. Invalid ids (not in the YouTube alphabet) are dropped.
fn parse_flat_line(line: &str) -> Option<FlatEntry> {
    let (head, dur) = line.rsplit_once('\t')?;
    let (id, title) = head.split_once('\t')?;
    let id = YtId::parse(id).ok()?;
    Some(FlatEntry {
        id,
        title: title.to_string(),
        duration: parse_duration(dur),
    })
}

/// Quickly enumerates the video ids of a video or playlist URL (without downloading) in order,
/// with a single yt-dlp `--flat-playlist` query. Exit != 0 is allowed (a playlist with private
/// videos still returns the rest). `Err` = YouTube protection refused the start (no process).
/// The second value: did yt-dlp finish without an error (list complete)?
async fn flat_list(tools: &Tools, url: &str) -> Result<(Vec<FlatEntry>, bool), String> {
    let mut cmd = tools.ytdlp(Purpose::Other).map_err(|d| d.to_string())?;
    cmd.args([
        "--flat-playlist",
        "--no-warnings",
        "--socket-timeout",
        "30",
        "--print",
        "%(id)s\t%(title)s\t%(duration)s",
        "--",
        url,
    ]);
    let opts = RunOpts::new(FLAT_LIST_TIMEOUT)
        .max_output(4 << 20)
        .allow_failure();
    match process::run(cmd, opts).await {
        Ok(o) => {
            let entries: Vec<FlatEntry> = String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(parse_flat_line)
                .collect();
            if entries.is_empty() {
                let err = String::from_utf8_lossy(&o.stderr);
                if tools.gate().report_failure(&err, Purpose::Other) {
                    return Err(crate::tools::ytgate::Denied::Blocked {
                        until_ms: tools.gate().blocked_until_ms().unwrap_or(0),
                    }
                    .to_string());
                }
            } else {
                tools.gate().report_success();
            }
            Ok((entries, o.status.success()))
        }
        Err(e) => {
            tracing::warn!(error = %e, "yt-dlp: listing failed");
            tools.gate().report_failure(&e.to_string(), Purpose::Other);
            Ok((Vec::new(), false))
        }
    }
}

/// Listing with a fallback for a single video in case `--flat-playlist` returns nothing for it:
/// id straight from the URL, title via oEmbed. `Err` = YouTube protection (block or cap), then
/// no oEmbed request either. A playlist address (`list=`) never falls back to its one video.
/// The second value: is the list complete?
pub(super) async fn enumerate(tools: &Tools, url: &str) -> Result<(Vec<FlatEntry>, bool), String> {
    let (entries, complete) = flat_list(tools, url).await?;
    if !entries.is_empty() || url.contains("list=") {
        return Ok((entries, complete));
    }
    Ok((
        match extract_yt_id(url).and_then(|v| YtId::parse(&v).ok()) {
            Some(id) => {
                let title = oembed_title(tools, url).await.unwrap_or_default();
                vec![FlatEntry {
                    id,
                    title,
                    duration: None,
                }]
            }
            None => Vec::new(),
        },
        true,
    ))
}

/// Parses yt-dlp's duration field (`%(duration)s`) into whole seconds. `NA` or any other
/// non-numeric value gives `None`; floats (e.g. `252.0`) are rounded.
fn parse_duration(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if let Ok(n) = s.parse::<i64>() {
        return Some(n);
    }
    s.parse::<f64>()
        .ok()
        .filter(|f| f.is_finite())
        .map(|f| f.round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_flat_line_and_drop_invalid_ids() {
        let e = parse_flat_line("dQw4w9WgXcQ\tTitle\twith tab\t252.0").unwrap();
        assert_eq!(e.id.as_str(), "dQw4w9WgXcQ");
        assert_eq!(e.title, "Title\twith tab");
        assert_eq!(e.duration, Some(252));
        assert_eq!(parse_flat_line("abc\t\tNA").unwrap().duration, None);
        assert!(parse_flat_line("../x\tT\t1").is_none());
        assert!(parse_flat_line("id-only").is_none());
        assert!(parse_flat_line("\tT\t1").is_none());
    }

    #[test]
    fn parse_durations() {
        assert_eq!(parse_duration("252"), Some(252));
        assert_eq!(parse_duration(" 12.6 "), Some(13));
        assert_eq!(parse_duration("NA"), None);
        assert_eq!(parse_duration("inf"), None);
    }
}
