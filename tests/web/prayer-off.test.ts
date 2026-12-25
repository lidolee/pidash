// Without prayer times: the settings keep the place and its time zone, the wizard skips the sound
// check, the wall shows the clock of the place, and nothing asks for times.
import { Doc, loadApp } from "./dom.ts";
import { pageHtml } from "./texts.ts";
import { eq, FakeClock, flush, loadSteps, setGlobals, settle as rest, testsAfter } from "./fakes.ts";

const doc = new Doc(), clock = new FakeClock();
doc.documentElement.dataset.off = "prayer";
const asked: string[] = [], sent: [string, Record<string, unknown>][] = [], went: string[] = [];
const here = { pathname: "/settings/prayer", host: "pidash.local", origin: "http://pidash.local", hash: "", search: "", replace: (to: string) => went.push(to) };
const steps = ["place", "calendar", "screens", "devices", "ready"];
const bern = { name: "Bern", region: "Canton of Bern, Switzerland", latitude: 46.948, longitude: 7.447, timezone: "Europe/Zurich" };
const oslo = { place: "Oslo", latitude: 59.9, longitude: 10.7, timezone: "Europe/Oslo", madhab: "hanafi", enable_fajr: true };
let settings: Record<string, unknown> = oslo, step = "place";
Date.now = () => clock.now;
setGlobals({
  document: doc,
  location: here,
  window: { addEventListener() {}, dispatchEvent: () => true },
  history: { state: null, pushState() {}, replaceState() {} },
  sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
  localStorage: { getItem: () => null, setItem() {} },
  innerWidth: 1280,
  innerHeight: 800,
  addEventListener() {},
  scrollTo() {},
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  setInterval: clock.setInterval,
  clearInterval: clock.clear,
  fetch: (url: string, init: { method?: string; body?: string } = {}) => {
    const path = url.split("?")[0], body = init.body && JSON.parse(init.body);
    asked.push(url);
    if (body) sent.push([path, body]);
    if (body && path === "/api/settings") settings = { ...settings, ...body };
    if (body?.step) step = body.step;
    const out = path === "/api/settings" ? settings
      : path === "/api/v1/start" ? { step, steps, paused: false, have: { place: true } }
      : path === "/api/v1/geocode" ? [bern]
      : path === "/api/time" ? { t: Date.parse("2026-12-24T12:05:00Z"), timezone: "Asia/Jakarta" }
      : { google: false, connections: [], clients: [], waiting: 0 };
    return Promise.resolve(new Response(JSON.stringify(out)));
  },
});
const JS = "../../web/settings/js/";
const $ = (id: string) => doc.getElementById(id);
/** Including the longest wait of a step for its data (ENTER_MS in start.js). */
const settle = async () => { await flush(); await clock.advance(1500); await rest(); };
const ofPrayer = () => asked.filter((url) => /today|\/test\/|start\/(times|methods|sound)|api\/stop/.test(url));

const test = testsAfter(() => {
  settings = oslo;
  step = "place";
  asked.length = sent.length = went.length = 0;
});

test("settings: place and time zone are left, and saving keeps everything else", async () => {
  loadApp(doc, "/settings/prayer");
  eq([$("page-title")!.textContent, $("events"), $("madhab"), $("fajr_angle"), $("next-prayer")], ["Location", null, null, null, null]);
  const { init: initSettingsForm, loadSettings } = await import(JS + "settings-form.js");
  initSettingsForm();
  await loadSettings();
  await (await import(JS + "prayers.js")).loadPrayerTimes();
  eq([$("place-now")!.textContent, $("timezone")!.value], ["Oslo", "Europe/Oslo"]);
  $("timezone")!.value = "Europe/Zurich";
  $("timezone")!.fire("change");
  await settle();
  eq(sent, [["/api/settings", { timezone: "Europe/Zurich" }]]);
  await (await import(JS + "menu-state.js")).loadMenu();
  eq($("menu-prayer")!.textContent, "Oslo", "no number of calls");
  const home = await import(JS + "home.js");
  home.paintPrayer();
  await home.loadPrayer();
  await clock.advance(4000);   // "Saved" disappears
  eq(ofPrayer(), []);
});

test("wizard: the place alone, no sound check, no next call", async () => {
  const html = pageHtml("start.html", "en", "prayer");
  doc.body.innerHTML = html.slice(html.indexOf("<main"), html.lastIndexOf("</main>") + 7);
  here.pathname = "/start";
  settings = { ...settings, place: "", latitude: 0, longitude: 0 };
  await loadSteps();
  await import("../../web/pages/start/start.js");
  await settle();
  eq([$("step-place")!.hidden, $("step-sound"), $("today"), $("place-ok")!.hidden], [false, null, null, true]);
  $("town")!.value = "bern";
  $("town")!.fire("input");
  await settle();
  $("town-hits")!.querySelectorAll("[data-place]")[0].click();
  await settle();
  eq([$("place-ok")!.hidden, $("place-ok")!.textContent], [false, "Continue"]);
  $("place-ok")!.click();
  await settle();
  const saved = sent.find(([path]) => path === "/api/settings")![1];
  eq([Object.keys(saved), saved.place, saved.timezone], [["latitude", "longitude", "timezone", "place"], "Bern, Canton of Bern, Switzerland", "Europe/Zurich"]);
  eq([step, $("step-calendar")!.hidden], ["calendar", false], "past the sound check");
  for (const p of ["screens", "devices", "ready"]){
    doc.querySelectorAll(`#step-${step} [data-next]`).at(-1)!.click();
    await settle();
    eq([step, $("step-" + p)!.hidden], [p, false]);
  }
  eq(doc.querySelectorAll("#ready-list [data-go]").map((e) => e.dataset.go), ["place", "calendar", "screens", "devices"]);
  eq([$("next"), doc.querySelector("#ready-list .start__what")!.textContent.startsWith("Town and"), went, ofPrayer()], [null, false, [], []]);
});

test("wall: the clock follows the configured place; no table, no heading of the times", async () => {
  const html = pageHtml("index.html", "en", "prayer");
  doc.body.innerHTML = html.slice(html.indexOf("<main"), html.lastIndexOf("</main>") + 7);
  eq([doc.querySelectorAll(".p-row").length, $("p-table"), $("prayers")!.childNodes.join("").trim()], [0, null, ""]);
  eq([html.includes("<title>PiDash</title>"), doc.querySelector("h1")!.textContent], [true, "Clock and appointments"]);
  const { loadZone, syncClock } = await import("../../web/pages/dashboard/clock.js");
  const { tick } = await import("../../web/pages/dashboard/prayers.js");
  await syncClock(1);
  await loadZone();
  await settle();
  tick();
  eq($("clock")!.textContent, "19:05");
  eq(ofPrayer(), []);
});

test("devices: the empty page does not mention prayer times", async () => {
  loadApp(doc, "/settings/devices");
  doc.documentElement.dataset.has = "";
  (await import(JS + "devices.js")).show();
  eq(doc.querySelector("#devices .pd-empty__text")!.textContent, "Music and radio work without any. Add lamps, sensors or displays whenever you like.");
});
