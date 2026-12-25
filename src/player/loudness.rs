//! Measures each library file once with ffmpeg `ebur128` (EBU R128, integrated loudness + peak). The
//! engine levels with it during playback (gain + limiter, `audio::leveled`); the MP3s are not
//! modified.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::db;
use crate::process::{self, RunOpts};
use crate::AppState;

/// Reads integrated loudness (LUFS) and peak (dBFS) from the summary of ffmpeg `ebur128=peak=true`
/// (format checked with ffmpeg 7.1.5: "Summary:", followed by "I: … LUFS" and "Peak: … dBFS").
pub fn parse_ebur128(stderr: &str) -> Option<(f64, f64)> {
    let summary = &stderr[stderr.rfind("Summary:")?..];
    let mut lufs = None;
    let mut peak = None;
    for line in summary.lines() {
        let l = line.trim();
        if let Some(v) = l.strip_prefix("I:") {
            lufs = v
                .trim()
                .strip_suffix("LUFS")
                .and_then(|x| x.trim().parse::<f64>().ok());
        } else if let Some(v) = l.strip_prefix("Peak:") {
            peak = v
                .trim()
                .strip_suffix("dBFS")
                .and_then(|x| x.trim().parse::<f64>().ok());
        }
    }
    Some((lufs?, peak?))
}

/// Measures a file (at low priority, so that playback and downloads go first).
pub async fn measure_loudness(ffmpeg: &Path, file: &Path) -> Result<(f64, f64), String> {
    let mut cmd = tokio::process::Command::new("nice");
    cmd.arg("-n")
        .arg("19")
        .arg(ffmpeg)
        .args(["-hide_banner", "-nostats", "-i"])
        .arg(file)
        .args(["-af", "ebur128=peak=true:framelog=quiet", "-f", "null", "-"]);
    let out = process::run(
        cmd,
        RunOpts::new(Duration::from_secs(30 * 60)).max_output(256 * 1024),
    )
    .await
    .map_err(|e| e.to_string())?;
    let err = String::from_utf8_lossy(&out.stderr);
    match parse_ebur128(&err) {
        Some((l, p)) if l.is_finite() && p.is_finite() => Ok((l, p)),
        Some(_) => Err("silence (no measurement)".into()),
        None => Err("no ebur128 summary".into()),
    }
}

/// Library files without a measurement (yt_id), sorted.
pub fn unmeasured(names: &[String], measured: &HashMap<String, (f64, f64)>) -> Vec<String> {
    let mut v: Vec<String> = names
        .iter()
        .filter_map(|n| n.strip_suffix(".mp3"))
        .filter(|s| db::YtId::parse(s).is_ok() && !measured.contains_key(*s))
        .map(str::to_string)
        .collect();
    v.sort();
    v
}

/// Background task: measures new library files one after another and then rebuilds the plan (the
/// engine uses the gain from the next track on). Runs forever.
pub async fn loudness_worker(state: Arc<AppState>) {
    let media = crate::audio::media_dir();
    let lib = crate::library::library_dir(&media);
    let ffmpeg = crate::tools::Tools::from_env().ffmpeg();
    // Do not retry failed measurements in a loop (again after 6 h).
    let mut failed: HashMap<String, std::time::Instant> = HashMap::new();
    loop {
        // Reading the directory blocks: keep it off the async worker.
        let dir = lib.clone();
        let names: Vec<String> = tokio::task::spawn_blocking(move || {
            std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.filter_map(|e| e.ok())
                        .filter_map(|e| e.file_name().to_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        let measured = db::try_loudness_all(&state.db).unwrap_or_default();
        failed.retain(|_, at| at.elapsed() < Duration::from_secs(6 * 3600));
        let next = unmeasured(&names, &measured)
            .into_iter()
            .find(|y| !failed.contains_key(y));
        let Some(yt) = next else {
            tokio::time::sleep(Duration::from_secs(60)).await;
            continue;
        };
        let file = lib.join(format!("{yt}.mp3"));
        match measure_loudness(&ffmpeg, &file).await {
            Ok((lufs, peak)) => {
                if let Err(e) = db::try_loudness_set(&state.db, &yt, lufs, peak, db::now()) {
                    tracing::warn!(error = %e, "Loudness not saved");
                } else {
                    tracing::info!(yt_id = %yt, lufs, peak, gain = crate::audio::loudness_gain(lufs), "Loudness measured");
                    if let Err(e) = crate::audio::try_rebuild_plan(&state.db, &state.plan) {
                        tracing::warn!(error = %e, "Plan not rebuilt after the loudness measurement");
                    }
                }
            }
            Err(e) => {
                tracing::warn!(yt_id = %yt, error = %e, "Loudness could not be measured");
                failed.insert(yt, std::time::Instant::now());
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The measurement runs the given ffmpeg at the lowest priority with exactly these arguments.
    #[tokio::test]
    async fn loudness_is_measured_with_these_arguments() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (tool, seen) = (dir.path().join("ffmpeg"), dir.path().join("seen"));
        let script = format!(
            "#!/bin/sh\necho \"$@\" > {}\necho 'Summary:' >&2\necho '    I:         -27.7 LUFS' >&2\necho '    Peak:      -23.5 dBFS' >&2\n",
            seen.display()
        );
        std::fs::write(&tool, script).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let measured = measure_loudness(&tool, Path::new("/music/a.mp3")).await;
        assert_eq!(measured, Ok((-27.7, -23.5)));
        assert_eq!(
            std::fs::read_to_string(seen).unwrap().trim(),
            "-hide_banner -nostats -i /music/a.mp3 -af ebur128=peak=true:framelog=quiet -f null -"
        );
    }

    #[test]
    fn ebur128_summary_is_read() {
        // Excerpt of real output (ffmpeg 7.1.5).
        let s = "[Parsed_ebur128_0 @ 0x7f] Summary:\n\n  Integrated loudness:\n    I:         -27.7 LUFS\n    Threshold: -37.7 LUFS\n\n  Loudness range:\n    LRA:         0.0 LU\n\n  True peak:\n    Peak:      -23.5 dBFS\n[out#0/null @ 0x55] video:0KiB";
        assert_eq!(parse_ebur128(s), Some((-27.7, -23.5)));
        assert_eq!(parse_ebur128("nothing here"), None);
        assert_eq!(
            parse_ebur128("Summary:\n I: -5 LUFS\n"),
            None,
            "peak is missing"
        );
    }

    #[test]
    fn unmeasured_files() {
        let names = vec![
            "bbbbbbbbbbb.mp3".to_string(),
            "aaaaaaaaaaa.mp3".to_string(),
            ".incoming".to_string(),
            "x.txt".to_string(),
        ];
        let mut m = HashMap::new();
        m.insert("bbbbbbbbbbb".to_string(), (-14.0, -1.0));
        assert_eq!(unmeasured(&names, &m), vec!["aaaaaaaaaaa".to_string()]);
    }
}
