//! Look-ahead peak limiter with true-peak detection.
//!
//! A pure sample processor without rodio, so it can be tested without the "audio" feature.
//!
//! Steps per frame:
//! 1. peak over all channels, 4x oversampled (12-tap interpolation), so inter-sample peaks count
//!    too;
//! 2. required gain `min(1, ceiling/peak)`, sliding minimum over the window;
//! 3. two-stage release: single peaks are released quickly ([`FAST_SECS`], costs almost no
//!    loudness); under sustained limiting the slow average ([`SLOW_SECS`]) keeps the gain steady
//!    (no pumping);
//! 4. moving average over the same window: the gain glides into the peak (no clicks) and is down in
//!    time;
//! 5. all channels get the same gain (the balance stays).
//!
//! If nothing exceeds the ceiling, the gain is exactly 1: the signal comes out bit-identical, only
//! delayed by [`latency_frames`].

use std::collections::VecDeque;

/// Release time constants: after a single peak and after sustained limiting.
const FAST_SECS: f64 = 0.06;
const SLOW_SECS: f64 = 0.3;
/// Taps per interpolation phase and half their length (= detector delay).
const TAPS: usize = 12;
const HALF: usize = TAPS / 2;
/// Input beyond this (+36 dBFS) is garbage and gets clipped.
const INPUT_MAX: f32 = 64.0;

/// Delay in frames: 5 ms (240 frames at 48 kHz).
pub const fn latency_frames(rate: u32) -> usize {
    let n = rate as usize / 200;
    if n < 16 {
        16
    } else {
        n
    }
}

/// Coefficients for the points at 1/4, 1/2 and 3/4 (sinc with a Hann window, normalized to unity DC
/// gain), side by side per tap.
fn interpolation() -> [[f32; 3]; TAPS] {
    use std::f64::consts::PI;
    let mut out = [[0.0f32; 3]; TAPS];
    for p in 0..3 {
        let frac = (p + 1) as f64 / 4.0;
        let mut c = [0.0f64; TAPS];
        for (i, v) in c.iter_mut().enumerate() {
            // Distance of the tap from the wanted point (never 0, since 0 < frac < 1).
            let d = i as f64 - (HALF - 1) as f64 - frac;
            let window = 0.5 + 0.5 * (PI * d / (HALF as f64 + 0.5)).cos();
            *v = (PI * d).sin() / (PI * d) * window;
        }
        let sum: f64 = c.iter().sum();
        for (row, v) in out.iter_mut().zip(c) {
            row[p] = (v / sum) as f32;
        }
    }
    out
}

/// The limiter for a stream with a fixed rate and channel count.
pub struct Limiter {
    channels: usize,
    rate: u32,
    ceiling: f32,
    /// Off: only delay (leveling disabled).
    enabled: bool,
    window: usize,
    coef: [[f32; 3]; TAPS],
    /// Delay line (interleaved) and its write position.
    delay: Vec<f32>,
    pos: usize,
    /// The last [`TAPS`] samples per channel, stored twice so that the window is always contiguous.
    hist: Vec<[f32; 2 * TAPS]>,
    hist_pos: usize,
    /// Below this magnitude nothing can exceed the ceiling, not even between samples. `watch` is
    /// how many more frames need the exact calculation.
    harmless: f32,
    watch: usize,
    frame: u64,
    /// Candidates of the sliding minimum (ascending).
    minima: VecDeque<(u64, f32)>,
    /// Reduction (1 - gain): fast stage and its slow average.
    fast: f64,
    slow: f64,
    fast_step: f64,
    slow_step: f64,
    /// Reductions (1 - gain) in the averaging window.
    boxed: Vec<f64>,
    box_pos: usize,
    box_sum: f64,
    box_active: usize,
}

impl Limiter {
    /// `ceiling_db`: highest allowed peak in dBFS.
    pub fn new(rate: u32, channels: usize, ceiling_db: f64) -> Self {
        let channels = channels.max(1);
        let latency = latency_frames(rate);
        let window = latency + 1 - HALF;
        let coef = interpolation();
        let ceiling = 10f64.powf(ceiling_db / 20.0) as f32;
        let overshoot = (0..3)
            .map(|p| coef.iter().map(|c| c[p].abs()).sum::<f32>())
            .fold(1.0, f32::max);
        let step = |secs: f64| 1.0 - (-1.0 / (secs * f64::from(rate.max(1)))).exp();
        Self {
            channels,
            rate,
            ceiling,
            enabled: true,
            window,
            coef,
            delay: vec![0.0; latency * channels],
            pos: 0,
            hist: vec![[0.0; 2 * TAPS]; channels],
            hist_pos: 0,
            harmless: ceiling / overshoot * 0.999,
            watch: 0,
            frame: 0,
            minima: VecDeque::with_capacity(window + 2),
            fast: 0.0,
            slow: 0.0,
            fast_step: step(FAST_SECS),
            slow_step: step(SLOW_SECS),
            boxed: vec![0.0; window],
            box_pos: 0,
            box_sum: 0.0,
            box_active: 0,
        }
    }

    /// Does the limiter fit this format?
    pub fn matches(&self, rate: u32, channels: usize) -> bool {
        self.rate == rate && self.channels == channels.max(1)
    }

    pub fn latency(&self) -> usize {
        self.delay.len() / self.channels
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    /// New signal section (seek, other station): output nothing old.
    pub fn reset(&mut self) {
        self.delay.fill(0.0);
        for h in &mut self.hist {
            h.fill(0.0);
        }
        self.minima.clear();
        self.fast = 0.0;
        self.slow = 0.0;
        self.boxed.fill(0.0);
        self.box_sum = 0.0;
        self.box_active = 0;
    }

    /// Peak between the two middle samples of the window (inclusive).
    fn peak(&self) -> f32 {
        let mut peak = 0.0f32;
        for h in &self.hist {
            let w = &h[self.hist_pos..self.hist_pos + TAPS];
            peak = peak.max(w[HALF - 1].abs()).max(w[HALF].abs());
            let (mut p, mut q, mut r) = (0.0f32, 0.0f32, 0.0f32);
            for (s, c) in w.iter().zip(&self.coef) {
                p += s * c[0];
                q += s * c[1];
                r += s * c[2];
            }
            peak = peak.max(p.abs()).max(q.abs()).max(r.abs());
        }
        peak
    }

    /// Pushes a frame in and replaces it with the limited frame from [`Self::latency`] earlier.
    /// Returns the gain applied to it (1 = untouched).
    pub fn process(&mut self, frame: &mut [f32]) -> f32 {
        debug_assert_eq!(frame.len(), self.channels);
        for (h, s) in self.hist.iter_mut().zip(frame.iter_mut()) {
            // NaN/Inf from a broken stream: silence instead of permanent damage.
            *s = if s.is_finite() {
                s.clamp(-INPUT_MAX, INPUT_MAX)
            } else {
                0.0
            };
            h[self.hist_pos] = *s;
            h[self.hist_pos + TAPS] = *s;
            if s.abs() >= self.harmless {
                self.watch = TAPS;
            }
        }
        self.hist_pos = (self.hist_pos + 1) % TAPS;

        let peak = if self.watch > 0 {
            self.watch -= 1;
            self.peak()
        } else {
            0.0
        };
        let need = if self.enabled && peak > self.ceiling {
            self.ceiling / peak
        } else {
            1.0
        };
        // Sliding minimum over window + 1 values.
        while self.minima.back().is_some_and(|&(_, v)| v >= need) {
            self.minima.pop_back();
        }
        self.minima.push_back((self.frame, need));
        while self
            .minima
            .front()
            .is_some_and(|&(n, _)| n + (self.window as u64) < self.frame)
        {
            self.minima.pop_front();
        }
        self.frame += 1;
        let needed = 1.0 - self.minima.front().map_or(1.0, |&(_, v)| f64::from(v));
        self.fast = needed.max(self.fast - self.fast * self.fast_step);
        self.slow += (self.fast - self.slow) * self.slow_step;
        // Never less than required; inaudible remainders (< 0.00001 dB) become exactly 0.
        let mut cut = self.fast.max(self.slow);
        if cut < 1e-6 {
            cut = 0.0;
            self.fast = 0.0;
            self.slow = 0.0;
        }

        // Moving average of the reduction; exactly 0 without reduction.
        let old = std::mem::replace(&mut self.boxed[self.box_pos], cut);
        self.box_pos = (self.box_pos + 1) % self.window;
        self.box_active += usize::from(cut > 0.0);
        self.box_active -= usize::from(old > 0.0);
        self.box_sum = if self.box_active == 0 {
            0.0
        } else {
            self.box_sum + cut - old
        };
        let gain = (1.0 - self.box_sum / self.window as f64) as f32;

        let limited = self.box_active > 0;
        let slot = &mut self.delay[self.pos..self.pos + self.channels];
        for (s, d) in frame.iter_mut().zip(slot) {
            let out = std::mem::replace(d, *s);
            *s = if limited {
                // The clamp only catches rounding errors of the multiplication.
                let v = out * gain;
                if self.enabled {
                    v.clamp(-self.ceiling, self.ceiling)
                } else {
                    v
                }
            } else {
                out
            };
        }
        self.pos = (self.pos + self.channels) % self.delay.len();
        if limited {
            gain
        } else {
            1.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(l: &mut Limiter, x: &[f32]) -> Vec<f32> {
        let mut out = x.to_vec();
        for f in out.chunks_exact_mut(l.channels) {
            l.process(f);
        }
        out
    }

    fn tone(hz: f64, amp: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (amp * (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin()) as f32)
            .collect()
    }

    fn rand(seed: &mut u64) -> f32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }

    #[test]
    fn below_the_ceiling_bit_identical_and_only_delayed() {
        let mut seed = 7;
        let x: Vec<f32> = (0..96_000).map(|_| rand(&mut seed) * 0.4).collect();
        let mut l = Limiter::new(48_000, 2, -1.0);
        assert_eq!(l.latency(), 240);
        let y = run(&mut l, &x);
        assert!(y[..480].iter().all(|v| *v == 0.0));
        assert_eq!(&y[480..], &x[..x.len() - 480]);
    }

    #[test]
    fn bit_identical_again_after_a_peak() {
        let mut x = tone(440.0, 0.5, 48_000 * 8);
        for s in &mut x[1000..1100] {
            *s *= 8.0;
        }
        let y = run(&mut Limiter::new(48_000, 1, -1.0), &x);
        let tail = 48_000 * 7;
        assert_eq!(&y[tail..], &x[tail - 240..x.len() - 240]);
    }

    #[test]
    fn ceiling_holds_with_jumps_impulses_and_garbage() {
        let ceil = 10f32.powf(-1.0 / 20.0);
        let mut seed = 99;
        for rate in [8_000, 22_050, 44_100, 48_000, 96_000] {
            for ch in [1usize, 2, 6] {
                let mut x: Vec<f32> = (0..60_000 * ch)
                    .map(|i| {
                        // Alternates between silence, quiet noise and +18 dBFS.
                        let level = [0.0, 0.05, 8.0, 0.3, 1.5][(i / 7_000) % 5];
                        rand(&mut seed) * level
                    })
                    .collect();
                x[5 * ch] = 1.0e30;
                x[30_000] = f32::NAN;
                x[30_011] = f32::INFINITY;
                x[41_003] = f32::NEG_INFINITY;
                let y = run(&mut Limiter::new(rate, ch, -1.0), &x);
                assert!(
                    y.iter().all(|v| v.is_finite() && v.abs() <= ceil),
                    "{rate} Hz, {ch} channels"
                );
            }
        }
    }

    #[test]
    fn inter_sample_peaks_count() {
        // fs/4 at 45° phase: samples at 0.707·A, true peak A.
        let x: Vec<f32> = (0..48_000)
            .map(|i| {
                (1.2 * (std::f64::consts::FRAC_PI_2 * i as f64 + std::f64::consts::FRAC_PI_4).sin())
                    as f32
            })
            .collect();
        assert!(
            x.iter().all(|v| v.abs() < 0.86),
            "samples below the ceiling"
        );
        let y = run(&mut Limiter::new(48_000, 1, -1.0), &x);
        let sample_peak = y[4_800..].iter().fold(0.0f32, |a, v| a.max(v.abs()));
        let true_peak = f64::from(sample_peak) * std::f64::consts::SQRT_2;
        assert!(20.0 * true_peak.log10() < -0.9, "{true_peak}");
    }

    #[test]
    fn silence_stays_silence() {
        let y = run(&mut Limiter::new(48_000, 2, -1.0), &vec![0.0; 96_000]);
        assert!(y.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn limiting_keeps_the_balance() {
        let x: Vec<f32> = tone(300.0, 4.0, 48_000)
            .iter()
            .flat_map(|s| [*s, *s * 0.25])
            .collect();
        let y = run(&mut Limiter::new(48_000, 2, -1.0), &x);
        for f in y.as_chunks::<2>().0 {
            assert!((f[1] - f[0] * 0.25).abs() < 1e-6);
        }
    }

    /// The gain only glides: at most 1/window per frame.
    #[test]
    fn gain_does_not_jump() {
        // DC, so that output/input = gain.
        let mut x = vec![0.5f32; 48_000];
        for s in &mut x[20_000..20_010] {
            *s = 6.0;
        }
        let y = run(&mut Limiter::new(48_000, 1, -1.0), &x);
        let g: Vec<f32> = (240..y.len()).map(|i| y[i] / x[i - 240]).collect();
        for w in g.windows(2) {
            assert!((w[1] - w[0]).abs() <= 1.05 / 235.0, "{} -> {}", w[0], w[1]);
        }
    }

    #[test]
    fn disabled_only_delays() {
        let x = tone(500.0, 2.0, 10_000);
        let mut l = Limiter::new(48_000, 1, -1.0);
        l.set_enabled(false);
        let y = run(&mut l, &x);
        assert_eq!(&y[240..], &x[..x.len() - 240]);
    }
}
