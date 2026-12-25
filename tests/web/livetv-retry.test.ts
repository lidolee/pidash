// web/livetv.js: recovery after fatal hls.js errors (backoff, never gives up), and what the player
// does with the control steps (the steps themselves: livetv-sync.test.ts).
import { createContext, runInContext } from "node:vm";
import { eq, FakeClock, FakeElement } from "./fakes.ts";

const SRC = Deno.readTextFileSync(new URL("../../web/livetv.js", import.meta.url));

/** Player in a fresh context with a controllable clock and a fake hls.js. */
function setup(opts: { lazy?: boolean } = {}) {
  const clock = new FakeClock();
  const made: FakeHls[] = [];
  const log: string[] = [];
  class FakeHls {
    static Events = { ERROR: "err" };
    static ErrorTypes = { NETWORK_ERROR: "net", MEDIA_ERROR: "media", OTHER_ERROR: "other" };
    static isSupported = () => true;
    levels: unknown[] = [{}];
    playingDate = null;
    handler: (e: string, d: unknown) => void = () => {};
    constructor() {
      made.push(this);
      log.push(clock.now + " new");
    }
    on(_e: string, fn: (e: string, d: unknown) => void) {
      this.handler = fn;
    }
    loadSource() {}
    attachMedia() {}
    destroy() {}
    startLoad() {
      log.push(clock.now + " startLoad");
    }
    recoverMediaError() {
      log.push(clock.now + " recoverMedia");
    }
  }
  class Video extends FakeElement {
    currentTime = 0;
    playbackRate = 1;
    paused = false;
    setAttribute() {}
    remove() {}
    pause() {
      this.paused = true;
    }
    play() {
      this.paused = false;
      return Promise.resolve();
    }
    canPlayType() {
      return "";
    }
  }
  // deno-lint-ignore no-explicit-any
  const scripts: any[] = [];
  // deno-lint-ignore no-explicit-any
  const ctx: any = {
    Hls: opts.lazy ? undefined : FakeHls,
    document: {
      createElement: (tag: string) => tag === "script" ? { remove() {} } : new Video(),
      // deno-lint-ignore no-explicit-any
      head: { appendChild: (s: any) => scripts.push(s) },
    },
    setTimeout: clock.setTimeout,
    clearTimeout: clock.clear,
    setInterval: clock.setInterval,
    clearInterval: clock.clear,
    performance: { now: () => clock.now },
  };
  ctx.globalThis = ctx;
  createContext(ctx);
  runInContext(SRC, ctx, { filename: "livetv.js" });
  const player = new ctx.PidashLiveTv.LiveTvPlayer({ host: new FakeElement(), serverNowMs: () => 0, loadText: (phase: string) => phase });
  const fatal = (type: string) => made.at(-1)!.handler("err", { fatal: true, type });
  return { clock, made, log, player, fatal, scripts, ctx, FakeHls };
}

/** Reports the same error again right after every retry; returns the gaps (ms). */
async function gaps(s: ReturnType<typeof setup>, type: string, count: number): Promise<number[]> {
  const out: number[] = [];
  for (let i = 0; i < count; i++) {
    const before = s.log.length, t = s.clock.now;
    s.fatal(type);
    s.fatal(type); // a duplicate report must not trigger a second attempt
    while (s.log.length === before) await s.clock.advance(100);
    eq(s.log.length, before + 1, "exactly one attempt");
    out.push(Math.round((s.clock.now - t) / 100) * 100);
  }
  return out;
}

for (const type of ["net", "media", "other"]) {
  Deno.test(`livetv: a permanent error (${type}) is retried ever less often, but forever`, async () => {
    const s = setup();
    s.player.show("/tv", 3000);
    const g = await gaps(s, type, 300); // hours of outage
    // Never immediately: hls.js has already retried by itself before the fatal error.
    eq(g.slice(0, 8), [1000, 2000, 4000, 8000, 10000, 10000, 10000, 10000], "gaps");
    eq(Math.max(...g), 10000, "upper limit");
    eq(g.length, 300, "never gives up");
  });
}

Deno.test("livetv: resumes first, rebuilds when the outage lasts", async () => {
  const s = setup();
  s.player.show("/tv", 3000);
  await gaps(s, "net", 7);
  eq(s.log.map((l) => l.split(" ")[1]), ["new", "startLoad", "startLoad", "startLoad", "startLoad", "startLoad", "new", "new"], "steps");
});

Deno.test("livetv: a playlist that never arrived is reloaded at once instead of resumed", async () => {
  const s = setup();
  s.player.show("/tv", 3000);
  s.made[0].levels = [];
  await gaps(s, "net", 1);
  eq(s.made.length, 2, "new player");
});

Deno.test("livetv: after 10 s of running picture the error series starts over", async () => {
  const s = setup();
  s.player.show("/tv", 3000);
  await gaps(s, "net", 4);
  for (let i = 0; i < 22; i++) {
    s.player.video.currentTime += 0.5;
    await s.clock.advance(500);
  }
  eq((await gaps(s, "net", 1))[0], 1000, "from the first step again");
  // A frozen picture does not count as healthy.
  await s.clock.advance(15_000);
  eq((await gaps(s, "net", 1))[0], 2000, "the series continues");
});

Deno.test("livetv: hiding (adhan, stop) cancels a scheduled retry", async () => {
  const s = setup();
  s.player.show("/tv", 3000);
  await gaps(s, "net", 3);
  s.fatal("net");
  s.player.hide();
  const n = s.log.length;
  await s.clock.advance(120_000);
  eq([s.log.length, s.clock.pending], [n, 0], "nothing keeps running");
});

Deno.test("livetv: hls.js is only loaded when shown, and then only once", async () => {
  const s = setup({ lazy: true });
  eq(s.scripts.length, 0, "no hls.js without Live TV");
  s.player.show("/tv", 3000);
  s.player.show("/tv", 3000); // next poll of the same source
  eq(s.scripts.map((x) => x.src), ["/vendor/hls.light.min.js"], "one script");
  eq(s.made.length, 0, "no player yet");
  s.ctx.Hls = s.FakeHls;
  s.scripts[0].onload();
  await s.clock.advance(0);
  eq(s.made.length, 1, "player after loading");
  s.player.hide();
  s.player.show("/tv2", 3000);
  eq([s.scripts.length, s.made.length], [1, 2], "at once the second time");
});

Deno.test("livetv: hidden before hls.js arrives -> no player", async () => {
  const s = setup({ lazy: true });
  s.player.show("/tv", 3000);
  s.player.hide();
  s.ctx.Hls = s.FakeHls;
  s.scripts[0].onload();
  await s.clock.advance(0);
  eq(s.made.length, 0, "no player");
});

Deno.test("livetv: hls.js fails to load or hangs -> backoff, then it plays", async () => {
  const s = setup({ lazy: true });
  s.player.show("/tv", 3000);
  s.scripts[0].onerror();
  await s.clock.advance(1000);
  eq(s.scripts.length, 2, "again after 1 s");
  await s.clock.advance(25_000); // the second attempt hangs until the timeout
  await s.clock.advance(3600_000);
  if (s.scripts.length < 60) throw new Error("only " + s.scripts.length + " attempts in 1 h");
  s.ctx.Hls = s.FakeHls;
  s.scripts.at(-1)!.onload?.();
  await s.clock.advance(11_000);
  eq(s.made.length, 1, "playing");
});

Deno.test("livetv: segment gone (404) -> rebuild with a fresh playlist instead of resuming", async () => {
  const s = setup();
  s.player.show("/tv", 3000);
  s.made[0].handler("err", { fatal: true, type: "net", details: "fragLoadError", response: { code: 404 } });
  await s.clock.advance(1000);
  eq(s.log.map((l) => l.split(" ")[1]), ["new", "new"], "no startLoad for the missing segment");
});

Deno.test("livetv: preview image at once, then the stream on the same <video>", async () => {
  const s = setup();
  s.player.show(null, null, "gCNeDWCI0vo");
  const v = s.player.video;
  // deno-lint-ignore no-explicit-any
  const img = s.player.box.children.find((c: any) => c.className === "ltv-poster");
  eq([s.made.length, img.src], [0, "/livetv/poster/gCNeDWCI0vo.jpg"], "only the placeholder, local image");
  img.onerror();
  eq(img.src, "https://i.ytimg.com/vi/gCNeDWCI0vo/hqdefault.jpg", "fallback YouTube");
  let gone = 0;
  img.remove = () => gone++;
  img.onerror();
  eq(gone, 1, "missing too: no broken image");
  s.player.show(null, null, "gCNeDWCI0vo"); // next poll: nothing new
  s.player.show("/tv?g=1", null, "gCNeDWCI0vo");
  eq([s.made.length, s.player.video === v], [1, true], "stream on the same element");
  s.player.show("/tv?g=2", null, "gCNeDWCI0vo"); // new pipeline generation
  eq([s.made.length, s.player.video === v], [2, false], "new generation = new player");
});

Deno.test("livetv: switching while loading shows the image of the new source at once", () => {
  const s = setup();
  s.player.show(null, null, "GotlA1KKWoo");
  s.player.show(null, null, "tv-brfernse");
  // deno-lint-ignore no-explicit-any
  const img = s.player.box.children.find((c: any) => c.className === "ltv-poster");
  eq([s.player.posterId, img.src], ["tv-brfernse", "/livetv/poster/tv-brfernse.jpg"], "new preview image");
});

Deno.test("livetv: hls.js rules: a 404 for the playlist is retried, segments at most twice", () => {
  const s = setup();
  const c = s.ctx.PidashLiveTv.hlsConfig();
  const pl = c.playlistLoadPolicy.default.errorRetry, fr = c.fragLoadPolicy.default.errorRetry;
  eq([pl.shouldRetry(pl, 0, false, { code: 404 }, false), pl.shouldRetry(pl, 3, false, { code: 404 }, false)], [true, false], "playlist 404");
  eq(pl.shouldRetry(pl, 0, false, { code: 403 }, false), false, "403 stays fatal");
  eq([fr.maxNumRetry, fr.retryDelayMs > 0], [2, true], "segments: few attempts with a pause");
  eq(c.lowLatencyMode, false, "no LL-HLS (ffmpeg writes no parts)");
  eq(c.maxLiveSyncPlaybackRate, 1, "livetv.js controls the rate itself");
});

Deno.test("livetv: loading indicator: steps raise the bar, never backwards, 100 % at the first picture", async () => {
  const s = setup();
  const p = s.player;
  p.show(null, null, "gCNeDWCI0vo");
  const fill = () => parseFloat(/scaleX\(([\d.]+)\)/.exec(p.loadEls.fill.style.transform)![1]);
  p.setLoad({ phase: "resolving", cached: false });
  eq(p.loadEls.txt.textContent, "resolving", "text");
  const a = fill();
  await s.clock.advance(1000);
  const b = fill();
  if (!(b > a)) throw new Error(`does not rise: ${a} -> ${b}`);
  p.setLoad({ phase: "spawning", cached: false });
  eq([p.loadEls.txt.textContent, fill() >= 0.45], ["spawning", true], "the step raises the floor");
  p.setLoad({ phase: "resolving" }); // old answer: no step back
  eq(p.load.phase, "spawning", "phase stays");
  p.show("/tv?g=1", null, "gCNeDWCI0vo");
  eq(p.loadEls.txt.textContent, "buffering", "stream hangs");
  await s.clock.advance(60_000);
  if (fill() > s.ctx.PidashLiveTv.LOAD.CAP) throw new Error("above CAP without a picture");
  p.video.listeners.playing.forEach((f: () => void) => f());
  eq([fill(), p.box.classes.has("wait"), s.clock.pending], [1, false, 1], "done, only the sync timer is left");
});

Deno.test("livetv: loading indicator: error text instead of the bar, timer off", async () => {
  const s = setup();
  const p = s.player;
  p.show(null, null, "gCNeDWCI0vo");
  p.setLoad({ phase: "resolving", error: "YouTube blocked (bot check) \u00b7 retry in 18 s" });
  eq([p.loadEls.txt.textContent, p.box.classes.has("err")], ["YouTube blocked (bot check) \u00b7 retry in 18 s", true], "error");
  eq(s.clock.pending, 1, "no loading timer any more (only the sync timer)");
  p.setLoad({ phase: "resolving" });
  eq(p.box.classes.has("err"), false, "new attempt: the bar is back");
});

Deno.test("livetv: progress curve: faster for cached URLs, upper limit, phase floors", () => {
  const s = setup();
  const { loadProgress, LOAD } = s.ctx.PidashLiveTv;
  const at = (ms: number, cached: boolean) => loadProgress({ phase: "resolving", cached, elapsedMs: ms });
  if (!(at(1500, true) > at(1500, false))) throw new Error("cached is not faster");
  const atExpected = at(LOAD.CACHED_MS, true);
  if (atExpected < 0.7 || atExpected > 0.85) throw new Error("~80 % at the expected duration: " + atExpected);
  eq(at(1e9, false), LOAD.CAP, "upper limit without a picture");
  eq(loadProgress({ phase: "buffering", cached: false, elapsedMs: 0 }), LOAD.FLOOR.buffering, "floor");
  eq(loadProgress({ phase: "resolving", elapsedMs: 0, prev: 0.5 }), 0.5, "never backwards");
  eq(loadProgress({ phase: "playing", elapsedMs: 0 }), 1, "picture = 100 %");
});

Deno.test("livetv: if the picture freezes for 20 s without a reported error, it is rebuilt", async () => {
  const s = setup();
  s.player.show("/tv", 3000);
  for (let i = 0; i < 80; i++) { // playing: no intervention
    s.player.video.currentTime += 0.5;
    await s.clock.advance(500);
  }
  eq(s.made.length, 1, "playing");
  s.player.seeking = true; // a hanging seek counts too
  await s.clock.advance(19_000);
  eq(s.made.length, 1, "short stall");
  await s.clock.advance(4_000);
  eq(s.made.length, 2, "new player");
  s.ctx.document.hidden = true;
  await s.clock.advance(120_000);
  eq(s.made.length, 2, "hidden tab: the browser itself pauses the picture");
});

Deno.test("livetv: a picture off the target is moved: a little through the speed, a lot through a seek", async () => {
  const s = setup(), DELAY = 3000, SEEK_MS = s.ctx.PidashLiveTv.SYNC.SEEK_MS;
  s.player.serverNowMs = () => 1e6 + s.clock.now;
  s.player.show("/tv", DELAY);
  const v = s.player.video;
  /** One tick with the picture `ms` ahead of the target. */
  const tick = async (ms: number) => {
    v.currentTime = 40;
    s.made[0].playingDate = new Date(1e6 + s.clock.now + 500 - DELAY + ms) as unknown as null;
    await s.clock.advance(500);
    return { rate: v.playbackRate, at: v.currentTime };
  };
  /** What the documented control asks for, from the same deviation. */
  const wanted = (ms: number) => s.ctx.PidashLiveTv.syncStep({ playingDateMs: ms, targetMs: 0, currentTime: 40 });
  for (const ms of [200, -60, 0]) eq(await tick(ms), { rate: wanted(ms).rate, at: 40 }, ms + " ms ahead");
  eq([wanted(200).rate < 1, wanted(-60).rate > 1], [true, true], "ahead: slower, behind: faster");
  await tick(200);
  const far = SEEK_MS + 1500;
  eq(await tick(far), { rate: 1, at: 40 - far / 1000 }, "far ahead");
  eq(await tick(-far), { rate: 1, at: 40 + far / 1000 }, "far behind");
});

Deno.test("livetv: pausing an ordinary video stops the picture, then it goes on at the same position", async () => {
  const s = setup();
  s.player.serverNowMs = () => 1e6 + s.clock.now;
  s.player.show("/tv", 3000);
  s.player.setPaused(true);
  await s.clock.advance(1000);
  const v = s.player.video;
  eq(v.paused, false, "show the first picture first");
  v.listeners.playing[0]();
  v.currentTime = 50;
  s.made[0].playingDate = new Date(1e6 + s.clock.now - 3000) as unknown as null;
  await s.clock.advance(500);
  eq(v.paused, true, "picture stopped");
  for (let i = 0; i < 60; i++) { // the server reports a larger delay every 2 s
    await s.clock.advance(2000);
    s.player.show("/tv", 3000 + (i + 1) * 2000);
  }
  eq([v.currentTime, v.paused, s.made.length], [50, true, 1], "no seek, no rebuild");
  s.player.show("/tv", 123_500);
  s.player.setPaused(false);
  eq([v.currentTime, v.paused], [50, false], "goes on at once, without a seek");
});
