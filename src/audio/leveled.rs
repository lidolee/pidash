//! Loudness leveling for files: a gain (measured or running) plus limiter, wrapped around the
//! decoder.
//!
//! Files can be read ahead, so this adds NO latency: the limiter's delay is filled at the first
//! sample and flushed at the end. Exactly as many samples come out as go in, at the same position,
//! so `Sink::get_pos` (position_ms), duration and gapless transitions are unchanged. While the
//! limiter does not act, every sample equals that of rodio's `amplify` (i16, truncated toward
//! zero).
//!
//! The decoder works in packets, and its format applies to the sample it delivered last.
//! [`Leveled`] passes the format on with exactly the sample it belongs to, although it has already
//! read further.

use std::collections::VecDeque;

use super::leveler::{Leveler, Output};

/// The decoder's format for the last delivered sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub frame_len: Option<usize>,
    pub channels: u16,
    pub rate: u32,
}

/// A decoded file: i16 samples (interleaved) with their format.
pub trait Pcm: Iterator<Item = i16> {
    fn format(&self) -> Format;
}

/// Where a file's gain comes from.
enum Gain {
    Fixed(f32),
    /// Not measured yet: measure while playing (first playback, `ambient.mp3`).
    Running(Box<Leveler>),
}

pub struct Leveled<P> {
    input: P,
    gain: Gain,
    enabled: bool,
    output: Option<Output>,
    frame: Vec<f32>,
    /// Finished samples and their formats (frames, format), both in order.
    ready: VecDeque<i16>,
    formats: VecDeque<(usize, Format)>,
    /// Frames still held by the limiter.
    inside: usize,
    /// Format of the last sample returned, and its place in the frame.
    current: Format,
    channel: usize,
    ended: bool,
}

impl<P: Pcm> Leveled<P> {
    /// `gain`: gain from the measurement, `None` = not measured yet. `on` = leveling enabled; off =
    /// original signal, without the limiter too.
    pub fn new(input: P, gain: Option<f32>, on: bool) -> Self {
        let current = input.format();
        let gain = match (on, gain) {
            (false, _) => Gain::Fixed(1.0),
            (true, Some(g)) => Gain::Fixed(g),
            (true, None) => Gain::Running(Box::new(Leveler::new(
                current.rate,
                usize::from(current.channels),
            ))),
        };
        Self {
            input,
            gain,
            enabled: on,
            output: None,
            frame: Vec::new(),
            ready: VecDeque::new(),
            formats: VecDeque::new(),
            inside: 0,
            current,
            channel: 0,
            ended: false,
        }
    }

    /// Format of the last sample returned.
    #[cfg_attr(not(feature = "audio"), allow(dead_code))]
    pub fn current(&self) -> Format {
        self.current
    }

    #[cfg_attr(not(feature = "audio"), allow(dead_code))]
    pub fn input(&self) -> &P {
        &self.input
    }

    #[cfg_attr(not(feature = "audio"), allow(dead_code))]
    pub fn input_mut(&mut self) -> &mut P {
        &mut self.input
    }

    /// After the source has seeked successfully: discard what was read ahead.
    pub fn after_seek(&mut self) {
        self.ready.clear();
        self.formats.clear();
        if let Some(o) = &mut self.output {
            o.reset();
        }
        self.inside = 0;
        self.ended = false;
        self.current = self.input.format();
        if let Gain::Running(l) = &mut self.gain {
            l.reset_signal();
        }
        // Reading is done in whole frames, so the source is at channel 0. The consumer may be in
        // the middle of a frame: continue with the same channel.
        if self.channel > 0 {
            self.fill();
            for _ in 0..self.channel {
                self.ready.pop_front();
            }
            self.advance_format();
        }
    }

    /// The next frame begins: its format applies from now on.
    fn advance_format(&mut self) {
        if let Some((n, f)) = self.formats.front_mut() {
            self.current = *f;
            *n -= 1;
            if *n == 0 {
                self.formats.pop_front();
            }
        }
    }

    /// Sends a frame through the limiter; the result goes to `ready` once it belongs to the signal
    /// (the first frames only fill the delay).
    fn push(output: &mut Output, inside: &mut usize, ready: &mut VecDeque<i16>, f: &mut [f32]) {
        output.process(f);
        if *inside < output.latency() {
            *inside += 1;
        } else {
            // Like rodio's `amplify`: truncate, do not round.
            ready.extend(f.iter().map(|s| (s * 32_768.0) as i16));
        }
    }

    /// Gets the remaining frames out of the limiter (end or format change).
    fn flush(&mut self) {
        let Some(mut output) = self.output.take() else {
            return;
        };
        let rest = std::mem::take(&mut self.inside);
        // `inside` is exactly the number of outstanding frames: push enough zero frames for the
        // last one to come out.
        let skip = output.latency() - rest;
        for i in 0..output.latency() {
            self.frame.fill(0.0);
            output.process(&mut self.frame);
            if i >= skip {
                self.ready
                    .extend(self.frame.iter().map(|s| (s * 32_768.0) as i16));
            }
        }
    }

    /// Reads ahead until at least one frame is ready (or the end is reached).
    fn fill(&mut self) {
        while self.ready.is_empty() && !self.ended {
            let Some(first) = self.input.next() else {
                self.ended = true;
                self.flush();
                return;
            };
            // The format applies from the first sample of a packet.
            let format = self.input.format();
            let channels = usize::from(format.channels.max(1));
            if self
                .output
                .as_ref()
                .is_some_and(|l| !l.matches(format.rate, channels))
            {
                self.flush();
            }
            if self.output.is_none() {
                let mut l = Output::new(format.rate, channels);
                l.set_enabled(self.enabled);
                self.output = Some(l);
                self.frame.resize(channels, 0.0);
                if let Gain::Running(g) = &mut self.gain {
                    g.set_format(format.rate, channels);
                }
            }
            self.frame[0] = f32::from(first);
            for s in &mut self.frame[1..] {
                // Partial frame at the end of a broken file: pad with silence.
                *s = self.input.next().map_or(0.0, f32::from);
            }
            let g = match &mut self.gain {
                Gain::Fixed(g) => {
                    let g = *g;
                    // Step by step like `amplify` (i16 times gain) so that the rounding is
                    // identical.
                    for s in &mut self.frame {
                        *s = *s * g / 32_768.0;
                    }
                    1.0
                }
                Gain::Running(l) => {
                    for s in &mut self.frame {
                        *s /= 32_768.0;
                    }
                    l.feed(&self.frame)
                }
            };
            if g != 1.0 {
                for s in &mut self.frame {
                    *s *= g;
                }
            }
            match self.formats.back_mut() {
                Some((n, f)) if *f == format => *n += 1,
                _ => self.formats.push_back((1, format)),
            }
            if let Some(l) = self.output.as_mut() {
                Self::push(l, &mut self.inside, &mut self.ready, &mut self.frame);
            }
        }
    }
}

impl<P: Pcm> Iterator for Leveled<P> {
    type Item = i16;

    fn next(&mut self) -> Option<i16> {
        if self.ready.is_empty() {
            self.fill();
        }
        let s = self.ready.pop_front()?;
        if self.channel == 0 {
            self.advance_format();
        }
        self.channel = (self.channel + 1) % usize::from(self.current.channels.max(1));
        Some(s)
    }
}

/// Connection to rodio: every i16 decoder is a [`Pcm`], and [`Leveled`] is a `Source` again.
#[cfg(feature = "audio")]
mod source {
    use std::time::Duration;

    use rodio::source::SeekError;
    use rodio::Source;

    use super::{Format, Leveled, Pcm};

    impl<S: Source<Item = i16>> Pcm for S {
        fn format(&self) -> Format {
            Format {
                frame_len: self.current_frame_len(),
                channels: self.channels(),
                rate: self.sample_rate(),
            }
        }
    }

    impl<S: Source<Item = i16>> Source for Leveled<S> {
        fn current_frame_len(&self) -> Option<usize> {
            self.current().frame_len
        }

        fn channels(&self) -> u16 {
            self.current().channels
        }

        fn sample_rate(&self) -> u32 {
            self.current().rate
        }

        fn total_duration(&self) -> Option<Duration> {
            self.input().total_duration()
        }

        fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
            self.input_mut().try_seek(pos)?;
            self.after_seek();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::plan::{loudness_gain, PEAK_CEILING_DB, TARGET_LUFS};
    use super::*;

    /// Decoder stand-in: packets with a format each, like symphonia.
    struct Packets {
        packets: Vec<(Format, Vec<i16>)>,
        packet: usize,
        offset: usize,
    }

    impl Packets {
        fn new(x: &[i16], channels: u16, rate: u32) -> Self {
            let len = 1152 * usize::from(channels);
            let packets = x
                .chunks(len)
                .map(|c| {
                    let f = Format {
                        frame_len: Some(c.len()),
                        channels,
                        rate,
                    };
                    (f, c.to_vec())
                })
                .collect();
            Self {
                packets,
                packet: 0,
                offset: 0,
            }
        }

        /// Like symphonia: seek to a frame, then continue on the same channel.
        fn seek(&mut self, sample: usize) {
            let ch = usize::from(self.packets[self.packet].0.channels);
            let skip = self.offset % ch;
            let len = self.packets[0].1.len();
            self.packet = sample / len;
            self.offset = sample % len + skip;
        }
    }

    impl Iterator for Packets {
        type Item = i16;
        fn next(&mut self) -> Option<i16> {
            if self.offset >= self.packets[self.packet].1.len() {
                if self.packet + 1 >= self.packets.len() {
                    return None;
                }
                self.packet += 1;
                self.offset = 0;
            }
            self.offset += 1;
            Some(self.packets[self.packet].1[self.offset - 1])
        }
    }

    impl Pcm for Packets {
        fn format(&self) -> Format {
            self.packets[self.packet].0
        }
    }

    fn music(n: usize, peak: f64) -> Vec<i16> {
        (0..n)
            .map(|i| {
                let t = i as f64;
                ((t * 0.031).sin() * 0.6 + (t * 0.17).sin() * 0.4) * peak * 32_767.0
            })
            .map(|v| v as i16)
            .collect()
    }

    fn amplified(x: &[i16], g: f32) -> Vec<i16> {
        x.iter().map(|&s| (f32::from(s) * g) as i16).collect()
    }

    #[test]
    fn without_limiting_bit_identical_to_amplify_and_no_latency() {
        // Around the length of the delay (240 stereo frames).
        for n in [2usize, 478, 480, 482, 100_000] {
            for g in [0.31f32, 1.0, 1.7] {
                let x = music(n, 0.5);
                let y: Vec<i16> =
                    Leveled::new(Packets::new(&x, 2, 48_000), Some(g), true).collect();
                assert_eq!(y, amplified(&x, g), "{n} samples, gain {g}");
            }
        }
    }

    #[test]
    fn disabled_is_the_original_even_above_the_ceiling() {
        let x = music(50_000, 1.0);
        let y: Vec<i16> = Leveled::new(Packets::new(&x, 2, 44_100), None, false).collect();
        assert_eq!(y, x);
    }

    #[test]
    fn limits_and_keeps_the_length() {
        let x = music(200_000, 0.9);
        let y: Vec<i16> = Leveled::new(Packets::new(&x, 2, 48_000), Some(3.5), true).collect();
        assert_eq!(y.len(), x.len());
        let ceil = (10f64.powf(PEAK_CEILING_DB / 20.0) * 32_768.0) as i16;
        assert!(y.iter().all(|s| s.abs() <= ceil));
        assert!(y.iter().any(|s| s.abs() > ceil - 700), "ceiling is used");
    }

    /// The format belongs to the sample returned, not the one read ahead (rodio uses it to count
    /// the position). Also with format changes within the stream.
    #[test]
    fn format_follows_the_returned_sample() {
        let make = || {
            let mut p = Packets::new(&music(6_912, 0.4), 2, 44_100);
            p.packets
                .extend(Packets::new(&music(3_456, 0.4), 1, 48_000).packets);
            p.packets
                .extend(Packets::new(&music(5_000, 0.4), 2, 48_000).packets);
            p
        };
        let mut plain = make();
        let mut leveled = Leveled::new(make(), Some(1.0), true);
        let mut n = 0;
        loop {
            assert_eq!(leveled.current(), plain.format(), "sample {n}");
            let (a, b) = (leveled.next(), plain.next());
            assert_eq!(a, b, "sample {n}");
            if a.is_none() {
                break;
            }
            n += 1;
        }
        assert_eq!(n, 6_912 + 3_456 + 5_000);
    }

    /// Seek anywhere, even in the middle of a frame: same as without the wrapper.
    #[test]
    fn seek_lands_exactly_and_keeps_the_channel() {
        let x = music(60_000, 0.5);
        for before in [0usize, 1, 2_000, 2_001, 59_999, 60_000] {
            for target in [0usize, 2_304, 30_002, 59_998] {
                let mut plain = Packets::new(&x, 2, 48_000);
                let mut lev = Leveled::new(Packets::new(&x, 2, 48_000), Some(1.0), true);
                for _ in 0..before {
                    assert_eq!(lev.next(), plain.next());
                }
                plain.seek(target);
                lev.input_mut().seek(target);
                lev.after_seek();
                loop {
                    assert_eq!(lev.current(), plain.format());
                    let (a, b) = (lev.next(), plain.next());
                    assert_eq!(a, b, "after {before} samples to {target}");
                    if a.is_none() {
                        break;
                    }
                }
            }
        }
    }

    #[test]
    fn unmeasured_file_is_leveled_while_playing() {
        // 1 kHz tone at -26 LUFS -> needs +12 dB.
        let a = 10f64.powf(-26.0 / 20.0) * 32_767.0;
        let x: Vec<i16> = (0..48_000 * 20)
            .flat_map(|i| {
                let s = (a * (std::f64::consts::TAU * i as f64 / 48.0).sin()) as i16;
                [s, s]
            })
            .collect();
        let y: Vec<i16> = Leveled::new(Packets::new(&x, 2, 48_000), None, true).collect();
        assert_eq!(y.len(), x.len());
        let tail = &y[y.len() - 96_000..];
        let p = tail
            .iter()
            .map(|s| (f64::from(*s) / 32_768.0).powi(2))
            .sum::<f64>()
            / tail.len() as f64;
        assert!((10.0 * (2.0 * p).log10() - TARGET_LUFS).abs() < 0.3);
    }

    /// 73 real tracks (LUFS / true peak, measured with ebur128).
    const TRACKS: [(f64, f64); 73] = [
        (-24.6, -5.7),
        (-23.0, -7.3),
        (-23.0, -2.8),
        (-22.6, -3.1),
        (-21.4, -2.5),
        (-18.8, -4.0),
        (-17.9, -4.0),
        (-17.9, 0.1),
        (-17.8, -3.5),
        (-17.7, -6.2),
        (-17.3, -0.4),
        (-17.2, -5.0),
        (-17.1, -2.9),
        (-17.0, -4.8),
        (-16.2, -2.2),
        (-16.1, -1.0),
        (-16.0, -2.1),
        (-15.8, -3.3),
        (-15.2, -0.1),
        (-14.8, 1.1),
        (-14.6, -4.4),
        (-14.5, -0.6),
        (-14.3, -4.4),
        (-14.2, -2.6),
        (-14.0, -2.5),
        (-14.0, -2.0),
        (-14.0, -1.6),
        (-13.9, -0.9),
        (-13.9, 0.0),
        (-13.9, 0.1),
        (-13.9, 0.6),
        (-13.8, -2.0),
        (-13.8, -2.0),
        (-13.7, -1.8),
        (-13.7, 0.7),
        (-13.7, 0.7),
        (-13.6, -2.6),
        (-13.6, -0.9),
        (-13.0, -0.5),
        (-13.0, 0.7),
        (-12.9, -0.9),
        (-12.3, 0.9),
        (-11.8, -0.4),
        (-11.7, 0.7),
        (-11.7, 1.4),
        (-11.6, 1.9),
        (-11.4, 1.3),
        (-11.4, 2.3),
        (-11.4, 2.5),
        (-11.4, 2.7),
        (-11.0, 1.1),
        (-10.9, 1.5),
        (-10.8, -1.9),
        (-10.8, 1.1),
        (-10.7, 1.8),
        (-10.5, 1.1),
        (-10.3, 1.2),
        (-10.2, 1.6),
        (-9.9, -1.5),
        (-9.7, -1.7),
        (-9.7, 1.4),
        (-9.7, 2.4),
        (-9.4, -1.8),
        (-9.4, -1.7),
        (-9.3, 2.3),
        (-9.2, -1.9),
        (-9.1, 2.3),
        (-9.0, 1.2),
        (-8.8, 1.3),
        (-8.7, 1.4),
        (-8.7, 2.5),
        (-8.0, 3.6),
        (-6.4, 3.6),
    ];

    /// Low rate: 73 tracks in a few seconds in a debug build.
    const RATE: u32 = 8_000;

    /// Integrated loudness according to R128 (one measurement over everything, with gates).
    fn integrated(x: &[i16]) -> f64 {
        super::super::leveler::integrated_lufs(
            RATE,
            2,
            &x.iter()
                .map(|s| f32::from(*s) / 32_768.0)
                .collect::<Vec<_>>(),
        )
    }

    /// Signal with exactly this loudness and peak: noise with a musical envelope and two hits per
    /// second up to the peak.
    fn track(lufs: f64, peak: f64) -> Vec<i16> {
        let frames = RATE as usize * 4;
        // The decoder delivers i16: peaks above 0 dBFS are already clipped.
        let peak = 10f64.powf(peak.min(-0.1) / 20.0);
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut low = 0.0;
        let bed: Vec<f64> = (0..frames)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                low += ((seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0 - low) * 0.2;
                low * (0.75 + 0.25 * (i as f64 / 3_300.0).sin())
            })
            .collect();
        let build = |level: f64| -> Vec<i16> {
            (0..frames)
                .flat_map(|i| {
                    let hit = (-((i % (RATE as usize / 2)) as f64) / 33.0).exp()
                        * (std::f64::consts::TAU * 900.0 * i as f64 / f64::from(RATE)).cos();
                    let s = (bed[i] * level + hit * peak).clamp(-peak, peak);
                    [(s * 32_767.0) as i16; 2]
                })
                .collect()
        };
        // Search for the noise level that gives the right loudness.
        let (mut lo, mut hi) = (0.0f64, 40.0f64);
        for _ in 0..13 {
            let mid = (lo + hi) / 2.0;
            if integrated(&build(mid)) < lufs {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        build(hi)
    }

    #[test]
    fn all_73_tracks_reach_the_target() {
        let check = |&(lufs, peak): &(f64, f64)| {
            let x = track(lufs, peak);
            let real = integrated(&x);
            assert!((real - lufs).abs() < 0.3, "signal {real} instead of {lufs}");
            let x = x.repeat(6);
            let y: Vec<i16> =
                Leveled::new(Packets::new(&x, 2, RATE), Some(loudness_gain(lufs)), true).collect();
            let out = integrated(&y);
            assert!(
                (out - TARGET_LUFS).abs() <= 1.0,
                "{lufs}/{peak}: {out:.2} LUFS"
            );
            (out - TARGET_LUFS).abs()
        };
        let worst = std::thread::scope(|s| {
            let jobs: Vec<_> = TRACKS
                .chunks(10)
                .map(|c| s.spawn(move || c.iter().map(check).fold(0.0, f64::max)))
                .collect();
            jobs.into_iter()
                .map(|j| j.join().expect("track outside ±1 LU"))
                .fold(0.0, f64::max)
        });
        println!("largest deviation: {worst:.2} LU");
    }

    // ---- By hand: ffmpeg as an independent judge, and CPU time ----

    /// Stereo f32le 48 kHz from ffmpeg (input: arguments before `-f f32le`).
    fn ffmpeg_pcm(args: &[&str]) -> Vec<f32> {
        let out = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error"])
            .args(args)
            .args(["-ac", "2", "-ar", "48000", "-f", "f32le", "-"])
            .output()
            .expect("ffmpeg is missing");
        assert!(out.status.success(), "{:?}", String::from_utf8(out.stderr));
        let (b, _) = out.stdout.as_chunks::<4>();
        b.iter().map(|b| f32::from_le_bytes(*b)).collect()
    }

    /// (LUFS, true peak) according to ffmpeg `ebur128=peak=true`.
    fn judge(x: &[f32]) -> (f64, f64) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.f32");
        let bytes: Vec<u8> = x.iter().flat_map(|s| s.to_le_bytes()).collect();
        std::fs::write(&file, bytes).unwrap();
        let out = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-nostats", "-f", "f32le", "-ar", "48000"])
            .args(["-ac", "2", "-i"])
            .arg(&file)
            .args(["-af", "ebur128=peak=true:framelog=quiet", "-f", "null", "-"])
            .output()
            .expect("ffmpeg is missing");
        crate::player::parse_ebur128(&String::from_utf8_lossy(&out.stderr)).unwrap()
    }

    fn to_i16(x: &[f32]) -> Vec<i16> {
        x.iter().map(|s| (s * 32_768.0) as i16).collect()
    }

    fn to_f32(x: &[i16]) -> Vec<f32> {
        x.iter().map(|s| f32::from(*s) / 32_768.0).collect()
    }

    /// Before/after table. More files: `PIDASH_LEVEL_FILES=a.mp3:b.mp3`.
    #[test]
    #[ignore = "needs ffmpeg; cargo test --release -- --ignored --nocapture ffmpeg_judge"]
    fn ffmpeg_judge() {
        const EXTREME: &str = "almost only hits";
        const KICK: &str = "0.6*exp(-150*mod(t,0.5))*cos(2*PI*70*mod(t,0.5))";
        const VOICE: &str = "(0.5+0.5*sin(2*PI*4*t))*lt(mod(t,9),6)*\
            (sin(2*PI*140*t)+0.7*sin(2*PI*560*t)+0.5*sin(2*PI*1500*t)+0.3*sin(2*PI*2900*t))";
        let quiet = |bed: f64| {
            format!(
                "aevalsrc='{KICK}':d=90:s=48000[k];anoisesrc=d=90:c=pink:a={bed}:r=48000:seed=1,\
             tremolo=f=0.1:d=0.7[n];[k][n]amix=inputs=2:normalize=0"
            )
        };
        let loud = "anoisesrc=d=90:c=pink:a=0.9:r=48000:seed=2,volume=8dB,\
                    alimiter=limit=0.97:level=0"
            .to_string();
        let voice = |v: &str| format!("aevalsrc='{v}*{VOICE}':d=90:s=48000");
        let mut signals: Vec<(String, Vec<f32>)> = [
            ("quiet, dynamic", quiet(0.3)),
            // Not music: almost all of the loudness is in the peaks.
            (EXTREME, quiet(0.05)),
            ("loud, compressed", loud),
            ("quiet speech", voice("0.09")),
            ("loud speech", voice("0.38")),
        ]
        .into_iter()
        .map(|(n, g)| {
            let args = [
                "-f",
                "lavfi",
                "-i",
                &g,
                "-af",
                "aformat=channel_layouts=mono",
            ];
            (n.to_string(), ffmpeg_pcm(&args))
        })
        .collect();
        for f in std::env::var("PIDASH_LEVEL_FILES")
            .unwrap_or_default()
            .split(':')
            .filter(|f| !f.is_empty())
        {
            signals.push((f.to_string(), ffmpeg_pcm(&["-i", f])));
        }
        println!(
            "signal | raw | file, boost capped | file | unmeasured | live (all) | live from 15 s"
        );
        for (name, x) in signals {
            let pcm = to_i16(&x);
            let (lufs, peak) = judge(&to_f32(&pcm));
            // For comparison, without a limiter: boost only until the peak reaches -1 dBFS.
            let want = TARGET_LUFS - lufs;
            let old = want.min((PEAK_CEILING_DB - peak).max(0.0));
            let old = judge(&to_f32(&amplified(&pcm, 10f64.powf(old / 20.0) as f32)));
            let file = |g: Option<f32>| -> (f64, f64) {
                let y: Vec<i16> = Leveled::new(Packets::new(&pcm, 2, 48_000), g, true).collect();
                assert_eq!(y.len(), pcm.len());
                judge(&to_f32(&y))
            };
            let new = file(Some(loudness_gain(lufs)));
            let running = file(None);
            let mut levels = super::super::leveler::LiveLevels::default();
            let live: Vec<f32> = x
                .chunks(8192)
                .flat_map(|c| levels.process("radio:x", true, c.to_vec()))
                .collect();
            let all = judge(&live);
            let late = judge(&live[(48_000 * 2 * 15).min(live.len() / 2)..]);
            print!("{name}");
            for (l, p) in [(lufs, peak), old, new, running, all, late] {
                print!(" | {l:.1}/{p:.1}");
            }
            println!();
            if name != EXTREME {
                assert!((new.0 - TARGET_LUFS).abs() <= 1.0, "{name}: {new:?}");
                assert!((late.0 - TARGET_LUFS).abs() <= 1.5, "{name}: {late:?}");
            }
            for (_, p) in [new, running, all] {
                assert!(p <= -0.8, "{name}: peak {p}");
            }
        }
    }

    #[test]
    #[ignore = "CPU time; cargo test --release -- --ignored --nocapture cpu_time"]
    fn cpu_time() {
        const SECS: usize = 120;
        let mut seed = 5u64;
        let x: Vec<f32> = (0..48_000 * 2 * SECS)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                ((seed >> 40) as f32 / 8_388_608.0 - 1.0) * 0.4
            })
            .collect();
        let pcm = to_i16(&x);
        for (name, gain) in [("without limiting", 0.5), ("limiter active", 3.9)] {
            let source = Packets::new(&pcm, 2, 48_000);
            let t = std::time::Instant::now();
            let n = Leveled::new(source, Some(gain), true).fold(0i64, |a, s| a + i64::from(s));
            let ms = t.elapsed().as_secs_f64() * 1e3 / SECS as f64;
            println!("File, {name}: {ms:.2} ms per second of audio ({n})");
        }
        let mut levels = super::super::leveler::LiveLevels::default();
        let t = std::time::Instant::now();
        for c in x.chunks(8192) {
            std::hint::black_box(levels.process("radio:x", true, c.to_vec()));
        }
        let ms = t.elapsed().as_secs_f64() * 1e3 / SECS as f64;
        println!("Live: {ms:.2} ms per second of audio");
    }

    /// Against the real rodio (sink without a device, 44.1 kHz MP3, two tracks in a row): same
    /// samples and same position as `amplify`, also after a seek.
    #[cfg(feature = "audio")]
    #[test]
    #[ignore = "needs ffmpeg; cargo test -- --ignored rodio"]
    fn like_amplify_in_rodio() {
        use rodio::source::UniformSourceIterator;
        use rodio::{Decoder, Sink, Source};
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.mp3");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i"])
            .args(["anoisesrc=d=7:c=pink:a=0.4:r=44100", "-ac", "2"])
            .arg(&file)
            .status()
            .expect("ffmpeg is missing");
        assert!(ok.success());
        let open = || {
            let f = std::fs::File::open(&file).unwrap();
            Decoder::new(std::io::BufReader::new(f)).unwrap()
        };
        const G: f32 = 0.83;

        let (a, a_out) = Sink::new_idle();
        let (b, b_out) = Sink::new_idle();
        for _ in 0..2 {
            a.append(open().amplify(G));
            b.append(Leveled::new(open(), Some(G), true));
        }
        let mut a_out = UniformSourceIterator::<_, f32>::new(a_out, 2, 48_000);
        let mut b_out = UniformSourceIterator::<_, f32>::new(b_out, 2, 48_000);
        for i in 0..48_000 * 2 * 15 {
            assert_eq!(a_out.next(), b_out.next(), "sample {i}");
            if i % 4_800 == 0 {
                assert_eq!((a.get_pos(), a.len()), (b.get_pos(), b.len()), "sample {i}");
            }
        }
        assert!(b.empty(), "both tracks are finished");

        for before in [0usize, 1, 100_001, 300_000] {
            let mut a = open().amplify(G);
            let mut b = Leveled::new(open(), Some(G), true);
            assert_eq!(a.total_duration(), b.total_duration());
            for _ in 0..before {
                assert_eq!(a.next(), b.next());
            }
            let to = Duration::from_millis(3_210);
            a.try_seek(to).unwrap();
            b.try_seek(to).unwrap();
            let (a, b): (Vec<i16>, Vec<i16>) = (a.collect(), b.collect());
            assert_eq!(a.len(), b.len(), "seek after {before} samples");
            // The first MP3 packet after the seek overlaps with the one decoded last, and reading
            // ahead makes that a different one.
            let first = 2 * 1_152 * 2;
            let near = a.iter().zip(&b).position(|(x, y)| x != y);
            println!("Seek after {before}: first deviation {near:?}");
            assert!(a[first..] == b[first..], "seek after {before} samples");
        }
    }
}
