//! Fetches the saved videos to the disk, one after the other, so that they play from there
//! ([`crate::media::pipeline::store`]).
//!
//! The queue is the list itself: every saved video that is not a live stream, not a station and
//! not on the disk yet. Each round takes the one that failed least often, so a video YouTube no
//! longer has does not hold up the rest. While YouTube refuses the device the gate answers
//! without asking it, and the next round tries again: nobody has to press anything.

use std::collections::HashMap;
use std::time::Duration;

use super::{is_station, Ctx};
use crate::db::{self, LiveTvChannel};
use crate::media::pipeline::Later;

/// Between two rounds when there was nothing to do or YouTube refused.
const EVERY: Duration = Duration::from_secs(120);
/// Between two videos when the last one arrived: a short breath, then the next.
const BETWEEN: Duration = Duration::from_secs(5);
/// How often the worker looks whether the running copy is done.
const LOOK: Duration = Duration::from_secs(2);

/// What the worker learned about the videos since the start.
#[derive(Default)]
struct Seen {
    /// Failed attempts per video.
    failed: HashMap<String, u32>,
    /// Live streams found among the saved videos: never asked again.
    live: std::collections::HashSet<String>,
}

/// The video to fetch next, if any.
fn next<'a>(
    list: &'a [LiveTvChannel],
    seen: &Seen,
    has: impl Fn(&str) -> bool,
) -> Option<&'a LiveTvChannel> {
    list.iter()
        .filter(|c| !c.is_live && !is_station(&c.id, &c.url))
        .filter(|c| !seen.live.contains(&c.id) && !has(&c.id))
        .min_by_key(|c| seen.failed.get(&c.id).copied().unwrap_or(0))
}

/// One round. `true` = a copy was started.
async fn round(state: &Ctx, seen: &mut Seen) -> bool {
    let tv = &state.tv.pipeline;
    if tv.storing() {
        return false;
    }
    let Ok(list) = db::try_livetv_list(&state.db) else {
        return false;
    };
    // The video that plays now is copied by the pipeline itself, with the one question it asked
    // YouTube: a second question here would be one too many.
    let playing = super::want(state).map(|w| w.id);
    let there = |id: &str| tv.has_stored(id) || playing.as_deref() == Some(id);
    let Some(c) = next(&list, seen, there) else {
        return false;
    };
    match tv.fetch_for_later(&c.id, &c.url).await {
        Ok(Later::Started) => return true,
        Ok(Later::Live) => {
            seen.live.insert(c.id.clone());
        }
        Ok(Later::Nothing) => {}
        Err(e) => {
            *seen.failed.entry(c.id.clone()).or_default() += 1;
            tracing::info!(id = %c.id, error = %e, "video store: not fetched now, a later round tries again");
        }
    }
    false
}

/// The worker: a round every [`EVERY`], and at once when a video was added.
pub(super) async fn run(state: Ctx) {
    let mut seen = Seen::default();
    loop {
        if round(&state, &mut seen).await {
            while state.tv.pipeline.storing() {
                tokio::time::sleep(LOOK).await;
            }
            tokio::time::sleep(BETWEEN).await;
            continue;
        }
        tokio::select! {
            () = tokio::time::sleep(EVERY) => {}
            () = state.tv.keep_wake.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(id: &str, is_live: bool) -> LiveTvChannel {
        LiveTvChannel {
            id: id.into(),
            url: format!("https://www.youtube.com/watch?v={id}"),
            title: id.into(),
            is_live,
            created_at: 0,
        }
    }

    #[test]
    fn the_next_video_is_one_that_is_missing_and_failed_least() {
        let list = [
            video("aaaaaaaaaaa", true),
            video("bbbbbbbbbbb", false),
            video("ccccccccccc", false),
            video("ddddddddddd", false),
        ];
        let mut seen = Seen::default();
        let id = |seen: &Seen, has: &[&str]| {
            next(&list, seen, |id| has.contains(&id)).map(|c| c.id.clone())
        };
        assert_eq!(
            id(&seen, &[]).as_deref(),
            Some("bbbbbbbbbbb"),
            "not the live stream"
        );
        assert_eq!(id(&seen, &["bbbbbbbbbbb"]).as_deref(), Some("ccccccccccc"));
        // A video that failed waits behind the others, and is tried again when they are done.
        seen.failed.insert("bbbbbbbbbbb".into(), 2);
        assert_eq!(id(&seen, &[]).as_deref(), Some("ccccccccccc"));
        assert_eq!(
            id(&seen, &["ccccccccccc", "ddddddddddd"]).as_deref(),
            Some("bbbbbbbbbbb")
        );
        seen.live.insert("bbbbbbbbbbb".into());
        assert_eq!(id(&seen, &["ccccccccccc", "ddddddddddd"]), None);
    }
}
