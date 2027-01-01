// Tests for tap-worklet.js: `deno test extensions/youtube/`. The two names an audio worklet
// finds in its world are stood in for here.
let Tap = null;
const posted = [];
globalThis.AudioWorkletProcessor = class {
  constructor() {
    this.port = { postMessage: (data, transfer) => posted.push({ data, transfer }) };
  }
};
globalThis.registerProcessor = (name, cls) => {
  if (name !== "pidash-tap") throw new Error("name of the processor: " + name);
  Tap = cls;
};
await import("./tap-worklet.js");

const same = (got, want, msg = "") => { if (String(got) !== String(want)) throw new Error(`${msg} ${got} instead of ${want}`); };
const quantum = (value, n = 128) => new Float32Array(n).fill(value);

Deno.test("worklet: collects the sound into blocks of 50 ms", () => {
  posted.length = 0;
  const tap = new Tap();
  // 2400 frames are 18.75 render quanta: the 19th completes the first block.
  for (let i = 0; i < 18; i++) same(tap.process([[quantum(i), quantum(-i)]]), true);
  same(posted.length, 0);
  tap.process([[quantum(18), quantum(-18)]]);
  same(posted.length, 1);
  const { left, right } = posted[0].data;
  same(left.length, 2400);
  same(right.length, 2400);
  same([left[0], left[127], left[128], left[2399]], [0, 0, 1, 18]);
  same([right[128], right[2399]], [-1, -18]);
  // Handed over, not copied a second time.
  same(posted[0].transfer.length, 2);
  same(posted[0].transfer[0] === left.buffer, true);
  // The rest of that quantum opens the next block, and nothing is lost over a long time.
  for (let i = 0; i < 75 * 2 - 19; i++) tap.process([[quantum(7), quantum(7)]]);
  same(posted.length, 8); // 150 quanta = 19 200 frames = 8 blocks exactly
  same(posted[1].data.left[0], 18);
  same(posted[1].data.left[31], 18);
  same(posted[1].data.left[32], 7);
  same(posted[1].data.left !== left, true);
});

Deno.test("worklet: mono goes to both sides and no input is silence", () => {
  posted.length = 0;
  const tap = new Tap();
  for (let i = 0; i < 10; i++) tap.process([[quantum(0.5)]]);
  for (let i = 0; i < 9; i++) tap.process([[]]);
  same(posted.length, 1);
  const { left, right } = posted[0].data;
  same([left[0], right[0], left[1279], right[1279]], [0.5, 0.5, 0.5, 0.5]);
  same([left[1280], right[1280], left[2399]], [0, 0, 0]);
  same(tap.process([]), true);
});
