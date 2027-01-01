// Sound for PiDash: turns the blocks of the audio worklet into the bytes PiDash expects (signed
// 16-bit little-endian, two channels interleaved) and keeps what is waiting to be sent short.
"use strict";

const BYTES_PER_FRAME = 4; // 2 channels of 2 bytes

function sample(v) {
  // NaN fails both comparisons and becomes silence.
  if (!(v > -1)) return v <= -1 ? -32768 : 0;
  if (v >= 1) return 32767;
  return Math.round(v < 0 ? v * 32768 : v * 32767);
}

/**
 * @param {Float32Array} left Samples from -1 to 1.
 * @param {Float32Array} [right] Missing for mono sound: the left channel then plays on both sides.
 * @returns {Uint8Array} Interleaved s16le stereo, 4 bytes per frame.
 */
function toS16le(left, right) {
  const r = right && right.length === left.length ? right : left;
  const out = new Uint8Array(left.length * BYTES_PER_FRAME);
  // Written through a DataView: the byte order must not depend on the machine.
  const view = new DataView(out.buffer);
  for (let i = 0; i < left.length; i++) {
    view.setInt16(i * 4, sample(left[i]), true);
    view.setInt16(i * 4 + 2, sample(r[i]), true);
  }
  return out;
}

/**
 * Sound that waits for the network. It is live, so when the network falls behind the oldest
 * blocks are dropped instead of playing ever later.
 * @param {number} maxBytes The most that may wait.
 */
function createBacklog(maxBytes) {
  let blocks = [];
  let size = 0;
  let dropped = 0;
  return {
    get size() { return size; },
    /** Bytes thrown away so far. */
    get dropped() { return dropped; },
    /** @param {Uint8Array} bytes Whole frames; a block is kept or dropped as a whole. */
    push(bytes) {
      if (!bytes.length) return;
      blocks.push(bytes);
      size += bytes.length;
      // The newest block always stays, also when it alone is larger than the limit.
      while (size > maxBytes && blocks.length > 1) {
        const old = blocks.shift();
        size -= old.length;
        dropped += old.length;
      }
    },
    /**
     * Takes the oldest sound out, in order.
     * @param {number} limit The most bytes one request may carry.
     * @returns {Uint8Array} Whole frames only; empty when nothing waits.
     */
    take(limit) {
      const n = Math.min(size, limit - limit % BYTES_PER_FRAME);
      const out = new Uint8Array(n);
      let at = 0;
      while (at < n) {
        const head = blocks[0];
        const part = Math.min(head.length, n - at);
        out.set(head.subarray(0, part), at);
        at += part;
        if (part === head.length) blocks.shift();
        else blocks[0] = head.subarray(part);
      }
      size -= n;
      return out;
    },
    clear() {
      blocks = [];
      size = 0;
    },
  };
}

globalThis.PidashPcm = { toS16le, createBacklog, BYTES_PER_FRAME };
