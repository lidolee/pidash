// Displays and desk switched off: nothing is asked, shown or offered, whatever the browser remembers.
import { Doc, loadApp } from "./dom.ts";
import { eq, FakeClock, flush, setGlobals, testsAfter } from "./fakes.ts";

const clock = new FakeClock();
const doc = new Doc();
doc.documentElement.dataset.off = "desk displays";
const store: Record<string, string> = { "pd-devices": "any desk devices displays" };
const loc = { pathname: "/home", hash: "" };
const gets: string[] = [];
const HUE = { desk: false, displays: false, hue: true, ikea: false, speaker: false, sunrise: false };
let on: Record<string, boolean> = HUE;
Date.now = () => clock.now;
setGlobals({
  document: doc,
  location: loc,
  innerWidth: 1280,
  innerHeight: 800,
  history: { replaceState: (_s: unknown, _t: string, u: string) => loc.pathname = u, pushState() {} },
  addEventListener() {},
  dispatchEvent() {},
  localStorage: { getItem: (k: string) => store[k] ?? null, setItem: (k: string, v: string) => store[k] = v },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  setInterval: clock.setInterval,
  clearInterval: clock.clear,
  fetch: (url: string) => {
    gets.push(url);
    return Promise.resolve(new Response(JSON.stringify(url === "/api/v1/devices" ? on : [])));
  },
});
const JS = "../../web/settings/js/";
loadApp(doc, "/devices");
const { loadDevices } = await import(JS + "devices-state.js");
const home = await import(JS + "pages/home.js");
const devicesPage = await import(JS + "pages/devices.js");
const manage = await import(JS + "devices.js");
const { addDevice, CHOICES } = await import(JS + "add-device.js");
home.init();
devicesPage.init();
const test = testsAfter(async () => {
  on = HUE;
  loadApp(doc, "/devices");
  await loadDevices();
});

test("off: pages without the parts, no request for them", async () => {
  const parts = "[data-desk],#desk-box,#displays-box,[data-need=desk],[data-need=displays]";
  for (const path of ["/home", "/devices"]) {
    loadApp(doc, path);
    loc.pathname = path;
    await loadDevices();
    (path === "/home" ? home : devicesPage).show();
    await flush();
    await clock.advance(30000);
    eq(doc.querySelectorAll(parts).length, 0, path);
  }
  eq(gets.some((u) => u.includes("/lights")), true, "the lights go on");
  eq(gets.filter((u) => /desk|displays/.test(u)), []);
});

test("off: an old address of the desk leads to a page that has something to show", async () => {
  loadApp(doc, "/devices");
  Object.assign(loc, { pathname: "/devices", hash: "#desk-box" });
  on = { ...on, hue: false };
  await loadDevices();
  devicesPage.show();
  eq(loc.pathname, "/settings/devices");
  loadApp(doc, "/settings/devices");
  manage.show();
  eq(/display/i.test(doc.querySelector("#devices")!.textContent), false, "no invitation to add one");
});

test("off: 'Add device' neither offers a display nor mentions the desk", () => {
  eq(CHOICES.map(([id]: [string]) => id), ["ikea", "hue", "sunrise"]);
  addDevice();
  eq([doc.querySelectorAll("[data-pick]").length, doc.querySelectorAll(".pl-modal .pl-modal__text").length], [3, 0]);
});

test("off: the state remembered while they were on does not count", () => {
  eq([store["pd-devices"], store["pd-devices desk displays"]], ["any desk devices displays", "any devices hue lights"]);
});
