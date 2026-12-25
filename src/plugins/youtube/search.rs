//! Search on YouTube through `yt-dlp ytsearchN:` (flat, no download).

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::db;
use crate::error::AppError;
use crate::process::{self, RunOpts};
use crate::tools::{Purpose, Tools, IN_REQUEST};

pub(super) fn router<S>(tools: Tools) -> Router<S> {
    let routes = Router::new().route("/api/v1/youtube/search", get(api_search));
    routes.with_state(tools)
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
}

async fn api_search(
    State(tools): State<Tools>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<Vec<SearchHit>>, AppError> {
    validate_query(&q.q).map_err(AppError::BadRequest)?;
    let hits = search_youtube(&tools, &q.q).await;
    Ok(Json(hits.map_err(AppError::Unavailable)?))
}

const NO_ANSWER: &str = "YouTube did not answer. Please try again.";
/// Number of YouTube search results.
const SEARCH_RESULTS: usize = 10;
/// At most two searches at a time (limited resources on the Pi).
static SEARCH_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// A search result (fields in alphabetical order).
#[derive(Debug, Clone, PartialEq, Serialize)]
struct SearchHit {
    channel: Option<String>,
    duration: Option<i64>,
    title: String,
    views: Option<u64>,
    yt_id: String,
}

/// Reads yt-dlp's flat response (`-J --flat-playlist`; fields checked with yt-dlp 2026.10.26: id,
/// title, duration, channel, live_status, view_count). Live streams and premieres are dropped (they
/// cannot be downloaded as a file), and so are invalid IDs.
fn parse_search(json: &[u8]) -> Vec<SearchHit> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(entries) = v.get("entries").and_then(|e| e.as_array()) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter(|e| {
            !matches!(
                e.get("live_status").and_then(|s| s.as_str()),
                Some("is_live" | "is_upcoming")
            )
        })
        .filter_map(|e| {
            let id = e.get("id")?.as_str()?;
            db::YtId::parse(id).ok()?;
            Some(SearchHit {
                channel: e
                    .get("channel")
                    .or_else(|| e.get("uploader"))
                    .and_then(|c| c.as_str())
                    .map(str::to_string),
                duration: e
                    .get("duration")
                    .and_then(|d| d.as_f64())
                    .map(|d| d.round() as i64),
                title: e
                    .get("title")
                    .and_then(|t| t.as_str())
                    .unwrap_or(id)
                    .to_string(),
                views: e.get("view_count").and_then(|c| c.as_u64()),
                yt_id: id.to_string(),
            })
        })
        .collect()
}

/// Checks the search term (1 to 100 characters, no control characters).
fn validate_query(q: &str) -> Result<String, String> {
    let q = q.trim();
    if q.is_empty() {
        return Err("search term is missing".into());
    }
    if q.chars().count() > 100 {
        return Err("search term is too long (max 100 characters)".into());
    }
    if q.chars().any(char::is_control) {
        return Err("invalid characters in the search term".into());
    }
    Ok(q.to_string())
}

/// YouTube search without a download.
async fn search_youtube(tools: &Tools, q: &str) -> Result<Vec<SearchHit>, String> {
    let q = validate_query(q)?;
    // The limit covers waiting for a slot as well: the caller waits for both.
    let start = Instant::now();
    let _slot = tokio::time::timeout(IN_REQUEST, SEARCH_SLOTS.acquire())
        .await
        .map_err(|_| NO_ANSWER.to_string())?
        .map_err(|_| "search not available".to_string())?;
    let left = IN_REQUEST.saturating_sub(start.elapsed());
    let mut cmd = tools
        .ytdlp(Purpose::Other)
        .map_err(|d| format!("YouTube search: {d}"))?;
    cmd.args(["--flat-playlist", "-J", "--no-warnings"])
        .arg(format!("ytsearch{SEARCH_RESULTS}:{q}"));
    let run = process::run(cmd, RunOpts::new(left).max_output(4 << 20));
    let out = run.await.map_err(|e| {
        let e = e.to_string();
        tools.gate().report_failure(&e, Purpose::Other);
        tracing::warn!(error = %e, "YouTube search failed");
        NO_ANSWER.to_string()
    })?;
    tools.gate().report_success();
    Ok(parse_search(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_reads_results_and_skips_live() {
        let js = br#"{"_type":"playlist","entries":[
            {"id":"UM4mcdNMnss","title":"1940s Jazz","duration":14289.0,"channel":"Lepreezy","live_status":null,"view_count":1160620},
            {"id":"LIVELIVELIV","title":"Live","live_status":"is_live"},
            {"id":"bad id","title":"x"},
            {"id":"aaaaaaaaaaa","uploader":"U"}]}"#;
        let hits = parse_search(js);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].yt_id, "UM4mcdNMnss");
        assert_eq!(hits[0].duration, Some(14289));
        assert_eq!(hits[0].views, Some(1160620));
        assert_eq!(hits[1].channel.as_deref(), Some("U"));
        assert_eq!(hits[1].title, "aaaaaaaaaaa");
        assert!(parse_search(b"not json").is_empty());
    }

    /// yt-dlp hangs: every search gets its answer within the limit, also one that waits for a
    /// free slot.
    #[tokio::test(start_paused = true)]
    async fn a_hanging_search_says_so_in_time() {
        let dir = tempfile::tempdir().unwrap();
        let ytdlp = dir.path().join("yt-dlp");
        crate::test_support::write_script(&ytdlp, "#!/bin/sh\nexec sleep 600\n");
        let tools = Tools::for_test(ytdlp, dir.path().into());
        let start = Instant::now();
        let search = || search_youtube(&tools, "jazz");
        let all = tokio::join!(search(), search(), search());
        for hits in [all.0, all.1, all.2] {
            assert_eq!(hits.unwrap_err(), NO_ANSWER);
        }
        let took = start.elapsed();
        assert!(took < crate::router::REQUEST_LIMIT, "{took:?}");
    }

    #[test]
    fn search_term_is_validated() {
        assert_eq!(validate_query("  jazz  ").unwrap(), "jazz");
        assert!(validate_query("").is_err());
        assert!(validate_query(&"x".repeat(101)).is_err());
        assert!(validate_query("a\nb").is_err());
    }
}
