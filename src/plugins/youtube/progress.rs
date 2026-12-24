//! yt-dlp's progress output: the template PiDash asks for and how its lines are read.
//!
//! `--newline` prints progress as new lines, `--progress-template "download:…"` formats it; the
//! fields live under `progress` (README). According to `YoutubeDL.py` (`progress_hooks`) they
//! include `downloaded_bytes`, `total_bytes` ("None if unknown"), `total_bytes_estimate`, `eta`
//! and `speed`. yt-dlp prints missing fields as a placeholder (README `--output-na-placeholder`,
//! default "NA"); the template sets it explicitly via `|NA`.

/// Marker by which PiDash recognizes its own yt-dlp progress lines.
pub(super) const YTDLP_MARKER: &str = "PIDASH-DL";

/// Value for `--progress-template` (one line per progress report): marker, downloaded bytes,
/// total size, estimate, ETA (s), speed (B/s).
pub(super) const YTDLP_PROGRESS_TEMPLATE: &str = "download:PIDASH-DL %(progress.downloaded_bytes|NA)s %(progress.total_bytes|NA)s %(progress.total_bytes_estimate|NA)s %(progress.eta|NA)s %(progress.speed|NA)s";

/// A parsed yt-dlp progress line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DlTick {
    pub(super) downloaded: u64,
    /// Total size: exact, else estimated, else unknown.
    pub(super) total: Option<u64>,
    pub(super) eta_secs: Option<u64>,
    pub(super) speed_bps: Option<u64>,
}

/// Number from a template field: `NA`/empty/unreadable → `None`. yt-dlp gives sizes as
/// integers, estimates and speed sometimes as floats.
fn num(field: &str) -> Option<u64> {
    let v: f64 = field.parse().ok()?;
    (v.is_finite() && v >= 0.0).then(|| v.round() as u64)
}

/// Parses one stdout line of yt-dlp. Only lines with [`YTDLP_MARKER`] count; without a readable
/// byte count there is no result.
pub(super) fn parse_ytdlp_line(line: &str) -> Option<DlTick> {
    let rest = line.trim().strip_prefix(YTDLP_MARKER)?;
    let f: Vec<&str> = rest.split_whitespace().collect();
    if f.len() != 5 {
        return None;
    }
    Some(DlTick {
        downloaded: num(f[0])?,
        total: num(f[1])
            .filter(|&t| t > 0)
            .or_else(|| num(f[2]).filter(|&t| t > 0)),
        eta_secs: num(f[3]),
        speed_bps: num(f[4]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ytdlp_line_with_exact_size() {
        let t = parse_ytdlp_line("PIDASH-DL 1048576 4194304 NA 12 350000.5").unwrap();
        assert_eq!(t.downloaded, 1_048_576);
        assert_eq!(t.total, Some(4_194_304));
        assert_eq!(t.eta_secs, Some(12));
        assert_eq!(t.speed_bps, Some(350_001));
    }

    #[test]
    fn ytdlp_falls_back_to_the_estimate() {
        let t = parse_ytdlp_line("PIDASH-DL 500 NA 2000.0 NA NA").unwrap();
        assert_eq!(t.total, Some(2000));
        assert_eq!((t.eta_secs, t.speed_bps), (None, None));
    }

    #[test]
    fn ytdlp_without_size_has_no_percentage() {
        let t = parse_ytdlp_line("PIDASH-DL 500 NA NA NA NA").unwrap();
        assert_eq!(t.total, None);
    }

    #[test]
    fn ytdlp_foreign_or_broken_lines_are_ignored() {
        assert_eq!(parse_ytdlp_line("[youtube] abc: Downloading webpage"), None);
        assert_eq!(parse_ytdlp_line("PIDASH-DL NA 10 NA NA NA"), None);
        assert_eq!(parse_ytdlp_line("PIDASH-DL 1 2 3"), None);
        assert_eq!(parse_ytdlp_line("PIDASH-DL -5 10 NA NA NA"), None);
    }
}
