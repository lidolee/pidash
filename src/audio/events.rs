//! Event, level and ducking logic around announcements, plus the sleep timer's fade-out.

/// Fade-out factor of the sleep timer: `(factor, done)`.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn fade_factor(start: f64, secs: f64, now: f64) -> (f32, bool) {
    if secs <= 0.0 {
        return (0.0, true);
    }
    let t = ((now - start) / secs).clamp(0.0, 1.0);
    ((1.0 - t) as f32, t >= 1.0)
}

/// Sleep timer in this tick: `(factor, done)` for the running fade-out (`(start, duration)`,
/// monotonic seconds). Without a fade the level is full. It stays at zero when the fade is done:
/// the engine then pauses, and what the device still pulls until it has must not be heard.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn sleep_fade(fade: Option<(f64, f64)>, now: f64) -> (f32, bool) {
    fade.map_or((1.0, false), |(start, secs)| fade_factor(start, secs, now))
}

/// How far a running announcement may be ahead of or behind the clock, in seconds.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub const DRIFT: f64 = 0.25;

/// Is the position `pos` of the running sound so far from the expected `off` that it must be
/// corrected by seeking?
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn event_drifted(pos: f64, off: f64) -> bool {
    (pos - off).abs() > DRIFT
}

/// Ambient level (0..=1 · `master`): faded out over the `duck` seconds before the next announcement
/// and faded in after the last one. If both are close, the quieter of the two counts.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn ambient_gain(now: f64, next_start: f64, last_end: f64, duck: f64, master: f32) -> f32 {
    let vol = ((next_start - now) / duck).min((now - last_end) / duck);
    (vol.clamp(0.0, 1.0) as f32) * master
}

/// Signal to the Bluetooth ducking task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub enum DuckSignal {
    On,
    Off,
}

/// When to send a ducking signal: "on" when an announcement begins and then every 60 s as a
/// heartbeat; "off" once it is over. The pauses within it are part of it, so the volume does not
/// pump.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn duck_signal(in_progress: bool, duck_on: bool, now: f64, last_hb: f64) -> Option<DuckSignal> {
    match (in_progress, duck_on) {
        (true, true) => (now - last_hb >= 60.0).then_some(DuckSignal::On),
        (true, false) => Some(DuckSignal::On),
        (false, true) => Some(DuckSignal::Off),
        (false, false) => None,
    }
}

/// Does an active event (adhan, calibration) pause ambient? Tracks and playlists yes, so they
/// continue at the same position afterwards. Live radio runs on muted and stays live instead of
/// lagging by the length of the event.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn event_pauses_ambient(is_radio: bool) -> bool {
    !is_radio
}

/// Does a running stream stay live during the adhan (muted, like radio and live streams on live
/// TV), or does it pause like music (a regular video on live TV should continue at the same
/// position)?
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn stream_stays_live(has_stream: bool, live_tv_vod: bool) -> bool {
    has_stream && !live_tv_vod
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_out_ends_with_a_pause() {
        assert_eq!(fade_factor(10.0, 30.0, 10.0), (1.0, false));
        assert_eq!(fade_factor(10.0, 30.0, 25.0), (0.5, false));
        assert_eq!(fade_factor(10.0, 30.0, 45.0), (0.0, true));
        assert_eq!(fade_factor(10.0, 0.0, 10.0), (0.0, true));
    }

    #[test]
    fn sleep_timer_stays_silent_until_the_engine_has_paused() {
        assert_eq!(sleep_fade(None, 99.0), (1.0, false), "no fade");
        assert_eq!(sleep_fade(Some((10.0, 30.0)), 25.0), (0.5, false));
        assert_eq!(sleep_fade(Some((10.0, 30.0)), 40.0), (0.0, true));
        assert_eq!(sleep_fade(Some((10.0, 0.0)), 10.0), (0.0, true));
    }

    #[test]
    fn call_to_prayer_seeks_only_beyond_a_quarter_second_of_drift() {
        assert!(!event_drifted(10.0, 10.0));
        assert!(!event_drifted(10.25, 10.0), "exactly 0.25 s: not yet");
        assert!(event_drifted(10.26, 10.0), "too far ahead");
        assert!(event_drifted(9.74, 10.0), "behind");
    }

    #[test]
    fn gain_fades_out_and_in() {
        let (inf, ninf) = (f64::INFINITY, f64::NEG_INFINITY);
        assert_eq!(ambient_gain(0.0, inf, ninf, 10.0, 0.8), 0.8);
        assert_eq!(ambient_gain(95.0, 100.0, ninf, 10.0, 1.0), 0.5);
        assert_eq!(ambient_gain(105.0, inf, 100.0, 10.0, 1.0), 0.5);
        // Twelve seconds between two: no jump to the full level in the middle.
        assert_eq!(ambient_gain(102.0, 112.0, 100.0, 10.0, 1.0), 0.2);
        assert_eq!(ambient_gain(110.0, 112.0, 100.0, 10.0, 1.0), 0.2);
    }

    #[test]
    fn ducking_on_heartbeat_and_off() {
        let ninf = f64::NEG_INFINITY;
        assert_eq!(duck_signal(true, false, 10.0, ninf), Some(DuckSignal::On));
        assert_eq!(duck_signal(true, true, 20.0, 10.0), None);
        assert_eq!(duck_signal(true, true, 70.0, 10.0), Some(DuckSignal::On));
        assert_eq!(duck_signal(false, true, 71.0, 70.0), Some(DuckSignal::Off));
        assert_eq!(duck_signal(false, false, 100.0, 90.0), None);
    }

    #[test]
    fn event_pauses_tracks_but_not_radio() {
        assert!(event_pauses_ambient(false));
        assert!(!event_pauses_ambient(true));
    }

    /// Adhan: radio and live streams stay live (muted), a regular video on live TV pauses like
    /// music; file mode always pauses.
    #[test]
    fn adhan_pauses_only_files_and_regular_videos() {
        assert!(
            !event_pauses_ambient(stream_stays_live(true, false)),
            "radio/live stream"
        );
        assert!(
            event_pauses_ambient(stream_stays_live(true, true)),
            "regular video"
        );
        assert!(
            event_pauses_ambient(stream_stays_live(false, false)),
            "tracks"
        );
    }
}
