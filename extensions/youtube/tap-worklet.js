// Audio worklet: hands the sound that passes through to the offscreen document, in blocks of
// 50 ms. It runs on the audio thread, so it only copies; converting and sending happen outside.
"use strict";

const BLOCK_FRAMES = 2400; // 50 ms at 48 000 Hz

class PidashTap extends AudioWorkletProcessor {
  constructor() {
    super();
    this.left = new Float32Array(BLOCK_FRAMES);
    this.right = new Float32Array(BLOCK_FRAMES);
    this.filled = 0;
  }

  process(inputs) {
    const input = inputs[0] || [];
    // Mono arrives as one channel. No channel at all means the source is silent right now: that
    // is sent as silence, so PiDash sees a relay that is alive while the video is paused.
    const l = input[0];
    const r = input[1] || l;
    let at = 0;
    const frames = l ? l.length : 128;
    while (at < frames) {
      const n = Math.min(frames - at, BLOCK_FRAMES - this.filled);
      if (l) {
        this.left.set(l.subarray(at, at + n), this.filled);
        this.right.set(r.subarray(at, at + n), this.filled);
      } else {
        this.left.fill(0, this.filled, this.filled + n);
        this.right.fill(0, this.filled, this.filled + n);
      }
      this.filled += n;
      at += n;
      if (this.filled === BLOCK_FRAMES) {
        const left = this.left, right = this.right;
        this.port.postMessage({ left, right }, [left.buffer, right.buffer]);
        this.left = new Float32Array(BLOCK_FRAMES);
        this.right = new Float32Array(BLOCK_FRAMES);
        this.filled = 0;
      }
    }
    return true; // stay alive without input
  }
}

registerProcessor("pidash-tap", PidashTap);
