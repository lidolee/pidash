//! Running loudness leveling for sources without a measurement: radio, live TV and new downloads
//! until they are measured.
//!
//! Measures according to EBU R128/BS.1770 (K-weighting, 400 ms blocks every 100 ms, gates), but
//! over a sliding window of [`WINDOW_HOPS`]. The gain follows slowly, stays within limits and holds
//! still during pauses. The control loop does not look ahead, so it adds no latency; only the
//! limiter in [`Output`] after it delays by exactly [`LIVE_LATENCY_FRAMES`].

use std::collections::{HashMap, VecDeque};

use super::limiter::{latency_frames, Limiter};
use super::plan::{MAX_BOOST_DB, PEAK_CEILING_DB, TARGET_LUFS};

/// Measurement steps per second (100 ms each).
const HOPS_PER_SEC: u32 = 10;
/// Memory: this many blocks with program (30 s; pauses do not count).
const WINDOW_HOPS: usize = 300;
/// Below this it is silence (LUFS). Higher than R128's -70: a station this quiet would not be
/// usable in a room even with [`MAX_BOOST_DB`].
const SILENCE_LUFS: f64 = -50.0;
/// A block this far below the current level counts as a pause.
const PAUSE_LU: f64 = 12.0;
/// If it stays quiet this long (steps), it is not a pause but the new level.
const REBASE_HOPS: usize = 300;
/// Strongest cut.
const MAX_CUT_DB: f64 = 15.0;
/// Change per step in normal operation: 0.5 dB/s up, 1 dB/s down.
const UP_DB: f64 = 0.05;
const DOWN_DB: f64 = 0.1;
/// Faster while first learning a source (the first [`FAST_HOPS`] steps with program): 2 dB/s up, 6
/// dB/s down.
const FAST_HOPS: usize = 100;
const FAST_UP_DB: f64 = 0.2;
const FAST_DOWN_DB: f64 = 0.6;

/// If a BOOSTED block is this far above the target, the boost is reduced at once by
/// [`FAST_DOWN_DB`]: after a quiet program, a loud entry must not be amplified further until the
/// window has learned it.
const JUMP_LU: f64 = 4.0;

/// Format of radio and live TV.
const LIVE_RATE: u32 = 48_000;
const LIVE_CHANNELS: usize = 2;
/// Delay of the live chain (240 frames = 5 ms), for the audio/video anchor.
pub const LIVE_LATENCY_FRAMES: u64 = latency_frames(LIVE_RATE) as u64;
/// [`LiveLevels`] remembers this many sources.
const MAX_SOURCES: usize = 32;

/// Biquad (transposed direct form II).
#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
}

impl Biquad {
    #[inline]
    fn run(&self, z: &mut [f64; 2], x: f64) -> f64 {
        let y = self.b[0] * x + z[0];
        z[0] = self.b[1] * x - self.a[0] * y + z[1];
        z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// K-weighting for any rate (analog prototypes of the BS.1770 filters; at 48 kHz this gives the
/// coefficients of the standard).
fn k_weighting(rate: u32) -> [Biquad; 2] {
    use std::f64::consts::PI;
    let fs = f64::from(rate.max(8_000));
    // High shelf (head model).
    let (f0, gain, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
    let k = (PI * f0 / fs).tan();
    let vh = 10f64.powf(gain / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad {
        b: [
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
        ],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    };
    // High-pass.
    let (f0, q) = (38.13547087602444, 0.5003270373238773);
    let k = (PI * f0 / fs).tan();
    let a0 = 1.0 + k / q + k * k;
    let high = Biquad {
        b: [1.0, -2.0, 1.0],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    };
    [shelf, high]
}

fn lufs(power: f64) -> f64 {
    -0.691 + 10.0 * power.max(1e-30).log10()
}

fn linear(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// Measures continuously and returns the gain toward [`TARGET_LUFS`] for each frame.
pub struct Leveler {
    rate: u32,
    enabled: bool,
    filters: [Biquad; 2],
    state: Vec<[[f64; 2]; 2]>,
    hop: usize,
    filled: usize,
    energy: f64,
    /// Power of the last four steps (= one 400 ms block).
    last: [f64; 4],
    hops: usize,
    /// Powers of the blocks with program.
    blocks: VecDeque<f64>,
    level: Option<f64>,
    quiet: usize,
    fast: usize,
    gain_db: f64,
    gain: f64,
    step: f64,
}

impl Leveler {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            rate,
            enabled: true,
            filters: k_weighting(rate),
            state: vec![[[0.0; 2]; 2]; channels.max(1)],
            hop: (rate / HOPS_PER_SEC).max(1) as usize,
            filled: 0,
            energy: 0.0,
            last: [0.0; 4],
            hops: 0,
            blocks: VecDeque::with_capacity(WINDOW_HOPS),
            level: None,
            quiet: 0,
            fast: FAST_HOPS,
            gain_db: 0.0,
            gain: 1.0,
            step: 0.0,
        }
    }

    /// Different format of the same source: new filters, what was learned stays.
    pub fn set_format(&mut self, rate: u32, channels: usize) {
        if self.rate != rate || self.state.len() != channels.max(1) {
            self.rate = rate;
            self.filters = k_weighting(rate);
            self.state = vec![[[0.0; 2]; 2]; channels.max(1)];
            self.hop = (rate / HOPS_PER_SEC).max(1) as usize;
            self.reset_signal();
        }
    }

    /// New signal section: clears filters and partial blocks; the learned level and the gain stay.
    pub fn reset_signal(&mut self) {
        self.state.fill([[0.0; 2]; 2]);
        self.filled = 0;
        self.energy = 0.0;
        self.hops = 0;
        self.gain = linear(self.gain_db);
        self.step = 0.0;
    }

    /// Off: the gain glides to 1, measuring continues.
    pub fn set_enabled(&mut self, on: bool) {
        if self.enabled != on {
            self.enabled = on;
            self.fast = FAST_HOPS;
        }
    }

    #[cfg(test)]
    pub fn gain_db(&self) -> f64 {
        self.gain_db
    }

    /// Measures a frame and returns the gain for it.
    #[inline]
    pub fn feed(&mut self, frame: &[f32]) -> f32 {
        for (z, &s) in self.state.iter_mut().zip(frame) {
            let x = if s.is_finite() {
                f64::from(s.clamp(-64.0, 64.0))
            } else {
                0.0
            };
            let y = self.filters[0].run(&mut z[0], x);
            let y = self.filters[1].run(&mut z[1], y);
            self.energy += y * y;
        }
        let g = self.gain;
        self.gain += self.step;
        self.filled += 1;
        if self.filled >= self.hop {
            self.finish_hop();
        }
        g as f32
    }

    fn finish_hop(&mut self) {
        self.last.rotate_left(1);
        self.last[3] = self.energy / self.hop as f64;
        self.energy = 0.0;
        self.filled = 0;
        self.hops += 1;
        flush_denormals(self.state.iter_mut().flatten().flatten());
        let next = if !self.enabled {
            self.gain_db - self.gain_db.clamp(-FAST_DOWN_DB, FAST_DOWN_DB)
        } else {
            self.follow()
        };
        // Linear from the gain actually reached to the new one: never a jump.
        self.gain_db = next;
        self.step = (linear(next) - self.gain) / self.hop as f64;
    }

    /// Next gain (dB) after a full step.
    fn follow(&mut self) -> f64 {
        let power = self.last.iter().sum::<f64>() / 4.0;
        if self.hops < 4 || !self.accept(power) {
            return self.gain_db; // Silence or pause: hold the gain.
        }
        let Some(level) = self.level else {
            return self.gain_db;
        };
        if self.gain_db > 0.0 && lufs(power) + self.gain_db > TARGET_LUFS + JUMP_LU {
            return (self.gain_db - FAST_DOWN_DB).max(0.0);
        }
        let want = (TARGET_LUFS - level).clamp(-MAX_CUT_DB, MAX_BOOST_DB);
        let (up, down) = if self.fast > 0 {
            self.fast -= 1;
            (FAST_UP_DB, FAST_DOWN_DB)
        } else {
            (UP_DB, DOWN_DB)
        };
        self.gain_db + (want - self.gain_db).clamp(-down, up)
    }

    /// Adds a block to the measurement; `false` = silence or pause.
    fn accept(&mut self, power: f64) -> bool {
        let l = lufs(power);
        if l < SILENCE_LUFS {
            return false;
        }
        if self.level.is_some_and(|level| l < level - PAUSE_LU) {
            self.quiet += 1;
            if self.quiet < REBASE_HOPS {
                return false;
            }
            self.blocks.clear();
        }
        self.quiet = 0;
        if self.blocks.len() == WINDOW_HOPS {
            self.blocks.pop_front();
        }
        self.blocks.push_back(power);
        // Relative gate as in R128: 10 LU below the mean does not count.
        let gate = self.blocks.iter().sum::<f64>() / self.blocks.len() as f64 / 10.0;
        let (n, sum) = self
            .blocks
            .iter()
            .filter(|p| **p >= gate)
            .fold((0usize, 0.0), |(n, s), p| (n + 1, s + p));
        self.level = Some(lufs(sum / n.max(1) as f64));
        true
    }
}

/// Memory of the makeup gain in [`Output`] (seconds).
const MAKEUP_MEMORY_SECS: f64 = 60.0;
/// Maximum makeup gain.
const MAX_MAKEUP_DB: f64 = 4.0;

/// Last stage of every source: limiter plus makeup gain for the loudness it costs. For tracks with
/// high peaks, limiting takes away audible loudness (up to 2 LU in tests), so the loss is measured
/// continuously (K-weighted power before versus after the limiter) and slowly added at the input.
/// If the limiter never acts, the makeup gain stays exactly 1.
pub struct Output {
    limiter: Limiter,
    filters: [Biquad; 2],
    /// Filter states per channel: before and after the limiter.
    state: Vec<[[[f64; 2]; 2]; 2]>,
    /// For this many frames the two measurements still differ (the filters ring out after
    /// limiting); at 0 one is enough.
    apart: usize,
    hop: usize,
    filled: usize,
    energy: [f64; 2],
    total: [f64; 2],
    keep: f64,
    gain_db: f64,
    gain: f64,
    step: f64,
}

impl Output {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            limiter: Limiter::new(rate, channels, PEAK_CEILING_DB),
            filters: k_weighting(rate),
            state: vec![[[[0.0; 2]; 2]; 2]; channels.max(1)],
            apart: 0,
            hop: (rate / HOPS_PER_SEC).max(1) as usize,
            filled: 0,
            energy: [0.0; 2],
            total: [0.0; 2],
            keep: (-1.0 / (MAKEUP_MEMORY_SECS * f64::from(HOPS_PER_SEC))).exp(),
            gain_db: 0.0,
            gain: 1.0,
            step: 0.0,
        }
    }

    pub fn matches(&self, rate: u32, channels: usize) -> bool {
        self.limiter.matches(rate, channels)
    }

    pub fn latency(&self) -> usize {
        self.limiter.latency()
    }

    /// Off: only delay.
    pub fn set_enabled(&mut self, on: bool) {
        self.limiter.set_enabled(on);
    }

    /// New signal section: clears the delay, the makeup gain stays.
    pub fn reset(&mut self) {
        self.limiter.reset();
        self.state.fill([[[0.0; 2]; 2]; 2]);
        self.apart = 0;
        self.filled = 0;
        self.energy = [0.0; 2];
        self.gain = linear(self.gain_db);
        self.step = 0.0;
    }

    /// Like [`Limiter::process`].
    pub fn process(&mut self, frame: &mut [f32]) {
        if self.gain != 1.0 {
            for s in frame.iter_mut() {
                *s *= self.gain as f32;
            }
        }
        self.gain += self.step;
        let limit = f64::from(self.limiter.process(frame));
        if limit < 1.0 {
            if self.apart == 0 {
                for z in &mut self.state {
                    z[1] = z[0];
                }
            }
            self.apart = self.hop * HOPS_PER_SEC as usize;
        }
        for (z, &s) in self.state.iter_mut().zip(frame.iter()) {
            let after = f64::from(s);
            let y = self.filters[0].run(&mut z[0][0], after / limit);
            let y = self.filters[1].run(&mut z[0][1], y);
            self.energy[0] += y * y;
            let y = if self.apart > 0 {
                let y = self.filters[0].run(&mut z[1][0], after);
                self.filters[1].run(&mut z[1][1], y)
            } else {
                y
            };
            self.energy[1] += y * y;
        }
        self.apart = self.apart.saturating_sub(1);
        self.filled += 1;
        if self.filled >= self.hop {
            self.finish_hop();
        }
    }

    fn finish_hop(&mut self) {
        self.filled = 0;
        for (t, e) in self.total.iter_mut().zip(&mut self.energy) {
            *t = *t * self.keep + std::mem::take(e);
        }
        flush_denormals(self.state.iter_mut().flatten().flatten().flatten());
        let loss = 10.0 * (self.total[0].max(1e-12) / self.total[1].max(1e-12)).log10();
        // Do not correct tiny losses (< 0.05 dB).
        let want = if loss < 0.05 {
            0.0
        } else {
            loss.min(MAX_MAKEUP_DB)
        };
        self.gain_db += (want - self.gain_db).clamp(-DOWN_DB, UP_DB);
        self.step = (linear(self.gain_db) - self.gain) / self.hop as f64;
    }
}

/// Keeps decaying filters from running into denormal numbers, which are slow.
fn flush_denormals<'a>(values: impl Iterator<Item = &'a mut f64>) {
    for v in values {
        if v.abs() < 1e-30 {
            *v = 0.0;
        }
    }
}

/// Integrated loudness of a whole signal according to R128 (gates -70 LUFS/-10 LU).
#[cfg(test)]
pub fn integrated_lufs(rate: u32, channels: usize, x: &[f32]) -> f64 {
    let filters = k_weighting(rate);
    let mut state = vec![[[0.0; 2]; 2]; channels];
    let hop = (rate / HOPS_PER_SEC) as usize;
    let hops: Vec<f64> = x
        .chunks_exact(hop * channels)
        .map(|c| {
            let mut e = 0.0;
            for f in c.chunks_exact(channels) {
                for (z, s) in state.iter_mut().zip(f) {
                    let y = filters[0].run(&mut z[0], f64::from(*s));
                    e += filters[1].run(&mut z[1], y).powi(2);
                }
            }
            e / hop as f64
        })
        .collect();
    let blocks: Vec<f64> = hops
        .windows(4)
        .map(|w| w.iter().sum::<f64>() / 4.0)
        .filter(|p| lufs(*p) > -70.0)
        .collect();
    let mean = |b: &[f64]| b.iter().sum::<f64>() / b.len().max(1) as f64;
    let gate = mean(&blocks) / 10.0;
    let loud: Vec<f64> = blocks.into_iter().filter(|p| *p > gate).collect();
    lufs(mean(&loud))
}

/// Leveling + limiter for live sources (48 kHz, stereo). The learned gain is kept per source while
/// the process runs, so a reconnect or returning to a station does not jump.
#[derive(Default)]
pub struct LiveLevels {
    current: Option<String>,
    sources: HashMap<String, (Leveler, Output)>,
}

impl LiveLevels {
    /// Playback was interrupted (station or source changed): do not output leftovers from the delay
    /// line with the next chunk.
    pub fn restart(&mut self) {
        self.current = None;
    }

    /// Levels an interleaved stereo chunk. The length stays the same, the content is delayed by
    /// [`LIVE_LATENCY_FRAMES`]. `on` = leveling enabled.
    pub fn process(&mut self, source: &str, on: bool, mut chunk: Vec<f32>) -> Vec<f32> {
        if !self.sources.contains_key(source) {
            if self.sources.len() >= MAX_SOURCES {
                self.sources.clear();
            }
            self.sources.insert(
                source.to_string(),
                (
                    Leveler::new(LIVE_RATE, LIVE_CHANNELS),
                    Output::new(LIVE_RATE, LIVE_CHANNELS),
                ),
            );
        }
        let Some((leveler, output)) = self.sources.get_mut(source) else {
            return chunk;
        };
        if self.current.as_deref() != Some(source) {
            leveler.reset_signal();
            output.reset();
            self.current = Some(source.to_string());
        }
        leveler.set_enabled(on);
        output.set_enabled(on);
        for frame in chunk.as_chunks_mut::<LIVE_CHANNELS>().0 {
            let g = leveler.feed(frame);
            for s in frame.iter_mut() {
                *s *= g;
            }
            output.process(frame);
        }
        chunk
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: usize = 48_000;

    /// 1 kHz stereo sine; amplitude `a` per channel -> LUFS = 20·log10(a) (±0.01).
    fn tone(lufs: f64, secs: f64, phase: usize) -> Vec<f32> {
        let a = 10f64.powf(lufs / 20.0);
        (phase..phase + (secs * SR as f64) as usize)
            .flat_map(|i| {
                let s = (a * (std::f64::consts::TAU * i as f64 / 48.0).sin()) as f32;
                [s, s]
            })
            .collect()
    }

    fn feed(l: &mut Leveler, x: &[f32]) -> Vec<f32> {
        x.as_chunks::<2>().0.iter().map(|f| l.feed(f)).collect()
    }

    #[test]
    fn k_filter_matches_the_standard_at_48k() {
        let [s, h] = k_weighting(48_000);
        assert!((s.b[0] - 1.53512485958697).abs() < 1e-9);
        assert!((s.a[1] - 0.73248077421585).abs() < 1e-9);
        assert!((h.a[0] + 1.99004745483398).abs() < 1e-9);
        assert!((h.a[1] - 0.99007225036621).abs() < 1e-9);
    }

    #[test]
    fn target_is_reached_at_all_rates() {
        for rate in [22_050u32, 44_100, 48_000, 96_000] {
            for level in [-24.0, -18.0, -14.0, -9.0, -5.0] {
                let mut l = Leveler::new(rate, 2);
                let a = 10f64.powf(level / 20.0);
                for i in 0..rate as usize * 30 {
                    let t = i as f64 * 1000.0 / f64::from(rate);
                    let s = (a * (std::f64::consts::TAU * t).sin()) as f32;
                    l.feed(&[s, s]);
                }
                let out = level + l.gain_db();
                assert!((out - TARGET_LUFS).abs() < 0.2, "{rate} {level}: {out}");
            }
        }
    }

    #[test]
    fn gain_stays_within_limits() {
        let mut l = Leveler::new(48_000, 2);
        feed(&mut l, &tone(-40.0, 60.0, 0));
        assert!((l.gain_db() - MAX_BOOST_DB).abs() < 1e-9);
        let mut l = Leveler::new(48_000, 2);
        feed(&mut l, &tone(10.0, 60.0, 0));
        assert!((l.gain_db() + MAX_CUT_DB).abs() < 1e-9);
    }

    /// 10 s pause, digital silence and quiet noise: the gain holds still.
    #[test]
    fn no_pumping_in_pauses() {
        for pause in [-200.0, -45.0, -38.0] {
            let mut l = Leveler::new(48_000, 2);
            feed(&mut l, &tone(-20.0, 30.0, 0));
            let before = l.gain_db();
            let mut range = (f64::MAX, f64::MIN);
            for i in 0..10 {
                feed(&mut l, &tone(pause, 1.0, i * SR));
                range = (range.0.min(l.gain_db()), range.1.max(l.gain_db()));
            }
            assert!(
                range.1 - range.0 < 0.1 && (range.0 - before).abs() < 0.1,
                "{pause}: {before} -> {range:?}"
            );
            // Afterwards it continues with the same gain.
            feed(&mut l, &tone(-20.0, 5.0, 0));
            assert!((l.gain_db() - before).abs() < 0.1);
        }
    }

    /// Quiet program, then loud: after a good 2 s the boost is reduced so far that the entry is at
    /// most [`JUMP_LU`] above the target.
    #[test]
    fn loud_entry_is_not_amplified() {
        for (quiet, loud) in [(-20.0, -10.0), (-23.0, -10.0), (-26.0, -12.0)] {
            let mut l = Leveler::new(48_000, 2);
            feed(&mut l, &tone(quiet, 60.0, 0));
            feed(&mut l, &tone(loud, 2.5, 60 * SR));
            let out = loud + l.gain_db();
            assert!(
                out <= TARGET_LUFS + JUMP_LU + 0.1,
                "{quiet} -> {loud}: {out}"
            );
        }
    }

    #[test]
    fn permanently_quieter_level_is_adopted_after_30s() {
        let mut l = Leveler::new(48_000, 2);
        feed(&mut l, &tone(-8.0, 30.0, 0));
        feed(&mut l, &tone(-24.0, 29.0, 0));
        assert!((l.gain_db() + 6.0).abs() < 0.3, "{}", l.gain_db());
        feed(&mut l, &tone(-24.0, 60.0, 0));
        assert!((l.gain_db() - 10.0).abs() < 0.3, "{}", l.gain_db());
    }

    /// No clicks: the gain changes by less than 0.01 dB per frame.
    #[test]
    fn gain_is_continuous() {
        let mut l = Leveler::new(48_000, 2);
        let mut g = Vec::new();
        for level in [-30.0, -4.0, -200.0, -20.0] {
            g.extend(feed(&mut l, &tone(level, 8.0, 0)));
        }
        l.set_enabled(false);
        g.extend(feed(&mut l, &tone(-20.0, 3.0, 0)));
        assert!((l.gain_db()).abs() < 1e-9);
        for w in g.windows(2) {
            assert!((w[1] / w[0] - 1.0).abs() < 0.001, "{} -> {}", w[0], w[1]);
        }
    }

    #[test]
    fn garbage_data_does_not_poison_the_measurement() {
        let mut l = Leveler::new(48_000, 2);
        l.feed(&[f32::NAN, f32::INFINITY]);
        l.feed(&[f32::NEG_INFINITY, 1.0e38]);
        feed(&mut l, &tone(-20.0, 60.0, 0));
        assert!((l.gain_db() - 6.0).abs() < 0.2, "{}", l.gain_db());
    }

    #[test]
    fn format_change_keeps_what_was_learned() {
        let mut l = Leveler::new(48_000, 2);
        feed(&mut l, &tone(-20.0, 20.0, 0));
        let before = l.gain_db();
        l.set_format(44_100, 1);
        for i in 0..44_100 {
            l.feed(&[(0.14 * (i as f32 * 0.1425).sin())]);
        }
        assert!((l.gain_db() - before).abs() < 0.6);
    }

    fn chunks(b: &mut LiveLevels, src: &str, x: &[f32]) -> Vec<f32> {
        x.chunks(8192)
            .flat_map(|c| b.process(src, true, c.to_vec()))
            .collect()
    }

    /// RMS in dB of one channel; for the 1 kHz tone = LUFS.
    fn level(x: &[f32]) -> f64 {
        let p: f64 = x.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / x.len() as f64;
        10.0 * (2.0 * p).log10()
    }

    #[test]
    fn live_chain_length_latency_and_memory_per_station() {
        assert_eq!(LIVE_LATENCY_FRAMES, 240);
        let mut b = LiveLevels::default();
        let x = tone(-22.0, 20.0, 0);
        let y = chunks(&mut b, "radio:a", &x);
        assert_eq!(y.len(), x.len());
        assert!(y[..480].iter().all(|s| *s == 0.0) && y[482] != 0.0);
        assert!((level(&y[y.len() - 96_000..]) + 14.0).abs() < 0.3);
        // Another, louder station.
        let y = chunks(&mut b, "radio:b", &tone(-8.0, 20.0, 0));
        assert!((level(&y[y.len() - 96_000..]) + 14.0).abs() < 0.3);
        // Back again: right at once, nothing left over from last time at the start.
        b.restart();
        let y = chunks(&mut b, "radio:a", &x[..19_200]);
        assert!(y[..480].iter().all(|s| *s == 0.0));
        assert!(
            (level(&y[480..]) + 14.0).abs() < 0.3,
            "{}",
            level(&y[480..])
        );
    }

    #[test]
    fn live_leveling_off_is_bit_identical_but_delayed() {
        let mut b = LiveLevels::default();
        let x = tone(-3.0, 3.0, 0);
        let y: Vec<f32> = x
            .chunks(8192)
            .flat_map(|c| b.process("radio:a", false, c.to_vec()))
            .collect();
        assert_eq!(&y[480..], &x[..x.len() - 480]);
    }

    #[test]
    fn remembered_sources_are_limited() {
        let mut b = LiveLevels::default();
        for i in 0..200 {
            b.process(&format!("livetv:{i}"), true, vec![0.0; 64]);
        }
        assert!(b.sources.len() <= MAX_SOURCES);
    }
}
