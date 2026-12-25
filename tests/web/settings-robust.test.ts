// Settings modules on a disturbed network: timeouts in api.js, release of the audio elements in
// titles.js. The real modules run against a fake with a controlled clock (no waiting, no network).

import { Call, eq, FakeClock, hangingFetch, setGlobals } from "./fakes.ts";
import "./texts.ts"; // loads the English texts

const clock = new FakeClock();

/** Fake element: enough for a toast and the null checks of the modules. */
function element() {
  return {
    style: { setProperty() {} },
    setAttribute() {},
    isConnected: true,
    textContent: "",
    className: "",
  };
}

Date.now = () => clock.now;
setGlobals({
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  setInterval: () => 0,
  document: {
    hidden: true,
    documentElement: { dataset: {} },   // every plugin on
    body: { appendChild() {}, insertBefore() {} },
    getElementById: () => null,
    querySelector: () => null,
    querySelectorAll: () => [],
    createElement: element,
    addEventListener() {},
  },
});

type Init = { signal: AbortSignal };
/** The next requests are answered by this. */
const serve = (fetch: unknown) => setGlobals({ fetch });
/** Never answers; a request only ends when it is aborted. */
const calls: Call[] = [], hangs = hangingFetch(calls);

const JS = "../../web/settings/js/";
const { api } = await import(JS + "api.js");
const { fetchDuration } = await import(JS + "titles.js");

Deno.test("api: a hanging mutation ends and releases pending()", async () => {
  serve(hangs);
  let result: { ok: boolean; error?: { aborted: boolean } } | null = null;
  api.mutate("Test", "POST", "/x", {}).then((r: typeof result) => (result = r));
  await clock.advance(20_000); // server timeout: nothing may be aborted yet
  eq([result, api.pending()], [null, 1], "after 20 s");
  await clock.advance(15_000);
  eq(api.pending(), 0, "pending after the timeout");
  eq([result!.ok, result!.error!.aborted], [false, false], "result");
});

Deno.test("api: a late answer within the server timeout succeeds", async () => {
  serve((_u: string, init: Init) =>
    new Promise((ok, fail) => {
      init.signal?.addEventListener("abort", () => fail(new DOMException("x", "AbortError")));
      setTimeout(() => ok(new Response('{"a":1}')), 24_000);
    }));
  let data: unknown = null;
  api.get("/x").then((d: unknown) => (data = d));
  await clock.advance(24_000);
  eq(data, { a: 1 }, "answer");
  eq(clock.pending, 0, "timeout timer cleared");
});

Deno.test("api: queued requests get more time per connection round", async () => {
  // 20 lights, 4 at a time, 19 s each: the last answer only arrives after 95 s.
  let slot = 0;
  serve((_u: string, init: Init) => {
    const at = (Math.floor(slot++ / 4) + 1) * 19_000;
    return new Promise((ok, fail) => {
      init.signal?.addEventListener("abort", () => fail(new DOMException("x", "AbortError")));
      setTimeout(() => ok(new Response("{}")), at);
    });
  });
  let done: { ok: boolean }[] = [];
  Promise.all(Array.from({ length: 20 }, () => api.mutate("Light", "POST", "/l", {})))
    .then((r) => (done = r));
  await clock.advance(100_000);
  eq(done.filter((r) => r.ok).length, 20, "successful lights");
});

Deno.test("api: a hanging response body times out too", async () => {
  serve((_u: string, init: Init) =>
    Promise.resolve({
      ok: true,
      text: () =>
        new Promise((_ok, fail) => {
          init.signal?.addEventListener("abort", () => fail(new Error("gone")));
        }),
    }));
  let status: number | null = null;
  api.get("/x").catch((e: { status: number }) => (status = e.status));
  await clock.advance(61_000);
  eq(status, 0, "error status");
});

Deno.test("api: a superseded request stays 'aborted' (not a network error)", async () => {
  serve(hangs);
  const seen: boolean[] = [];
  const note = (e: { aborted: boolean }) => seen.push(e.aborted);
  api.getLatest("k", "/x").catch(note);
  api.getLatest("k", "/x").catch(note);
  await clock.advance(35_000);
  eq(seen, [true, false], "aborted flag");
});

Deno.test("titles: the audio element is released after success, error and timeout", async () => {
  const log: string[] = [];
  // deno-lint-ignore no-explicit-any
  let last: any;
  setGlobals({ Audio: class {
    duration = 12.4;
    on: Record<string, () => void> = {};
    constructor() {
      last = this;
    }
    addEventListener(k: string, f: () => void) {
      this.on[k] = f;
    }
    removeAttribute(k: string) {
      log.push("-" + k);
    }
    load() {
      log.push("load");
    }
  } });
  const got: unknown[] = [];
  fetchDuration("p", "a.mp3", "a").then((d: unknown) => got.push(d));
  last.on.loadedmetadata();
  fetchDuration("p", "b.mp3", "b").then((d: unknown) => got.push(d));
  last.on.error();
  fetchDuration("p", "c.mp3", "c").then((d: unknown) => got.push(d));
  await clock.advance(61_000);
  eq(got, [12, null, null], "durations");
  eq(log, ["-src", "load", "-src", "load", "-src", "load"], "releases");
});

Deno.test("history: old German and new English values appear in English, errors are marked", async () => {
  const { loadHistory } = await import(JS + "history.js");
  // dom.js escapes through an element: the text itself is enough here.
  setGlobals({ document: {
    getElementById: (id: string) => boxes[id],
    createElement: () => ({
      set textContent(v: string) {
        (this as { innerHTML?: string }).innerHTML = v;
      },
    }),
  } });
  const none = { dataset: {}, querySelector: () => null, querySelectorAll: () => [], contains: () => false };
  const boxes: Record<string, { value: string; innerHTML: string; open?: boolean }> = {
    history: { value: "", innerHTML: "", open: true },
    hist: { value: "", innerHTML: "", ...none },
    hist_cat: { value: "", innerHTML: "" },
    hist_actor: { value: "", innerHTML: "" },
  };
  // The area each action is logged in (src/): the renamed ones are named by area and action.
  const AREA: Record<string, string> = {
    "kalibrier-klick": "audio", "calibration-click": "audio", "bt_lautstärke": "audio", bt_volume: "audio",
    saved: "settings", gespeichert: "settings", ambient_source: "ambient", quelle: "ambient",
  };
  const row = (action: string, detail: string | null, result: string) => ({
    ts: 1_700_000_000, category: AREA[action] ?? "light", actor: "manual", source: "intern", action, detail, result,
  });
  const rows = [
    row("blink_ende", "wand", "fehler"),
    row("on", "wand", "daemon n/a"),
    row("blink_ende", "wand", "error"),
    row("kalibrier-klick", null, "gestartet"),
    row("shuffle", "an", "ok"),
    row("play", "an", "ok"),
    row("bt_lautstärke", "40% · stumm", ""),
    // The current names, and what versions before 0.13 stored.
    row("blink_end", "wand", "error"),
    row("calibration-click", null, "started"),
    row("bt_volume", "40% · muted", ""),
    row("saved", null, "ok"),
    row("gespeichert", null, "ok"),
    row("ambient_source", "radio:srf1", "ok"),
    row("quelle", "radio:srf1", "ok"),
  ];
  serve(() => Promise.resolve(new Response(JSON.stringify(rows))));
  await loadHistory();
  const cells = [...boxes.hist.innerHTML.matchAll(
    /class="a">([^<]*)<\/span>(?:<span class="d">([^<]*)<\/span>)?.*?class="hist-result( bad)?">([^<]*)</g,
  )].map((m) => [m[1], m[2] ?? "", m[4], !!m[3]]);
  eq(cells, [
    ["Warning blink ended", "wand", "error", true],
    ["Light on", "wand", "lamp service offline", true],
    ["Warning blink ended", "wand", "error", true],
    ["Calibration click", "", "started", false],
    ["Shuffle", "On", "ok", false],
    ["Song played", "an", "ok", false], // the detail is user data: it stays
    ["Volume", "40% · Muted", "", false],
    ["Warning blink ended", "wand", "error", true],
    ["Calibration click", "", "started", false],
    ["Volume", "40% · Muted", "", false],
    ["Settings saved", "", "ok", false],
    ["Settings saved", "", "ok", false],
    ["Ambient source", "radio:srf1", "ok", false],
    ["Ambient source", "radio:srf1", "ok", false],
  ], "rows");
  if (!/\d+ Nov \d\d:/.test(boxes.hist.innerHTML)) throw new Error("the date is not English");
});
