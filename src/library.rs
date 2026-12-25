//! Audio library: ONE MP3 per video at `<media>/library/<yt-id>.mp3`, referenced by any number
//! of playlists.
//!
//! - **Addressed by id:** file name = `<yt-id>.mp3` (checked [`YtId`]); the DB column
//!   `tracks.file` holds this name.
//! - **Permanent:** files are deleted only via [`release`], and only when NO track row uses the
//!   yt_id any more. There is deliberately no "delete files without a DB row" pass: with an empty
//!   or broken DB it would wipe the whole library.
//! - **Atomic:** [`store`] only puts finished files there (fsync of the file, `rename` within
//!   the same file system, fsync of the directory). Unfinished work lives in `<media>/.incoming/`
//!   and is discarded at startup.
//! - **Reversible:** [`prepare`] adopts existing files from the older per-playlist directories
//!   `<media>/ambient/<playlist>/` as hard links (no extra space); those directories stay so that
//!   an older binary keeps playing after a rollback; only [`release`] deletes a file there too. New
//!   downloads only go to the library.

pub(crate) mod fetch;

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::db::{self, Db, PlaylistId, YtId};

/// Library directory below `PIDASH_MEDIA`.
pub const LIBRARY_DIR: &str = "library";
/// Work directory for running downloads and conversions (same file system as the library so
/// that `rename` is atomic).
pub const INCOMING_DIR: &str = ".incoming";
/// Old per-playlist location (now only the source of the one-time adoption).
const LEGACY_DIR: &str = "ambient";

pub fn library_dir(media: &Path) -> PathBuf {
    media.join(LIBRARY_DIR)
}

pub fn incoming_dir(media: &Path) -> PathBuf {
    media.join(INCOMING_DIR)
}

/// Is `name` a plain file name (exactly one normal path component, no separator, no `.`/`..`)?
/// For file names from the DB, before every file access.
pub fn safe_file_name(name: &str) -> Option<&str> {
    let mut comps = Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(c)), None)
            if c.to_str() == Some(name) && !name.contains(['/', '\\', '\0']) =>
        {
            Some(name)
        }
        _ => None,
    }
}

/// Path of a library file from its DB file name. `None` for empty names and names that are not
/// plain (no `..`, no `/`).
pub fn file_path(media: &Path, file: &str) -> Option<PathBuf> {
    safe_file_name(file).map(|f| library_dir(media).join(f))
}

/// Result of [`prepare`] (for the journal).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PrepareReport {
    /// Existing files adopted into the library as hard links.
    pub linked: usize,
    /// DB rows whose file is missing and that went back to the queue.
    pub requeued: usize,
}

/// Once at startup, BEFORE the audio engine: creates the library, empties `.incoming`, adopts
/// existing files from `ambient/<pl>/` (hard link, otherwise copy) and syncs the DB with the
/// disk: rows whose recorded file is missing go back to the queue (nothing is deleted).
/// Repeatable: a second run changes nothing.
pub fn prepare(db: &Db, media: &Path) -> io::Result<PrepareReport> {
    let lib = library_dir(media);
    std::fs::create_dir_all(&lib)?;
    // From here on, errors of single steps or files are logged and skipped so that the DB sync
    // below ALWAYS runs (otherwise rows with a file name but no file would be missing from both
    // plan and queue until the next successful start).
    let incoming = incoming_dir(media);
    if incoming.exists() {
        if let Err(e) = std::fs::remove_dir_all(&incoming) {
            tracing::warn!(dir = %incoming.display(), error = %e, "library: could not empty .incoming");
        }
    }
    if let Err(e) = std::fs::create_dir_all(&incoming) {
        tracing::warn!(dir = %incoming.display(), error = %e, "library: could not create .incoming");
    }

    let mut report = PrepareReport::default();
    for dir in legacy_dirs(media) {
        let Ok(files) = std::fs::read_dir(dir) else {
            continue;
        };
        for f in files.flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            match adopt_legacy(&lib, &f.path(), &name) {
                Ok(true) => report.linked += 1,
                Ok(false) => {}
                Err(e) => tracing::warn!(
                    file = %f.path().display(),
                    error = %e,
                    "library: could not adopt an existing file"
                ),
            }
        }
    }
    if report.linked > 0 {
        if let Err(e) = sync_dir(&lib) {
            tracing::warn!(error = %e, "library: fsync of the directory failed");
        }
    }

    let files = db::try_cached_files(db).map_err(io::Error::other)?;
    for (yt, file) in files {
        let present = file_path(media, &file)
            .and_then(|p| std::fs::metadata(p).ok())
            .is_some_and(|m| m.is_file() && m.len() > 0);
        if !present {
            report.requeued += db::try_mark_missing(db, &yt).map_err(io::Error::other)?;
        }
    }
    Ok(report)
}

/// Adopts `<yt-id>.mp3` from an old playlist directory unless the library already has it. Other
/// files (archive, partial downloads) stay where they are.
fn adopt_legacy(lib: &Path, src: &Path, name: &str) -> io::Result<bool> {
    let Some(stem) = name.strip_suffix(".mp3") else {
        return Ok(false);
    };
    let Ok(id) = YtId::parse(stem) else {
        return Ok(false);
    };
    let dst = lib.join(id.mp3_name());
    if dst.exists() || std::fs::metadata(src).map(|m| m.len()).unwrap_or(0) == 0 {
        return Ok(false);
    }
    match std::fs::hard_link(src, &dst) {
        Ok(()) => Ok(true),
        // A different file system or the like: copy (atomically via a temp file).
        Err(_) => {
            let tmp = lib.join(format!(".{}.adopt", id.mp3_name()));
            std::fs::copy(src, &tmp)?;
            std::fs::File::open(&tmp)?.sync_all()?;
            std::fs::rename(&tmp, &dst)?;
            Ok(true)
        }
    }
}

/// Atomically stores the finished file `tmp` in the library as `<yt-id>.mp3`: fsync of the
/// file, `rename` (same file system), fsync of the directory. After that, even a power failure
/// leaves either the complete file or none. Returns (file name for the DB, size).
pub fn store(media: &Path, id: &YtId, tmp: &Path) -> io::Result<(String, u64)> {
    let file = std::fs::File::open(tmp)?;
    file.sync_all()?;
    let len = file.metadata()?.len();
    drop(file);
    if len == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "empty file"));
    }
    let lib = library_dir(media);
    std::fs::create_dir_all(&lib)?;
    let name = id.mp3_name();
    std::fs::rename(tmp, lib.join(&name))?;
    sync_dir(&lib)?;
    Ok((name, len))
}

/// Releases library files: deletes each of the `yt_ids` that NO track row uses any more, also
/// from the old per-playlist directories. Call it AFTER deleting the rows (track or playlist
/// deleted, replace sync). Errors of single files are logged. Returns the number of deleted
/// library files.
pub fn release(db: &Db, media: &Path, yt_ids: &[String]) -> db::DbResult<usize> {
    let mut removed = 0;
    let legacy = legacy_dirs(media);
    for yt in yt_ids {
        if db::try_yt_referenced(db, yt)? {
            continue;
        }
        let Ok(id) = YtId::parse(yt) else {
            continue;
        };
        if remove_file(&library_dir(media).join(id.mp3_name())) {
            removed += 1;
            // The measurement belongs to the file: remove it as well, or it goes stale.
            db::try_loudness_delete(db, id.as_str())?;
        }
        // The next start would adopt what is left in the old folders again.
        for dir in &legacy {
            remove_file(&dir.join(id.mp3_name()));
        }
    }
    Ok(removed)
}

/// [`release`] for async code: with many songs on a slow card it takes a while.
pub async fn release_all(db: &Db, media: PathBuf, yt_ids: Vec<String>) -> db::DbResult<usize> {
    let db = db.clone();
    let work = tokio::task::spawn_blocking(move || release(&db, &media, &yt_ids));
    work.await
        .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()))
}

/// `true` if the file was there and is gone now; an error is logged.
fn remove_file(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => {
            tracing::warn!(file = %path.display(), error = %e, "library: could not delete the file");
            false
        }
    }
}

/// The folders of the playlists from before the library existed.
fn legacy_dirs(media: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(media.join(LEGACY_DIR))
        .map(|dirs| dirs.flatten().map(|d| d.path()).collect())
        .unwrap_or_default()
}

/// Folder of a playlist from before the library existed. Only callable with a checked
/// [`PlaylistId`], so `..` or absolute paths cannot be expressed.
fn legacy_dir(media: &Path, id: &PlaylistId) -> PathBuf {
    media.join(LEGACY_DIR).join(id.as_str())
}

/// Deletes that folder with its contents, when its playlist is deleted. Defense in depth: in
/// addition to the [`PlaylistId`] guarantee, this checks that the directory is directly below
/// `<media>/ambient`. A missing directory is not an error. `remove_dir_all` does not follow a
/// symlink at the top level (std docs), so a symlink here would only be removed itself.
pub async fn remove_legacy_dir(media: &Path, id: &PlaylistId) -> io::Result<()> {
    let root = media.join(LEGACY_DIR);
    let dir = legacy_dir(media, id);
    let direct_child = dir.parent() == Some(root.as_path())
        && dir
            .strip_prefix(&root)
            .map(|rel| rel.components().all(|c| matches!(c, Component::Normal(_))))
            .unwrap_or(false);
    if !direct_child {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cache path is not below media/ambient",
        ));
    }
    match tokio::fs::remove_dir_all(&dir).await {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// fsync on a directory: makes `rename` and new entries durable (POSIX).
fn sync_dir(dir: &Path) -> io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = db::open_in_memory();
        db::try_insert_playlist(&db, "a", "A", "").unwrap();
        db::try_insert_playlist(&db, "b", "B", "").unwrap();
        (dir, db)
    }

    #[test]
    fn safe_file_name_accepts_only_plain_names() {
        assert_eq!(safe_file_name("abc.mp3"), Some("abc.mp3"));
        for bad in ["", ".", "..", "../x.mp3", "/etc/passwd", "a/b.mp3", "a\\b"] {
            assert_eq!(safe_file_name(bad), None, "{bad:?}");
        }
    }

    /// A deleted song stays deleted: the next start must not find it in the old folders.
    #[test]
    fn a_released_file_does_not_come_back_at_the_next_start() {
        let (dir, db) = setup();
        let media = dir.path();
        for pl in ["a", "gone"] {
            std::fs::create_dir_all(media.join("ambient").join(pl)).unwrap();
            std::fs::write(media.join("ambient").join(pl).join("x.mp3"), "mp3").unwrap();
        }
        std::fs::write(media.join("ambient/a/y.mp3"), "mp3").unwrap();
        db::try_upsert_track(&db, "a", "y", None, "y.mp3", 3, None).unwrap();
        prepare(&db, media).unwrap();
        let both = ["x".to_string(), "y".to_string()];
        assert_eq!(release(&db, media, &both).unwrap(), 1);
        assert_eq!(prepare(&db, media).unwrap(), PrepareReport::default());
        assert!(!library_dir(media).join("x.mp3").exists());
        assert!(library_dir(media).join("y.mp3").exists(), "still in use");
        assert!(media.join("ambient/a/y.mp3").exists());
    }

    #[test]
    fn prepare_adopts_existing_files_as_hard_links_and_is_repeatable() {
        let (dir, db) = setup();
        let media = dir.path();
        let old = media.join("ambient/a");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("aaaaaaaaaaa.mp3"), b"mp3").unwrap();
        std::fs::write(old.join("archive.txt"), b"youtube aaaaaaaaaaa\n").unwrap();
        std::fs::write(old.join("bbbbbbbbbbb.webm.part"), b"x").unwrap();
        db::try_upsert_track(&db, "a", "aaaaaaaaaaa", None, "aaaaaaaaaaa.mp3", 3, None).unwrap();

        let r = prepare(&db, media).unwrap();
        assert_eq!(
            r,
            PrepareReport {
                linked: 1,
                requeued: 0
            }
        );
        let lib = media.join("library/aaaaaaaaaaa.mp3");
        assert_eq!(std::fs::read(&lib).unwrap(), b"mp3");
        assert!(
            old.join("aaaaaaaaaaa.mp3").exists(),
            "existing files stay (rollback)"
        );
        assert_eq!(std::fs::read_dir(media.join("library")).unwrap().count(), 1);

        assert_eq!(prepare(&db, media).unwrap(), PrepareReport::default());
    }

    #[test]
    fn prepare_puts_missing_files_back_into_the_queue() {
        let (dir, db) = setup();
        db::try_upsert_track(&db, "a", "aaaaaaaaaaa", None, "aaaaaaaaaaa.mp3", 3, None).unwrap();
        let r = prepare(&db, dir.path()).unwrap();
        assert_eq!(r.requeued, 1);
        assert_eq!(
            db::try_pending_downloads(&db).unwrap()[0].yt_id,
            "aaaaaaaaaaa"
        );
    }

    #[test]
    fn prepare_empties_incoming() {
        let (dir, db) = setup();
        let inc = incoming_dir(dir.path()).join("x");
        std::fs::create_dir_all(&inc).unwrap();
        std::fs::write(inc.join("half.webm.part"), b"x").unwrap();
        prepare(&db, dir.path()).unwrap();
        assert_eq!(
            std::fs::read_dir(incoming_dir(dir.path())).unwrap().count(),
            0
        );
    }

    #[test]
    fn store_is_atomic_and_rejects_empty_files() {
        let (dir, _db) = setup();
        let media = dir.path();
        let id = YtId::parse("aaaaaaaaaaa").unwrap();
        let tmp = media.join("t.mp3");
        std::fs::write(&tmp, b"bytes").unwrap();
        assert_eq!(
            store(media, &id, &tmp).unwrap(),
            ("aaaaaaaaaaa.mp3".to_string(), 5)
        );
        assert!(!tmp.exists());
        let empty = media.join("empty.mp3");
        std::fs::write(&empty, b"").unwrap();
        assert!(store(media, &id, &empty).is_err());
    }

    /// Everything else on this thread goes on meanwhile.
    #[tokio::test]
    async fn releasing_many_files_does_not_hold_up_the_service() {
        let (dir, db) = setup();
        std::fs::create_dir_all(library_dir(dir.path())).unwrap();
        let file = library_dir(dir.path()).join("abc.mp3");
        std::fs::write(&file, "x").unwrap();
        let (held, is_held) = std::sync::mpsc::channel();
        let (let_go, wait) = std::sync::mpsc::channel::<()>();
        let own = db.clone();
        let slow = std::thread::spawn(move || {
            let _held = own.lock();
            held.send(()).unwrap();
            wait.recv().unwrap();
        });
        is_held.recv().unwrap();
        let release = release_all(&db, dir.path().into(), vec!["abc".into()]);
        let other = async { let_go.send(()).unwrap() };
        let (removed, ()) = tokio::join!(release, other);
        assert_eq!((removed.unwrap(), file.exists()), (1, false));
        slow.join().unwrap();
    }

    #[test]
    fn release_deletes_only_without_a_reference() {
        let (dir, db) = setup();
        let media = dir.path();
        std::fs::create_dir_all(library_dir(media)).unwrap();
        let f = library_dir(media).join("aaaaaaaaaaa.mp3");
        std::fs::write(&f, b"x").unwrap();
        for pl in ["a", "b"] {
            db::try_upsert_track(&db, pl, "aaaaaaaaaaa", None, "aaaaaaaaaaa.mp3", 1, None).unwrap();
        }
        let ids = vec!["aaaaaaaaaaa".to_string()];
        db::try_delete_track(&db, "a", "aaaaaaaaaaa").unwrap();
        assert_eq!(
            release(&db, media, &ids).unwrap(),
            0,
            "playlist b still uses it"
        );
        assert!(f.exists());
        db::try_delete_track(&db, "b", "aaaaaaaaaaa").unwrap();
        assert_eq!(release(&db, media, &ids).unwrap(), 1);
        assert!(!f.exists());
    }

    #[test]
    fn file_path_rejects_unsafe_names() {
        let m = Path::new("/m");
        assert_eq!(
            file_path(m, "a.mp3"),
            Some(PathBuf::from("/m/library/a.mp3"))
        );
        assert_eq!(file_path(m, ""), None);
        assert_eq!(file_path(m, "../x.mp3"), None);
    }

    #[tokio::test]
    async fn remove_legacy_dir_deletes_only_its_own_directory() {
        let media = tempfile::tempdir().unwrap();
        let media = media.path();
        let id = PlaylistId::parse("lofi").unwrap();
        let other = media.join("ambient").join("other");
        std::fs::create_dir_all(legacy_dir(media, &id)).unwrap();
        std::fs::write(legacy_dir(media, &id).join("a.mp3"), b"x").unwrap();
        std::fs::create_dir_all(&other).unwrap();
        remove_legacy_dir(media, &id).await.unwrap();
        assert!(!legacy_dir(media, &id).exists());
        assert!(other.exists(), "the neighboring directory stays");
        // A missing directory is not an error.
        remove_legacy_dir(media, &id).await.unwrap();
    }
}
