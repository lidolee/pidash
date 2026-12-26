// Volume slider, live connection and polls against a controlled clock and server: late answers,
// hidden tab, lost connection. Nothing really waits.
import { Doc, loadApp } from "./dom.ts";
import { eq, FakeClock, flush, setGlobals, settle } from "./fakes.ts";

const clock = new FakeClock();
const doc = new Doc();
interface Sent {
  method: string;
  url: string;
  body: Record<string, unknown> | undefined;
  reply: (data: unknown, status?: number) => Promise<void>;
}
let open: Sent[] = [];
let log: Sent[] = [];
/** Answers at once if this returns something; otherwise the test decides. */
let auto: (method: string, url: string) => unknown = () => undefined;
class Source {
  static all: Source[] = [];
  readyState = 0;
  on: Record<string, (e: { data: string }) => void> = {};
  onmessage = (e: { data: string }) => this.on.message(e);
  onopen = () => {};
  onerror = () => {};
  static silent = false; // dead connection that nobody reports
  constructor() {
    Source.all.push(this);
    const ping = () => {
      if (this.readyState === 2) return;
      if (!Source.silent) this.on.ping({ data: "" });
      clock.setTimeout(ping, 15_000);
    };
    clock.setTimeout(ping, 15_000);
  }
  addEventListener(t: string, fn: (e: { data: string }) => void) {
    this.on[t] = fn;
  }
  close() {
    this.readyState = 2;
  }
}
/** Who wants to know that another page is shown (nav.js). */
const onPage: (() => void)[] = [];
Date.now = () => clock.now;
setGlobals({
  document: doc,
  location: { pathname: "/home", hash: "" },
  innerWidth: 1280,
  innerHeight: 800,
  addEventListener: (type: string, fn: () => void) => type === "pidash:page" && onPage.push(fn),
  localStorage: { getItem: () => null, setItem() {} },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  EventSource: Source,
  fetch: (url: string, init: { method: string; body?: string; signal?: AbortSignal }) =>
    new Promise((ok, fail) => {
      const answer = (data: unknown, status = 200) => new Response(JSON.stringify(data), { status });
      const s: Sent = {
        method: init.method,
        url,
        body: init.body ? JSON.parse(init.body) : undefined,
        reply: (data, status) => (ok(answer(data, status)), flush()),
      };
      init.signal?.addEventListener("abort", () => fail(new DOMException("x", "AbortError")));
      log.push(s);
      const a = auto(init.method, url);
      if (a !== undefined) ok(answer(a));
      else open.push(s);
    }),
});
loadApp(doc, "/home");
const JS = "../../web/settings/js/";
const { startLive } = await import(JS + "live.js");
const { initVolume } = await import(JS + "volume.js");
const { state } = await import(JS + "state.js");
const { connectLists } = await import(JS + "lists.js");
const { initPlayer } = await import(JS + "player.js");
const { every } = await import(JS + "tick.js");
initVolume();

const $ = (s: string) => doc.querySelector(s)!;
const vol = $("#vol");
const live = () => Source.all.at(-1)!;
const push = (percent: number, muted = false, ok = true) =>
  live().onmessage({ data: JSON.stringify({ master: 80, bt_percent: percent, bt_muted: muted, bt_ok: ok }) });
const posts = () => log.filter((s) => s.method === "POST" && s.url.startsWith("/api/v1/volume")).map((s) => s.body);
const drag = (v: number) => {
  vol.value = String(v);
  vol.fire("input");
};
const shown = () => [Number(vol.value), $("#vol-val").textContent];
const reset = async () => {
  for (const s of open) await s.reply({ percent: 50, muted: false });
  await clock.advance(5000);
  open = [];
  log = [];
  push(50);
};
startLive();
live().onopen();

Deno.test("slider: while dragging the finger wins, even when old messages arrive in between", async () => {
  await reset();
  vol.fire("pointerdown");
  push(12);
  eq(shown(), [50, "50%"], "already while holding");
  drag(55);
  await flush();
  push(50); // echo from before
  eq(shown(), [55, "55%"], "the echo changes nothing");
  for (const v of [60, 65, 70]) drag(v);
  await flush();
  eq(posts(), [{ percent: 55, muted: false }], "only one command in flight");
  await open.shift()!.reply({ percent: 55, muted: false });
  push(55);
  eq(shown(), [70, "70%"], "a late answer does not pull it back");
  await clock.advance(200);
  eq(posts().at(-1), { percent: 70, muted: false }, "then only the latest value");
  eq(posts().length, 2, "values in between are dropped");
  vol.fire("change");
  push(55); // another old echo while the second command is running
  await open.shift()!.reply({ percent: 70, muted: false });
  push(55);
  await clock.advance(900);
  eq(shown(), [70, "70%"], "shortly after releasing");
  push(70);
  await clock.advance(1000);
  eq([shown(), posts().length], [[70, "70%"], 2], "releasing does not send twice");
  push(33); // someone else; now the server counts again
  eq(shown(), [33, "33%"], "live afterwards");
  vol.fire("pointerdown");
  push(34);
  vol.fire("pointerup");
  eq(shown(), [34, "34%"], "only tapped: the server state on release");
});

Deno.test("slider: a long drag sends at most every 200 ms", async () => {
  await reset();
  auto = (m) => m === "POST" ? { ok: true } : undefined;
  for (let i = 0; i < 100; i++) {
    drag(i);
    await clock.advance(20);
  }
  vol.fire("change");
  await clock.advance(3000);
  auto = () => undefined;
  const n = posts().length;
  if (n > 11) throw new Error(n + " commands in 2 s");
  eq(posts().at(-1), { percent: 99, muted: false }, "the last value arrives");
});

Deno.test("slider: if the command fails, the real level is shown again", async () => {
  await reset();
  drag(80);
  vol.fire("change");
  await flush();
  await open.shift()!.reply({ error: { message: "The speakers are offline" } }, 503);
  eq(open.map((s) => s.url), ["/api/v1/volume"], "asks again");
  await open.shift()!.reply({ percent: 42, muted: false });
  eq(shown(), [42, "42%"], "real value");
  const toasts = doc.querySelectorAll(".pd-toast").map((t) => t.textContent);
  eq(toasts, ["Changing the volume failed: The speakers are offline"], "message");
});

Deno.test("slider: a short speaker outage recovers without a message from the server", async () => {
  await reset();
  drag(38);
  vol.fire("change");
  await flush();
  const down = { error: { message: "The speakers are offline" } };
  await open.shift()!.reply(down, 503);
  await open.shift()!.reply(down, 503);
  eq(vol.disabled, true, "offline");
  await clock.advance(4000);
  await open.shift()!.reply(down, 503);
  await clock.advance(7999);
  eq(open.length, 0, "the interval grows");
  await clock.advance(1);
  await open.shift()!.reply({ percent: 38, muted: false });
  eq([shown(), vol.disabled], [[38, "38%"], false], "back by itself");
  await clock.advance(120_000);
  eq(open.length, 0, "quiet afterwards");
});

Deno.test("mute: keeps the level, dragging unmutes; without speakers everything is disabled", async () => {
  await reset();
  auto = (m) => m === "POST" ? { ok: true } : undefined;
  $("#vol-mute").click();
  eq([shown(), $("#vol-mute").getAttribute("aria-pressed")], [[0, "Muted"], "true"], "muted at once");
  await clock.advance(2000);
  $("#vol-mute").click();
  await clock.advance(2000);
  eq(posts(), [{ percent: 50, muted: true }, { percent: 50, muted: false }], "the level stays");
  push(50, true);
  drag(20);
  await clock.advance(2000);
  eq(posts().at(-1), { percent: 20, muted: false }, "dragging unmutes");
  auto = () => undefined;
  vol.fire("change");
  await clock.advance(2000);
  push(0, false, false);
  eq([vol.disabled, $("#vol-mute").disabled, $("#vol-mute").title], [true, true, "The speakers are offline"], "offline");
  push(50);
  eq(vol.disabled, false, "back again");
});

Deno.test("live: no polling while connected; without a connection every 5 s, reconnecting at growing intervals", async () => {
  await reset();
  let reloads = 0;
  connectLists({ reload: () => reloads++ });
  await clock.advance(60_000);
  eq(log.map((s) => s.url), [], "quiet");

  live().onerror(); // the browser reconnects by itself
  await clock.advance(5_000);
  eq(log.map((s) => s.url), ["/api/v1/audio/nowplaying", "/api/v1/volume", "/api/v1/sunrise"], "fallback polling");
  live().onopen();
  eq(reloads, 1, "catches up on what was missed");

  const n = Source.all.length;
  live().readyState = 2; // gives up
  live().onerror();
  await clock.advance(5_000);
  eq(Source.all.length, n + 1, "reconnects after 5 s");
  live().readyState = 2;
  live().onerror();
  await clock.advance(9_000);
  eq(Source.all.length, n + 1, "the second attempt waits longer");
  await clock.advance(1_000);
  eq(Source.all.length, n + 2, "after 10 s");
  live().onopen();
});

Deno.test("live: a hidden tab disconnects and rests; fresh at once on return", async () => {
  await reset();
  let ticks = 0;
  let slow = 0, finish = () => {};
  every(10_000, () => ticks++);
  every(20_000, () => new Promise<void>((ok) => (slow++, finish = ok)));
  await clock.advance(20_000);
  eq(ticks, 2, "visible");
  const before = live(), n = Source.all.length;
  doc.hidden = true;
  doc.fire("visibilitychange");
  finish(); // one job only finishes in the hidden tab
  await clock.advance(3_600_000);
  eq(slow, 1, "it does not continue either");
  eq([before.readyState, Source.all.length, ticks, log.length], [2, n, 2, 0], "hidden for an hour");
  doc.hidden = false;
  doc.fire("visibilitychange");
  await flush();
  eq([Source.all.length, ticks], [n + 1, 3], "back");
  live().onopen();
});

Deno.test("player: an event during our own command does not count; the state is fetched afterwards", async () => {
  await reset();
  const { api } = await import(JS + "api.js");
  state.np = { paused: false, source: "p" };
  api.mutate("Test", "POST", "/x", {});
  await flush();
  live().on.nowplaying({ data: '{"paused":true,"source":"p"}' });
  eq(state.np.paused, false, "old state ignored");
  await open.shift()!.reply({});
  await clock.advance(300);
  eq(open.map((s) => s.url), ["/api/v1/audio/nowplaying"], "state fetched");
  await open.shift()!.reply({ paused: true, source: "p", title: "Song" });
  eq([$("#np-title").textContent, ...play()], ["Song", "Play", "Play"], "player and header agree");
});

Deno.test("live: reconnect after 40 s of silence; stragglers of the old connection do not count", async () => {
  await reset();
  const old = live(), n = Source.all.length;
  Source.silent = true;
  await clock.advance(38_000);
  eq(Source.all.length, n, "still patient");
  await clock.advance(8_000);
  eq([Source.all.length, old.readyState], [n + 1, 2], "reconnected, the old one is closed");
  Source.silent = false;
  live().onopen();
  state.np = { paused: false, source: "p", title: "new" };
  old.on.nowplaying({ data: '{"paused":true,"source":"p","title":"old"}' });
  old.onerror();
  eq([state.np.title, Source.all.length], ["new", n + 1], "the old connection is ignored");
});

Deno.test("live: repeat, shuffle and sleep timer set elsewhere show up after the event", async () => {
  await reset();
  auto = (_m, url) => ({ "/api/v1/ambient": { source: "p", loop: false, shuffle: true }, "/api/v1/audio/sleep": { end_of_track: false, remaining_secs: 600 } })[url];
  state.amb = { source: "p", loop: true, shuffle: false };
  live().on.playlists({ data: "{}" });
  await flush();
  eq(["np-loop", "np-shuffle"].map((id) => $("#" + id).getAttribute("aria-pressed")), ["false", "true"], "switches");
  eq($("#np-sleepinfo").textContent, "Sleep timer: 10 min left", "sleep timer");
  auto = () => undefined;
});

const play = () => ["#np-play", "#mp-play"].map((s) => $(s).title);
const say = () => $("#np-sub").textContent;
const now = (o: Record<string, unknown>) =>
  live().on.nowplaying({ data: JSON.stringify({ source: "p", track: 1, tracks: 9, position: 10, duration: 100, event: null, stalled: false, ...o }) });

Deno.test("call to prayer: the button shows and sets what applies afterwards; the reason is shown", async () => {
  await reset();
  state.playlists = [{ id: "p", name: "Calm" }];
  now({ paused: false, user_paused: false });
  eq([play(), say()], [["Pause", "Pause"], "Track 1 of 9"], "before");
  now({ paused: true, user_paused: false, event: "Asr" });
  eq([play(), say()], [["Pause", "Pause"], "Call to prayer · continues afterwards"], "call playing");
  const at = $("#np-cur").textContent;
  await clock.advance(5000);
  eq($("#np-cur").textContent, at, "the music is stopped");
  initPlayer();
  open = [];
  $("#np-play").click();
  await flush();
  eq([play()[0], say()], ["Play", "Call to prayer"], "at once");
  eq(open[0].body, { action: "pause" }, "command");
  await open.shift()!.reply("ok");
  now({ paused: true, user_paused: true, event: "Asr" });
  eq([play()[0], say()], ["Play", "Call to prayer"], "stays");
  now({ paused: true, event: "Asr" });
  eq(play()[0], "Play", "server without user_paused");
});

Deno.test("radio: a lost station shows as 'Reconnecting …'; Prev/Next follow the event", async () => {
  await reset();
  state.amb = { source: "p" };
  now({ paused: false, source: "radio:x", track: null, stalled: true });
  eq(say(), "Reconnecting …");
  eq([$("#np-next").disabled, $("#np-seekwrap").style.visibility], [true, "hidden"], "radio");
  now({ paused: true, source: "radio:x", track: null, stalled: true });
  eq(say(), "", "stopped");
  now({ paused: false });
  eq([$("#np-next").disabled, $("#np-seekwrap").style.visibility], [false, ""], "playlist again, before /ambient");
});

Deno.test("sleep timer: 'End of this song' only where a song can end", async () => {
  await reset();
  const offered = () => !$("#np-sleep-end").hidden;
  state.amb = { source: "p" };
  now({ paused: false });
  eq(offered(), true, "playlist");
  now({ paused: false, source: "radio:x", track: null });
  eq(offered(), false, "radio");
  now({ paused: false, source: "livetv:a", track: null, livetv: { id: "a", state: "ready", hls_url: "/x.m3u8" } });
  eq(offered(), false, "live TV");
  now({ paused: false });
  eq(offered(), true, "playlist again");
});

Deno.test("live TV: a channel without a picture says so in the player", async () => {
  await reset();
  state.amb = { source: "livetv:a" };
  const tv = (livetv: Record<string, unknown>, paused = false) => now({ paused, source: "livetv:a", track: null, livetv: { id: "a", ...livetv } });
  tv({ state: "error", retry_in_ms: 4000 });
  eq(say(), "Starting …", "the server tries again");
  tv({ state: "error", retry_in_ms: 4000 }, true);
  eq(say(), "", "paused");
  tv({ state: "ready", hls_url: "/x.m3u8" });
  eq(say(), "", "picture");
});

Deno.test("local music: the title is in the language of the page", async () => {
  await reset();
  const { T } = await import("../../web/settings/js/i18n.js");
  const before = T.localAmbient;
  T.localAmbient = "Eigene Musik";
  now({ paused: false, source: "local", title: "Local ambient" });
  T.localAmbient = before;
  eq($("#np-title").textContent, "Eigene Musik");
});

Deno.test("repeat: a tap sets the shown state instead of toggling blindly", async () => {
  await reset();
  state.amb = { source: "p", loop: true };
  $("#np-loop").click();
  await flush();
  eq(open.find((s) => s.method === "POST")!.body, { action: "loop", on: false });
});

Deno.test("live TV: the picture is asked for only when there is one and the player can be seen", async () => {
  await reset();
  // deno-lint-ignore no-explicit-any
  const scripts = () => doc.head.children.filter((e) => e.tagName === "script") as any[];
  // Earlier tests showed channels with a picture; their requests never ended.
  for (const s of scripts()) s.onerror();
  await settle();
  const { sr } = await import(JS + "sunrise-state.js");
  auto = (_m, url) => (url === "/api/time" ? { t: 0 } : undefined);
  state.amb = { source: "livetv:a" };
  const tv = (livetv: Record<string, unknown>) => now({ paused: false, source: "livetv:a", track: null, livetv: { id: "a", state: "ready", ...livetv } });
  const asks = async () => (await settle(), scripts().map((s) => s.src));
  tv({});
  eq(await asks(), [], "no picture yet");
  doc.hidden = true;
  tv({ hls_url: "/x.m3u8" });
  eq(await asks(), [], "a tab that nobody sees");
  doc.hidden = false;
  sr.open = "screen";
  doc.fire("visibilitychange");
  eq(await asks(), [], "Sunrise TV is in front");
  sr.open = null;
  $("#player").parentNode!.hidden = true;
  doc.fire("visibilitychange");
  eq(await asks(), [], "the page of the player is not shown");
  $("#player").parentNode!.hidden = false;
  doc.fire("visibilitychange");
  eq(await asks(), ["/livetv.js"], "seen again");
  // The still picture is rewritten next to the live one, not over it.
  tv({ hls_url: "/x.m3u8", poster_url: "/livetv/poster/a.jpg" });
  eq([$("#np-thumb img").getAttribute("src"), !!$("#np-thumb #np-live")], ["/livetv/poster/a.jpg", true]);
  // The player of the wall arrives: the picture is on, and goes when nobody sees it any more.
  const told: string[] = [];
  class LiveTvPlayer {
    video: unknown = null;
    show(url: string) {
      this.video = {};
      told.push("show " + url);
    }
    setPaused() {}
    hide() {
      this.video = null;
      told.push("hide");
    }
  }
  setGlobals({ PidashLiveTv: { LiveTvPlayer } });
  scripts().at(-1).onload();
  await settle();
  eq(told, ["show /x.m3u8"]);
  doc.hidden = true;
  doc.fire("visibilitychange");
  await settle();
  doc.hidden = false;
  doc.fire("visibilitychange");
  await settle();
  eq(told.slice(1), ["hide", "show /x.m3u8"], "a tab that is hidden and shown again");
  // Another page is shown (nav.js tells), and the player is not on it.
  $("#player").parentNode!.hidden = true;
  for (const fn of onPage) fn();
  await settle();
  $("#player").parentNode!.hidden = false;
  for (const fn of onPage) fn();
  await settle();
  eq([onPage.length, told.slice(3)], [1, ["hide", "show /x.m3u8"]], "a page without the player, and back");
  // The picture ends with the channel, also once it was shown.
  tv({});
  await settle();
  eq(told.at(-1), "hide");
  now({ paused: false });
  auto = () => undefined;
});
