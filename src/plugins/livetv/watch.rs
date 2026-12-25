//! Tells the pages when the `livetv` part of the now-playing answer is another one: the pipeline
//! changes it without the engine noticing.

use std::time::{Duration, Instant};

use super::view::trim_ms;
use super::{Ctx, Tv};
use crate::now_playing;

/// How often the state of the pipeline is compared.
const EVERY: Duration = Duration::from_millis(100);
/// How often the video delay is compared, and the deviation from the last reported value that
/// makes it an event (the browser regulates to ±40 ms).
const DELAY_EVERY: Duration = Duration::from_secs(2);
const DELAY_STEP_MS: i64 = 20;

/// State of the live TV pipeline as far as it matters to clients: new generation, ready
/// (hls_url), chosen height, delay measurable (delay_ms).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Mark {
    generation: u64,
    ready: bool,
    /// Addresses known, ffmpeg is starting (a step of the loading indicator).
    resolved: bool,
    /// Error, and whether another attempt is planned (otherwise the wall goes back to what it
    /// showed before).
    failed: bool,
    retry_planned: bool,
    height: Option<u32>,
    synced: bool,
    /// Failed starts: each new one is an event so that the page shows the error at once.
    restarts: u32,
    /// Current programme (when a new one begins, the title changes at once).
    programme: Option<String>,
    /// Reported video delay (set by [`run`], see [`DELAY_EVERY`]).
    delay_ms: Option<i64>,
}

/// State of the live TV pipeline for change detection (`None` = none).
fn mark(lt: &Tv) -> Option<Mark> {
    let st = lt.status()?;
    let now = chrono::Utc::now().timestamp_millis();
    Some(Mark {
        generation: st.generation,
        ready: st.ready,
        resolved: !st.video_format.is_empty(),
        failed: st.last_error.is_some(),
        retry_planned: st.retry_at_ms.is_some(),
        height: st.height,
        synced: lt.delay(now, 0, 0).is_some(),
        restarts: st.restarts,
        programme: lt.programme(&st.id, now),
        delay_ms: None,
    })
}

/// New reported delay: the old one stays while the measured one is off by at most
/// [`DELAY_STEP_MS`] (otherwise any measurement noise would be an event).
fn settle_delay(reported: Option<i64>, measured: Option<i64>) -> Option<i64> {
    match (reported, measured) {
        (Some(r), Some(m)) if (r - m).abs() <= DELAY_STEP_MS => Some(r),
        _ => measured,
    }
}

/// Background task: every change of the pipeline that a page shows is a `nowplaying` event, so
/// that the settings page does not stay at "Starting". Endless.
pub(super) async fn run(state: Ctx) {
    let mut tick = tokio::time::interval(EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut prev: Option<Option<Mark>> = None;
    let mut delay: Option<i64> = None;
    let mut delay_at: Option<Instant> = None;
    loop {
        tick.tick().await;
        let now = Instant::now();
        let mut cur = mark(&state.tv);
        if let Some(mark) = &mut cur {
            if delay_at.is_none_or(|t| now.saturating_duration_since(t) >= DELAY_EVERY) {
                delay_at = Some(now);
                let trim = trim_ms(&state.db);
                let now_ms = chrono::Utc::now().timestamp_millis();
                let output = state.output.delay_ms();
                let measured = state.tv.delay(now_ms, output, trim);
                delay = settle_delay(delay, measured);
            }
            mark.delay_ms = delay;
        }
        if prev.as_ref().is_some_and(|p| *p != cur) {
            tracing::debug!("nowplaying: live TV changed -> push");
            now_playing::push(&state);
        }
        prev = Some(cur);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::super::of;
    use super::*;
    use crate::bus::LiveEvent;
    use crate::db;
    use crate::media::pipeline::Status;
    use crate::test_support::test_state;

    fn status() -> Status {
        Status {
            id: "gCNeDWCI0vo".into(),
            generation: 3,
            height: Some(1080),
            video_format: "270".into(),
            audio_format: "234".into(),
            is_live: true,
            ready: true,
            p0_ms: None,
            restarts: 0,
            last_error: None,
            retry_at_ms: None,
            halted: false,
            cached: false,
        }
    }

    /// The wall only polls when the push is missing: everything it shows of the pipeline must
    /// be an event.
    #[tokio::test]
    async fn everything_the_wall_shows_of_the_pipeline_is_a_change() {
        let (state, _rx) = test_state();
        let tv = of(&state).tv;
        assert_eq!(mark(&tv), None);
        tv.set_status(Some(status()));
        let before = mark(&tv).expect("a pipeline");
        let changes: [fn(&mut Status); 7] = [
            |s| s.generation = 4,
            |s| s.ready = false,
            |s| s.video_format.clear(),
            |s| s.last_error = Some("x".into()),
            |s| s.retry_at_ms = Some(1),
            |s| s.height = Some(720),
            |s| s.restarts = 1,
        ];
        for (n, change) in changes.into_iter().enumerate() {
            let mut other = status();
            change(&mut other);
            tv.set_status(Some(other));
            assert_ne!(mark(&tv).as_ref(), Some(&before), "change {n}");
        }
        tv.set_status(Some(status()));
        assert_eq!(mark(&tv), Some(before.clone()), "unchanged: no event");
        // Set by the task itself.
        for change in [
            |m: &mut Mark| m.synced = true,
            |m: &mut Mark| m.programme = Some("News".into()),
            |m: &mut Mark| m.delay_ms = Some(3000),
        ] {
            let mut other = before.clone();
            change(&mut other);
            assert_ne!(other, before);
        }
    }

    #[test]
    fn delay_is_only_reported_on_a_noticeable_change() {
        assert_eq!(settle_delay(None, Some(3000)), Some(3000));
        assert_eq!(settle_delay(Some(3000), Some(3020)), Some(3000), "noise");
        assert_eq!(settle_delay(Some(3000), Some(3021)), Some(3021));
        assert_eq!(settle_delay(Some(3000), None), None, "no longer measurable");
    }

    #[tokio::test]
    async fn watcher_pushes_when_live_tv_becomes_ready() {
        let (state, _rx) = test_state();
        db::try_livetv_insert(
            &state.db,
            "gCNeDWCI0vo",
            "https://www.youtube.com/watch?v=gCNeDWCI0vo",
            "AJE",
            true,
        )
        .unwrap();
        db::try_kv_set(&state.db, "ambient_source", "livetv:gCNeDWCI0vo").unwrap();
        crate::audio::rebuild_plan(&state.db, &state.plan);
        let mut rx = state.infra.live.subscribe();
        let task = tokio::spawn(run(of(&state)));
        tokio::time::sleep(Duration::from_millis(250)).await;
        of(&state).tv.set_status(Some(status()));
        let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("event within 3 s")
            .unwrap();
        match ev {
            LiveEvent::NowPlaying(json) => {
                let v: Value = serde_json::from_str(&json).unwrap();
                assert_eq!(v["livetv"]["hls_url"], "/livetv/hls/live.m3u8?g=3");
                assert_eq!(v["livetv"]["height"], 1080);
            }
            other => panic!("unexpected: {other:?}"),
        }
        task.abort();
    }
}
