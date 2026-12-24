//! Push bus: whoever changes something reports it here; [`crate::live`] forwards it to the
//! connected clients.

use std::sync::Arc;

use tokio::sync::broadcast;

use crate::appearance::Appearance;

/// Slow subscribers lose the oldest events (`Lagged`). That is harmless, because every
/// event carries the full state or simply means "reload".
const BUS_CAPACITY: usize = 64;

/// Event on the push bus.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveEvent {
    /// Ready-made `nowplaying` JSON (serialized once, shared by all subscribers).
    NowPlaying(Arc<str>),
    /// Playlists, tracks, ambient sounds or modes have changed. The value is a short, fixed
    /// reason for diagnostics, not part of the contract.
    Playlists(&'static str),
    /// Something new for single wall displays (name of the event): each one checks whether it is
    /// affected ([`crate::live::OnWall`]).
    Walls(&'static str),
    /// New appointments or weather (name of the event): wall displays reload.
    Refreshed(&'static str),
    /// Event of a plugin: name and data.
    Plugin(&'static str, String),
    /// Different font for the app or the displays.
    Appearance(Appearance),
}

/// Broadcast bus for [`LiveEvent`].
pub struct LiveHub {
    tx: broadcast::Sender<LiveEvent>,
}

impl LiveHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(BUS_CAPACITY);
        Self { tx }
    }

    /// Publishes an event. A no-op without subscribers.
    pub fn publish(&self, ev: LiveEvent) {
        let _ = self.tx.send(ev);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.tx.subscribe()
    }

    /// Is anyone listening? (Saves the watcher from looking up the title in the database.)
    pub fn has_subscribers(&self) -> bool {
        self.tx.receiver_count() > 0
    }
}

impl Default for LiveHub {
    fn default() -> Self {
        Self::new()
    }
}
