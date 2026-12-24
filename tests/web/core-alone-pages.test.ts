// The settings pages with every plugin off: the whole app starts as in the browser, every page
// is opened and left running for a while, and no script asks for a route of a plugin.
import { ALL_OFF, answered, gone } from "./core.ts";
import { Doc, loadApp } from "./dom.ts";
import { eq, FakeClock, flush, setGlobals } from "./fakes.ts";

const clock = new FakeClock();
const doc = new Doc();
doc.documentElement.dataset.off = ALL_OFF;
const asked: [string, string][] = [];
const store: Record<string, string> = {};
const here = { pathname: "/home", hash: "", search: "", host: "pidash.local", origin: "http://pidash.local", reload() {} };
const onWindow: Record<string, ((e: unknown) => void)[]> = {};
const switches = ALL_OFF.split(" ").map((id) => ({ id, on: false, needs: null, missing: false }));
/** A device that has what the core can have: a playlist with a song, a station, a paired screen. */
const SERVER: Record<string, unknown> = {
  "/api/v1/playlists": [{ id: "mix", name: "Mix", url: "", status: "ready", track_count: 1, ready_count: 1, shuffle: false, loop: true }],
  "/api/v1/playlists/mix/tracks": [{ yt_id: "aaaaaaaaaaa", title: "Song", file: "aaaaaaaaaaa.mp3", duration: 60 }],
  "/api/v1/library": { playlists: [{ id: "mix", name: "Mix", tracks: [{ yt_id: "aaaaaaaaaaa", title: "Song", duration: 60 }] }] },
  "/api/v1/favorites": [],
  "/api/v1/radio": [{ id: "radio:srf1", name: "SRF 1", favorite: true }],
  "/api/v1/audio/recent": [],
  "/api/v1/audio/queue": { items: [], rev: 0 },
  "/api/v1/downloads": [],
  "/api/v1/events": [],
  "/api/v1/problems": [],
  "/api/v1/ambient": { source: "radio:srf1", shuffle: false, loop: true, local: true },
  "/api/v1/audio/nowplaying": { source: "radio:srf1", title: "SRF 1", paused: false, position: 0, duration: null, livetv: null, mecca: null, event: null },
  "/api/v1/volume": { percent: 40, muted: false },
  "/api/v1/devices": { desk: false, displays: false, hue: false, ikea: false, speaker: true, sunrise: false },
  "/api/v1/plugins": { plugins: switches, restarting: false },
  "/api/v1/login/clients": { clients: [], waiting: 0 },
  "/api/settings": { place: "Bern", latitude: 46.9, longitude: 7.4, timezone: "Europe/Zurich" },
  "/api/time": { t: 0, timezone: "Europe/Zurich" },
};
/** The areas are loaded with `import()`, which takes real time, unlike the timers of the pages. */
const realTimeout = globalThis.setTimeout;
const loaded = () => new Promise((done) => realTimeout(done, 30));
Date.now = () => clock.now;
setGlobals({
  document: doc,
  location: here,
  window: globalThis,
  innerWidth: 1280,
  innerHeight: 800,
  history: { state: null, pushState: (_s: unknown, _t: string, url: string) => here.pathname = url.split("#")[0], replaceState: (_s: unknown, _t: string, url: string) => here.pathname = url.split("#")[0] },
  addEventListener: (type: string, fn: (e: unknown) => void) => (onWindow[type] ??= []).push(fn),
  removeEventListener() {},
  dispatchEvent: () => true,
  scrollTo() {},
  matchMedia: () => ({ matches: false, addEventListener() {} }),
  localStorage: { getItem: (k: string) => store[k] ?? null, setItem: (k: string, v: string) => store[k] = v, removeItem: (k: string) => delete store[k] },
  sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  setInterval: clock.setInterval,
  clearInterval: clock.clear,
  requestAnimationFrame: (fn: () => void) => clock.setTimeout(fn, 16),
  EventSource: class {
    constructor(url: string) {
      asked.push(["GET", url]);
    }
    addEventListener() {}
    close() {}
  },
  fetch: (url: string, init: { method?: string } = {}) => {
    const method = init.method ?? "GET";
    asked.push([method, url]);
    // As the device answers: a route of a plugin that is off is not there.
    if (!answered(method, url)) return Promise.resolve(new Response("", { status: 404 }));
    return Promise.resolve(new Response(JSON.stringify(SERVER[url.split("?")[0]] ?? {})));
  },
});
const settle = async (ms: number) => { await loaded(); await flush(); await clock.advance(ms); await loaded(); await clock.advance(1000); };
const paths = () => new Set(asked.map(([, url]) => url.split("?")[0]));

loadApp(doc, "/home");
const pages = doc.querySelectorAll(".st-page").map((page) => page.dataset.path);

Deno.test("pages: none of a plugin is left, the core ones are there", () => {
  eq(pages, ["/home", "/listen", "/devices", "/settings", "/settings/prayer", "/settings/speakers", "/settings/screens", "/settings/devices", "/settings/features", "/settings/appearance", "/settings/account", "/settings/system", "/settings/help"]);
});

Deno.test("every page starts and runs for two minutes without asking for a route of a plugin", async () => {
  await import("../../web/settings/js/pages/app.js");
  await settle(120000);
  for (const path of pages) {
    here.pathname = path;
    for (const back of onWindow.popstate ?? []) back({});
    await settle(120000);
    eq(doc.querySelectorAll(".st-page").filter((page) => !page.hidden).map((page) => page.dataset.path), [path], "shown");
    eq(doc.querySelectorAll(".pd-hint").map((hint) => hint.textContent), [], path + ": a part of the page failed to load");
  }
  eq(gone(asked), []);
  for (const path of ["/api/v1/playlists", "/api/v1/radio", "/api/v1/audio/events", "/api/v1/plugins", "/api/v1/devices", "/api/settings"]) eq(paths().has(path), true, path);
});

Deno.test("the header reports no problem that only a missing plugin causes", async () => {
  here.pathname = "/home";
  for (const back of onWindow.popstate ?? []) back({});
  await settle(120000);
  eq(doc.getElementById("status-label")!.textContent, "Online");
});

Deno.test("features: all twelve are listed as off", async () => {
  here.pathname = "/settings/features";
  for (const back of onWindow.popstate ?? []) back({});
  await settle(1000);
  const all = doc.querySelectorAll("#features [data-feature]");
  eq(all.map((box) => box.dataset.feature).sort().join(" "), ALL_OFF);
  eq(all.filter((box) => box.checked).length, 0);
});

Deno.test("devices: nothing can be added, so no way leads there and no button offers it", async () => {
  // The stylesheet takes the links away before the first paint; a script would move the page after it.
  const web = (file: string) => Deno.readTextFileSync(new URL("../../web/settings/" + file, import.meta.url));
  const addable: string[] = JSON.parse(web("js/plugins.js").match(/ADDABLE = (\[[^\]]+\])/)![1]);
  const rule = `html${addable.map((id) => `[data-off~=${id}]`).join("")}:not([data-has~=any]) a[href="/settings/devices"]{display:none}`;
  eq(web("settings.css").includes(rule), true, rule);
  const root = doc.documentElement.dataset;
  eq([addable.filter((id) => !root.off!.split(" ").includes(id)), root.has!.split(" ").includes("any")], [[], false], "the rule applies");
  eq(doc.querySelectorAll('a[href="/settings/devices"]').map((a) => a.style.display ?? ""), ["", ""], "and no script decides");
  here.pathname = "/settings/devices";
  for (const back of onWindow.popstate ?? []) back({});
  await settle(1000);
  eq(doc.querySelector("#devices [data-add-device]"), null);
  eq(doc.querySelector("#devices .pd-empty__text")!.textContent, "Music and radio work without any.");
});

Deno.test("library: a song shows the neutral cover and no link, and nothing is asked outside the device", async () => {
  // A song whose title is only its id: the scripts used to look both up at YouTube.
  SERVER["/api/v1/audio/nowplaying"] = { source: "mix", file: "aaaaaaaaaaa.mp3", yt_id: "aaaaaaaaaaa", title: "aaaaaaaaaaa", paused: false, position: 1, duration: 60 };
  SERVER["/api/v1/ambient"] = { source: "mix", shuffle: false, loop: true, local: true };
  SERVER["/api/v1/playlists/mix/tracks"] = [{ yt_id: "aaaaaaaaaaa", title: "aaaaaaaaaaa", file: "aaaaaaaaaaa.mp3", duration: 60, thumb: "" }];
  here.pathname = "/listen";
  for (const back of onWindow.popstate ?? []) back({});
  await settle(120000);
  doc.querySelector('[data-tracks="mix"]')!.click();
  await settle(120000);
  const rows = doc.querySelectorAll("#trk-mix .trk");
  eq(rows.map((row) => row.dataset.yt), ["aaaaaaaaaaa"]);
  const inPage = [...doc.querySelectorAll("img").map((img) => img.getAttribute("src")), ...doc.querySelectorAll("a").map((a) => a.getAttribute("href"))];
  const outside = [...inPage, ...asked.map(([, url]) => url)].filter((url) => url && !url.startsWith("/") && !url.startsWith("#"));
  eq([...new Set(outside)], [], "addresses outside the device");
  eq([rows[0].querySelectorAll("img").length, rows[0].querySelectorAll(".trk__yt").length, doc.querySelectorAll("#np-thumb img").length], [0, 0, 0]);
});

Deno.test("search: the field and the count name songs and radio, no TV and no YouTube", async () => {
  here.pathname = "/listen";
  for (const back of onWindow.popstate ?? []) back({});
  await settle(1000);
  const field = doc.getElementById("lib-search")!;
  eq([field.getAttribute("placeholder"), field.getAttribute("aria-label")], ["Songs, radio", "Search songs and radio stations"]);
  field.fire("focus");
  await settle(1000);
  field.value = "song";
  field.fire("input");
  await settle(1000);
  eq(doc.getElementById("search-status")!.textContent, "1 song, 0 radio stations");
  field.value = "";
  field.fire("input");
  await settle(1000);
});

Deno.test("help: the setup is described with the steps it has", async () => {
  here.pathname = "/settings/help";
  for (const back of onWindow.popstate ?? []) back({});
  await settle(1000);
  const hints = doc.querySelectorAll(".st-page").find((page) => page.dataset.path === "/settings/help")!.querySelectorAll(".st-hint");
  eq(hints.map((hint) => hint.textContent).filter((text) => text.includes("guides")), ["It guides you through place and screens once more."]);
});
