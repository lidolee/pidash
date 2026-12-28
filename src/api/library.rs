//! Playlists as a plain text file of YouTube links, and the list of all songs for search.
//!
//! ```text
//! Jazz
//! https://www.youtube.com/watch?v=…
//! https://www.youtube.com/watch?v=…
//!
//! Nasheed
//! https://www.youtube.com/playlist?list=…
//! ```
//!
//! One line with the name, below it one link per line; blank lines do not matter. The link of
//! a YouTube playlist stands for the source from which "Sync" rebuilds the playlist.
//! Everything else (favorites, shuffle, titles) is only kept by the backup file.
//!
//! The import only adds and never deletes: missing links are appended to playlists of the
//! same name, new playlists are created. The feature that fetches (YouTube) brings the MP3
//! files; while it is off, the new entries wait for it. Only the second and further YouTube
//! playlists below one name cannot: the import says how many it left out.

use std::collections::HashSet;
use std::fmt::Write;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::header;
use axum::response::IntoResponse;
use axum::Json;
use serde::Serialize;

use super::audio::MAX_PLAYLISTS;
use crate::db::{self, Origin, PlaceholderTrack, Playlist, PlaylistId};
use crate::error::AppError;
use crate::media::link::Link;
use crate::AppState;

/// Maximum links per playlist in an import (resource limit of the device).
const MAX_LINKS: usize = 1000;
/// Enough for [`MAX_PLAYLISTS`] full playlists.
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_NAME_CHARS: usize = 200;

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/library", get(api_songs))
        .route("/api/v1/library/export", get(api_export))
        .route("/api/v1/library/import", post(api_import))
        .layer(DefaultBodyLimit::max(MAX_BYTES))
}

// ------------------------------ Songs for search ------------------------------

#[derive(Serialize)]
struct LibraryDto {
    playlists: Vec<PlaylistDto>,
}

#[derive(Serialize)]
struct PlaylistDto {
    id: String,
    name: String,
    tracks: Vec<TrackDto>,
}

#[derive(Serialize)]
struct TrackDto {
    yt_id: String,
    title: Option<String>,
    duration: Option<i64>,
}

/// All playlists in their order, each with its tracks in playback order.
async fn api_songs(State(state): State<Arc<AppState>>) -> Result<impl IntoResponse, AppError> {
    let mut playlists = Vec::new();
    for p in db::try_list_playlists(&state.db)? {
        let tracks = db::try_tracks_for(&state.db, &p.id)?
            .into_iter()
            .map(|t| TrackDto {
                yt_id: t.yt_id,
                title: t.title,
                duration: t.duration,
            });
        playlists.push(PlaylistDto {
            tracks: tracks.collect(),
            id: p.id,
            name: p.name,
        });
    }
    Ok(Json(LibraryDto { playlists }))
}

// ------------------------------ Text file ------------------------------

/// Whether the line looks like a link. Otherwise it is the name of a playlist.
fn link_like(line: &str) -> bool {
    line.contains("://")
        || (line.contains('/') && line.contains('.') && !line.contains(char::is_whitespace))
}

/// The name as written to the file: one line, limited length, never mistakable for a link.
fn file_name(name: &str) -> String {
    let clean = |s: &str| {
        let s = s.replace(char::is_control, " ");
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let name = clean(&clean(name).chars().take(MAX_NAME_CHARS).collect::<String>());
    if link_like(&name) {
        clean(&name.replace('/', " "))
    } else {
        name
    }
}

/// The names of all playlists in the file. Duplicate names get a number, otherwise two
/// playlists would merge on import.
fn file_names(playlists: &[Playlist]) -> Vec<String> {
    let mut used = HashSet::new();
    playlists
        .iter()
        .map(|p| {
            let base = file_name(&p.name);
            let base = if base.is_empty() { p.id.clone() } else { base };
            let name = std::iter::once(base.clone())
                .chain((2..).map(|n| format!("{base} ({n})")))
                .find(|n| !used.contains(n))
                .unwrap_or(base);
            used.insert(name.clone());
            name
        })
        .collect()
}

async fn api_export(State(state): State<Arc<AppState>>) -> Result<impl IntoResponse, AppError> {
    let playlists = db::try_list_playlists(&state.db)?;
    let mut out = String::new();
    for (p, name) in playlists.iter().zip(file_names(&playlists)) {
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = writeln!(out, "{name}");
        if let Some(url) = crate::media::link::list_url(&p.url) {
            let _ = writeln!(out, "{url}");
        }
        for t in db::try_tracks_for(&state.db, &p.id)? {
            let _ = writeln!(out, "https://www.youtube.com/watch?v={}", t.yt_id);
        }
    }
    Ok((
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"pidash-playlists.txt\"",
            ),
        ],
        out,
    ))
}

/// A playlist from the file.
#[derive(Debug, Default, PartialEq)]
struct Entry {
    name: String,
    lists: Vec<String>,
    videos: Vec<String>,
    invalid: usize,
}

/// Parses the file. The second value counts links that have no name before them.
fn parse(text: &str) -> (Vec<Entry>, usize) {
    let mut entries: Vec<Entry> = Vec::new();
    let mut orphans = 0;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !link_like(line) {
            let name = file_name(line);
            // The same name again: continue there.
            let entry = match entries.iter().position(|e| e.name == name) {
                Some(i) => entries.remove(i),
                None => Entry {
                    name,
                    ..Entry::default()
                },
            };
            entries.push(entry);
            continue;
        }
        let Some(e) = entries.last_mut() else {
            orphans += 1;
            continue;
        };
        match crate::media::link::parse_link(line) {
            Some(Link::Video(id)) => e.videos.push(id.as_str().to_string()),
            Some(Link::List(url)) => e.lists.push(url),
            None => e.invalid += 1,
        }
    }
    (entries, orphans)
}

/// Checks the limits before anything is written.
fn check(entries: &[Entry]) -> Result<(), AppError> {
    let bad = |m: String| Err(AppError::BadRequest(m));
    if entries
        .iter()
        .all(|e| e.videos.is_empty() && e.lists.is_empty())
    {
        return bad("no YouTube links found in this file".into());
    }
    if entries.len() > MAX_PLAYLISTS {
        return bad(format!("too many playlists (max {MAX_PLAYLISTS})"));
    }
    if let Some(e) = entries.iter().find(|e| e.videos.len() > MAX_LINKS) {
        return bad(format!(
            "playlist “{}”: too many links (max {MAX_LINKS})",
            e.name
        ));
    }
    // Each YouTube playlist costs a yt-dlp run.
    if entries.iter().map(|e| e.lists.len()).sum::<usize>() > MAX_PLAYLISTS {
        return bad(format!("too many playlist links (max {MAX_PLAYLISTS})"));
    }
    Ok(())
}

/// Result of the import (for the message in the UI), counted in links.
#[derive(Debug, Default, Serialize, PartialEq)]
struct ImportResult {
    playlists_created: usize,
    added: usize,
    existing: usize,
    invalid: usize,
    /// Further YouTube playlists of a playlist that nothing can fetch right now.
    skipped: usize,
}

async fn api_import(
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> Result<impl IntoResponse, AppError> {
    let text = std::str::from_utf8(&body)
        .map_err(|_| AppError::BadRequest("this is not a text file (UTF-8)".into()))?;
    let (entries, orphans) = parse(text);
    check(&entries)?;

    let playlists = db::try_list_playlists(&state.db)?;
    let names = file_names(&playlists);
    let known = |e: &Entry| names.iter().position(|n| *n == e.name);
    let mut result = ImportResult {
        invalid: orphans + entries.iter().map(|e| e.invalid).sum::<usize>(),
        ..ImportResult::default()
    };
    // A name with nothing but unusable links creates nothing.
    let usable: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.invalid == 0 || !e.videos.is_empty() || !e.lists.is_empty())
        .collect();
    let new = usable.iter().filter(|e| known(e).is_none()).count();
    if playlists.len() + new > MAX_PLAYLISTS {
        return Err(AppError::Conflict(format!(
            "playlist limit reached (max {MAX_PLAYLISTS})"
        )));
    }

    for e in usable {
        let mut lists: Vec<&String> = e.lists.iter().collect();
        let (id, source) = match known(e) {
            Some(i) => (
                playlists[i].id.clone(),
                crate::media::link::list_url(&playlists[i].url),
            ),
            None => {
                let source = (!lists.is_empty()).then(|| lists.remove(0).clone());
                let id = db::try_create_playlist(
                    &state.db,
                    &e.name,
                    source.as_deref().unwrap_or_default(),
                )?;
                result.playlists_created += 1;
                result.added += usize::from(source.is_some());
                let fetcher = source
                    .as_ref()
                    .and_then(|url| state.plugins.fetcher(url).ok());
                if let Some(fetcher) = fetcher.filter(|_| e.videos.is_empty()) {
                    tokio::spawn(fetcher.sync(&state, playlist_id(&id)?));
                }
                (id, source)
            }
        };
        let placeholders: Vec<PlaceholderTrack> = e
            .videos
            .iter()
            .map(|yt_id| PlaceholderTrack {
                yt_id: yt_id.clone(),
                title: None,
                duration: None,
            })
            .collect();
        let added = db::sync_playlist_tracks(&state.db, &id, Origin::ByHand, &placeholders)?.len();
        result.added += added;
        result.existing += e.videos.len() - added;
        // Further YouTube playlists: append their songs, the source stays as it is.
        for url in lists {
            if source.as_ref() == Some(url) {
                result.existing += 1;
                continue;
            }
            // Unlike the source, its address is kept nowhere: without a fetcher it is lost.
            match state.plugins.fetcher(url) {
                Ok(fetcher) => {
                    result.added += 1;
                    tokio::spawn(fetcher.add(&state, playlist_id(&id)?, url.clone()));
                }
                Err(_) => result.skipped += 1,
            }
        }
    }
    db::log_event(
        &state.db,
        "manual",
        "settings",
        "library_import",
        Some(&format!(
            "{} new playlists, {} links",
            result.playlists_created, result.added
        )),
        Some("ok"),
        "intern",
    );
    state.notify_playlists_changed("library_import");
    state.plugins.wake_fetchers();
    Ok(Json(result))
}

fn playlist_id(id: &str) -> Result<PlaylistId, AppError> {
    PlaylistId::parse(id).map_err(|e| AppError::Internal(format!("playlist {id:?}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{build_request, send, TestApp};
    use axum::body::Body;
    use axum::http::{Method, StatusCode};
    use serde_json::{json, Value};

    const V: &str = "https://www.youtube.com/watch?v=";

    async fn export(app: &TestApp) -> String {
        let r = send(
            &app.router,
            build_request(Method::GET, "/api/v1/library/export", None),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
        r.body.as_str().unwrap_or_default().to_string()
    }

    async fn import(app: &TestApp, body: impl Into<Body>) -> (StatusCode, Value) {
        let mut req = build_request(Method::POST, "/api/v1/library/import", None);
        *req.body_mut() = body.into();
        let r = send(&app.router, req).await;
        (r.status, r.body)
    }

    fn counts(created: usize, added: usize, existing: usize, invalid: usize) -> Value {
        json!({ "playlists_created": created, "added": added, "existing": existing,
                "invalid": invalid, "skipped": 0 })
    }

    fn songs(app: &TestApp, id: &str) -> Vec<String> {
        let t = db::try_tracks_for(&app.state.db, id).unwrap();
        t.into_iter().map(|t| t.yt_id).collect()
    }

    #[tokio::test]
    async fn export_and_import_round_trip() {
        let a = TestApp::new();
        let db = &a.state.db;
        let list = "https://www.youtube.com/playlist?list=PLx";
        for (id, name, url) in [
            ("jazz", "Jazz", "https://youtube.com/playlist?list=PLx&si=1"),
            ("jazz-2", "Jazz", ""),
            ("link", "https://a.b/c\nd", ""),
            ("empty", "Empty – ü", ""),
        ] {
            db::try_insert_playlist(db, id, name, url).unwrap();
        }
        for (pl, yt) in [
            ("jazz", "bbbbbbbbbbb"),
            ("jazz", "aaaaaaaaaaa"),
            ("jazz-2", "ccccccccccc"),
            ("link", "aaaaaaaaaaa"),
        ] {
            db::try_upsert_track(db, pl, yt, Some("T"), "", 0, None).unwrap();
        }
        let file = export(&a).await;
        assert_eq!(
            file,
            format!(
                "Jazz\n{list}\n{V}bbbbbbbbbbb\n{V}aaaaaaaaaaa\n\nJazz (2)\n{V}ccccccccccc\n\n\
                 https: a.b c d\n{V}aaaaaaaaaaa\n\nEmpty – ü\n"
            )
        );

        // Nothing changes on the same device; a fresh one ends up with the same content.
        assert_eq!(
            import(&a, file.clone()).await,
            (StatusCode::OK, counts(0, 0, 5, 0))
        );
        assert_eq!(export(&a).await, file);
        let b = TestApp::new();
        assert_eq!(
            import(&b, file.clone()).await,
            (StatusCode::OK, counts(4, 5, 0, 0))
        );
        assert_eq!(export(&b).await, file);
        assert_eq!(db::try_pending_downloads(&b.state.db).unwrap().len(), 3);
        assert_eq!(
            db::try_get_playlist(&b.state.db, "jazz")
                .unwrap()
                .unwrap()
                .url,
            list
        );
    }

    #[tokio::test]
    async fn import_adds_counts_and_never_deletes() {
        let a = TestApp::new();
        db::try_insert_playlist(&a.state.db, "p", "My Name", "").unwrap();
        db::try_upsert_track(&a.state.db, "p", "xxxxxxxxxxx", None, "", 0, None).unwrap();
        // Windows line endings, BOM, no blank lines in between, foreign and broken links.
        let file = "\u{feff}https://youtu.be/noName12345\r\nMy Name\r\n\
             https://youtu.be/aaaaaaaaaaa?si=q\r\nhttps://youtu.be/aaaaaaaaaaa\r\n\
             https://music.youtube.com/watch?v=xxxxxxxxxxx\r\nhttps://vimeo.com/1\r\n\
             www.youtube.com/watch?v=bbbbbbbbbbb\r\nNew\r\nhttps://m.youtube.com/watch?v=ccccccccccc\r\n\
             Only junk\r\n--exec=x https://youtu.be/ddddddddddd\r\n";
        assert_eq!(import(&a, file).await, (StatusCode::OK, counts(1, 2, 2, 4)));
        assert_eq!(songs(&a, "p"), ["xxxxxxxxxxx", "aaaaaaaaaaa"]);
        assert_eq!(songs(&a, "new"), ["ccccccccccc"]);
        assert_eq!(db::try_list_playlists(&a.state.db).unwrap().len(), 2);
    }

    #[tokio::test]
    async fn unusable_files_change_nothing() {
        let a = TestApp::new();
        let link = format!("{V}aaaaaaaaaaa\n");
        let many: String = (0..=MAX_PLAYLISTS)
            .map(|i| format!("P{i}\n{link}"))
            .collect();
        let lists = "https://www.youtube.com/playlist?list=PLx\n".repeat(MAX_PLAYLISTS + 1);
        for (body, status) in [
            (vec![], StatusCode::BAD_REQUEST),
            (vec![0xff, 0xfe, 0x00], StatusCode::BAD_REQUEST),
            // A settings file.
            (
                b"{\n  \"latitude\": 47.4,\n  \"url\": \"https://youtu.be/aaaaaaaaaaa\"\n}"
                    .to_vec(),
                StatusCode::BAD_REQUEST,
            ),
            (many.into_bytes(), StatusCode::BAD_REQUEST),
            (
                format!("P\n{}", link.repeat(MAX_LINKS + 1)).into_bytes(),
                StatusCode::BAD_REQUEST,
            ),
            (format!("P\n{lists}").into_bytes(), StatusCode::BAD_REQUEST),
            (vec![b'a'; MAX_BYTES + 1], StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let (s, b) = import(&a, body).await;
            assert_eq!(s, status, "{b}");
        }
        assert!(db::try_list_playlists(&a.state.db).unwrap().is_empty());

        // Existing playlists count toward the limit.
        for i in 0..MAX_PLAYLISTS {
            db::try_insert_playlist(&a.state.db, &format!("v{i}"), &format!("V{i}"), "").unwrap();
        }
        let (s, _) = import(&a, format!("One more\n{link}")).await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, _) = import(&a, format!("V3\n{link}")).await;
        assert_eq!(s, StatusCode::OK);
    }
}
