use super::*;
use crate::plugins::youtube::watch::tests::app;
use crate::test_support::{build_request, request, send, TestApp};
use axum::body::Body;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};

const VIDEO: &str = "M7lc1UVf-VE";
const OTHER: &str = "aqz-KE-bpKQ";
const TAB: &str = "/api/v1/youtube/tab";

/// `frames` stereo frames, every sample `value`.
fn pcm(frames: usize, value: i16) -> Vec<u8> {
    value.to_le_bytes().repeat(frames * 2)
}

#[test]
fn sound_reaches_the_engine_in_its_chunks_and_only_for_the_current_session() {
    let tab = Tab::default();
    assert!(tab.hear(1, &pcm(1, 0)).is_err(), "nothing was started");
    let session = tab.begin(VIDEO, "Title".into());
    let (_, rx) = tab.feed.take().expect("a way to the engine");

    // Half a chunk is kept until the rest arrives.
    tab.hear(session, &pcm(CHUNK_FRAMES / 2, i16::MIN)).unwrap();
    assert!(rx.try_recv().is_err());
    tab.hear(session, &pcm(CHUNK_FRAMES, 16384)).unwrap();
    let chunk = rx.try_recv().unwrap();
    assert_eq!(chunk.len(), CHUNK);
    assert_eq!((chunk[0], chunk[CHUNK - 1]), (-1.0, 0.5));
    assert!(rx.try_recv().is_err(), "the second half still waits");

    assert!(matches!(
        tab.hear(session, &[0; 3]),
        Err(AppError::BadRequest(_))
    ));
    assert!(matches!(
        tab.hear(session + 1, &pcm(1, 0)),
        Err(AppError::Conflict(_))
    ));
}

#[test]
fn the_same_video_keeps_its_way_to_the_engine_and_another_one_gets_a_new_one() {
    let tab = Tab::default();
    let first = tab.begin(VIDEO, String::new());
    let gen = tab.feed.generation();
    let again = tab.begin(VIDEO, "Now with a title".into());
    assert_eq!((again, tab.feed.generation()), (first + 1, gen));
    assert!(
        tab.hear(first, &pcm(1, 0)).is_err(),
        "the old session is over"
    );
    tab.begin(OTHER, String::new());
    assert_eq!(tab.feed.generation(), gen + 1);
}

#[test]
fn sound_is_dropped_while_the_engine_takes_none() {
    let tab = Tab::default();
    let session = tab.begin(VIDEO, String::new());
    let (_, rx) = tab.feed.take().unwrap();
    let chunks = crate::media::AUDIO_BUFFER_CHUNKS + 5;
    tab.hear(session, &pcm(CHUNK_FRAMES * chunks, 1)).unwrap();
    assert_eq!(rx.try_iter().count(), crate::media::AUDIO_BUFFER_CHUNKS);
}

#[test]
fn a_session_is_over_when_another_source_plays_or_the_browser_is_silent() {
    let tab = Tab::default();
    let now = Instant::now();
    assert_eq!(tab.over("local", now), None, "nothing to end");
    tab.begin(VIDEO, String::new());
    let ours = source_for(VIDEO);
    assert_eq!(tab.over(&ours, now + SILENCE), None);
    let late = now + SILENCE + Duration::from_secs(1);
    assert_eq!(tab.over(&ours, late), Some(ours.clone()));
    assert_eq!(tab.over("radio:srf1", now), Some(ours));
}

async fn post(app: &TestApp, path: &str, body: Value) -> (StatusCode, Value) {
    request(
        &app.router,
        Method::POST,
        &format!("{TAB}{path}"),
        Some(body),
    )
    .await
}

async fn audio(app: &TestApp, session: &Value, pcm: Vec<u8>) -> StatusCode {
    let uri = format!("{TAB}/audio?session={session}");
    let mut req = build_request(Method::POST, &uri, None);
    *req.body_mut() = Body::from(pcm);
    send(&app.router, req).await.status
}

async fn view(app: &TestApp) -> Value {
    request(&app.router, Method::GET, TAB, None).await.1
}

#[tokio::test]
async fn the_extension_starts_sends_and_stops_and_the_previous_source_returns() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let source = || db::ambient_source(&app.state.db).unwrap();
    let before = source();
    assert_eq!(view(&app).await["session"], Value::Null);
    assert_eq!(post(&app, "", json!({"id": "no video"})).await.0, 400);
    assert_eq!(audio(&app, &json!(1), pcm(1, 0)).await, 409);

    let (status, started) = post(&app, "", json!({"id": VIDEO, "title": " A song "})).await;
    assert_eq!(status, 200);
    let session = &started["session"];
    assert_eq!(source(), source_for(VIDEO));
    assert_eq!(
        view(&app).await,
        json!({"session": session, "id": VIDEO, "title": "A song"})
    );
    let playing = source();
    let title = app.state.plugins.media_source(&playing).unwrap();
    assert_eq!(
        title.0.title(&app.state, title.1).as_deref(),
        Some("A song")
    );

    assert_eq!(audio(&app, session, pcm(CHUNK_FRAMES, 1)).await, 204);
    assert_eq!(audio(&app, session, vec![0; 3]).await, 400);
    assert_eq!(audio(&app, session, vec![0; (1 << 20) + 4]).await, 413);

    // The next video of the same tab: a new session, the old one is over.
    let (_, next) = post(&app, "", json!({"id": OTHER})).await;
    assert_eq!(source(), source_for(OTHER));
    let tab = crate::plugins::youtube::tab_of(&app.state);
    let named = tab.title(&app.state, OTHER);
    assert_eq!(named.as_deref(), Some("YouTube"), "never without a name");
    assert_eq!(audio(&app, session, pcm(1, 0)).await, 409);
    assert_eq!(audio(&app, &next["session"], pcm(1, 0)).await, 204);

    assert_eq!(post(&app, "/stop", json!({})).await.0, 204);
    assert_eq!(source(), before);
    assert_eq!(audio(&app, &next["session"], pcm(1, 0)).await, 409);
    assert_eq!(post(&app, "/stop", json!({})).await.0, 204, "twice is fine");
}

#[tokio::test]
async fn choosing_another_source_or_silence_ends_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let ctx = crate::plugins::youtube::tab_ctx(&app.state);
    let (_, started) = post(&app, "", json!({"id": VIDEO})).await;

    // Still ours and just heard: it stays.
    step(&ctx, Instant::now());
    assert_eq!(audio(&app, &started["session"], pcm(1, 0)).await, 204);

    crate::playback::switch_source(&app.state, "local", "manual").unwrap();
    step(&ctx, Instant::now());
    assert_eq!(audio(&app, &started["session"], pcm(1, 0)).await, 409);
    let source = db::ambient_source(&app.state.db).unwrap();
    assert_eq!(source, "local", "the choice stays");

    let (_, started) = post(&app, "", json!({"id": VIDEO})).await;
    step(&ctx, Instant::now() + SILENCE + Duration::from_secs(1));
    assert_eq!(audio(&app, &started["session"], pcm(1, 0)).await, 409);
    assert_eq!(db::ambient_source(&app.state.db).unwrap(), "local");
}

async fn picture(app: &TestApp) -> Value {
    request(&app.router, Method::GET, "/api/v1/youtube/watch", None)
        .await
        .1
}

#[tokio::test]
async fn the_wall_displays_show_the_picture_silent_and_where_the_speakers_are() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let ctx = crate::plugins::youtube::tab_ctx(&app.state);
    let (_, started) = post(&app, "", json!({"id": VIDEO, "title": "A song"})).await;
    let session = &started["session"];
    let p = picture(&app).await;
    assert!(p["open"].is_i64());
    assert_eq!(
        (&p["id"], &p["title"], &p["silent"], &p["pos"]),
        (&json!(VIDEO), &json!("A song"), &json!(true), &json!(0.0))
    );
    // The engine plays on: the picture is no reason to close, as it is for a video with its
    // own sound.
    let source = db::ambient_source(&app.state.db).unwrap();
    assert_eq!(
        source,
        source_for(VIDEO),
        "the sound was not stopped for it"
    );

    let said = json!({"session": session, "pos": 100.0, "paused": false});
    assert_eq!(post(&app, "/position", said).await.0, 204);
    let p = picture(&app).await;
    let behind = 100.0 - p["pos"].as_f64().unwrap();
    assert!(
        (0.5..0.8).contains(&behind),
        "held back by the way: {behind}"
    );
    let rev = p["rev"].clone();
    // Where it is expected anyway: nothing new for the displays.
    step(&ctx, Instant::now());
    assert_eq!(picture(&app).await["rev"], rev);
    let said = json!({"session": session, "pos": 100.0, "paused": true});
    assert_eq!(post(&app, "/position", said).await.0, 204);
    assert_eq!(picture(&app).await["paused"], true);

    let stale = json!({"session": 99, "pos": 1.0});
    assert_eq!(post(&app, "/position", stale).await.0, 409);
    let bad = json!({"session": session, "pos": -1.0});
    assert_eq!(post(&app, "/position", bad).await.0, 400);

    // The next video of the tab: its picture.
    post(&app, "", json!({"id": OTHER})).await;
    assert_eq!(picture(&app).await["id"], OTHER);
    assert_eq!(post(&app, "/stop", json!({})).await.0, 204);
    assert_eq!(picture(&app).await["open"], Value::Null);
}

#[tokio::test]
async fn a_video_that_may_not_be_embedded_plays_without_its_picture() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let ctx = crate::plugins::youtube::tab_ctx(&app.state);
    let (_, started) = post(&app, "", json!({"id": VIDEO})).await;
    let rev = picture(&app).await["rev"].clone();
    let report = json!({"rev": rev, "error": 150});
    let path = "/api/v1/youtube/watch/report";
    request(&app.router, Method::POST, path, Some(report)).await;
    assert_eq!(picture(&app).await["open"], Value::Null);
    step(&ctx, Instant::now());
    assert_eq!(picture(&app).await["open"], Value::Null, "not tried again");
    assert_eq!(audio(&app, &started["session"], pcm(1, 0)).await, 204);
    // The end of the video on a display ends nothing either: the tab says what comes next.
    post(&app, "", json!({"id": OTHER})).await;
    let rev = picture(&app).await["rev"].clone();
    let report = json!({"rev": rev, "ended": true});
    request(&app.router, Method::POST, path, Some(report)).await;
    assert_eq!(picture(&app).await["id"], OTHER);
}
