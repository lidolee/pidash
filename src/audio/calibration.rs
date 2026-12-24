//! Calibration signal for measuring multiroom sync, and its length.

/// Length of the calibration signal in seconds, for the API response. Must match
/// [`calibration_signal`]: start of the last burst + burst + tail.
pub const CALIBRATION_SECS: f64 = (757.0 + 6.0 + 50.0) / 1000.0;

/// Deterministic calibration signal: a train of chirp bursts (1 to 5 kHz, 6 ms each, Hann window)
/// with NON-uniform spacing, so cross-correlating a microphone recording gives one unambiguous peak
/// per speaker. 48 kHz mono at a fixed -8 dBFS, NOT scaled by the master volume. The analysis tool
/// uses the same burst PATTERN; its reference level may differ because cross-correlation finds the
/// peak regardless of level.
#[cfg(feature = "audio")]
pub(super) fn calibration_signal() -> Vec<f32> {
    use std::f32::consts::PI;
    const SR: f32 = 48_000.0;
    // At -20 dBFS the click was lost in the room noise at the microphone (measured room transient:
    // -9 dBFS) and could not be correlated reliably. No clipping: the 6 ms bursts do not overlap,
    // so the peak stays <= AMP.
    const AMP: f32 = 0.4; // -8 dBFS
    const F0: f32 = 1000.0;
    const F1: f32 = 5000.0;
    const BURST_MS: f32 = 6.0;
    const STARTS_MS: [f32; 8] = [0.0, 73.0, 191.0, 269.0, 419.0, 523.0, 601.0, 757.0];
    const TAIL_MS: f32 = 50.0;
    let burst_n = (BURST_MS / 1000.0 * SR) as usize;
    let total_ms = STARTS_MS[STARTS_MS.len() - 1] + BURST_MS + TAIL_MS;
    let n = (total_ms / 1000.0 * SR) as usize;
    let mut buf = vec![0.0f32; n];
    let dur = BURST_MS / 1000.0;
    for &start in STARTS_MS.iter() {
        let s0 = (start / 1000.0 * SR) as usize;
        for i in 0..burst_n {
            let t = i as f32 / SR;
            // Linear chirp F0->F1.
            let phase = 2.0 * PI * (F0 * t + (F1 - F0) / (2.0 * dur) * t * t);
            // Hann window against click artifacts at the burst edges.
            let w = 0.5 - 0.5 * (2.0 * PI * (i as f32) / (burst_n as f32 - 1.0)).cos();
            let idx = s0 + i;
            if idx < n {
                buf[idx] += AMP * w * phase.sin();
            }
        }
    }
    buf
}
