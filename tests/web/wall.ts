// The modules of the wall display (web/pages/dashboard/) against a counting DOM, a clock and a
// server that the test operates by hand. Contains no tests. `wallTest` starts every test from the
// same state, so each one can also run alone: `deno test --allow-read --filter "…" tests/web/`.
import "./texts.ts"; // loads the English texts
import { type Call, FakeClock, fakeDocument, hangingFetch, setGlobals, testsAfter } from "./fakes.ts";

export const clock = new FakeClock();
/** Requests since the test last emptied the list. */
export const calls: Call[] = [];
export const open = (url: string) => calls.filter((c) => c.url === url);
export const dom = fakeDocument();
export const T0 = Date.UTC(2026, 11, 21, 10, 0, 0);
Date.now = () => T0 + clock.now; // push.js measures silence with Date.now()

/** Every request that may still be waiting, also those the test no longer looks at. */
const sent: Call[] = [];
const ask = hangingFetch(sent);
/** The layout from 769 px on; `fn` is told when it changes. */
export const wide = { matches: false, addEventListener(_t: string, fn: () => void) { this.fn = fn; }, fn: () => {} };

/** Server side of the live push: every opened connection, operated by hand. */
export class FakeSse {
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
export const sse = () => FakeSse.all.at(-1)!;
export const push = (np: unknown) => sse().send("nowplaying", np);

/** What the modules told the outside: the Live TV player, and the parts that main.js wires. */
export const told = {
  players: 0, // created
  ltv: [] as string[],
  paused: false,
  delay: undefined as unknown, // of the last show()
  load: undefined as unknown, // of the last setLoad()
  labels: [] as string[],
  backs: 0,
  refreshed: [] as string[],
  sunrise: [] as (number | null)[],
};
/** Second player: the live picture from Mecca. */
export const mecca: { video: unknown; load: { phase: string } | null } = { video: null, load: null };
class FakePlayer {
  video: unknown = null;
  load: { phase: string } | null = null;
  constructor(o: { id?: string }) {
    told.players++;
    if (o.id === "mecca-tv") return Object.assign(mecca, { show: this.show, hide: this.hide, setLabel: this.setLabel }) as unknown as FakePlayer;
  }
  show(url: string, delayMs: unknown) {
    this.video = {};
    told.delay = delayMs;
    told.ltv.push("show " + url);
  }
  setLoad(load: unknown) {
    told.load = load;
  }
  setLabel(label: string) {
    told.labels.push(label);
  }
  setPaused(on: boolean) {
    told.paused = on;
  }
  hide() {
    this.video = null;
    told.ltv.push("hide");
  }
}
const here = () => ({ search: "", protocol: "http:", hostname: "pi" });
setGlobals({
  document: dom.doc,
  window: globalThis,
  location: here(),
  performance: { now: () => clock.now, timeOrigin: T0 },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  setInterval: clock.setInterval,
  clearInterval: clock.clear,
  EventSource: FakeSse,
  PidashLiveTv: { LiveTvPlayer: FakePlayer },
  matchMedia: () => wide,
  fetch: (url: string, init?: { signal?: AbortSignal }) => {
    const answer = ask(url, init);
    calls.push(sent.at(-1)!);
    return answer;
  },
});

export const D = "../../web/pages/dashboard/";
export const { T } = await import("../../web/settings/js/i18n.js");
export const media = await import("../../web/pages/dashboard/media.js");
export const prayers = await import("../../web/pages/dashboard/prayers.js");
export const clockJs = await import("../../web/pages/dashboard/clock.js");
export const pushJs = await import("../../web/pages/dashboard/push.js");
export const warn = await import("../../web/pages/dashboard/warn.js");
media.initLiveTv();
clock.keep();

/** As GET /api/today answers. */
export const TODAY = {
  times: { fajr: "06:00", sunrise: "08:00", dhuhr: "12:30", asr: "14:30", maghrib: "16:40", isha: "18:20" },
  next: { label: "Dhuhr", epoch: T0 / 1000 + 9000 },
  synced: true,
};

/** Runs `load` and answers its request to `url`. */
export async function answer(load: () => void, url: string, body: unknown, status = 200) {
  calls.length = 0;
  load();
  await clock.advance(0);
  await open(url)[0].reply(body, status);
}
/** Sets the server's clock. */
export async function serverTime(ms: number) {
  await answer(() => clockJs.syncClock.fresh(1), "/api/time", { t: ms });
}

/** A wall at 10:00 that just started: a song plays, today's times are there, nothing is wrong. */
async function fresh() {
  clock.restart();
  while (sent.length) await sent.shift()!.fail();
  clock.restart(); // retries of what has just failed
  setGlobals({ location: here() });
  dom.doc.documentElement.classes.clear();
  delete dom.doc.documentElement.dataset.off;
  mecca.load = null;
  for (const connection of FakeSse.all) connection.closed = true;
  media.startMediaPush({
    back: () => told.backs++,
    appointments: () => told.refreshed.push("appointments"),
    weather: () => told.refreshed.push("weather"),
    sunrise: (id: number | null) => told.sunrise.push(id),
  });
  push({ title: "Song", source: "local" });
  await serverTime(T0 + 60_000); // far off, so that the next one counts in full
  await serverTime(T0);
  await answer(() => prayers.loadToday.fresh(), "/api/today", TODAY);
  await answer(() => warn.loadWarnings.fresh(), "/api/v1/problems", []);
  media.watchContact();
  while (sent.length) await sent.shift()!.reply({ title: "Song", source: "local" });
  Object.assign(told, { players: 0, ltv: [], paused: false, delay: undefined, load: undefined, labels: [], backs: 0, refreshed: [], sunrise: [] });
  calls.length = 0;
}
export const wallTest = testsAfter(fresh);
