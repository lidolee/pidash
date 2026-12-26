// The live picture in the player (np-picture.js) and the clock of the device it follows
// (server-clock.js), against a made-up player of the wall and a made-up /api/time.
import { Doc, El } from "./dom.ts";
import { eq, FakeClock, flush, setGlobals, settle } from "./fakes.ts";
import { catalogue } from "./texts.ts";

const clock = new FakeClock();
const doc = new Doc();
doc.body.innerHTML = '<div id="np-live"></div>';
/** The clock of this browser, moved only by the way of a request. */
let browser = 1_000_000;
const local = () => browser;
/** The device is this far ahead of the browser; `null` = /api/time fails; `"x"` = it tells no time. */
let ahead: number | null | "x" = 5000;
/** `[ms there, ms back]` of the next requests, one pair each; then no time at all. */
let ways: [number, number][] = [];
let asked = 0;
setGlobals({
  T: catalogue("en"),
  document: doc,
  performance: { timeOrigin: 0, now: () => browser },
  location: { pathname: "/listen", hash: "" },
  addEventListener() {},
  dispatchEvent() {},
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  fetch: (url: string) => {
    eq(url, "/api/time");
    asked++;
    const [there, back] = ways.shift() ?? [0, 0];
    browser += there;
    const t = browser + (ahead as number);
    browser += back;
    if (ahead === null) return Promise.reject(new TypeError("network"));
    return Promise.resolve(new Response(JSON.stringify(ahead === "x" ? {} : { t })));
  },
});
const JS = "../../web/settings/js/";
const { serverNowMs, syncClock } = await import(JS + "server-clock.js");
const { showPicture } = await import(JS + "np-picture.js");

/** What the player of the wall was told, in order. */
let told: string[] = [];
let made: { host: El; serverNowMs: () => number; id: string; label: string }[] = [];
class LiveTvPlayer {
  video: unknown = null;
  constructor(opts: typeof made[number]) {
    made.push(opts);
  }
  show(url: string, delayMs: number | null, id: string) {
    this.video = {};
    told.push(`show ${url} ${delayMs} ${id}`);
  }
  setPaused(on: boolean) {
    told.push("paused " + on);
  }
  hide() {
    this.video = null;
    told.push("hide");
  }
}
// deno-lint-ignore no-explicit-any
const scripts = () => doc.head.children.filter((e: El) => e.tagName === "script") as any[];
/** The script of the wall's player arrives, with or without the player in it. */
const arrive = (ok: boolean) => {
  if (ok) setGlobals({ PidashLiveTv: { LiveTvPlayer } });
  scripts().at(-1).onload();
  return settle();
};
const tv = (more: Record<string, unknown> = {}, np: Record<string, unknown> = {}) => ({
  paused: false,
  ...np,
  livetv: { id: "a", hls_url: "/livetv/hls/live.m3u8?g=1", is_live: true, sync: { delay_ms: 1200 }, ...more },
});
const off = () => serverNowMs() - local();

Deno.test("clock: the offset of the device, from the answer with the shortest way", async () => {
  eq(off(), 0, "not measured yet");
  // A long way back makes the device look behind by half of it.
  ways = [[0, 40], [0, 40], [2, 2], [0, 40], [0, 40]];
  await syncClock();
  eq([asked, off()], [5, 5000], "the short way counts, not the long ones");
});

Deno.test("clock: without an answer, or without a time in it, the last offset stays", async () => {
  for (const broken of [null, "x"] as const) {
    ahead = broken;
    await syncClock();
    eq(off(), 5000, String(broken));
  }
  ahead = -3000;
  asked = 0;
  // Asked twice at once: one measurement.
  await Promise.all([syncClock(), syncClock()]);
  eq([off(), asked], [-3000, 5], "measured anew, once");
});

Deno.test("picture: nothing is loaded without a picture to show", async () => {
  asked = 0;
  showPicture({ paused: false, title: "Song" }, false);
  showPicture(tv({ hls_url: null, state: "starting" }), false);
  showPicture(tv({}, { event: "Dhuhr" }), false);
  showPicture(tv(), true);
  await settle();
  eq([scripts().length, asked, told], [0, 0, []]);
});

Deno.test("picture: the first one waits for the player of the wall and the clock; the newest state wins", async () => {
  const other = tv({ id: "b", hls_url: "/livetv/hls/live.m3u8?g=2", sync: null });
  showPicture(tv(), false);
  showPicture(other, false);
  await settle();
  eq([scripts().map((s) => s.src), asked], [["/livetv.js"], 5], "asked for once");
  // The script arrives without the player in it: nothing is shown, and the next state asks again.
  await arrive(false);
  eq([scripts().length, told, made.length], [0, [], 0]);
  showPicture(other, false);
  scripts().at(-1).onerror();
  await settle();
  eq([scripts().length, told], [0, []], "a script that failed is removed");
  // One that never arrives is given up after 25 s.
  showPicture(other, false);
  await clock.advance(24_999);
  eq(scripts().length, 1);
  await clock.advance(1);
  eq([scripts().length, told], [0, []], "given up");
  showPicture(tv(), false);
  showPicture(other, false);
  await arrive(true);
  eq(told, ["show /livetv/hls/live.m3u8?g=2 null b", "paused false"]);
  const { host, id, label } = made[0];
  eq([made.length, host.id, id, label], [1, "np-live", "np-video", "Live TV"]);
  eq(made[0].serverNowMs() - local(), -3000, "the clock of the device");
  await clock.advance(25_000);
  eq(scripts().length, 1, "the time limit ended with the load");
});

Deno.test("picture: follows the state without loading anything again", async () => {
  told = [];
  asked = 0;
  showPicture(tv(), false);
  eq(told, ["show /livetv/hls/live.m3u8?g=1 1200 a", "paused false"], "at once");
  // A live picture runs on during a pause, a video stops.
  showPicture(tv({}, { paused: true }), false);
  showPicture(tv({ is_live: false }, { paused: true }), false);
  eq(told.slice(2).filter((t) => t.startsWith("paused")), ["paused false", "paused true"]);
  told = [];
  showPicture(tv({}, { event: "Dhuhr" }), false);
  showPicture(tv(), true);
  showPicture({ paused: false, title: "Song" }, false);
  showPicture(null, false);
  eq(told, ["hide", "hide", "hide", "hide"], "call to prayer, unseen, music, no state");
  eq(asked, 0, "the clock is not asked while the picture is on or off");
  // It returns: at once, and the clock, which may have drifted meanwhile, is measured again.
  ahead = 250;
  showPicture(tv(), false);
  eq(told.slice(4), ["show /livetv/hls/live.m3u8?g=1 1200 a", "paused false"]);
  await settle();
  eq([made.length, scripts().length, asked, made[0].serverNowMs() - local()], [1, 1, 5, 250]);
});

Deno.test("picture: while it is on, the clock is measured again every 30 s", async () => {
  asked = 0;
  await clock.advance(30_000);
  eq(asked, 5, "on");
  showPicture(tv(), true);
  await clock.advance(30_000);
  eq(asked, 5, "off");
});

Deno.test("picture: a state without a picture that arrives while the first one waits shows none", async () => {
  // A module of its own: nothing shown yet, the player of the wall already loaded.
  const fresh = await import(JS + "np-picture.js?fresh");
  told = [];
  made = [];
  fresh.showPicture(tv(), false);
  fresh.showPicture({ paused: false, title: "Song" }, false);
  await settle();
  eq([told, made.length], [[], 0]);
  // Without an answer from /api/time the picture comes all the same, by the last offset.
  ahead = null;
  fresh.showPicture(tv(), false);
  await settle();
  eq([told[0], made.length, made[0].serverNowMs() - local()], ["show /livetv/hls/live.m3u8?g=1 1200 a", 1, 250]);
});

Deno.test("picture: a player of the wall that fails leaves the next state its chance", async () => {
  const fresh = await import(JS + "np-picture.js?failing");
  class Broken {
    constructor() {
      throw new Error("no video here");
    }
  }
  setGlobals({ PidashLiveTv: { LiveTvPlayer: Broken } });
  fresh.showPicture(tv(), false);
  await settle();
  setGlobals({ PidashLiveTv: { LiveTvPlayer } });
  made = [];
  fresh.showPicture(tv(), false);
  await settle();
  eq(made.length, 1);
});
