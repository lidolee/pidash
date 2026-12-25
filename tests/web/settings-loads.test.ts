// How the first load of a page ends. Every load that is handed to revealAfter (nav.js) says so when
// it failed: `false`. Then nothing more comes, and the space kept for its list is given up at once
// instead of after 30 s. A load that a newer one aborted says nothing: its answer is still due.
import { appHtml, Doc, loadApp } from "./dom.ts";
import { eq, flush, setGlobals } from "./fakes.ts";

const doc = new Doc();
const loc = { pathname: "/home", hash: "", search: "", assign() {}, reload() {} };
type Init = { method: string; signal: AbortSignal };
const down = () => Promise.resolve(new Response('{"error":{"message":"broken"}}', { status: 503 }));
/** Never answers; a request that is dropped ends the way fetch ends it. */
const hangs = (_url: string, init: Init) =>
  new Promise<Response>((_ok, no) => init.signal.addEventListener("abort", () => no(Object.assign(new Error("aborted"), { name: "AbortError" }))));
let answer: (url: string, init: Init) => Promise<Response> = down;
const realTimeout = globalThis.setTimeout;
const store = new Map<string, string>();
const storage = { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), removeItem: (k: string) => void store.delete(k) };
setGlobals({
  document: doc,
  location: loc,
  innerWidth: 1280,
  innerHeight: 800,
  history: { pushState() {}, replaceState() {} },
  addEventListener() {},
  dispatchEvent() {},
  localStorage: storage,
  sessionStorage: storage,
  setTimeout: () => 0,
  clearTimeout() {},
  setInterval: () => 0,
  fetch: (url: string, init: Init) => answer(url, init),
});
const root = doc.documentElement;
root.dataset.has = "devices lights desk displays ikea";
loadApp(doc, "/home");
const JS = "../../web/settings/js/";
const mod = (f: string) => import(JS + f);
const PAGES: Record<string, { init(): void; show(path: string): void }> = {
  home: await mod("pages/home.js"),
  listen: await mod("pages/listen.js"),
  devices: await mod("pages/devices.js"),
  settings: await mod("pages/settings.js"),
};
for (const p of Object.values(PAGES)) p.init();
const { initProblems } = await mod("problems.js");

/** Lets dynamic imports and the promise chains behind them finish. */
const settle = async () => {
  for (let i = 0; i < 12; i++) {
    await flush();
    await new Promise((r) => realTimeout(r, 1));
  }
};
const $ = (s: string) => doc.querySelector(s)!;

const LOADERS: [string, string, string][] = [
  ["home.js", "loadFavs", "/home"],
  ["home.js", "loadEvents", "/home"],
  ["playlists.js", "loadPlaylists", "/listen"],
  ["radio.js", "loadRadio", "/listen"],
  ["livetv.js", "loadLiveTv", "/listen"],
  ["recent.js", "loadRecent", "/listen"],
  ["lamps.js", "loadLamps", "/devices"],
  ["desk.js", "loadDesk", "/devices"],
  ["displays.js", "loadDisplays", "/devices"],
  ["sync.js", "loadSync", "/settings/speakers"],
  ["speaker-box.js", "loadSpeaker", "/settings/speakers"],
  ["features.js", "show", "/settings/features"],
  ["language.js", "loadLanguage", "/settings/appearance"],
  ["appearance.js", "loadAppearance", "/settings/appearance"],
];

Deno.test("loads: a load that failed says so, one that a newer one aborted does not", async () => {
  for (const [file, name, path] of LOADERS) {
    const load = (await mod(file))[name] as () => Promise<unknown>;
    loadApp(doc, path);
    answer = down;
    eq(await load(), false, name + ": failed");
    if (name === "show") continue; // asks without a key: nothing aborts it
    answer = hangs;
    const older = load();
    load();
    eq(await older !== false, true, name + ": aborted");
  }
  answer = down;
});

Deno.test("loads: every load that reveals a section is one of these", () => {
  const src = (f: string) => Deno.readTextFileSync(new URL(JS + f, import.meta.url));
  const files = ["", "pages/"].flatMap((d) => [...Deno.readDirSync(new URL(JS + d, import.meta.url))].filter((f) => f.isFile).map((f) => d + f.name));
  const calls = files.flatMap((f) => [...src(f).matchAll(/(?<!function )revealAfter\("([\w-]+)", /g)].map((m) => f + " " + m[1])).sort();
  const CALLS = [
    ["pages/devices.js", 'revealAfter("lamps-box", loaded, "desk-box", "displays-box");'],
    ["pages/home.js", 'revealAfter("home-main", Promise.all([loadFavs(), loadEvents()]));'],
    ["pages/listen.js", 'revealAfter("lists", loaded, "radio", "tv", "recent");'],
    ["pages/settings.js", 'revealAfter("appearance-fonts", part("appearance", () => import("../appearance.js")).then(m => m.loadAppearance(), no));'],
    ["pages/settings.js", 'revealAfter("appearance-language", part("language", () => import("../language.js")).then(m => m.loadLanguage(), no));'],
    ["pages/settings.js", 'revealAfter("bt-box", loadSpeaker());'],
    ["pages/settings.js", 'revealAfter("features", part("features", () => import("../features.js")).then(m => m.show(), no))'],
    ["pages/settings.js", 'revealAfter("problems-box", problemsLoaded());'],
    ["pages/settings.js", 'revealAfter("sync-box", loadSync());'],
    ["pages/settings.js", 'revealAfter("sys-update", first("update", () => import("../update.js")));'],
    ["profile.js", 'revealAfter("profile-connections", done);'],
    ["profile.js", 'revealAfter("profile-me", Promise.all([done, also]), "sys-login");'],
    ["profile.js", 'revealAfter("profile-screens", Promise.all([done, also]));'],
  ];
  eq(calls, CALLS.map(([f, call]) => f + " " + call.match(/"([\w-]+)"/)![1]), "a new one: does its load say when it failed?");
  for (const [f, call] of CALLS) eq(src(f).includes(call), true, call);
  // The loads behind `loaded`, `done` and `also`.
  eq(src("pages/devices.js").includes('Promise.all([has("lights") ? load.lamps() : null, has("desk") ? load.desk() : null, has("displays") ? load.displays() : null])'), true, "devices: a device nobody has is no failure");
  eq(src("pages/devices.js").includes("loadLamps().then(r => { tabs.set(deviceTabs()); return r; })"), true, "devices: the tabs pass on how the load ended");
  eq(src("pages/listen.js").includes("const loaded = Promise.all([load(), loadRecent()]);") && src("pages/listen.js").includes("return Promise.all([loadPlaylists(), loadRadio(), loadLiveTv()]);"), true, "listen");
  eq(src("profile.js").includes("const done = load(path);"), true, "profile");
  eq(src("pages/settings.js").includes('profile(path, first("login", () => import("../login.js")))'), true, "account: the devices below it");
});

Deno.test("loads: with the device down, no page keeps a space or stays hidden or busy", async () => {
  const pages = [...new Set([...appHtml.matchAll(/data-path="([^"]+)"/g)].map((m) => m[1]))];
  let held = 0, busy = 0;
  for (const path of pages) {
    loadApp(doc, path);
    loc.pathname = path;
    const page = $(`[data-path="${path}"]`);
    for (const s of page.querySelectorAll("[data-loading]")) s.offsetWidth = 380; // shown: a list this household has
    initProblems(); // like pages/app.js: Help waits for this first load
    PAGES[path.split("/")[1]].show(path);
    held += page.querySelectorAll("[data-held]").length;
    busy += page.hasAttribute("aria-busy") ? 1 : 0;
    await settle();
    eq([page.querySelectorAll("[data-held]").map((s) => s.id), page.querySelectorAll("[data-loading]").map((s) => s.id), page.getAttribute("aria-busy")], [[], [], null], path);
  }
  // Pages whose part of the code is fetched first start a moment later.
  eq([held > 5, busy > 3], [true, true], "spaces were held, pages were busy");
});

Deno.test("room climate: a first visit loads it as soon as the devices are known", async () => {
  const { lists } = await mod("lists.js");
  const asked: string[] = [];
  answer = (url) => (asked.push(url), down());
  loadApp(doc, "/settings/screens");
  loc.pathname = "/settings/screens";
  const known = root.dataset.has!;
  root.removeAttribute("data-has");
  PAGES.settings.show("/settings/screens");
  await settle();
  const climate = () => asked.filter((url) => url === "/api/v1/climate/walls").length;
  eq(climate(), 0);
  root.dataset.has = known;
  lists.devices();
  await settle();
  eq(climate(), 1);
  answer = down;
});
