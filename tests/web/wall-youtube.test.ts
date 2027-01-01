// A video from YouTube on the wall (web/pages/dashboard/youtube.js): the display loads YouTube's
// player only when a video opens, follows the state of the device, says what it could not play,
// and leaves nothing behind when the video closes.
import { eq, FakeElement, setGlobals } from "./fakes.ts";
import { calls, clock, dom, wallTest } from "./wall.ts";

const WATCH = "/api/v1/youtube/watch";
type Events = { onReady(): void; onStateChange(e: { data: number }): void; onError(e: { data: number }): void };
/** YouTube's player, operated by hand: the test sets state and position and reads the commands. */
const yt = { state: -1, time: 0, did: [] as string[], events: null as Events | null, vars: {} as Record<string, unknown>, destroyed: 0 };
class Player {
  constructor(_slot: unknown, o: { playerVars: Record<string, unknown>; events: Events }) {
    yt.events = o.events;
    yt.vars = o.playerVars;
  }
  cueVideoById(v: { videoId: string; startSeconds: number }) { yt.did.push(`cue ${v.videoId} ${v.startSeconds}`); }
  playVideo() { yt.did.push("play"); }
  pauseVideo() { yt.did.push("pause"); }
  seekTo(s: number) { yt.did.push("seek " + s); }
  setPlaybackRate(r: number) { yt.did.push("rate " + r); }
  setVolume(v: number) { yt.did.push("volume " + v); }
  mute() { yt.did.push("mute"); }
  unMute() { yt.did.push("unmute"); }
  getPlayerState() { return yt.state; }
  getCurrentTime() { return yt.time; }
  destroy() { yt.destroyed++; }
}
/** What the test did not look at yet. */
const did = () => yt.did.splice(0);

const host = dom.get("prayers") as FakeElement & { prepend(e: FakeElement): void };
host.prepend = (e) => host.append(e);
const made: (FakeElement & { removed?: boolean; className?: string })[] = [];
const gestures: Record<string, () => void> = {};
const reports: unknown[] = [];

wallTest("YouTube: the display plays the video itself, follows the device and reports what it cannot play", async (t) => {
  const create = dom.doc.createElement, ask = globalThis.fetch;
  dom.doc.createElement = (() => {
    const e = Object.assign(new FakeElement(), { remove() { this.removed = true; }, removed: false });
    made.push(e);
    return e;
  }) as typeof create;
  setGlobals({
    YT: { Player },
    addEventListener: (type: string, fn: () => void) => (gestures[type] = fn),
    removeEventListener: (type: string) => delete gestures[type],
    fetch: (url: string, init?: { method?: string; body?: string }) => {
      if (init?.method === "POST") {
        reports.push([url, JSON.parse(init.body!)]);
        return Promise.resolve({ ok: true, status: 204 });
      }
      return (ask as unknown as (u: string, i?: unknown) => Promise<unknown>)(url, init);
    },
  });
  const { setYoutube } = await import("../../web/pages/dashboard/youtube.js");
  const asked = () => calls.filter((c) => c.url.startsWith(WATCH + "?screen="));
  const video = { open: 7, screens: 1, rev: 2, id: "abc", title: "Song", paused: false, pos: 0, duration: 200, error: null };
  /** The next poll, answered with this state: `at` is when the video started, in ms from now. */
  const state = async (started: number, more: Record<string, unknown> = {}) => {
    await clock.advance(1000);
    await asked().at(-1)!.reply({ ...video, now: Date.now(), at: Date.now() + started, ...more });
  };
  const box = () => made[0], text = () => made[1].textContent;
  const row = () => [dom.get("np-title").textContent, dom.get("np-src-name").textContent];

  await t.step("nothing of YouTube before a video opens; then the box and the first question", async () => {
    setYoutube(null);
    eq([made.length, asked().length], [0, 0]);
    setYoutube(7);
    await clock.advance(0);
    eq([box().className, text(), asked().length], ["ltv-box sr-box yt-box", "Loading …", 1]);
    eq(asked()[0].url.length > (WATCH + "?screen=").length, true, "it names itself");
    eq(yt.vars, { autoplay: 0, controls: 0, disablekb: 1, fs: 0, playsinline: 1, rel: 0, origin: undefined });
  });

  await t.step("the video is loaded where the others are, and starts when its time has come", async () => {
    yt.events!.onReady();
    await state(2000);
    eq(did(), ["volume 100", "cue abc 0"]);
    eq([dom.get("prayers").classes.has("ltv"), dom.get("app").classes.has("tv"), row()], [true, true, ["YouTube", "Song"]]);
    await state(1000);
    eq(did(), [], "not yet");
    await state(-500);
    eq(did(), ["play"]);
  });

  await t.step("a little apart it plays faster or slower, far apart it jumps", async () => {
    yt.state = 1;
    yt.time = 10;
    await state(-10_000);
    eq(did(), ["rate 1"]);
    yt.time = 9;
    await state(-10_000);
    eq(did(), ["rate 1.25"], "behind");
    yt.time = 11;
    await state(-10_000);
    eq(did(), ["rate 0.75"], "ahead");
    yt.time = 30;
    await state(-10_000);
    eq(did(), ["rate 1", "seek 10"]);
  });

  await t.step("pause and the media row", async () => {
    yt.time = 12;
    await state(-10_000, { rev: 3, paused: true, pos: 12 });
    eq([did(), row()], [["pause"], ["Paused · YouTube", "Song"]]);
    yt.state = 2;
    yt.time = 12;
    await state(-10_000, { rev: 3, paused: true, pos: 12 });
    eq(did(), []);
  });

  await t.step("a display that may not start sound plays silently until somebody taps it", async () => {
    yt.state = -1;
    for (let i = 0; i < 5; i++) await state(-1000, { rev: 4 });
    eq(did(), ["play", "play", "play", "play", "play"]);
    await state(-1000, { rev: 4 });
    eq(did(), ["mute", "play"]);
    gestures.click();
    eq(did(), ["unmute"]);
    gestures.click();
    eq(did(), [], "once");
  });

  await t.step("the end and an error are reported for the state they belong to", async () => {
    yt.events!.onStateChange({ data: 0 });
    yt.events!.onStateChange({ data: 0 });
    eq(reports.splice(0), [[WATCH + "/report", { rev: 4, ended: true }]]);
    yt.events!.onError({ data: 150 });
    eq(reports.splice(0), [[WATCH + "/report", { rev: 4, error: 150 }]]);
    eq(text(), "This video cannot be played here.");
    await state(-1000, { rev: 4, error: 150 });
    eq(did(), [], "it does not try again by itself");
    // A new command is a new try.
    yt.state = 1;
    yt.time = 1;
    await state(-1000, { rev: 5 });
    eq([did(), text()], [["rate 1"], ""]);
  });

  await t.step("the picture to a sound from the speakers stays silent, whoever taps", async () => {
    await state(-1000, { rev: 6, silent: true });
    eq(did(), ["mute", "rate 1"]);
    gestures.click();
    eq(did(), [], "a tap does not bring the sound back");
    await state(-1000, { rev: 7, silent: false });
    eq(did(), ["unmute", "rate 1"], "a video with its own sound again");
  });

  await t.step("closed: the player, the box and the row are gone", async () => {
    await state(0, { open: null, id: null });
    eq([box().removed, yt.destroyed, Object.keys(gestures)], [true, 1, []]);
    eq([dom.get("prayers").classes.has("ltv"), dom.get("app").classes.has("tv")], [false, false]);
    const n = asked().length;
    await clock.advance(5000);
    eq(asked().length, n, "no more questions");
  });
  dom.doc.createElement = create;
  setGlobals({ fetch: ask });
});
