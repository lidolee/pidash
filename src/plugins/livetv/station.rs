//! The directory of stations that serve their own stream openly: they start without YouTube
//! (`crate::media::pipeline` opens them directly).

use std::sync::LazyLock;

/// A station from `stations.json`. `id` has the shape of a video id ([`crate::db::YtId`]) so
/// that source, database and routes work unchanged: for stations saved as a YouTube link it is
/// that link's id, otherwise an id of our own with [`OWN_ID`].
#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Station {
    pub id: String,
    pub title: String,
    /// Country (group in the UI).
    pub group: String,
    pub url: String,
    /// Id for the current programme ([`super::epg`]).
    #[serde(default)]
    pub epg: Option<String>,
    /// Visible in the directory (Full HD; Lebanon and Algeria any size).
    #[serde(default = "yes")]
    pub listed: bool,
}

fn yes() -> bool {
    true
}

/// Prefix of our own ids (not a YouTube video, no thumbnail there).
pub const OWN_ID: &str = "tv-";

/// All stations. Generated and checked by `scripts/update-stations.py`, the only source of the
/// addresses: <https://github.com/iptv-org/iptv>. The file is built in and tested
/// (`stations_have_valid_unique_ids_and_https`).
static STATIONS: LazyLock<Vec<Station>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("stations.json")).unwrap_or_else(|e| {
        tracing::error!(error = %e, "stations.json is unreadable");
        Vec::new()
    })
});

pub fn all() -> &'static [Station] {
    &STATIONS
}

pub fn by_id(id: &str) -> Option<&'static Station> {
    STATIONS.iter().find(|s| s.id == id)
}

/// Is `id` fetched directly from the broadcaster? This includes a saved station that is no
/// longer in the directory: it plays from its stored address.
pub fn is_station(id: &str, url: &str) -> bool {
    by_id(id).is_some() || !url.contains("youtube.com/") && !url.contains("youtu.be/")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::process::{self, RunOpts};

    #[test]
    fn stations_have_valid_unique_ids_and_https() {
        assert!(all().len() > 100, "{}", all().len());
        let mut ids = std::collections::HashSet::new();
        let mut titles = std::collections::HashSet::new();
        for s in all() {
            assert!(crate::db::YtId::parse(&s.id).is_ok(), "{}", s.id);
            assert!(s.url.starts_with("https://"), "{}", s.url);
            assert!(!s.title.is_empty() && !s.group.is_empty());
            assert!(ids.insert(&s.id), "{}", s.id);
            assert!(titles.insert((&s.group, &s.title)), "{}", s.title);
        }
        assert_eq!(by_id("tv-daserste").unwrap().title, "Das Erste");
        assert_eq!(by_id("gCNeDWCI0vo").unwrap().epg.as_deref(), Some("15"));
        assert!(
            !by_id("CQ3KsEbsYHs").unwrap().listed,
            "Euronews is only 720p"
        );
        assert_eq!(by_id("aaaaaaaaaaa"), None);
        // Saved but no longer in the directory: still plays directly.
        assert!(is_station("tv-removed", "https://example.org/a.m3u8"));
        assert!(!is_station(
            "tv-removed",
            "https://www.youtube.com/watch?v=tv-removed"
        ));
        assert!(is_station("aaaaaaaaaaa", "https://example.org/a.m3u8"));
    }

    const MAIN: [&str; 7] = [
        "tv-daserste",
        "tv-brfernse",
        "tv-hrfernse",
        "tv-ndrferns",
        "tv-wdrferns",
        "tv-ardalpha",
        "tv-onetvlib",
    ];

    /// Manual network test: every station delivers picture and sound with the real ffmpeg
    /// arguments. `cargo test all_stations_live -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "needs internet and ffmpeg"]
    async fn all_stations_live() {
        let ffmpeg = std::env::var("FFMPEG").unwrap_or_else(|_| "ffmpeg".into());
        let mut jobs = tokio::task::JoinSet::new();
        // `ALL=1`: the whole directory, otherwise the main stations.
        let whole = std::env::var_os("ALL").is_some();
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(12));
        for s in all()
            .iter()
            .filter(|s| whole || !s.id.starts_with("tv-") || MAIN.contains(&s.id.as_str()))
        {
            let (ffmpeg, gate) = (ffmpeg.clone(), gate.clone());
            jobs.spawn(async move {
                let _p = gate.acquire_owned().await;
                let d = tempfile::tempdir().unwrap();
                let t = std::time::Instant::now();
                let opened = crate::media::pipeline::direct_args(&s.url, d.path()).await;
                let (height, mut args) = match opened {
                    Ok(r) => r,
                    Err(e) => return (s.title.as_str(), Err(e)),
                };
                args.splice(0..0, ["-t".into(), "8".into()]);
                let mut c = tokio::process::Command::new(ffmpeg);
                c.args(args);
                let o = process::run(
                    c,
                    RunOpts::new(Duration::from_secs(40)).max_output(64 << 20),
                )
                .await
                .map_err(|e| e.to_string());
                let segs = std::fs::read_to_string(d.path().join(crate::media::pipeline::PLAYLIST))
                    .map_or(0, |p| p.matches("#EXTINF").count());
                match o {
                    Ok(o) if segs > 0 && o.stdout.len() > 48_000 * 8 * 5 => Ok(format!(
                        "{:?} {segs} segments, {:.1} s of audio, {:.1} s",
                        height,
                        o.stdout.len() as f64 / 384_000.0,
                        t.elapsed().as_secs_f64()
                    )),
                    Ok(o) => Err(format!(
                        "{segs} segments, {} bytes of audio",
                        o.stdout.len()
                    )),
                    Err(e) => Err(e),
                }
                .map_or_else(
                    |e| (s.title.as_str(), Err(e)),
                    |o| (s.title.as_str(), Ok(o)),
                )
            });
        }
        let all = jobs.join_all().await;
        for (t, r) in &all {
            println!("{t}: {r:?}");
        }
        assert!(all.iter().all(|(_, r)| r.is_ok()));
    }
}
