// Optional devices (devices-state.js), the devices page, "Your devices" and the "Add device" dialog against
// the real app.html and a small made-up server.
import { Doc, loadApp } from "./dom.ts";
import { eq, FakeClock, flush, setGlobals, testsAfter } from "./fakes.ts";

const clock = new FakeClock();
const doc = new Doc();
const sent: [string, string, unknown][] = [];
let gets: string[] = [];
const store: Record<string, string> = {};
const listeners: Record<string, (() => void)[]> = {};
const loc = { pathname: "/home", hash: "" };
const NONE = { desk: false, displays: false, hue: false, ikea: false, speaker: false, sunrise: false };
// deno-lint-ignore no-explicit-any
let on: any = NONE, pair: any = {}, found: any[] = [], saved: any[] = [], refuse = "", answered: Promise<void> = Promise.resolve();
Date.now = () => clock.now;
setGlobals({
  document: doc,
  location: loc,
  innerWidth: 1280,
  innerHeight: 800,
  history: { replaceState: (_s: unknown, _t: string, u: string) => loc.pathname = u, pushState() {}, back() {} },
  addEventListener: (t: string, f: () => void) => (listeners[t] ??= []).push(f),
  dispatchEvent: (e: Event) => (listeners[e.type] ?? []).forEach((f) => f()),
  localStorage: { getItem: (k: string) => store[k] ?? null, setItem: (k: string, v: string) => store[k] = v },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  setInterval: clock.setInterval,
  clearInterval: clock.clear,
  fetch: (url: string, init: { method: string; body?: string }) => {
    const u = url.split("?")[0], m = init.method, body = init.body ? JSON.parse(init.body) : undefined;
    let out: unknown = [], status = 200;
    if (m === "GET") gets.push(u);
    else sent.push([m, u, body]);
    if (m !== "GET" && refuse) [status, out] = [503, { error: { message: refuse } }];
    else if (u === "/api/v1/devices") out = on;
    else if (u === "/api/v1/devices/pairing") out = pair;
    else if (u === "/api/v1/displays/search") out = found;
    else if (u === "/api/v1/displays") {
      if (m === "PUT") saved = body;
      out = saved;
    } else if (m === "DELETE") on = { ...on, [u.split("/").pop()!]: false };
    else if (u === "/api/v1/climate/walls") out = { rooms: [], walls: [] };
    else if (u === "/api/v1/devices/sunrise") on = { ...on, sunrise: true };
    return answered.then(() => new Response(JSON.stringify(out), { status }));
  },
});
loadApp(doc, "/devices");
const JS = "../../web/settings/js/";
const { loadDevices } = await import(JS + "devices-state.js");
const { initNav } = await import(JS + "nav.js");
const home = await import(JS + "pages/home.js");
const devicesPage = await import(JS + "pages/devices.js");
const manage = await import(JS + "devices.js");
await import(JS + "add-device.js"); // already loaded when the button fetches it
home.init();
devicesPage.init();
manage.init();

const $ = (s: string) => doc.querySelector(s)!;
const all = (s: string) => doc.querySelectorAll(s);
const title = () => $("#pl-modal-t")?.textContent;
const press = async (i: number) => ($(`[data-step="${i}"]`).click(), await flush());
const devices = async (x: object) => (on = { ...NONE, ...x }, await loadDevices(), await flush());
const CSS = await Deno.readTextFile(new URL("../../web/settings/settings.css", import.meta.url));

async function open(kind?: string) {
  loadApp(doc, "/settings/devices");
  loc.pathname = "/settings/devices";
  await devices(on);
  manage.show();
  await flush();
  sent.length = 0;
  $("[data-add-device]").click();
  await new Promise((r) => queueMicrotask(() => r(0)));
  for (let i = 0; i < 20 && !$(".pl-modal"); i++) await import(JS + "add-device.js"), await flush();
  if (kind) ($(`[data-pick="${kind}"]`).click(), await flush());
}

const test = testsAfter(async () => {
  doc.querySelector(".pl-modal")?.click();
  await clock.advance(3000); // whatever the last test left behind ends
  loadApp(doc, "/devices");
  doc.documentElement.removeAttribute("data-has");
  [on, pair, found, saved, refuse] = [NONE, {}, [], [], ""];
  gets = [];
  sent.length = 0;
});

test("devices: before the first answer nothing says 'No devices yet'", async () => {
  manage.show();
  devicesPage.show();
  await flush();
  eq([all("[data-add-device]").length, gets.some((u) => /lights/.test(u))], [0, false]);
  // The page opened before the answer: its sections wait for their lists, which load with the answer.
  eq($("#lamps-box").hasAttribute("data-loading"), true);
});

test("devices: with none there is no request and no message, only 'Add device'", async () => {
  await devices({});
  eq([doc.documentElement.dataset.has, store["pd-devices"]], ["", ""]);
  gets = [];
  home.show("/home");
  manage.show();
  await flush();
  await clock.advance(30000);
  eq(gets.filter((u) => /lights|desk|displays|climate\/walls|sunrise/.test(u)), [], "asks for nothing that does not exist");
  eq(all("#devices [data-add-device]").length, 1);
  eq(all("#devices [data-remove-device]").length, 0);
  eq(all(".fav__name").map((e) => e.textContent).includes("Sunrise TV"), false);
});

test("devices: each one adds only its own parts", async () => {
  const needs = new Set(all("[data-need]").map((e) => e.dataset.need));
  eq([...needs].sort(), ["any", "desk", "devices", "displays", "ikea", "lights", "sunrise"]);
  for (const n of needs) eq(CSS.includes(`html[data-has]:not([data-has~=${n}]) [data-need=${n}]`), true, "hidden by CSS: " + n);
  const has: [string, string, string[]][] = [
    ["ikea", "any devices ikea lights", ["ikea"]], ["hue", "any devices hue lights", ["hue"]], ["desk", "any desk devices", ["desk"]],
    ["sunrise", "any sunrise", ["sunrise"]], ["displays", "any devices displays", []], ["speaker", "speaker", []],
  ];
  for (const [one, want, rows] of has) {
    loadApp(doc, "/settings/devices");
    await devices({ [one]: true });
    manage.show();
    eq(doc.documentElement.dataset.has, want);
    eq(all("[data-remove-device]").map((b) => b.dataset.removeDevice), rows, one);
    // Under "Your devices" there is always at least one; displays are removed on the page of the devices.
    eq(all('#devices a[href="/devices#displays-box"]').length, one === "displays" ? 1 : 0, one);
  }
});

test("devices: the devices page without a device leads to where one is added", async () => {
  const shows: string[] = [];
  const at = async (path: string, x: object) => {
    await devices(x);
    loadApp(doc, path);
    loc.pathname = path;
    initNav((p: string) => (shows.push(p), p === "/devices" && devicesPage.show()));
    return loc.pathname;
  };
  eq(await at("/devices", { desk: true }), "/devices");
  eq(await at("/devices", { sunrise: true }), "/settings/devices", "Sunrise TV is under 'Player'");
  eq(shows.at(-1), "/settings/devices");
});

test("add device: search for IKEA, press the button, done", async () => {
  await devices({});
  pair = { hub: "ikea", state: "searching", error: null, left: null };
  await open("ikea");
  eq(sent, [["POST", "/api/v1/devices/ikea", {}]]);
  pair = { hub: "ikea", state: "press", error: null, left: 47 };
  await clock.advance(1000);
  eq([title(), $("#add-left").textContent], ["Press the button on the hub", "47 seconds left"]);
  pair.left = 46;
  await clock.advance(1000);
  eq($("#add-left").textContent, "46 seconds left");
  on = { ...NONE, ikea: true };
  pair = { hub: "ikea", state: "done", error: null, left: null, address: "192.0.2.9" };
  await clock.advance(1000);
  eq(title(), "IKEA DIRIGERA is connected");
  eq($(".pl-modal .st-hint").textContent.startsWith("Address: 192.0.2.9."), true);
  await press(1);
  eq([$(".pl-modal"), doc.documentElement.dataset.has], [null, "any devices ikea lights"]);
  eq(sent.length, 1, "nothing to cancel");
  gets = [];
  await clock.advance(3000);
  eq(gets.includes("/api/v1/devices/pairing"), false, "stops asking");
});

test("add device: closing cancels the pairing", async () => {
  await devices({});
  pair = { hub: "hue", state: "press", error: null, left: 60 };
  await open("hue");
  await clock.advance(1000);
  await press(0);
  eq($(".pl-modal"), null);
  eq(sent.at(-1)!.slice(0, 2), ["DELETE", "/api/v1/devices/pairing"]);
});

test("add device: every error has a sentence; the address only where it helps", async () => {
  for (const [error, says, address] of [
    ["button", "not pressed in time", 0], ["early", "before anyone pressed", 0], ["certificate", "Nothing was saved", 0], ["refused", "refused", 0],
    ["not_found", "No Hue bridge was found", 1], ["unreachable", "does not answer", 1],
  ] as const) {
    await devices({});
    pair = { hub: "hue", state: "failed", error, left: null };
    await open("hue");
    await clock.advance(1000);
    eq([title(), $(".pl-modal .pl-modal__text").textContent.includes(says)], ["That did not work", true], error);
    eq(all("#add-address").length, address, error);
    if (address) {
      $("#add-address").value = "192.0.2.7";
      await press(1);
      eq(sent.at(-1), ["POST", "/api/v1/devices/hue", { address: "192.0.2.7" }]);
    }
    $(".pl-modal").click();
  }
  // After an address typed by hand it stays in its field: to correct it, or to press the button this time.
  for (const [error, says] of [["button", "not pressed in time"], ["", "Enter an address from your home network"]]) {
    pair = { hub: "hue", state: "failed", error: "not_found", left: null };
    await open("hue");
    await clock.advance(1000);
    $("#add-address").value = "192.0.2.";
    pair.error = error;
    refuse = error ? "" : says;
    await press(1);
    await clock.advance(1000);
    eq($(".pl-modal .pl-modal__text").textContent.includes(says), true, error);
    eq($("#add-address").getAttribute("value"), "192.0.2.", error);
    $(".pl-modal").click();
  }
  refuse = "The lamp service is not running on this device";
  await open("hue");
  eq($(".pl-modal .pl-modal__text").textContent, refuse);
  $(".pl-modal").click();
  refuse = "";
});

test("add device: Sunrise TV only after the notice", async () => {
  await devices({});
  await open("sunrise");
  eq(sent, [], "picking it turns nothing on yet");
  await press(1);
  eq([sent[0][1], title(), doc.documentElement.dataset.has], ["/api/v1/devices/sunrise", "Sunrise TV is turned on", "any sunrise"]);
  $(".pl-modal").click();
});

test("add device: find a Samsung display, name it, add it to the list", async () => {
  await devices({});
  saved = [{ id: "d1", name: "Old", host: "192.0.2.30", port: 1515, display_id: 0, room: "Hall", status: { power: true } }];
  found = [{ host: "192.0.2.30", model: "QM55C", problem: null }, { host: "192.0.2.31", model: "QM43C", problem: null },
    { host: "192.0.2.32", model: null, problem: "secured" }];
  await open("display");
  eq(all("[data-host]").map((b) => b.disabled), [true, false, true], "already there, available, encrypted");
  eq($(".pl-modal").textContent.includes("Secured Protocol"), true);
  all("[data-host]")[1].click();
  await flush();
  $("#add-name").value = "Desk";
  $("#add-room").value = "Office";
  await press(1);
  eq(sent.at(-1), ["PUT", "/api/v1/displays", [
    { id: "d1", name: "Old", host: "192.0.2.30", port: 1515, display_id: 0, room: "Hall" },
    { id: "d2", name: "Desk", room: "Office", host: "192.0.2.31" },
  ]]);
  eq(title(), "Desk is connected");
  $(".pl-modal").click();
});

test("add device: display by address; what does not work is explained", async () => {
  saved = [];
  found = [];
  await open("display");
  $("#add-address").value = "192.0.2.32";
  found = [{ host: "192.0.2.32", model: null, problem: "secured" }];
  await press(1);
  eq(sent.at(-1), ["POST", "/api/v1/displays/search", { host: "192.0.2.32" }]);
  eq($(".pl-modal .pl-modal__text").textContent.includes("only accepts encrypted"), true);
  $("#add-address").value = "192.0.2.32";
  found = [{ host: "192.0.2.32", model: "QM43C", problem: null }];
  await press(1);
  eq([title(), $("#add-name").getAttribute("value")], ["Name the display", "QM43C"]);
  $(".pl-modal").click();
});

test("add device: while a device is being added the dialog stays, and then says what went wrong", async () => {
  await devices({});
  saved = [];
  found = [{ host: "192.0.2.31", model: "QM43C", problem: null }];
  for (const kind of ["sunrise", "display"]) {
    await open(kind);
    if (kind === "display") $("[data-host]").click();
    let arrive = () => {};
    answered = new Promise((r) => arrive = r);
    refuse = "disk full";
    await press(1);
    doc.body.fire("keydown", { key: "Escape" });
    $(".pl-modal").click();
    eq([!!$(".pl-modal"), all(".pl-modal__actions .btn").map((b) => b.disabled)], [true, [true, true]], kind);
    arrive();
    await flush();
    eq([$(".pl-modal__err").textContent, all(".pl-modal__actions .btn").map((b) => b.disabled)], ["disk full", [false, false]], kind);
    refuse = "";
    doc.body.fire("keydown", { key: "Escape" });
    eq($(".pl-modal"), null, "now it closes: " + kind);
  }
});

test("remove: asks first, then the device disappears", async () => {
  await devices({ hue: true });
  loadApp(doc, "/settings/devices");
  manage.show();
  sent.length = 0;
  $('[data-remove-device="hue"]').focus();
  $('[data-remove-device="hue"]').click();
  eq(sent, []);
  $(".pl-modal__ok").click();
  await flush();
  await flush();
  eq([sent[0].slice(0, 2), doc.documentElement.dataset.has], [["DELETE", "/api/v1/devices/hue"], ""]);
  eq(all("[data-remove-device]").length, 0);
  eq(doc.activeElement?.id, "page-title", "the button is gone, the focus stays on the page");
});
