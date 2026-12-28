//! Builds the ambient plan from the DB (the only DB access in the audio modules), including
//! loudness leveling.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::RwLock;

use super::state::AmbientPlan;

/// Media directory (ambient track). The same file browsers play from /media/ambient.mp3, so
/// duration and loop position match.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn media_dir() -> PathBuf {
    PathBuf::from(crate::env_config::global().media_dir())
}

/// The user's own music file behind the "local" source. Not bundled: a new device does not have it.
pub fn local_file() -> PathBuf {
    media_dir().join("ambient.mp3")
}

/// Resolved content of a plan (without the version).
struct ResolvedPlan {
    source: String,
    files: Vec<PathBuf>,
    shuffle: bool,
    stream: Option<String>,
    gains: HashMap<String, f32>,
}

pub use crate::db::FAVORITES_SOURCE;

/// Target loudness (like Spotify "Normal" and YouTube: -14 LUFS).
pub const TARGET_LUFS: f64 = -14.0;
/// Highest peak (dBTP) after leveling, enforced by the limiter ([`super::limiter`]) rather than by
/// a smaller gain.
pub const PEAK_CEILING_DB: f64 = -1.0;
/// Strongest boost. The quietest of the 73 measured tracks (-24.6 LUFS) needs +10.6 dB. Beyond that
/// it would mostly add noise and constant limiting.
pub const MAX_BOOST_DB: f64 = 12.0;

/// Linear gain that brings a file with `lufs` to [`TARGET_LUFS`]. The limiter catches peaks above
/// [`PEAK_CEILING_DB`].
pub fn loudness_gain(lufs: f64) -> f32 {
    if !lufs.is_finite() {
        return 1.0;
    }
    10f64.powf((TARGET_LUFS - lufs).min(MAX_BOOST_DB) / 20.0) as f32
}

/// Builds the file list of the active source. "local", or a playlist whose tracks are not
/// downloaded yet, falls back to the local `ambient.mp3`. A source that is not a valid
/// [`PlaylistId`](crate::db::PlaylistId) never becomes a path and falls back to local too. DB
/// errors are propagated.
fn try_resolve_plan(
    db: &crate::db::Db,
    feeds: &[&'static str],
) -> crate::db::DbResult<ResolvedPlan> {
    let media = media_dir();
    let source = crate::db::ambient_source(db)?;
    let shuffle = crate::db::try_kv_get(db, "ambient_shuffle")?
        .map(|v| v != "0")
        .unwrap_or(true);
    // A source with a feed and radio have no file queue. The sound of the first comes from its
    // own pipeline, so `stream` carries the source itself; for radio it is the stream URL, which
    // the engine plays through ffmpeg. Both go to the ambient sink.
    if super::radio::is_fed(feeds, &source) {
        return Ok(ResolvedPlan {
            stream: Some(source.clone()),
            source,
            files: Vec::new(),
            shuffle,
            gains: HashMap::new(),
        });
    }
    if let Some(url) = crate::radio::stream_url(&source) {
        return Ok(ResolvedPlan {
            source,
            files: Vec::new(),
            shuffle,
            stream: Some(url.to_string()),
            gains: HashMap::new(),
        });
    }
    let files = try_files_of(db, &media, &source)?;
    Ok(ResolvedPlan {
        source,
        files,
        shuffle,
        stream: None,
        gains: try_gains(db)?,
    })
}

/// The files a plan for `source` holds: those of the favorites or of the playlist that exist, else
/// the local `ambient.mp3`, whether it exists or not.
fn try_files_of(
    db: &crate::db::Db,
    media: &std::path::Path,
    source: &str,
) -> crate::db::DbResult<Vec<PathBuf>> {
    let tracks = if source == FAVORITES_SOURCE {
        let favorites = crate::db::try_favorite_tracks(db)?;
        favorites.into_iter().map(|(_, t)| t).collect()
    } else if let Ok(pid) = crate::db::PlaylistId::parse(source) {
        crate::db::try_tracks_for(db, pid.as_str())?
    } else {
        Vec::new()
    };
    let mut files: Vec<PathBuf> = tracks
        .into_iter()
        // Drop placeholders (not downloaded yet) and unsafe names.
        .filter_map(|t| crate::library::file_path(media, &t.file))
        .filter(|p| p.exists())
        .collect();
    if files.is_empty() {
        files = vec![media.join("ambient.mp3")];
    }
    Ok(files)
}

/// Would `source`, which plays from files, have one to play right now? A playlist without a
/// downloaded song and "local" stand or fall with the owner's own music file. `media`: see
/// [`media_dir`].
pub fn try_has_file(
    db: &crate::db::Db,
    media: &std::path::Path,
    source: &str,
) -> crate::db::DbResult<bool> {
    let files = try_files_of(db, media, source)?;
    Ok(files.iter().any(|f| f.exists()))
}

/// Is loudness leveling enabled (kv `normalize`, default on)?
fn try_normalize(db: &crate::db::Db) -> crate::db::DbResult<bool> {
    Ok(crate::db::try_kv_get(db, "normalize")?.as_deref() != Some("0"))
}

/// Gains of all measured library files (file name -> gain); empty if leveling is off.
fn try_gains(db: &crate::db::Db) -> crate::db::DbResult<HashMap<String, f32>> {
    if !try_normalize(db)? {
        return Ok(HashMap::new());
    }
    Ok(crate::db::try_loudness_all(db)?
        .into_iter()
        .map(|(yt, (lufs, _peak))| (format!("{yt}.mp3"), loudness_gain(lufs)))
        .collect())
}

/// Recomputes the plan and increments the version, which tells the engine about the change. On a DB
/// error the current plan stays as it is (better to keep playing than to jump to a guessed source)
/// and the error is returned.
pub fn try_rebuild_plan(
    db: &crate::db::Db,
    plan: &Arc<RwLock<AmbientPlan>>,
) -> crate::db::DbResult<()> {
    // Read and write in one go: otherwise an older state (download finished, loudness measured)
    // could overwrite the source that was just selected.
    static ONE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _one = ONE.lock();
    let feeds = plan.read().feeds.clone();
    let r = try_resolve_plan(db, &feeds)?;
    let normalize = try_normalize(db)?;
    let mut p = plan.write();
    p.source = r.source;
    p.files = r.files;
    p.shuffle = r.shuffle;
    p.stream = r.stream;
    p.gains = r.gains;
    p.normalize = normalize;
    p.version = p.version.wrapping_add(1);
    Ok(())
}

/// [`try_rebuild_plan`] after a change of the playlist `id`, if it can affect the plan: the
/// playlist is the source, or the favorites are, which draw from all playlists.
pub fn try_rebuild_plan_for(
    db: &crate::db::Db,
    plan: &Arc<RwLock<AmbientPlan>>,
    id: &crate::db::PlaylistId,
) -> crate::db::DbResult<()> {
    let source = crate::db::ambient_source(db)?;
    if source == id.as_str() || source == FAVORITES_SOURCE {
        try_rebuild_plan(db, plan)?;
    }
    Ok(())
}

/// Like [`try_rebuild_plan`] for callers without an error path (startup in main, test harness): the
/// error is logged and the plan stays.
pub fn rebuild_plan(db: &crate::db::Db, plan: &Arc<RwLock<AmbientPlan>>) {
    if let Err(e) = try_rebuild_plan(db, plan) {
        tracing::error!(error = %e, "Ambient plan not rebuilt (DB error)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::events::event_pauses_ambient;
    use crate::audio::radio::is_fed;

    #[test]
    fn gain_reaches_the_target_up_to_the_limit() {
        let db = |g: f32| 20.0 * f64::from(g).log10();
        assert!((db(loudness_gain(-8.0)) + 6.0).abs() < 0.01);
        assert!((db(loudness_gain(-20.0)) - 6.0).abs() < 0.01);
        assert!((db(loudness_gain(-24.6)) - 10.6).abs() < 0.01);
        assert!((db(loudness_gain(-40.0)) - MAX_BOOST_DB).abs() < 0.01);
        assert_eq!(loudness_gain(f64::NEG_INFINITY), 1.0);
        assert_eq!(loudness_gain(f64::NAN), 1.0);
    }

    /// A playlist plays its downloaded songs; without one, and for "local", it is the owner's own
    /// file, and only if that exists is there something to play.
    #[test]
    fn a_source_has_a_file_if_a_song_or_the_local_file_exists() {
        let db = crate::db::open_in_memory();
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path();
        let library = crate::library::library_dir(media);
        std::fs::create_dir_all(&library).unwrap();
        crate::db::try_insert_playlist(&db, "jazz", "Jazz", "").unwrap();
        for id in ["there", "missing"] {
            let file = format!("{id}.mp3");
            crate::db::try_upsert_track(&db, "jazz", id, Some("T"), &file, 3, Some(9)).unwrap();
        }
        let files = |source: &str| try_files_of(&db, media, source).unwrap();
        let has = |source: &str| try_has_file(&db, media, source).unwrap();
        let local = media.join("ambient.mp3");
        for source in ["jazz", "local", FAVORITES_SOURCE, "not a playlist"] {
            assert_eq!(files(source), std::slice::from_ref(&local), "{source}");
            assert!(!has(source), "{source}");
        }
        std::fs::write(library.join("there.mp3"), "mp3").unwrap();
        assert_eq!(files("jazz"), [library.join("there.mp3")]);
        assert!(has("jazz") && !has("local") && !has(FAVORITES_SOURCE));
        std::fs::write(&local, "mp3").unwrap();
        assert!(has("local") && has(FAVORITES_SOURCE));
    }

    #[test]
    fn normalize_switch_also_applies_without_measurements() {
        let db = crate::db::open_in_memory();
        crate::db::try_loudness_set(&db, "a", -20.0, -1.0, 1).unwrap();
        let plan = Arc::new(RwLock::new(AmbientPlan::default()));
        try_rebuild_plan(&db, &plan).unwrap();
        assert!(plan.read().normalize && plan.read().gains.len() == 1);
        crate::db::try_kv_set(&db, "normalize", "0").unwrap();
        try_rebuild_plan(&db, &plan).unwrap();
        assert!(!plan.read().normalize && plan.read().gains.is_empty());
    }

    /// The plan of a live TV source carries a stream, so the engine treats it like radio: during
    /// the adhan it is drained silently (stays live) and is audible again afterwards.
    #[test]
    fn live_tv_plan_is_a_stream_and_stays_live_during_the_adhan() {
        let db = crate::db::open_in_memory();
        crate::db::try_livetv_insert(
            &db,
            "gCNeDWCI0vo",
            "https://www.youtube.com/watch?v=gCNeDWCI0vo",
            "AJE",
            true,
        )
        .unwrap();
        crate::db::try_kv_set(&db, "ambient_source", "livetv:gCNeDWCI0vo").unwrap();
        let plan = Arc::new(RwLock::new(AmbientPlan {
            feeds: Arc::new(["livetv:"]),
            ..AmbientPlan::default()
        }));
        try_rebuild_plan(&db, &plan).unwrap();
        let p = plan.read();
        assert_eq!(p.stream.as_deref(), Some("livetv:gCNeDWCI0vo"));
        assert!(
            p.files.is_empty(),
            "no file queue, no fallback to ambient.mp3"
        );
        let is_live_tv_stream = |s: Option<&str>| s.is_some_and(|s| is_fed(&p.feeds, s));
        assert!(is_live_tv_stream(p.stream.as_deref()));
        assert!(
            !event_pauses_ambient(p.stream.is_some()),
            "the adhan mutes live TV instead of pausing it"
        );
        // Radio is not live TV (it has its own ffmpeg reader), nor is file mode.
        assert!(!is_live_tv_stream(Some(
            "http://stream.srg-ssr.ch/srgssr/srf1/mp3/128"
        )));
        assert!(!is_live_tv_stream(None));
        assert!(!is_live_tv_stream(Some("livetv:../x")));
        drop(p);
        // Nobody brings sound for this source: it is not a stream but falls back to the files.
        plan.write().feeds = Arc::new([]);
        try_rebuild_plan(&db, &plan).unwrap();
        assert_eq!(plan.read().stream, None);
        assert_eq!(plan.read().files, [local_file()]);
    }
}
