//! Metadata of single videos: duration (ffprobe) and title (oEmbed).

use std::path::Path;
use std::time::Duration;

use tokio::process::Command;

use crate::process::{self, ProcError, RunOpts};

use crate::tools::Tools;

/// Timeout for measuring the duration locally (ffprobe).
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);

/// Duration of a cached audio file in whole seconds via ffprobe: local, without network or JS
/// runtime.
pub(super) async fn probe_duration(tools: &Tools, path: &Path) -> Option<i64> {
    let mut cmd = Command::new(tools.ffprobe());
    cmd.args([
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "default=nw=1:nk=1",
    ])
    .arg(path);
    let out = match process::run(cmd, RunOpts::new(PROBE_TIMEOUT).max_output(4 << 10)).await {
        Ok(o) => o,
        Err(e) => {
            log_tool_error("ffprobe", &e);
            return None;
        }
    };
    let secs: f64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    (secs.is_finite() && secs >= 0.0).then_some(secs.round() as i64)
}

/// Logs tool errors: a missing binary is expected (development machine) and only `debug`,
/// everything else is `warn`.
fn log_tool_error(tool: &str, e: &ProcError) {
    match e {
        ProcError::Spawn { .. } => tracing::debug!(tool, error = %e, "could not start the tool"),
        _ => tracing::warn!(tool, error = %e, "tool failed"),
    }
}

/// The real video title via YouTube oEmbed (curl, no JS runtime needed). `None` on error or an
/// empty title.
pub(super) async fn oembed_title(tools: &Tools, video_url: &str) -> Option<String> {
    let mut api = url::Url::parse("https://www.youtube.com/oembed").ok()?;
    api.query_pairs_mut()
        .append_pair("url", video_url)
        .append_pair("format", "json");
    let args = ["-f", api.as_str()];
    let out = match process::curl(tools.curl(), &args, None, 12, 256 << 10).await {
        Ok(o) => o,
        Err(e) => {
            log_tool_error("curl", &e);
            return None;
        }
    };
    let v: serde_json::Value = serde_json::from_slice(&out).ok()?;
    v.get("title")
        .and_then(|t| t.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}
