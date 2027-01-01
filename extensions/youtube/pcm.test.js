// Tests for pcm.js: `deno test extensions/youtube/`.
import "./pcm.js";

const { toS16le, createBacklog } = globalThis.PidashPcm;
const same = (got, want, msg = "") => { if (String(got) !== String(want)) throw new Error(`${msg} ${got} instead of ${want}`); };
const f32 = (...v) => new Float32Array(v);
const bytes = (...v) => new Uint8Array(v);

Deno.test("pcm: stereo becomes interleaved s16le", () => {
  const out = toS16le(f32(0, 1, -1, 0.5), f32(-0.5, 0, 0, 1));
  same(out instanceof Uint8Array, true);
  // Read back as the receiver does: little-endian, left then right.
  const view = new DataView(out.buffer);
  const got = [];
  for (let i = 0; i < out.length; i += 2) got.push(view.getInt16(i, true));
  same(got, [0, -16384, 32767, 0, -32768, 0, 16384, 32767]);
  // The bytes themselves: 32767 is ff 7f, -32768 is 00 80.
  same([...out.slice(4, 8)], [0xff, 0x7f, 0, 0]);
  same([...out.slice(8, 10)], [0x00, 0x80]);
});

Deno.test("pcm: mono plays on both sides", () => {
  const view = new DataView(toS16le(f32(0.25, -0.25)).buffer);
  same([0, 2, 4, 6].map((i) => view.getInt16(i, true)), [8192, 8192, -8192, -8192]);
  // A right channel of another length is not trusted.
  same(toS16le(f32(1, 1), f32(0)).length, 8);
  same(new DataView(toS16le(f32(1, 1), f32(0)).buffer).getInt16(2, true), 32767);
});

Deno.test("pcm: too loud is clipped, not wrapped, and garbage is silence", () => {
  const view = new DataView(toS16le(f32(1.7, -3, Infinity, -Infinity, NaN)).buffer);
  same([0, 4, 8, 12, 16].map((i) => view.getInt16(i, true)), [32767, -32768, 32767, -32768, 0]);
  same(toS16le(f32()).length, 0);
});

Deno.test("backlog: gives the sound back in order, in whole frames", () => {
  const b = createBacklog(100);
  b.push(bytes(1, 2, 3, 4));
  b.push(bytes());
  b.push(bytes(5, 6, 7, 8, 9, 10, 11, 12));
  same(b.size, 12);
  same([...b.take(1000)], [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
  same(b.size, 0);
  same(b.take(1000).length, 0);

  // A request that may carry less takes the start and leaves the rest, cut between two frames.
  b.push(bytes(1, 2, 3, 4, 5, 6, 7, 8));
  b.push(bytes(9, 10, 11, 12));
  same([...b.take(7)], [1, 2, 3, 4]);
  same(b.size, 8);
  same([...b.take(8)], [5, 6, 7, 8, 9, 10, 11, 12]);
  same(b.dropped, 0);
});

Deno.test("backlog: when the network falls behind, the oldest sound goes", () => {
  const b = createBacklog(8);
  b.push(bytes(1, 1, 1, 1));
  b.push(bytes(2, 2, 2, 2));
  same(b.size, 8);
  b.push(bytes(3, 3, 3, 3));
  same(b.size, 8);
  same(b.dropped, 4);
  same([...b.take(100)], [2, 2, 2, 2, 3, 3, 3, 3]);

  // Never more than the limit waits, however long nothing is taken.
  for (let i = 0; i < 1000; i++) b.push(bytes(i, i, i, i));
  same(b.size, 8);
  same([...b.take(100)], [230, 230, 230, 230, 231, 231, 231, 231]);

  // One block larger than the limit is still the newest sound there is.
  b.push(new Uint8Array(12));
  same(b.size, 12);
  b.clear();
  same(b.size, 0);
  same(b.take(100).length, 0);
});

Deno.test("backlog: two seconds at most of the real format", () => {
  const second = 48000 * 4;
  const b = createBacklog(2 * second);
  for (let i = 0; i < 100; i++) b.push(new Uint8Array(2400 * 4)); // 5 s in blocks of 50 ms
  same(b.size, 2 * second);
  same(b.dropped, 3 * second);
  // A request never carries more than PiDash takes.
  same(b.take(1024 * 1024).length, 2 * second);
});
