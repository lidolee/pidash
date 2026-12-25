// The background video follows the server clock: a jump takes time, during which the clock runs on.
// The fake element seeks as slowly as the test says and plays at its playbackRate in between.
import { eq, FakeClock, fakeDocument, flush, setGlobals } from "./fakes.ts";
import "./texts.ts";

const TICK_MS = 2000, STEP_MS = 100;
const clock = new FakeClock();
const dom = fakeDocument();

/** <video> of 100 s in which every jump takes `seekMs`. */
class SlowVideo {
  duration = 100;
  playbackRate = 1;
  paused = true;
  seeking = false;
  seekMs = 0;
  jumps = 0;
  src = "";
  dataset: Record<string, string> = { src: "/media/bg.mp4" };
  private at = 0;
  private pending: number | null = null;
  private on: Record<string, () => void> = {};
  get currentTime() {
    return this.at;
  }
  set currentTime(to: number) {
    this.jumps++;
    this.at = to;
    this.seeking = true;
    clock.clear(this.pending);
    this.pending = clock.setTimeout(() => {
      this.seeking = false;
      this.on.seeked();
    }, this.seekMs);
  }
  /** Moves the picture without a jump, as if it had drifted there. */
  drift(to: number) {
    this.at = to;
  }
  step(ms: number) {
    if (!this.seeking && !this.paused) this.at = (this.at + ms / 1000 * this.playbackRate) % this.duration;
  }
  addEventListener(type: string, fn: () => void) {
    this.on[type] = fn;
  }
  play() {
    this.paused = false;
    return Promise.resolve();
  }
  pause() {
    this.paused = true;
  }
}
const video = new SlowVideo();
const T0 = 1_000_000 * 1000; // a multiple of the length: the target starts at 0
setGlobals({
  document: { ...dom.doc, getElementById: (id: string) => id === "bgvid" ? video : dom.get(id) },
  window: globalThis,
  location: { search: "", protocol: "http:", hostname: "pi" },
  performance: { now: () => clock.now, timeOrigin: T0 },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  matchMedia: () => ({ matches: true, addEventListener() {} }),
  fetch: () => Promise.resolve(new Response(JSON.stringify({ t: T0, video: true }))),
});
const { initVideo, syncVideo } = await import("../../web/pages/dashboard/video.js");
initVideo();
syncVideo(); // asks whether there is a video; the answer starts it
for (let i = 0; i < 8; i++) await flush();

const target = () => clock.now / 1000 % video.duration;
/** Seconds the picture is ahead of the clock, the short way across the loop end. */
const ahead = () => (video.currentTime - target() + 1.5 * video.duration) % video.duration - video.duration / 2;
/** The wall for `ms`: the picture moves on, and the clock is compared every two seconds. */
async function run(ms: number) {
  for (let t = 0; t < ms; t += STEP_MS) {
    if (clock.now % TICK_MS === 0) syncVideo();
    await clock.advance(STEP_MS);
    video.step(STEP_MS);
  }
}
/** Sets the picture `s` seconds ahead of the clock and compares once. */
async function rateWhen(s: number) {
  await clock.advance(video.seekMs + STEP_MS); // no jump under way
  video.drift((target() + s + video.duration) % video.duration);
  const jumps = video.jumps;
  syncVideo();
  return [Math.round(video.playbackRate * 1000) / 1000, video.jumps - jumps];
}

Deno.test("background video: a small deviation changes the speed, only a large one jumps", async () => {
  video.seekMs = 0;
  eq(await rateWhen(0), [1, 0], "exact");
  eq(await rateWhen(0.05), [0.97, 0], "a little ahead: slower");
  eq(await rateWhen(-0.05), [1.03, 0], "a little behind: faster");
  eq([await rateWhen(0.9), await rateWhen(-0.9)], [[0.94, 0], [1.06, 0]], "limited, still no jump");
  eq([await rateWhen(3), await rateWhen(-3)], [[1, 1], [1, 1]], "far off");
});

Deno.test("background video: across the end of the loop it takes the short way", async () => {
  video.seekMs = 0;
  await clock.advance((100 - target() + 0.1) * 1000); // the clock is just past the end …
  video.drift(99.95); // … and the picture just before it
  const jumps = video.jumps;
  syncVideo();
  eq([Math.round(video.playbackRate * 100) / 100, video.jumps - jumps], [1.06, 0]);
});

// Two at most: the first one learns how long a jump takes, the second one aims ahead by that.
for (const seekMs of [500, 3000, 6500, 12_000]) {
  Deno.test(`background video: jumps that take ${seekMs} ms end, and the picture then keeps up without more`, async () => {
    video.seekMs = seekMs;
    video.drift((target() + 40) % video.duration);
    const jumps = video.jumps;
    await run(60_000);
    eq(video.jumps - jumps <= 2, true, `${video.jumps - jumps} jumps`);
    eq(Math.abs(ahead()) < 0.1, true, `${ahead()} s off`);
  });
}

Deno.test("background video: stands still while Sunrise TV covers it", () => {
  const root = dom.doc.documentElement.dataset;
  video.paused = false;
  root.sunrise = "1";
  syncVideo();
  eq(video.paused, true);
  root.sunrise = "";
  syncVideo();
  eq(video.paused, false, "goes on afterwards");
});
