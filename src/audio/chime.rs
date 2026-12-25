//! The test sound: three rising notes that nobody takes for a fault of the speaker.

pub(super) const RATE: u32 = 48_000;

/// Mono samples at [`RATE`]. Fixed level like the calibration signal: the speaker's own volume is
/// what is being tested.
pub(super) fn chime() -> Vec<f32> {
    use std::f32::consts::TAU;
    /// A Bluetooth speaker that was silent swallows the first moment.
    const WAKE_SECS: f32 = 0.6;
    const NOTES_HZ: [f32; 3] = [523.25, 659.25, 783.99];
    const EVERY_SECS: f32 = 0.35;
    const FADE_SECS: f32 = 0.3;
    /// Three notes sound at the same time at most; together they stay below full scale.
    const LEVEL: f32 = 0.25;
    let secs = WAKE_SECS + EVERY_SECS * NOTES_HZ.len() as f32 + 4.0 * FADE_SECS;
    let sample = |i: usize| {
        let now = i as f32 / RATE as f32 - WAKE_SECS;
        let note = |(n, hz): (usize, &f32)| {
            let t = now - n as f32 * EVERY_SECS;
            if t < 0.0 {
                return 0.0;
            }
            // Soft start against a click, then fading like a bell.
            (t / 0.01).min(1.0) * (-t / FADE_SECS).exp() * (TAU * hz * t).sin()
        };
        LEVEL * NOTES_HZ.iter().enumerate().map(note).sum::<f32>()
    };
    (0..(secs * RATE as f32) as usize).map(sample).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_notes_after_a_moment_of_silence_without_clipping_or_a_click() {
        let all = chime();
        let secs = all.len() as f32 / RATE as f32;
        assert!((2.0..4.0).contains(&secs), "{secs}");
        let loudest = all.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!((0.2..0.75).contains(&loudest), "{loudest}");
        assert!(all[..RATE as usize / 2].iter().all(|s| *s == 0.0));
        assert!(all.last().unwrap().abs() < 0.01, "ends quietly");
        let jump = all.windows(2).fold(0f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(jump < 0.1, "{jump}");
    }
}
