//! Live push for the web app and the wall displays.
//!
//! The SSE stream `GET /api/v1/audio/events` carries the volume as unnamed `message` events
//! (an [`AudioSnapshot`]) and these named events:
//!
//! - `event: nowplaying`: `data` = exactly the JSON of `GET /api/v1/audio/nowplaying`. Sent on
//!   every change that a page shows (source, title, pause, prayer audio, radio song, live TV),
//!   on position jumps (seek, see [`crate::now_playing`]) and once right after connecting.
//! - `event: playlists`: `data` = `{"reason":"<short>"}`; the client reloads playlists, ambient
//!   sounds and radio. Triggered by [`crate::AppState::notify_playlists_changed`].
//! - `event: download`: progress per video (see [`crate::dl_progress::TrackProgress`]).
//! - `event: climate`: only with `?wall=1`: room climate of this wall display or `null`, right
//!   after connecting and on every change (see `plugins/ikea/climate.rs` and [`OnWall`]).
//! - `event: appointments`, `event: weather`: only with `?wall=1`: the Pi has fetched new data
//!   and the wall reloads it at once (`data` has no meaning).
//! - `event: sunrise`: `data` = id of the opening or `null` (closed); on change, with `?wall=1`
//!   also right after connecting (see `plugins/sunrise.rs`).
//! - `event: youtube`: `data` = id of the opening of a video on the screens or `null` (closed); on
//!   change, with `?wall=1` also right after connecting (see `plugins/youtube/watch.rs`).
//! - `event: appearance`: `data` = fonts of the app and the displays; right after connecting
//!   and on every change (see [`crate::appearance`]).
//! - `event: ping`: after 15 s without another event. A comment (the usual keep-alive) would
//!   be invisible to the script: silence tells the wall that the connection is dead although
//!   it still looks open.
//!
//! This module only passes on what others publish on the [`crate::bus::LiveHub`]. What is playing,
//! and when that has changed, is up to [`crate::now_playing`].

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, Extension, Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use tokio::sync::broadcast::{self, error::RecvError};

use crate::appearance::Appearance;
use crate::bus::LiveEvent;
use crate::{now_playing, request, AppState, AudioSnapshot};

/// One frame of the SSE stream, independent of axum's opaque `Event` (testable).
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// `None` = unnamed `message` event.
    pub event: Option<&'static str>,
    pub data: String,
}

impl Frame {
    fn audio(snap: &AudioSnapshot) -> Self {
        Frame {
            event: None,
            data: serde_json::to_string(snap).unwrap_or_default(),
        }
    }

    fn plugin((event, data): (&'static str, String)) -> Self {
        Frame {
            event: Some(event),
            data,
        }
    }

    fn appearance(now: Appearance) -> Self {
        Frame {
            event: Some("appearance"),
            data: serde_json::to_string(&now).unwrap_or_default(),
        }
    }

    /// `None` = does not concern this client.
    fn from_live(ev: LiveEvent, wall: Option<&mut Views>) -> Option<Self> {
        Some(match ev {
            LiveEvent::Walls(event) => {
                let (_, view) = wall?.iter_mut().find(|(name, _)| *name == event)?;
                Frame::plugin((event, view.changed()?))
            }
            LiveEvent::Refreshed(what) => {
                wall?;
                Frame {
                    event: Some(what),
                    data: "1".into(),
                }
            }
            LiveEvent::Plugin(event, data) => Frame::plugin((event, data)),
            LiveEvent::Appearance(now) => Frame::appearance(now),
            LiveEvent::NowPlaying(json) => Frame {
                event: Some("nowplaying"),
                data: json.to_string(),
            },
            LiveEvent::Playlists(reason) => Frame {
                event: Some("playlists"),
                data: serde_json::json!({ "reason": reason }).to_string(),
            },
        })
    }

    fn into_event(self) -> Event {
        let ev = Event::default();
        match self.event {
            Some(name) => ev.event(name).data(self.data),
            None => ev.data(self.data),
        }
    }
}

/// A wall display that has just connected.
pub(crate) struct Wall {
    pub address: IpAddr,
    /// Room from `/?room=…`: tells apart two displays on the same computer.
    pub room: Option<String>,
}

/// What a plugin shows on one wall display while that is connected.
pub(crate) trait OnWall: Send {
    /// Its state as JSON.
    fn current(&mut self) -> String;
    /// Like [`Self::current`], but only if it has changed since the last call of either.
    fn changed(&mut self) -> Option<String>;
}

type Views = Vec<(&'static str, Box<dyn OnWall>)>;

/// An SSE session: subscriptions to the volume snapshots and the live bus.
pub struct LiveSession {
    audio_rx: broadcast::Receiver<AudioSnapshot>,
    live_rx: broadcast::Receiver<LiveEvent>,
    dl_rx: broadcast::Receiver<Arc<str>>,
    /// `None` = not a wall display.
    wall: Option<Views>,
}

impl LiveSession {
    /// Subscribes first (so no event is lost between initial state and subscription) and returns
    /// the initial frames: the volume (unnamed), `nowplaying`, `appearance`, and for a wall
    /// the state of the plugins.
    pub(crate) fn connect(state: &AppState, wall: Option<Wall>) -> (Self, Vec<Frame>) {
        let mut wall = wall.map(|w| state.plugins.on_wall(state, &w));
        let audio_rx = state.audio_tx.subscribe();
        let live_rx = state.infra.live.subscribe();
        let dl_rx = state.infra.downloads.subscribe();
        let init = state.audio_state.read().clone();
        let mut first = vec![
            Frame::audio(&init),
            Frame {
                event: Some("nowplaying"),
                data: now_playing::json(state),
            },
            Frame::appearance(Appearance::of(&state.db)),
        ];
        if let Some(w) = wall.as_mut() {
            let own = w.iter_mut().map(|(name, view)| (*name, view.current()));
            first.extend(own.map(Frame::plugin));
            first.extend(
                state
                    .plugins
                    .greetings(state)
                    .into_iter()
                    .map(Frame::plugin),
            );
        }
        (
            Self {
                audio_rx,
                live_rx,
                dl_rx,
                wall,
            },
            first,
        )
    }

    /// Next frame; `None` = a source was closed (shutdown).
    pub async fn next(&mut self) -> Option<Frame> {
        loop {
            tokio::select! {
                r = self.audio_rx.recv() => match r {
                    Ok(snap) => return Some(Frame::audio(&snap)),
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return None,
                },
                r = self.live_rx.recv() => match r {
                    Ok(ev) => match Frame::from_live(ev, self.wall.as_mut()) {
                        Some(f) => return Some(f),
                        None => continue,
                    },
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return None,
                },
                // Download progress (event: download). Missed intermediate states do not
                // matter: final states also arrive through `playlists` and
                // GET /api/v1/downloads.
                r = self.dl_rx.recv() => match r {
                    Ok(json) => return Some(Frame { event: Some("download"), data: json.to_string() }),
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return None,
                },
            }
        }
    }
}

/// `?wall=1` announces a wall display, `room` sets its room.
#[derive(serde::Deserialize)]
pub struct EventsQuery {
    wall: Option<String>,
    room: Option<String>,
}

/// Handler for `GET /api/v1/audio/events`; the module docs list the events.
pub async fn audio_events(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    visitor: Option<Extension<crate::login::Visitor>>,
    Query(q): Query<EventsQuery>,
) -> impl IntoResponse {
    let wall = q.wall.map(|_| Wall {
        address: request::client_ip(peer.ip()),
        room: q.room,
    });
    let (mut session, first) = LiveSession::connect(&state, wall);
    let stream = async_stream::stream! {
        for f in first {
            yield Ok::<_, Infallible>(f.into_event());
        }
        // Credentials are only checked on connecting, so the stream ends with the session.
        let end = async {
            match &visitor {
                Some(s) => s.ended().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(end);
        loop {
            let next = tokio::select! {
                f = session.next() => f,
                () = &mut end => None,
            };
            let Some(f) = next else { break };
            yield Ok(f.into_event());
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::new().event(Event::default().event("ping").data("1")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_state;
    use http_body_util::BodyExt;
    use serde_json::{json, Value};
    use std::time::Duration;

    async fn events(state: &Arc<AppState>) -> impl IntoResponse {
        let q = EventsQuery {
            wall: None,
            room: None,
        };
        let peer = SocketAddr::from(([10, 0, 0, 1], 5000));
        audio_events(State(state.clone()), ConnectInfo(peer), None, Query(q)).await
    }

    /// Silence in the stream means a dead connection (the wall then reconnects).
    #[tokio::test(start_paused = true)]
    async fn quiet_stream_sends_a_ping() {
        let (state, _rx) = test_state();
        let mut body = events(&state).await.into_response().into_body();
        let mut text = String::new();
        let start = tokio::time::Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            let frame = body.frame().await.unwrap().unwrap();
            text.push_str(&String::from_utf8_lossy(&frame.into_data().unwrap()));
        }
        assert!(text.ends_with("event: ping\ndata: 1\n\n"), "{text}");
    }

    #[test]
    fn playlists_frame_has_the_agreed_format() {
        let f = Frame::from_live(LiveEvent::Playlists("track_added"), None).unwrap();
        assert_eq!(f.event, Some("playlists"));
        let v: Value = serde_json::from_str(&f.data).unwrap();
        assert_eq!(v, json!({"reason": "track_added"}));
    }

    #[tokio::test]
    async fn session_sends_initial_frames_then_live_events_in_order() {
        let (state, _rx) = test_state();
        let (mut s, first) = LiveSession::connect(&state, None);
        assert_eq!(first.len(), 3);
        assert_eq!(first[2].event, Some("appearance"));
        let a: Value = serde_json::from_str(&first[2].data).unwrap();
        assert_eq!(
            a,
            json!({"app": "system", "screens": crate::appearance::screens_default(), "accent": ""})
        );
        // 1. unnamed volume, 2. named nowplaying.
        assert_eq!(first[0].event, None);
        let snap: Value = serde_json::from_str(&first[0].data).unwrap();
        assert!(snap.get("master").is_some() && snap.get("bt_ok").is_some());
        assert_eq!(first[1].event, Some("nowplaying"));

        state.notify_playlists_changed("test");
        let f = s.next().await.unwrap();
        assert_eq!(f.event, Some("playlists"));
        assert_eq!(f.data, r#"{"reason":"test"}"#);

        state.set_master(7);
        let f = s.next().await.unwrap();
        assert_eq!(f.event, None);
        assert!(f.data.contains("\"master\":7"));
    }

    #[tokio::test]
    async fn handler_streams_named_events_as_sse_text() {
        let (state, _rx) = test_state();
        let resp = events(&state).await.into_response();
        assert_eq!(
            resp.headers()[axum::http::header::CONTENT_TYPE],
            "text/event-stream"
        );
        let mut body = resp.into_body();
        let mut text = String::new();
        // Initial frames: unnamed and nowplaying.
        while !text.contains("event: nowplaying") {
            let frame = body.frame().await.unwrap().unwrap();
            text.push_str(&String::from_utf8_lossy(&frame.into_data().unwrap()));
        }
        assert!(text.starts_with("data: {"), "{text}");
        state.notify_playlists_changed("sse");
        while !text.contains("event: playlists") {
            let frame = body.frame().await.unwrap().unwrap();
            text.push_str(&String::from_utf8_lossy(&frame.into_data().unwrap()));
        }
        assert!(text.contains(r#"data: {"reason":"sse"}"#), "{text}");
    }
}
