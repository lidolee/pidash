//! Event, level and ducking logic around announcements, plus the sleep timer's fade-out.

use crate::announce::Announcement;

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
/// monotonic seconds). Without a fade the level is full. It is full again once the fade is done:
/// the engine then pauses, and the next play must not start muted.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn sleep_fade(fade: Option<(f64, f64)>, now: f64) -> (f32, bool) {
    match fade.map(|(start, secs)| fade_factor(start, secs, now)) {
        None => (1.0, false),
        Some((_, true)) => (1.0, true),
        Some((f, false)) => (f, false),
    }
}

/// What follows the announcements: each `gap` seconds after the end of its sound. `dur` returns the
/// duration of a file.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn followers(evs: &[Announcement], dur: impl Fn(&str) -> f64, gap: f64) -> Vec<Announcement> {
    let after = |e: &Announcement| {
        let next = e.then?;
        Some(Announcement {
            epoch: e.epoch + dur(e.file).round() as i64 + gap as i64,
            file: next.file,
            label: next.label.to_string(),
            then: None,
        })
    };
    evs.iter().filter_map(after).collect()
}

/// Is the position `pos` of the running sound so far from the expected `off` that it must be
/// corrected by seeking (> 0.25 s)?
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn event_drifted(pos: f64, off: f64) -> bool {
    (pos - off).abs() > 0.25
}

/// Time span of an event (announcement, follower or test) for [`scan_events`].
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub struct EventSpan {
    pub epoch: i64,
    /// Duration of the file in seconds.
    pub dur: f64,
    /// Real event (triggers Bluetooth ducking), as opposed to a test.
    pub real: bool,
}

/// Result of [`scan_events`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub struct EventScan {
    /// Index (in input order) of the active event; if several overlap, the last one listed.
    pub active: Option<usize>,
    /// Is a REAL event running?
    pub real_active: bool,
    /// Start of the next future event (`INFINITY` = none).
    pub next_epoch: f64,
    /// End of the most recently finished event that is still within the fade-in window `duck`
    /// (`NEG_INFINITY` = none).
    pub ended_end: f64,
}

/// Determines the active, next and just finished event at time `now`.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn scan_events(spans: impl IntoIterator<Item = EventSpan>, now: f64, duck: f64) -> EventScan {
    let mut scan = EventScan {
        active: None,
        real_active: false,
        next_epoch: f64::INFINITY,
        ended_end: f64::NEG_INFINITY,
    };
    for (i, e) in spans.into_iter().enumerate() {
        let ep = e.epoch as f64;
        let end = ep + e.dur;
        if ep <= now && now < end {
            scan.active = Some(i);
            if e.real {
                scan.real_active = true;
            }
        }
        if ep > now && ep < scan.next_epoch {
            scan.next_epoch = ep;
        }
        if end <= now && now - end < duck && end > scan.ended_end {
            scan.ended_end = end;
        }
    }
    scan
}

/// Is `now` in the silence before a follower (`[epoch - gap - 2 s, epoch)`)? The extra 2 s absorb
/// the rounding of the duration.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn in_gap(follower_epochs: impl IntoIterator<Item = i64>, now: f64, gap: f64) -> bool {
    follower_epochs.into_iter().any(|ep| {
        let ep = ep as f64;
        now >= ep - gap - 2.0 && now < ep
    })
}

/// Label and test flag of the active event, from the list that [`scan_events`] saw (`(event,
/// real)`; `real == false` = test).
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn active_event_label(
    items: &[(&Announcement, bool)],
    active: Option<usize>,
) -> (Option<String>, bool) {
    match active.and_then(|i| items.get(i)) {
        Some((e, real)) => (Some(e.label.clone()), !*real),
        None => (None, false),
    }
}

/// Ambient level (0..=1 · `master`), faded out before and in after announcements.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn ambient_gain(
    now: f64,
    silent_gap: bool,
    next_epoch: f64,
    ended_end: f64,
    duck: f64,
    master: f32,
) -> f32 {
    let vol = if silent_gap {
        0.0 // real silence before the follower
    } else if next_epoch.is_finite() && next_epoch - now <= duck {
        (next_epoch - now) / duck // fade out before the announcement
    } else if ended_end > f64::NEG_INFINITY {
        (now - ended_end) / duck // fade in afterwards
    } else {
        1.0
    };
    (vol.clamp(0.0, 1.0) as f32) * master
}

/// Signal to the Bluetooth ducking task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub enum DuckSignal {
    On,
    Off,
}

/// When to send a ducking signal: "on" at the first active tick, then every 60 s as a heartbeat;
/// "off" only if the gap before a follower (`gap` + 3 s rounding margin) does not have to
/// be bridged.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn duck_signal(
    real_active: bool,
    duck_on: bool,
    now: f64,
    last_hb: f64,
    next_epoch: f64,
    gap: f64,
) -> Option<DuckSignal> {
    if real_active {
        (!duck_on || now - last_hb >= 60.0).then_some(DuckSignal::On)
    } else if duck_on {
        let bridging = next_epoch.is_finite() && next_epoch - now <= gap + 3.0;
        (!bridging).then_some(DuckSignal::Off)
    } else {
        None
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
    fn sleep_timer_restores_the_full_level_after_the_fade() {
        assert_eq!(sleep_fade(None, 99.0), (1.0, false), "no fade");
        assert_eq!(sleep_fade(Some((10.0, 30.0)), 25.0), (0.5, false));
        // Done: pause, but with the full level for the next play.
        assert_eq!(sleep_fade(Some((10.0, 30.0)), 40.0), (1.0, true));
        assert_eq!(sleep_fade(Some((10.0, 0.0)), 10.0), (1.0, true));
    }

    #[test]
    fn followers_start_after_the_gap_and_only_where_there_is_one() {
        let ev = |epoch: i64, file: &'static str, follows: bool| Announcement {
            epoch,
            file,
            label: "x".to_string(),
            then: follows.then_some(crate::announce::Follower {
                file: "salawat.mp3",
                label: "Salawat",
            }),
        };
        let evs = [
            ev(1000, "adhan_fajr.mp3", true),
            ev(2000, "friday_morning.mp3", false),
            ev(3000, "adhan.mp3", true),
        ];
        let dur = |f: &str| if f == "adhan.mp3" { 200.4 } else { 180.5 };
        let got: Vec<(i64, &str, String)> = followers(&evs, dur, 5.0)
            .into_iter()
            .map(|e| (e.epoch, e.file, e.label))
            .collect();
        // Rounded duration (180.5 -> 181; 200.4 -> 200) + 5 s gap.
        assert_eq!(
            got,
            [
                (1186, "salawat.mp3", "Salawat".to_string()),
                (3205, "salawat.mp3", "Salawat".to_string()),
            ]
        );
        assert!(followers(&[], dur, 5.0).is_empty());
    }

    #[test]
    fn call_to_prayer_seeks_only_beyond_a_quarter_second_of_drift() {
        assert!(!event_drifted(10.0, 10.0));
        assert!(!event_drifted(10.25, 10.0), "exactly 0.25 s: not yet");
        assert!(event_drifted(10.26, 10.0), "too far ahead");
        assert!(event_drifted(9.74, 10.0), "behind");
    }

    #[test]
    fn active_event_label_names_the_running_event_and_marks_tests() {
        let ev = |label: &str, file: &'static str| Announcement {
            epoch: 0,
            file,
            label: label.to_string(),
            then: None,
        };
        let (a, s, t) = (
            ev("Maghrib", "adhan.mp3"),
            ev("Salawat", "salawat.mp3"),
            ev("fajr", "adhan_fajr.mp3"),
        );
        let items = vec![(&a, true), (&s, true), (&t, false)];
        assert_eq!(active_event_label(&items, None), (None, false));
        assert_eq!(
            active_event_label(&items, Some(0)),
            (Some("Maghrib".to_string()), false)
        );
        assert_eq!(
            active_event_label(&items, Some(1)),
            (Some("Salawat".to_string()), false)
        );
        assert_eq!(
            active_event_label(&items, Some(2)),
            (Some("fajr".to_string()), true)
        );
        assert_eq!(active_event_label(&items, Some(9)), (None, false));
    }

    fn span(epoch: i64, dur: f64, real: bool) -> EventSpan {
        EventSpan { epoch, dur, real }
    }

    #[test]
    fn scan_finds_active_next_and_finished_events() {
        let sc = scan_events([span(100, 180.0, true), span(500, 60.0, true)], 150.0, 10.0);
        assert_eq!(sc.active, Some(0));
        assert!(sc.real_active);
        assert_eq!(sc.next_epoch, 500.0);
        assert_eq!(sc.ended_end, f64::NEG_INFINITY);

        let sc = scan_events([span(100, 50.0, true)], 155.0, 10.0);
        assert_eq!(sc.active, None);
        assert_eq!(sc.ended_end, 150.0);
        assert!(sc.next_epoch.is_infinite());

        // The test adhan is active but not "real".
        let sc = scan_events([span(100, 50.0, false)], 120.0, 10.0);
        assert_eq!(sc.active, Some(0));
        assert!(!sc.real_active);
    }

    #[test]
    fn gain_fades_out_and_in_and_is_silent_in_the_gap() {
        let inf = f64::INFINITY;
        let ninf = f64::NEG_INFINITY;
        assert_eq!(ambient_gain(0.0, false, inf, ninf, 10.0, 0.8), 0.8);
        assert_eq!(ambient_gain(95.0, false, 100.0, ninf, 10.0, 1.0), 0.5);
        assert_eq!(ambient_gain(105.0, false, inf, 100.0, 10.0, 1.0), 0.5);
        assert_eq!(ambient_gain(0.0, true, inf, ninf, 10.0, 1.0), 0.0);
    }

    #[test]
    fn gap_window() {
        // Follower at 1000, gap 5 -> silence in [993, 1000).
        assert!(in_gap([1000], 993.0, 5.0));
        assert!(in_gap([1000], 999.9, 5.0));
        assert!(!in_gap([1000], 1000.0, 5.0));
        assert!(!in_gap([1000], 992.9, 5.0));
        assert!(!in_gap([], 0.0, 5.0));
    }

    #[test]
    fn ducking_on_heartbeat_and_off_with_gap() {
        let ninf = f64::NEG_INFINITY;
        let inf = f64::INFINITY;
        assert_eq!(
            duck_signal(true, false, 10.0, ninf, inf, 5.0),
            Some(DuckSignal::On)
        );
        assert_eq!(duck_signal(true, true, 20.0, 10.0, inf, 5.0), None);
        assert_eq!(
            duck_signal(true, true, 70.0, 10.0, inf, 5.0),
            Some(DuckSignal::On)
        );
        // Salawat in 6 s: bridge the gap, do not turn off.
        assert_eq!(duck_signal(false, true, 100.0, 90.0, 106.0, 5.0), None);
        // Nothing else in sight: off at once.
        assert_eq!(
            duck_signal(false, true, 100.0, 90.0, inf, 5.0),
            Some(DuckSignal::Off)
        );
        assert_eq!(duck_signal(false, false, 100.0, 90.0, inf, 5.0), None);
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
