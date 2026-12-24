//! Picture and sound synchronization: anchor of the engine and delay for the clients (pure
//! functions).

use crate::media::feed::Anchor;
use crate::media::SAMPLE_RATE;

/// Delay (ms) relative to the server clock with which a browser must show the video:
/// `server time − PDT(currently audible frame)`.
///
/// - `anchor.wall_ms − (p0_ms + head/48)`: measured distance from the PDT of the frame at the
///   mixer until now (includes the lead of channel, sink and pipeline);
/// - `+ snap_buffer_ms`: the delay of the output ([`crate::output::Output::delay_ms`]). Snapcast
///   plays a sample `buffer` ms after reading it from the FIFO; the client latency in Snapcast
///   only compensates for the device latency (positive = the client plays earlier), so it does
///   not move the target time;
/// - `+ trim_ms`: fine-tuning for the unmeasured path rodio → PipeWire → pw-record → FIFO
///   (adjustable while playing, default 0).
pub fn delay_ms(anchor: &Anchor, p0_ms: i64, snap_buffer_ms: i64, trim_ms: i64) -> i64 {
    let head_pdt = p0_ms + (anchor.head_frames as i64 * 1000) / SAMPLE_RATE as i64;
    anchor.wall_ms - head_pdt + snap_buffer_ms + trim_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_from_anchor_p0_buffer_and_trim() {
        // P0 = 1000 s; frame 48000·10 (= media time 10 s, PDT 1010 s) was at the mixer at
        // 1012.5 s -> 2500 ms lead + 1000 ms Snapcast + 30 ms trim.
        let a = Anchor {
            gen: 1,
            wall_ms: 1_012_500,
            head_frames: 480_000,
        };
        assert_eq!(delay_ms(&a, 1_000_000, 1000, 30), 3530);
        assert_eq!(delay_ms(&a, 1_000_000, 1000, -30), 3470);
    }
}
