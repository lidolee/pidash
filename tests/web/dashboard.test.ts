// Wall display modules (web/pages/dashboard/) against a counting DOM: polling with a hanging
// or missing network, and DOM writes while idle.
import "./texts.ts"; // loads the English texts
import { type Call, eq, FakeClock, fakeDocument, hangingFetch, setGlobals } from "./fakes.ts";

const clock = new FakeClock();
const calls: Call[] = [];
const dom = fakeDocument();
const T0 = Date.UTC(2026, 11, 21, 10, 0, 0);
setGlobals({
  document: dom.doc,
  window: globalThis,
  location: { search: "", protocol: "http:", hostname: "pi" },
  performance: { now: () => clock.now, timeOrigin: T0 },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  setInterval: clock.setInterval,
  clearInterval: clock.clear,
  fetch: hangingFetch(calls),
});
Date.now = () => T0 + clock.now; // push.js measures silence with Date.now()
/** Server side of the live push: every opened connection, operated by hand. */
class FakeSse {
  static all: FakeSse[] = [];
  // deno-lint-ignore no-explicit-any
  on: Record<string, (e: any) => void> = {};
  onerror: () => void = () => {};
  closed = false;
  constructor(public url: string) {
    FakeSse.all.push(this);
  }
  // deno-lint-ignore no-explicit-any
  addEventListener(t: string, fn: (e: any) => void) {
    this.on[t] = fn;
  }
  close() {
    this.closed = true;
  }
  send(type: string, data: unknown) {
    this.on[type]({ data: JSON.stringify(data) });
  }
}
const sse = () => FakeSse.all.at(-1)!;
const push = (np: unknown) => sse().send("nowplaying", np);
setGlobals({ EventSource: FakeSse });
const ltv: string[] = [];
let ltvPaused = false;
// deno-lint-ignore no-explicit-any
let mecca: any = null; // second player: live picture from Mecca
setGlobals({
  PidashLiveTv: {
    LiveTvPlayer: class {
      video: unknown = null;
      load: { phase: string } | null = null;
      constructor(o: { id?: string }) {
        if (o.id === "mecca-tv") mecca = this;
      }
      show(u: string) {
        this.video = {};
        ltv.push("show " + u);
      }
      setPaused(on: boolean) {
        ltvPaused = on;
      }
      hide() {
        this.video = null;
        ltv.push("hide");
      }
    },
  },
});
const media769 = { matches: false, addEventListener(_t: string, fn: () => void) { this.fn = fn; }, fn: () => {} };
setGlobals({ matchMedia: () => media769 });
const D = "../../web/pages/dashboard/";
const { T } = await import("../../web/settings/js/i18n.js");
const media = await import(D + "media.js");
const prayers = await import(D + "prayers.js");
const appts = await import(D + "appts.js");
const weather = await import(D + "weather.js");
const room = await import(D + "room.js");
const video = await import(D + "video.js");
const debug = await import(D + "debug.js");
const clockJs = await import(D + "clock.js");
const pushJs = await import(D + "push.js");
const warn = await import(D + "warn.js");
const snapaudio = await import(D + "snapaudio.js");
let backs = 0;
media.initLiveTv();
const refreshed: string[] = [];
const sunrise: (number | null)[] = [];
media.startMediaPush({ back: () => backs++, appointments: () => refreshed.push("appointments"), weather: () => refreshed.push("weather"), sunrise: (id: number | null) => sunrise.push(id) });

const open = (url: string) => calls.filter((c) => c.url === url);
const TODAY = {
  times: { fajr: "06:00", sunrise: "08:00", dhuhr: "12:30", asr: "14:30", maghrib: "16:40", isha: "18:20" },
  next: { label: "Dhuhr", epoch: T0 / 1000 + 9000 },
  synced: true,
};

Deno.test("loadMedia: polls do not overlap; it goes on after the timeout", async () => {
  calls.length = 0;
  const id = clock.setInterval(media.loadMedia, 2000);
  await clock.advance(6000); // three polls, the first request hangs
  eq(open("/api/v1/audio/nowplaying").length, 1, "only one open request");
  await clock.advance(6000); // timeout 8 s -> aborted, the next poll starts over
  eq(open("/api/v1/audio/nowplaying").map((c) => c.aborted), [true, false], "new attempt");
  await open("/api/v1/audio/nowplaying")[1].reply({ title: "Song", source: "local" });
  await open("/api/v1/volume")[1].reply({ percent: 40, muted: false });
  eq([dom.get("np-title").textContent, dom.get("vol-val").textContent], ["Local ambient", "40%"], "display");
  clock.clear(id);
});

Deno.test("loadMedia: a late old answer does not overwrite Live TV", async () => {
  calls.length = 0;
  ltv.length = 0;
  media.loadMedia(); // poll 1 (old state) hangs …
  await clock.advance(2000);
  media.loadMedia(); // … and poll 2 joins it
  await clock.advance(0);
  const np = open("/api/v1/audio/nowplaying");
  const vol = open("/api/v1/volume");
  // Answer the newer ones first, then the older ones (if there are any).
  for (let i = np.length - 1; i >= 0; i--) {
    await np[i].reply(i === np.length - 1 ? { livetv: { hls_url: "/tv" }, source: "livetv:1" } : { title: "old" });
    await vol[i].reply({ percent: 40 });
  }
  eq(ltv, ["show /tv"], "the old answer hides nothing");
});

Deno.test("loadMedia: Live TV shows 'Live TV' on top, station and program beside it, YouTube without the video title", async () => {
  for (const [livetv, paused, label, name] of [
    [{ hls_url: "/tv", station: true, title: "Das Erste · Tagesschau" }, false, "Live TV", "Das Erste · Tagesschau"],
    [{ hls_url: "/tv", station: true, title: "One TV" }, true, "Paused · Live TV", "One TV"],
    [{ hls_url: "/tv", station: false, title: "🔴 LIVE 24/7 clickbait" }, false, "Live TV", "YouTube"],
  ] as const) {
    calls.length = 0;
    media.loadMedia();
    await clock.advance(0);
    await open("/api/v1/audio/nowplaying")[0].reply({ livetv, paused, source: "livetv:x" });
    await open("/api/v1/volume")[0].reply({ percent: 40 });
    eq([dom.get("np-title").textContent, dom.get("np-src-name").textContent], [label, name], name);
  }
});

Deno.test("loadMedia: music and radio show the source on top and what is playing beside it", async () => {
  for (const [np, label, name] of [
    [{ title: "Song", source: "favorites" }, "Favorites", "Song"],
    [{ title: "Song", source: "favorites", paused: true }, "Paused · Favorites", "Song"],
    [{ title: "Song", source: "local", friday_playlist: true }, "Friday Nasheed", "Song"],
    [{ title: "Favorites", source: "favorites" }, "Music", "Favorites"],
    [{ title: "Local ambient" }, "Music", "Local ambient"],
    [{ title: "X", source: "radio:1", stream_title: "Band - Track" }, "Radio", "Radio · Band - Track"],
    [{ title: "X", source: "radio:1" }, "Radio", "Radio"],
    [{ source: "local", paused: true }, "Music", "Nothing playing"],
  ] as const) {
    calls.length = 0;
    media.loadMedia();
    await clock.advance(0);
    await open("/api/v1/audio/nowplaying")[0].reply(np);
    await open("/api/v1/volume")[0].reply({ percent: 40 });
    eq([dom.get("np-title").textContent, dom.get("np-src-name").textContent], [label, name], label);
  }
});

Deno.test("loadMedia: without prayer times nothing is called 'Friday Nasheed'", async () => {
  dom.doc.documentElement.dataset.off = "weather prayer";
  calls.length = 0;
  media.loadMedia();
  await clock.advance(0);
  await open("/api/v1/audio/nowplaying")[0].reply({ title: "Song", source: "favorites", friday_playlist: true });
  await open("/api/v1/volume")[0].reply({ percent: 40 });
  delete dom.doc.documentElement.dataset.off;
  eq(dom.get("np-title").textContent, "Favorites");
});

Deno.test("loadMedia: a request from before switching does not bring the old video back", async () => {
  calls.length = 0;
  ltv.length = 0;
  media.loadMedia(); // sent before the click, not answered yet
  await clock.advance(0);
  const next = { source: "livetv:tv-a", livetv: { id: "tv-a", hls_url: "/new", station: true, title: "Das Erste" } };
  push(next);
  await open("/api/v1/audio/nowplaying")[0].reply({ source: "livetv:yt", livetv: { id: "yt", hls_url: "/old", station: false, title: "x" } });
  eq([ltv, dom.get("np-src-name").textContent], [["show /new"], "Das Erste"], "only the new station");
  eq(open("/api/v1/audio/nowplaying").length, 1, "the push carries the full state: no further request");
  eq(dom.get("app").classes.has("tv"), true, "wide picture");
  push({ source: "local", title: "Song", paused: true });
  eq([ltv, dom.get("app").classes.has("tv")], [["show /new", "hide"], false], "stop");
  await open("/api/v1/volume")[0].reply({ percent: 40 });
});

Deno.test("push: title, adhan, radio song and volume without a single request", () => {
  calls.length = 0;
  const shown = () => [dom.get("np-title").textContent, dom.get("np-src-name").textContent];
  push({ title: "X", source: "radio:1", stream_title: "Band - Track" });
  eq(shown(), ["Radio", "Radio · Band - Track"], "song");
  push({ title: "X", source: "radio:1", event: "Fajr" });
  eq(shown(), ["Adhan", "Al Fajr"], "adhan");
  push({ title: "X", source: "radio:1", event: "Friday morning" });
  eq(shown(), ["Barakat", "Friday Barakat"], "Friday morning");
  push({ title: "X", source: "radio:1", event: "Freitag früh" });
  eq(shown(), ["Barakat", "Friday Barakat"], "the label of a server before 0.13");
  sse().send("message", { bt_ok: true, bt_percent: 35, bt_muted: false });
  eq(dom.get("vol-val").textContent, "35%", "volume");
  sse().send("message", { bt_ok: true, bt_percent: 35, bt_muted: true });
  eq(dom.get("vol-val").textContent, "Muted", "muted");
  sse().send("message", { bt_ok: false, bt_percent: 35, bt_muted: true });
  eq(dom.get("vol-val").textContent, "–", "snapserver gone");
  eq(calls.length, 0, "requests");
});

Deno.test("Live TV: pause only stops an ordinary video; without a picture the equalizer rests", () => {
  const seen = () => [ltvPaused, dom.get("np").classes.has("idle")];
  const tv = (livetv: Record<string, unknown>, paused: boolean) =>
    push({ source: "livetv:x", paused, livetv: { id: "x", station: false, title: "x", ...livetv } });
  tv({ hls_url: "/tv", is_live: false }, true);
  eq(seen(), [true, true], "video paused");
  tv({ hls_url: "/tv", is_live: false }, false);
  eq(seen(), [false, false], "resumed");
  tv({ hls_url: "/tv", is_live: true }, true);
  eq(seen(), [false, true], "live keeps running");
  tv({ hls_url: null, state: "starting" }, false);
  eq(seen()[1], true, "still starting");
  tv({ hls_url: null, state: "error", retry_in_ms: null }, false);
  eq(seen()[1], true, "given up");
  push({ title: "Song", source: "local" });
});

Deno.test("Mecca: preloads invisibly, appears only with a running picture, then Live TV comes back", async () => {
  const tv = { source: "livetv:a", livetv: { id: "a", hls_url: "/tv", station: true, title: "Station" } };
  const pic = (show: boolean) => ({ mecca: { hls_url: "/mecca", show } });
  const seen = () => [dom.get("prayers").classes.has("ltv"), dom.get("app").classes.has("tv")];
  push({ title: "Song", source: "local" });
  ltv.length = 0;
  push(tv);
  push({ ...tv, ...pic(false) });
  mecca.load = { phase: "playing" };
  eq(ltv, ["show /tv", "show /mecca", "show /tv"], "Live TV stays, Mecca loads next to it");
  ltv.length = 0;
  push({ ...tv, ...pic(true), event: "Fajr" });
  eq([ltv, seen()], [["show /mecca", "hide"], [true, true]], "adhan: Mecca instead of Live TV");
  eq([dom.get("np-title").textContent, dom.get("np-src-name").textContent], ["Adhan", "Al Fajr"], "header as usual");
  ltv.length = 0;
  push({ ...tv, ...pic(true) }); // silence before the salawat
  eq(ltv, ["show /mecca"], "Live TV does not flash up");
  push({ ...tv, ...pic(false) });
  eq([ltv.at(-1), seen()], ["show /tv", [true, true]], "Live TV is back");
  push(tv);
  eq(mecca.video, null, "Mecca ended");

  // No running picture: prayer times as without this feature, until it does run.
  mecca.load = { phase: "buffering" };
  push({ source: "local", event: "Fajr", ...pic(true) });
  eq(seen(), [false, false], "no picture yet");
  mecca.load = { phase: "playing" };
  await clock.advance(600);
  eq(seen(), [true, true], "picture there");
  mecca.load = { phase: "buffering" }; // the player rebuilds after a stall
  await clock.advance(600);
  eq(seen(), [false, false], "picture gone");
  push({ title: "Song", source: "local" });
  eq([mecca.video, seen()], [null, [false, false]], "over");
});

Deno.test("push: a late volume from before the push is discarded", async () => {
  calls.length = 0;
  media.loadMedia();
  await clock.advance(0);
  sse().send("message", { bt_ok: true, bt_percent: 50, bt_muted: false });
  await open("/api/v1/volume")[0].reply({ percent: 20, muted: false });
  eq(dom.get("vol-val").textContent, "50%");
  await open("/api/v1/audio/nowplaying")[0].fail();
});

Deno.test("push: silence, errors and stragglers: always exactly one live connection", async () => {
  const tick = clock.setInterval(pushJs.watchPush, 2000);
  const n = FakeSse.all.length, b = backs;
  push({ title: "Song", source: "local" });
  for (let i = 0; i < 20; i++) { // 5 min of quiet: the ping keeps it alive
    await clock.advance(15_000);
    sse().send("ping", 1);
  }
  eq([FakeSse.all.length - n, pushJs.pushAlive()], [0, true], "quiet but alive");
  await clock.advance(44_000); // the network is gone silently, the browser does not notice
  eq([FakeSse.all.length - n, FakeSse.all.at(-2)!.closed, pushJs.pushAlive()], [1, true, false], "reconnected");
  const old = FakeSse.all.at(-2)!;
  push({ title: "New", source: "radio:1" });
  eq([pushJs.pushAlive(), backs - b], [true, 1], "back, catches up once");
  old.send("nowplaying", { title: "Old", source: "local" });
  eq(dom.get("np-title").textContent, "Radio", "straggler of the old connection");
  sse().onerror(); // the server restarts
  eq(pushJs.pushAlive(), false, "error: polls again right away");
  await clock.advance(3600_000); // no server for 1 h
  const made = FakeSse.all.length - n;
  if (made < 250) throw new Error("only " + made + " attempts");
  eq(FakeSse.all.filter((e) => !e.closed).length, 1, "never more than one open");
  push({ title: "Song", source: "local" });
  eq([pushJs.pushAlive(), backs - b], [true, 2], "recovered");
  clock.clear(tick);
});

Deno.test("warning banner: only the call to prayer and the clock, without instructions; errors first, 404 means none", async () => {
  const box = () => [dom.get("warn-one").textContent, dom.get("warn").classes.has("show"), dom.get("warn").classes.has("calm")];
  const answer = async (problems: unknown, status = 200) => {
    calls.length = 0;
    warn.loadWarnings();
    await clock.advance(0);
    await open("/api/v1/problems")[0].reply(problems, status);
  };
  const problem = (id: string, level = "error") => ({ id, level, text: "Text " + id + ".", hint: "Copy adhan.mp3." });
  warn.setWarn("", false);
  await answer({ error: {} }, 404);
  eq(box(), ["", false, false], "server without /problems");
  await answer([problem("disk"), problem("backup", "warn"), problem("calendar", "warn"), problem("adhan-file-friday"), problem("db-recovered")]);
  eq(box(), ["", false, false], "only shown in the app");
  eq(calls.map((c) => c.url), ["/api/v1/problems"], "displays too");
  const here = ["clock", "adhan-file", "adhan-file-fajr", "adhan-missed", "audio-output", "snapserver", "speaker", "settings-recovered"];
  await answer(here.map((id) => problem(id)));
  eq(dom.get("warn-all").textContent, here.map((id) => "⚠ Text " + id + ".").join("  ·  "), "everything that affects the call");
  const w = problem("speaker", "warn"), e = problem("adhan-file");
  await answer([w]);
  eq(box(), ["⚠ Text speaker.", true, true], "warn: calm");
  await answer([w, e]);
  eq(box(), ["⚠ Text adhan-file.", true, false], "errors first");
  warn.rotateWarn();
  eq(box()[0], "⚠ Text speaker.", "the next one");
  await answer({ error: {} }, 503);
  eq(dom.get("warn").classes.has("show"), true, "dropout: the last state stays");
  // Clock: only the server names the consequences; if it reports the clock itself, only that counts.
  await answer([]);
  warn.setWarn(T.wall.clockWarn, true);
  if (/nothing|played/i.test(box()[0] as string)) throw new Error("claim about the audio: " + box()[0]);
  await answer([problem("clock")]);
  eq(dom.get("warn-all").textContent, "⚠ Text clock.", "not twice");
  warn.setWarn("", false);
  await answer([]);
  eq(box(), ["", false, false], "all good");
});

Deno.test("warning banner: the wall display reports the Friday recitation only on Fridays", async () => {
  const at = async (iso: string) => {
    calls.length = 0;
    clockJs.syncClock.fresh(1);
    warn.loadWarnings();
    await clock.advance(0);
    await open("/api/time")[0].reply({ t: Date.parse(iso) });
    // After the event the server no longer lists it (src/problems.rs).
    await open("/api/v1/problems")[0].reply([{ id: "adhan-file-friday", level: "error", text: "No recitation.", hint: null }]);
    return dom.get("warn-one").textContent;
  };
  const zone = clockJs.setZone;
  zone("Europe/Zurich");
  eq(await at("2026-12-24T22:59:00Z"), "", "Thursday 23:59");
  eq(await at("2026-12-24T23:01:00Z"), "⚠ No recitation.", "Friday 00:01 at the configured place");
  eq(await at("2026-12-26T09:00:00Z"), "", "Saturday");
  zone(undefined);
  await at(new Date(T0 + clock.now).toISOString());
  calls.length = 0;
  warn.loadWarnings();
  await clock.advance(0);
  await open("/api/v1/problems")[0].reply([]);
});

Deno.test("music: without a playing file the wall display shows no title as playing", () => {
  push({ source: "", title: "Local ambient", paused: false });
  eq([dom.get("np-src-name").textContent, dom.get("np").classes.has("idle")], ["Nothing playing", true]);
  push({ source: "local", title: "Local ambient", paused: false });
  eq([dom.get("np-src-name").textContent, dom.get("np").classes.has("idle")], ["Local ambient", false]);
});

Deno.test("audio: the Snapweb iframe is only loaded once the snapserver answers", async () => {
  const f = dom.get("snapaudio") as unknown as { src?: string };
  f.src = "";
  calls.length = 0;
  snapaudio.startSnapAudio();
  await clock.advance(0);
  await open("/api/audio")[0].reply({ native_audio: false });
  const probe = () => open("http://pi:1780/");
  await probe()[0].fail();
  eq(f.src, "", "no error page in the iframe");
  await clock.advance(10_000);
  await probe()[1].reply("");
  eq(f.src, "http://pi:1780/", "loaded");
  await clock.advance(60_000);
  eq(probe().length, 2, "quiet afterwards");
  f.src = "";
});

Deno.test("audio: the browser on the device itself stays silent, since the device already plays", async () => {
  const f = dom.get("snapaudio") as unknown as { src?: string };
  const loc = (globalThis as unknown as { location: { hostname: string } }).location, host = loc.hostname;
  for (const [name, loads] of [["localhost", 0], ["127.0.0.1", 0], ["[::1]", 0], ["pidash.local", 1]] as const) {
    loc.hostname = name;
    f.src = "";
    calls.length = 0;
    snapaudio.startSnapAudio();
    await clock.advance(0);
    for (const c of open("/api/audio")) await c.reply({ native_audio: false });
    for (const c of open(`http://${name}:1780/`)) await c.reply("");
    eq(f.src, loads ? `http://${name}:1780/` : "", name);
  }
  loc.hostname = host;
  f.src = "";
});

Deno.test("loadMedia: a 503 for the volume does not hold up the title", async () => {
  calls.length = 0;
  media.loadMedia();
  await clock.advance(0);
  await open("/api/v1/audio/nowplaying")[0].reply({ title: "New", source: "local" });
  await open("/api/v1/volume")[0].reply({ error: { message: "snapserver" } }, 503);
  eq([dom.get("np-title").textContent, dom.get("vol-val").textContent], ["Local ambient", "–"], "display");
});

Deno.test("loadToday: a refresh at prayer time is not lost while a poll is running", async () => {
  calls.length = 0;
  prayers.loadToday();
  await clock.advance(0);
  prayers.loadToday.fresh();
  await open("/api/today")[0].reply(TODAY);
  await clock.advance(0);
  eq(open("/api/today").length, 2, "follow-up run");
  await open("/api/today")[1].reply(TODAY);
});

Deno.test("hours without a network: every poll keeps asking, then the display recovers", async () => {
  calls.length = 0;
  const id = clock.setInterval(prayers.loadToday, 30_000), watch = clock.setInterval(media.watchContact, 2000);
  await clock.advance(3 * 3600_000); // everything hangs until the timeout
  const n = open("/api/today").length;
  if (n < 300) throw new Error("only " + n + " attempts in 3 h");
  eq(dom.get("warn").classes.has("show"), true, "banner during the outage");
  // The network is back: the next poll gets an answer.
  await clock.advance(5000);
  const last = open("/api/today").at(-1)!;
  await last.reply({ ...TODAY, next: { label: "Asr", epoch: 9e9 } });
  if (last.aborted) {
    await clock.advance(25_000);
    await open("/api/today").at(-1)!.reply({ ...TODAY, next: { label: "Asr", epoch: 9e9 } });
  }
  await clock.advance(2000);
  eq(dom.get("warn").classes.has("show"), false, "banner gone again");
  eq(dom.rows.asr.classes.has("active"), true, "new state");
  clock.clear(id);
  clock.clear(watch);
});

Deno.test("outage: one calm line with the last contact; music and TV picture end, times stay", async () => {
  const music = () => [dom.get("np-src-name").textContent, dom.get("np").classes.has("idle"), dom.get("vol-val").textContent];
  const banner = () => [dom.get("warn-all").textContent, dom.get("warn").classes.has("error"), dom.get("warn").classes.has("calm")];
  const today = async (n: number, status = 200) => {
    calls.length = 0;
    for (let i = 0; i < n; i++) {
      prayers.loadToday();
      await clock.advance(0);
      const c = open("/api/today").at(-1)!;
      await (status ? c.reply({ ...TODAY, next: { label: "Asr", epoch: 9e9 }, timezone: "Asia/Jakarta" }, status) : c.fail());
    }
  };
  const every = clock.setInterval(media.watchContact, 2000);
  calls.length = 0;
  warn.loadWarnings();
  await clock.advance(0);
  await open("/api/v1/problems")[0].reply([{ id: "clock", level: "error", text: "Old message.", hint: null }]);
  await today(1);
  sse().send("message", { bt_ok: true, bt_percent: 40, bt_muted: false });
  push({ source: "livetv:a", livetv: { id: "a", hls_url: "/tv", station: true, title: "Station" } });
  const at = new Date(clockJs.piNow() * 1000 + 7 * 3600_000).toISOString().slice(11, 16);

  await today(1, 0);
  await clock.advance(15_000);
  eq([banner()[0], music()], ["⚠ Old message.", ["Station", false, "40%"]], "one dropout, such as a restart of the service");
  await today(1, 0);
  await clock.advance(15_000);
  eq(banner(), ["⚠ No contact with PiDash since " + at + ". The call to prayer may not sound.", false, true], "only this line");
  eq(music(), ["–", true, "–"], "no longer playing");
  eq(dom.get("prayers").classes.has("ltv"), false, "prayer times instead of a frozen picture");
  eq(dom.rows.asr.querySelector(".time").textContent, TODAY.times.asr, "times stay");
  await today(3, 0);
  await clock.advance(26 * 3600_000);
  if (!/since \d+ \w+, \d\d:\d\d\. /.test(banner()[0] as string)) throw new Error("without the day: " + banner()[0]);

  // A single answer is enough, then the music comes back too.
  await today(1);
  await clock.advance(2000);
  eq(banner()[0], "⚠ Old message.", "back again");
  await open("/api/v1/audio/nowplaying").at(-1)!.reply({ title: "Song", source: "favorites" });
  await open("/api/v1/volume").at(-1)!.reply({ percent: 30 });
  eq(music(), ["Song", false, "30%"]);

  // Long silence alone (the device was asleep) is not an outage.
  await clock.advance(3600_000);
  eq(banner()[0], "⚠ Old message.", "nobody asked");
  // The device answers, only the times are missing.
  await today(2, 503);
  eq(banner()[0], "⚠ Prayer times could not be refreshed – showing the last known times.  ·  ⚠ Old message.");
  await today(1);
  calls.length = 0;
  warn.loadWarnings();
  await clock.advance(0);
  await open("/api/v1/problems")[0].reply([]);
  clock.clear(every);
});

Deno.test("prayer times: without the Pi the next prayer still moves on", async () => {
  const at = (min: number) => { // time of day in `min` minutes, in the test's time zone
    const d = new Date(clockJs.piNow() * 1000 + min * 60_000);
    return String(d.getHours()).padStart(2, "0") + ":" + String(d.getMinutes()).padStart(2, "0");
  };
  calls.length = 0;
  prayers.loadToday();
  await clock.advance(0);
  await open("/api/today")[0].reply({
    times: { fajr: at(-60), sunrise: at(-50), dhuhr: at(-40), asr: at(5), maghrib: at(20), isha: at(30) },
    next: { label: "Asr", epoch: Math.floor(clockJs.piNow() / 60) * 60 + 300 },
    synced: true,
  });
  const active = () => Object.keys(dom.rows).filter((k) => dom.rows[k].classes.has("active"));
  eq(active(), ["asr"], "as the server says");
  await clock.advance(6 * 60_000);
  prayers.tick();
  eq(active(), ["maghrib"], "Asr is over");
  const bar = (k: string) => parseFloat(dom.rows[k].querySelector(".p-prog").style.width);
  eq([bar("asr"), bar("maghrib") > 0], [0, true], "the bar follows");
  await clock.advance(26 * 60_000);
  prayers.tick();
  eq(active(), ["fajr"], "after Isha, tomorrow's Fajr");
});

Deno.test("prayer times: Isha after midnight, in summer in the west of a time zone", async () => {
  const show = async (iso: string, epoch: number) => {
    calls.length = 0;
    clockJs.syncClock.fresh(1);
    prayers.loadToday.fresh();
    await clock.advance(0);
    await open("/api/time")[0].reply({ t: Date.parse(iso) });
    await open("/api/today")[0].reply({ times: { fajr: "04:37", sunrise: "06:54", dhuhr: "14:39", asr: "18:44", maghrib: "22:20", isha: "00:20" }, next: { label: "Isha", time: "00:20", epoch }, synced: true, timezone: "Europe/Madrid" });
    prayers.tick();
    const [row] = Object.keys(dom.rows).filter((k) => dom.rows[k].classes.has("active"));
    return [row, Math.round(parseFloat(dom.rows[row].querySelector(".p-prog").style.width))];
  };
  const isha = Date.parse("2027-06-20T22:20:00Z") / 1000;
  eq(await show("2027-06-20T21:20:00Z", isha), ["isha", 50], "23:20, halfway from Maghrib");
  eq(await show("2027-06-20T22:08:00Z", isha), ["isha", 90], "00:08");
  eq(await show("2027-06-20T21:20:00Z", 0), ["isha", 50], "without contact too");
  await show(new Date(T0 + clock.now).toISOString(), 9e9);
});

Deno.test("clock, date and bar follow the configured place, not the browser", async () => {
  // At 18:30 UTC it is already the next day in Jakarta; New York changes its clocks on 1 November 2026.
  const show = async (iso: string, timezone: string | undefined, times: Record<string, string>) => {
    calls.length = 0;
    clockJs.syncClock.fresh(1);
    prayers.loadToday.fresh();
    await clock.advance(0);
    await open("/api/time")[0].reply({ t: Date.parse(iso) });
    await open("/api/today")[0].reply({ times: { ...TODAY.times, ...times }, next: { label: "Fajr", epoch: 9e9 }, synced: true, timezone });
    prayers.tick();
    return [dom.get("clock").textContent, dom.get("date").innerHTML.replace(/<[^>]+>/g, " ").trim().replace(/ +/g, " "),
      Math.round(parseFloat(dom.rows.fajr.querySelector(".p-prog").style.width))];
  };
  eq(await show("2026-12-23T18:30:00Z", "Asia/Jakarta", { fajr: "04:30", isha: "19:30" }), ["01:30", "Thursday 24 December 2026", 67]);
  eq(await show("2026-11-01T06:30:00Z", "America/New_York", { fajr: "04:30", isha: "19:30" }), ["01:30", "Sunday 1 November 2026", 67]);
  eq(await show("2026-12-24T12:05:00Z", "Europe/Zurich", { dhuhr: "12:30", asr: "14:30" }), ["13:05", "Thursday 24 December 2026", 29]);
  const local = new Date("2026-12-24T12:05:00Z");
  const hhmm = String(local.getHours()).padStart(2, "0") + ":" + String(local.getMinutes()).padStart(2, "0");
  for (const zone of [undefined, "Mars/Base"]) eq((await show("2026-12-24T12:05:00Z", zone, {}))[0], hhmm, "unknown zone: like the browser");
  // Polar day: no times, but the clock keeps running.
  eq((await show("2026-12-24T12:05:00Z", "Europe/Oslo", { fajr: "--:--", isha: "--:--" }))[0], "13:05");
  await show(new Date(T0 + clock.now).toISOString(), undefined, {});
});

Deno.test("prayer times: the row of the next prayer shows the minute its call plays, also across midnight", async () => {
  // Zurich, 24 December 2026: Fajr at 06:30, on the 25th at 06:31 (the server's numbers, pinned in schedule.rs).
  const next = { label: "Fajr", time: "06:31", epoch: Date.parse("2026-12-25T05:31:00Z") / 1000 };
  const show = async (iso: string, fajr: string) => {
    calls.length = 0;
    clockJs.syncClock.fresh(1);
    prayers.loadToday.fresh();
    await clock.advance(0);
    await open("/api/time")[0].reply({ t: Date.parse(iso) });
    await open("/api/today")[0].reply({ times: { ...TODAY.times, fajr }, next, synced: true, timezone: "Europe/Zurich" });
    prayers.tick();
    return ["fajr", "dhuhr", "isha"].map((k) => dom.rows[k].querySelector(".time").textContent).join(" ") +
      " next " + Object.keys(dom.rows).filter((k) => dom.rows[k].classes.has("active"));
  };
  eq(await show("2026-12-24T22:42:00Z", "06:30"), "06:31 12:30 18:20 next fajr", "23:42: tomorrow's Fajr, the rest is today's");
  // The Pi stays silent past the call: the row is the known list again, the next one follows from it.
  await clock.advance(8 * 3600_000);
  prayers.tick();
  eq(["fajr", "dhuhr"].map((k) => dom.rows[k].querySelector(".time").textContent + dom.rows[k].classes.has("active")), ["06:30false", "12:30true"]);
  eq(await show("2026-12-24T23:05:00Z", "06:31"), "06:31 12:30 18:20 next fajr", "00:05: the new day agrees");
});

Deno.test("prayer times: the marked row and its time come from one look at the clock", async () => {
  // Half a second before tomorrow's Fajr plays, with yesterday's list still on the wall: by the
  // server the next one is Fajr at 06:31, by the list Fajr (06:30) is over and Dhuhr is next.
  const epoch = Date.parse("2026-12-25T05:31:00Z") / 1000;
  calls.length = 0;
  clockJs.syncClock.fresh(1);
  prayers.loadToday.fresh();
  await clock.advance(0);
  await open("/api/time")[0].reply({ t: epoch * 1000 - 500 });
  await open("/api/today")[0].reply({ times: { ...TODAY.times, fajr: "06:30" }, next: { label: "Fajr", time: "06:31", epoch }, synced: true, timezone: "Europe/Zurich" });
  const real = globalThis.performance;
  const drawn = () => [dom.rows.fajr.classes.has("active"), dom.rows.fajr.querySelector(".time").textContent, dom.rows.dhuhr.classes.has("active")].join();
  try {
    const seen = new Set<string>();
    // The second begins between two looks at the clock, wherever they are in the drawing.
    for (let at = 1; at <= 12; at++) {
      let looks = 0;
      setGlobals({ performance: { now: () => clock.now + (++looks >= at ? 1000 : 0), timeOrigin: T0 } });
      prayers.tick();
      seen.add(drawn());
      eq(["true,06:31,false", "false,06:30,true"].includes(drawn()), true, `look ${at}: ${drawn()}`);
    }
    eq([...seen].sort(), ["false,06:30,true", "true,06:31,false"], "both sides were drawn");
  } finally {
    setGlobals({ performance: real });
  }
  await clock.advance(3000); // the reload that the passed call asks for
  for (const c of open("/api/today")) await c.reply(TODAY);
});

Deno.test("appointments: one dropout stays invisible, the second one is reported", async () => {
  const answer = async (body: unknown, status = 200) => {
    calls.length = 0;
    appts.loadAppts();
    await clock.advance(0);
    await open("/api/appointments")[0].reply(body, status);
    const name = dom.get("appts-body").children[0].children[0].children;
    return name.at(-1)!.textContent;
  };
  const list = [{ date_label: "Mon", summary: "Dentist", time_label: "10:00" }];
  eq(await answer({}, 503), "Appointments unavailable", "never loaded: say so at once");
  eq(await answer(list), "Dentist", "there");
  eq(await answer({}, 503), "Dentist", "one dropout");
  eq(await answer(list), "Dentist", "the counter starts over");
  eq(await answer({}, 503), "Dentist", "just one again");
  eq(await answer({}, 503), "Appointments unavailable", "second in a row");
});

Deno.test("syncClock: error JSON without t does not turn the clock into NaN", async () => {
  calls.length = 0;
  clockJs.syncClock(1);
  await clock.advance(0);
  await calls[0].reply({ error: { message: "x" } }, 503);
  eq(Number.isFinite(clockJs.piNow()), true, "piNow");
  clockJs.syncClock(1);
  await clock.advance(0);
  await calls[1].reply({ t: T0 + clock.now + 5000 });
  eq(Math.round(clockJs.piNow() * 1000) - T0 - clock.now, 5000, "offset applied");
});

Deno.test("weather: one dropout stays invisible, the second one shows –, then it recovers", async () => {
  const shown = () => [dom.get("wx-cond").textContent, dom.get("wx-temp").textContent];
  const last = () => open("/api/weather").at(-1)!;
  calls.length = 0;
  weather.loadWeather();
  await clock.advance(0);
  await last().reply({ ok: true, temp: 3.4, code: 71 });
  eq(shown(), ["Light snow", "3°"], "weather there");

  weather.loadWeather();
  await clock.advance(0);
  await last().fail();
  eq(shown(), ["Light snow", "3°"], "one dropout: the display stays");
  await clock.advance(30_000);
  eq(open("/api/weather").length, 3, "asks again after 30 s");
  await last().reply({ ok: true, temp: 4, code: 0 });
  eq(shown(), ["Clear", "4°"], "recovers without –");

  weather.loadWeather();
  await clock.advance(0);
  await last().reply({ error: { message: "x" } }, 503);
  eq(shown(), ["Clear", "4°"], "the counter started over");
  await clock.advance(30_000);
  await last().reply({ ok: false });
  eq(shown(), ["–", "–"], "second failure in a row");
  await clock.advance(30_000);
  await last().reply({ ok: true, temp: -0.6, code: 3 });
  eq(shown(), ["Cloudy", "-1°"], "next success");
  await clock.advance(120_000);
  eq(open("/api/weather").length, 6, "no extra requests afterwards");

  weather.loadWeather();
  await clock.advance(0);
  await last().reply({ ok: true, temp: null, code: null });
  eq(shown(), ["–", "–"], "missing readings are not 0°");
});

Deno.test("update: a new file revision reloads the page, but not during the adhan", async () => {
  let reloads = 0;
  (globalThis as unknown as { location: { reload: () => void } }).location.reload = () => reloads++;
  const answer = async (np: Record<string, unknown>) => {
    calls.length = 0;
    media.loadMedia();
    await clock.advance(0);
    await open("/api/v1/audio/nowplaying")[0].reply({ title: "Song", source: "local", ...np });
    await open("/api/v1/volume")[0].reply({ percent: 40 });
    return reloads;
  };
  eq(await answer({}), 0, "server without ui_rev");
  eq(await answer({ ui_rev: "a" }), 0, "first revision");
  eq(await answer({ ui_rev: "a" }), 0, "unchanged");
  const html = (globalThis as unknown as { document: { documentElement: { classList: { add(c: string): void; remove(c: string): void } } } })
    .document.documentElement.classList;
  html.add("kiosk");
  eq(await answer({ ui_rev: "b" }), 0, "a new revision must settle first");
  await clock.advance(31_000);
  eq(await answer({ ui_rev: "b", event: "Dhuhr" }), 0, "adhan playing");
  eq(await answer({ ui_rev: "b" }), 1, "reloads afterwards");
  // Not a kiosk, audio in the browser, already tapped: a reload would take the audio away.
  html.remove("kiosk");
  const snap = dom.get("snapaudio") as unknown as { src: string };
  const src = snap.src;
  snap.src = "http://pi:1780/";
  const nav = navigator as unknown as { userActivation?: { hasBeenActive: boolean } };
  const tapped = (v: boolean) =>
    Object.defineProperty(nav, "userActivation", { value: { hasBeenActive: v }, configurable: true });
  tapped(true);
  eq(await answer({ ui_rev: "b" }), 1, "audio unlocked: does not reload");
  tapped(false);
  eq(await answer({ ui_rev: "b" }), 2, "never tapped: reloads");
  snap.src = src;
  await answer({ ui_rev: "a" });
});

Deno.test("idle: the same data writes nothing to the DOM", async () => {
  const answer = async () => {
    calls.length = 0;
    prayers.loadToday();
    media.loadMedia();
    appts.loadAppts();
    await clock.advance(0);
    await open("/api/today")[0].reply(TODAY);
    await open("/api/v1/audio/nowplaying")[0].reply({ title: "Song", source: "local" });
    await open("/api/v1/volume")[0].reply({ percent: 40 });
    await open("/api/appointments")[0].reply([{ date_label: "Mon", summary: "Dentist", time_label: "10:00" }]);
  };
  await answer();
  prayers.tick();
  const before = dom.writes();
  await answer();
  for (let i = 0; i < 5; i++) prayers.tick(); // same second, same display
  eq(dom.writes() - before, 0, "writes");
});

Deno.test("progress and clock: changes still arrive", async () => {
  const bar = Object.values(dom.rows).find((r) => r.classes.has("active"))!.querySelector(".p-prog");
  const width = bar.style.width, text = dom.get("clock").textContent;
  await clock.advance(10 * 60_000);
  prayers.tick();
  if (bar.style.width === width) throw new Error("the bar stands still");
  if (dom.get("clock").textContent === text) throw new Error("the clock stands still");
});

Deno.test("background video: not loaded on narrow screens, loaded on wide ones", async () => {
  // deno-lint-ignore no-explicit-any
  const v = dom.get("bgvid") as any;
  Object.assign(v, { src: "", paused: true, plays: 0, pause() { v.paused = true; }, play() { v.plays++; v.paused = false; return Promise.resolve(); } });
  v.dataset.src = "/media/bg.mp4";
  video.initVideo();
  video.syncVideo();
  eq([v.src, v.plays], ["", 0], "narrow");
  eq(calls.filter((c) => c.url.includes("video")).length, 0, "a narrow screen does not even ask");
  media769.matches = true;
  media769.fn(); // window widened beyond 768px
  // The device has such a video; the wall asks before it loads the file.
  await calls.find((c) => c.url === "/api/time?video=true")!.reply({ t: T0, video: true });
  eq([v.src, v.plays], ["/media/bg.mp4", 1], "wide");
  media769.matches = false;
  media769.fn();
  eq(v.paused, true, "narrow again: paused");
});

Deno.test("background video: after a network error it reloads every 30 s until it plays", async () => {
  // deno-lint-ignore no-explicit-any
  const v = dom.get("bgvid") as any;
  let loads = 0;
  v.load = () => loads++;
  media769.matches = true;
  v.error = { code: 4 };
  video.syncVideo();
  eq(loads, 1, "even if it never played");
  const id = clock.setInterval(video.syncVideo, 2000);
  await clock.advance(3600_000);
  if (loads < 100 || loads > 121) throw new Error(loads + " load attempts in 1 h");
  v.error = null;
  const n = loads;
  await clock.advance(60_000);
  eq(loads, n, "plays again");
  clock.clear(id);
});

Deno.test("push: new appointments and new weather are loaded at once", () => {
  refreshed.length = 0;
  sse().send("appointments", 1);
  sse().send("weather", 1);
  eq(refreshed, ["appointments", "weather"]);
});

Deno.test("Sunrise TV: open and close arrive as an ID and null", () => {
  sse().send("sunrise", 1797990000000);
  sse().send("sunrise", null);
  eq(sunrise, [1797990000000, null]);
});

Deno.test("room climate: shows the push for this wall display, null hides it quietly", () => {
  const seen = () => [dom.get("in").hidden, dom.get("in-now").textContent];
  sse().send("climate", { room: "Office", temp_c: 21.46, humidity: 45.4 });
  eq(seen(), [false, "21.5°\u200245\u00a0%"]);
  sse().send("climate", { room: "R", temp_c: -10, humidity: 100 });
  eq(seen(), [false, "-10.0°\u2002100\u00a0%"]);
  sse().send("climate", { room: "R", temp_c: -0.04, humidity: null });
  eq(seen(), [false, "0.0°"], "temperature only, no -0.0");
  sse().send("climate", { room: "R", temp_c: null, humidity: 50 });
  eq(seen(), [false, "50\u00a0%"], "humidity only");
  sse().send("climate", null);
  eq(dom.get("in").hidden, true);
});

Deno.test("room climate: stays without weather, disappears with the server", async () => {
  // Only the weather is missing, the push is alive.
  sse().send("climate", { room: "R", temp_c: 20, humidity: 50 });
  const failTwice = async () => {
    for (let i = 0; i < 2; i++) {
      calls.length = 0;
      weather.loadWeather();
      await clock.advance(0);
      await open("/api/weather")[0].reply({ ok: false });
    }
  };
  await failTwice();
  eq([dom.get("wx-temp").textContent, dom.get("in").hidden], ["–", false]);
  room.watchRoom();
  await clock.advance(60000);
  eq(dom.get("in").hidden, false, "the push is alive");
  sse().onerror();
  await clock.advance(60000);
  eq(dom.get("in").hidden, true, "server gone");
  // Back for a moment between two checks, then gone again: the old value must not stay.
  room.showRoom({ room: "R", temp_c: 20, humidity: 50 });
  await clock.advance(60000);
  eq(dom.get("in").hidden, true, "gone again");
});

Deno.test("room climate: the wall display registers itself, /?room= sets the room", async () => {
  eq(FakeSse.all[0].url, "/api/v1/audio/events?wall=1");
  setGlobals({ location: { search: "?room=Living%20room%20%26%20Kitchen" } });
  const other = await import(D + "push.js?with-room");
  other.startPush({});
  eq(sse().url, "/api/v1/audio/events?wall=1&room=Living%20room%20%26%20Kitchen");
});

Deno.test("the debug timer only runs with ?debug", () => {
  const n = clock.pending;
  debug.initDebug();
  eq(clock.pending, n, "without ?debug");
  setGlobals({ location: { search: "?debug=1" } });
  debug.initDebug();
  eq(clock.pending, n + 1, "with ?debug");
});
