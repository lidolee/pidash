// Setup assistant (/start): every step, Back and Later, closing and resuming at the server's
// step, the way back from Google, and the texts complete.
import { catalogue, pageHtml } from "./texts.ts";
import { Doc } from "./dom.ts";
import { eq, flush, loadSteps, setGlobals, settle, testsAfter } from "./fakes.ts";

const doc = new Doc();
const went: string[] = [];
const sent: [string, unknown][] = [];
const asked: string[] = [];
const nav = { language: "en-GB" };
const ALL = ["place", "sound", "calendar", "screens", "devices", "ready"];
const STEPS = ["keys", ...ALL];
const tab = new Map<string, string>();
const cleaned: string[] = [];
const popped: ((e: unknown) => void)[] = [];
/** The browser's history of this page: the last entry is the one shown. */
const entries: unknown[] = [], opened: (string | undefined)[] = [];
function back() {
  entries.pop();
  popped.at(-1)!({ state: entries.at(-1) });
}
const due: [() => void, number][] = [];
// deno-lint-ignore no-explicit-any
let server: Record<string, any> = {};
/** Paths that answer 503. */
const broken = new Set<string>();
/** Paths the server refuses (409) with this message. */
const refused = new Map<string, string>();
/** Paths whose answer waits until the test calls the function here. */
const held = new Map<string, () => void>();
let sound: unknown, today: unknown, hits: unknown[], times: Record<string, unknown>;
const own = { calculation: "", fajr_angle: 16.2, isha_angle: 16.2, madhab: "shafi", adj_fajr: 0, adj_sunrise: -1, adj_dhuhr: 3, adj_asr: 3, adj_maghrib: 2, adj_isha: 0 };
const methods = [
  { key: "pidash", fajr_angle: 16.2, isha_angle: 16.2, isha_minutes: 0, corrections: [0, -1, 3, 3, 2, 0] },
  { key: "mwl", fajr_angle: 18, isha_angle: 17, isha_minutes: 0, corrections: [0, 0, 0, 0, 0, 0] },
  { key: "indonesia", fajr_angle: 20, isha_angle: 18, isha_minutes: 0, corrections: [0, 0, 0, 0, 0, 0] },
];
const jakarta = { country_code: "ID", latitude: -6.2, longitude: 106.8, name: "Jakarta", region: "Jakarta, Indonesia", timezone: "Asia/Jakarta" };

setGlobals({
  document: doc,
  sessionStorage: { getItem: (k: string) => tab.get(k) ?? null, setItem: (k: string, v: string) => tab.set(k, v), removeItem: (k: string) => tab.delete(k) },
  location: { pathname: "/start", host: "pidash.local", origin: "http://pidash.local", hash: "", search: "", assign: (u: string) => went.push(u), replace: (u: string) => went.push(u) },
  navigator: nav,
  window: { addEventListener() {}, dispatchEvent: () => true },
  history: {
    get state() {
      return entries.at(-1) ?? null;
    },
    pushState: (state: unknown, _t: string, url?: string) => (entries.push(state), opened.push(url)),
    replaceState: (state: unknown, _t: string, url: string) => (entries.splice(-1, 1, state), cleaned.push(url)),
    back,
  },
  addEventListener: (type: string, fn: (e: unknown) => void) => type === "popstate" && popped.push(fn),
  scrollTo: () => {},
  setTimeout: (fn: () => void, ms: number) => (due.push([fn, ms]), 0),
  clearTimeout: () => {},
  setInterval: () => 0,
  fetch: (url: string, init: { method: string; body?: string }) => {
    const body = init.body && JSON.parse(init.body);
    const path = url.split("?")[0];
    if (init.method !== "GET") sent.push([path, body]);
    else asked.push(url);
    let out: unknown = {};
    if (path === "/api/v1/start/again") Object.assign(server, { step: "place", steps: ALL });
    if (path === "/api/v1/start" && body) Object.assign(server, { step: body.step, paused: !!body.paused });
    if (["/api/v1/start", "/api/v1/start/again"].includes(path)) {
      out = { step: server.step, steps: server.steps, paused: !!server.paused, have: server.have };
    }
    if (path === "/api/v1/profile/connections") out = { google: server.google, outlook: true, connections: server.connections };
    if (path === "/api/v1/profile/outlook") out = null;
    if (path === "/api/v1/devices") out = server.devices;
    if (path === "/api/v1/login/clients") out = { clients: server.clients };
    if (path === "/api/v1/login/screens") {
      if (body) server.clients.push({ id: 9, kind: "screen", name: body.name });
      out = { waiting: server.waiting };
    }
    if (path.startsWith("/api/v1/login/clients/")) server.clients = server.clients.filter((c: { id: number }) => !path.endsWith("/" + c.id));
    if (path === "/api/v1/start/methods") out = methods;
    if (path === "/api/v1/start/times") out = times;
    if (path === "/api/v1/start/locate") out = { url: server.relay ?? null };
    if (path === "/api/v1/start/sound") out = sound;
    if (path === "/api/v1/geocode") out = hits;
    if (path === "/api/today") out = today;
    if (path === "/api/settings") {
      if (body) Object.assign(server.settings, body);
      out = server.settings;
    }
    const answer = () => refused.has(path) ? new Response(JSON.stringify({ error: { message: refused.get(path) } }), { status: 409 }) : broken.has(path) ? new Response(JSON.stringify({ error: { message: "Out of order" } }), { status: 503 }) : new Response(JSON.stringify(out));
    if (held.has(path)) return new Promise((done) => held.set(path, () => done(answer())));
    return Promise.resolve(answer());
  },
});
const zone = (timeZone: string) => {
  const real = Intl.DateTimeFormat;
  // deno-lint-ignore no-explicit-any
  (Intl as any).DateTimeFormat = function (l?: string, o?: Intl.DateTimeFormatOptions) {
    return new real(l, { timeZone, ...o });
  };
  return () => {
    Intl.DateTimeFormat = real;
  };
};
const $ = (id: string) => doc.getElementById(id)!;
const STATIC = new URL("../../web/", import.meta.url);
const html = pageHtml("start.html");
const EN = catalogue("en");
const { useTexts } = await import("../../web/settings/js/i18n.js");
await loadSteps();
let page = 0;
async function open(step: string, search = "", more: Record<string, unknown> = {}, hash = "") {
  doc.body.innerHTML = html.slice(html.indexOf("<main"), html.indexOf("</main>") + 7);
  broken.clear();
  refused.clear();
  broken.add("/api/v1/volume");
  held.clear();
  entries.splice(0, entries.length, null);
  went.length = sent.length = asked.length = popped.length = due.length = cleaned.length = 0;
  server = { step, steps: ALL, have: {}, google: false, connections: [], devices: {}, clients: [], waiting: 0, ...more, settings: { volume_percent: 80, ...own, high_latitude: true, latitude: 0, longitude: 0, ...(more.settings as object) } };
  Object.assign(globalThis.location, { search, hash });
  await import("../../web/pages/start/start.js?" + ++page);
  await settle();
}
const visible = () => STEPS.filter((s) => !$("step-" + s).hidden);
const click = async (id: string) => {
  $(id).click();
  await settle();
};

const speak = (lang: string) => (Object.assign(globalThis, { pidashText: catalogue(lang) }), useTexts());
const test = testsAfter(() => {
  speak("en");
  nav.language = "en-GB";
  hits = [{ ...jakarta, region: "Texas, United States", timezone: "America/Chicago" }, jakarta];
  times = { key: "pidash", isha_minutes: 0, settings: own, times: ["04:14", "11:55", "15:22", "18:10", "19:25"], high: null, missing: null };
  sound = { speakers: ["Kitchen"], causes: [] };
  today = { server_epoch: 0, next: { label: "Dhuhr", time: "11:55", epoch: 11160 } };
});

await open("done"); // some modules keep the texts of the first page: English, whichever test is first

const type = async (text: string) => {
  $("town").value = text;
  $("town").fire("input");
  for (const [fn, ms] of due.splice(0)) if (ms === 400) fn();
  await settle();
};
const pick = async (i: number) => {
  $("town-hits").querySelectorAll("[data-place]")[i].click();
  await settle();
};

test("place: nothing suggested; no times without a place; only saved once confirmed", async () => {
  const back = zone("Asia/Jakarta");
  await open("place");
  back();
  eq(visible(), ["place"]);
  eq([$("town").value, asked.some((u) => u.includes("geocode")), $("today").hidden, $("place-ok").hidden], ["", false, true, true], "empty despite the time zone");
  eq([$("without").hidden, $("without").textContent, $("locate").hidden], [false, EN.start.town.without, true]);
  await type("jakarta");
  eq($("town-hits").querySelectorAll(".muted").map((e) => e.textContent), ["Texas, United States", "Jakarta, Indonesia"], "country and region");
  await pick(1);
  eq([$("town").value, $("town-hint").textContent], ["Jakarta, Jakarta, Indonesia", "Time zone Asia/Jakarta"]);
  eq([$("today-title").textContent, $("calc-name").textContent, $("compare").textContent], ["Today in Jakarta", "PiDash", "Compare with your mosque."]);
  eq([$("calc-form").hidden, $("place-at").closest("#calc-form") === $("calc-form"), $("place-at").textContent], [true, true, "Coordinates: -6.2, 106.8"], "numbers only behind Change");
  eq(new URL(asked.at(-1)!, "http://x").searchParams.get("calculation"), "", "not by country");
  eq([$("without").hidden, $("place-ok").textContent, sent], [true, "These times are right", []], "nothing saved yet");
  await click("place-ok");
  const { volume_percent, place, latitude, longitude, timezone, high_latitude, ...rest } = server.settings;
  eq([volume_percent, place, latitude, longitude, timezone, high_latitude], [80, "Jakarta, Jakarta, Indonesia", -6.2, 106.8, "Asia/Jakarta", true]);
  eq(rest, own, "PiDash's own calculation");
  eq([server.step, visible()], ["sound", ["sound"]]);
});

test("place: coordinates; another calculation only on request, with its own minutes", async () => {
  const saved = { hits, times };
  hits = [{ country_code: "", latitude: 47.377, longitude: 8.542, name: "47.377, 8.542", region: "", timezone: "Europe/Zurich" }];
  await open("place");
  await type("47,377 8,542");
  eq($("town-hits").querySelectorAll(".muted").map((e) => e.textContent), ["Europe/Zurich"]);
  await pick(0);
  eq([$("today-title").textContent, $("town").value], ["Today at this place", "47.377, 8.542"]);
  const indonesia = { ...own, calculation: "indonesia", fajr_angle: 20, isha_angle: 18, adj_sunrise: 0, adj_dhuhr: 0, adj_asr: 0, adj_maghrib: 0 };
  times = { ...times, key: "indonesia", settings: indonesia };
  $("method").value = "indonesia";
  $("method").fire("change");
  await settle();
  eq([asked.at(-1)!.includes("calculation=indonesia"), $("calc-name").textContent], [true, "Indonesia, Ministry of Religious Affairs"]);
  await click("place-ok");
  eq([server.settings.calculation, server.settings.adj_dhuhr, server.settings.place], ["indonesia", 0, "47.377, 8.542"]);
  ({ hits, times } = saved);
});

test("place: already chosen: shows it and changes nothing", async () => {
  await open("place", "", { settings: { place: "Sampletown, Switzerland", latitude: 47.4, longitude: 8.5, timezone: "Europe/Zurich", high_latitude: false } });
  eq([$("town").value, $("today-title").textContent, $("place-ok").hidden, $("high").checked], ["Sampletown, Switzerland", "Today in Sampletown", false, false]);
  await click("place-ok");
  eq([sent.map((x) => x[0]), server.step], [["/api/v1/start"], "sound"], "nothing saved");
});

test("place: says that it is searching until the answer arrives", async () => {
  await open("place");
  held.set("/api/v1/geocode", () => {});
  await type("jakarta");
  eq([$("town-hits").hidden, $("town-hits").textContent], [false, "Searching …"]);
  held.get("/api/v1/geocode")!();
  await settle();
  eq($("town-hits").querySelectorAll("[data-place]").length, 2);
});

test("location: button only if the page supports it; back with a state token, once, with confirmation", async () => {
  const saved = hits;
  hits = [{ country_code: "", latitude: 47.377, longitude: 8.542, name: "47.377, 8.542", region: "", timezone: "Europe/Zurich" }];
  const relay = "https://relay.example/";
  await open("place", "", { relay });
  eq($("locate").hidden, false);
  await click("locate");
  const to = new URL(went[0]), state = new URLSearchParams(to.hash.slice(1)).get("state")!;
  eq([to.origin + to.pathname + to.search, /^[0-9a-f]{32}~pidash\.local$/.test(state)], [relay, true], "everything after #");
  const hash = "#" + new URLSearchParams({ place: "47.377,8.542", state });

  await open("place", "", { relay }, "#" + new URLSearchParams({ place: "1.000,1.000", state: "0".repeat(32) + "~pidash.local" }));
  eq([$("town").value, cleaned[0], $("today").hidden], ["", "/start", true], "ATTACK: forged place");
  await open("place", "", { relay }, hash);
  eq([$("town").value, cleaned[0], $("locate").hidden, sent], ["47.377, 8.542", "/start", true, []], "our own is still valid; nothing is saved");
  await open("place", "", { relay }, hash);
  eq([$("town").value, $("today").hidden], ["", true], "only once");

  for (const bad of ["none", "47.377,8.542<img>", "1e3,5"]) {
    await open("place", "", { relay });
    await click("locate");
    const mine = new URLSearchParams(new URL(went[0]).hash.slice(1)).get("state")!;
    await open("place", "", { relay }, "#" + new URLSearchParams({ place: bad, state: mine }));
    eq([$("town").value, $("town-hint").textContent, $("err").textContent], ["", EN.start.town.lost, ""], bad);
  }
  hits = saved;
});

test("place: without a sunrise the reason and the rule are shown", async () => {
  const saved = { hits, times };
  hits = [{ ...jakarta, name: "Oslo", region: "Oslo, Norway", timezone: "Europe/Oslo" }];
  times = { ...times, high: "sun", missing: "rise" };
  await open("place");
  await type("oslo");
  await pick(0);
  eq([$("high-row").hidden, $("no-sun").textContent.startsWith("The sun does not rise in Oslo today")], [false, true]);
  times = { ...times, times: null };
  $("high").checked = false;
  $("high").fire("change");
  await settle();
  eq([asked.at(-1)!.includes("high_latitude=false"), $("place-ok").textContent], [true, "Continue without prayer times"]);
  ({ hits, times } = saved);
});

test("skip: without a place only the time zone is set; a reload resumes at the step", async () => {
  const back = zone("UTC");
  await open("place");
  await click("place-skip");
  back();
  eq([server.settings.latitude, server.settings.timezone, server.step], [0, "UTC", "sound"]);
  await open("sound");
  eq(visible(), ["sound"]);
  await open("done");
  eq([visible(), went], [[], ["/home"]], "existing device: no step");
});

test("sound: the test plays and stops, 'No sound' names the cause or the speaker", async () => {
  await open("sound");
  eq([$("speaker").textContent, $("vol-row").hidden], ["Kitchen", true], "no slider without a volume");
  await click("play");
  eq([sent.at(-1)![0], $("play").getAttribute("aria-label")], ["/api/test/dhuhr", "Stop the call to prayer"]);
  await click("silent");
  eq($("help").textContent.includes("it sends the sound to Kitchen"), true);
  sound = { speakers: [], causes: ["no_speaker"] };
  await click("silent");
  eq([$("help").textContent.startsWith("No speaker is connected."), $("speaker").textContent], [true, "None connected"]);
  sound = { speakers: ["Kitchen"], causes: ["clock"] };
  await click("play");   // stops the first one
  sent.length = 0;
  await click("play");
  eq([sent.map((s) => s[0]), $("play").getAttribute("aria-label")], [["/api/test/dhuhr", "/api/stop"], "Play the call to prayer"], "it cannot play, so it does not look as if it did");
  eq($("help").textContent.startsWith("PiDash does not know the right time yet"), true);
  sound = { speakers: ["Kitchen"], causes: [] };
  await click("play");
  await click("heard");
  eq([sent.map((s) => s[0]).at(-2), visible()], ["/api/stop", ["calendar"]]);
  eq(sent.at(-1), ["/api/v1/start", { step: "calendar", heard: true }]);
});

const end = (step: string) => [...$("step-" + step).querySelectorAll(".start__end [data-next]")].filter((b) => !b.hidden);
const cal = (id: string, name: string) => ({ id, name, color: "#4a90d9", primary: false, selected: true });
const account = { id: "g", kind: "account", provider: "google", name: "sam@example.com", last_sync: null as number | null, problem: null, calendars: [] as unknown[] };

test("calendar: signing in to Google only if configured; the way back shows a check mark and the calendars", async () => {
  await open("calendar");
  eq([$("google-demo").hidden, !!$("con-add-apple"), end("calendar")[0].textContent], [true, true, "Later"], "without the sign-in at Google");
  $("con-add-google").click();
  eq([went, doc.querySelector(".pl-modal__steps")!.textContent.includes("Secret address")], [[], true], "Google leads to the steps for a link");
  eq(doc.querySelectorAll(".pl-modal__steps li").at(-1)!.textContent.includes("(pidash.local/settings/calendars)"), true, "and says where to paste it on the computer");
  doc.querySelector(".pl-modal__cancel")!.click();
  await open("calendar", "", { google: true });
  eq([$("google-demo").hidden, $("profile-connections").querySelectorAll("li").length, end("calendar")[0].textContent], [false, 4, "Later"]);
  $("con-add-google").click();
  eq([went, $("con-add-google").textContent, $("con-add-google").getAttribute("aria-busy")], [["/login/google/calendar"], "Opening Google …", "true"]);

  await open("calendar", "?calendar=connected", { google: true, connections: [account] });
  const box = $("profile-connections");
  eq([box.querySelectorAll(".wz-ok").length, box.querySelectorAll(".wz-coming").length, $("google-demo").hidden], [1, 1, true], "still loading");
  eq(end("calendar")[0].textContent, "Continue");
  server.connections = [{ ...account, last_sync: 1797989400, calendars: [cal("a", "Family"), cal("b", "Sport")] }];
  for (const [fn] of due.splice(0)) fn();
  await settle();
  eq([box.querySelectorAll(".wz-coming").length, box.querySelectorAll(".con .trk").length], [0, 2]);
  end("calendar")[0].click();
  await settle();
  eq(visible(), ["screens"]);
});

test("sound: a refused test shows the help for a clock that is not set, otherwise the reason", async () => {
  await open("sound");
  refused.set("/api/test/dhuhr", "Not now");
  sound = { speakers: ["Kitchen"], causes: ["muted", "clock"] };
  sent.length = 0;
  await click("play");
  eq([$("err").textContent, $("play").getAttribute("aria-label")], ["", "Play the call to prayer"], "nothing looks as if it played");
  eq([$("help").textContent.includes("PiDash does not know the right time yet"), sent.map((s) => s[0])], [true, ["/api/test/dhuhr"]], "nothing to stop");
  // Refused for another reason: that reason, and no help that names something else.
  sound = { speakers: ["Kitchen"], causes: ["muted"] };
  await click("play");
  eq([$("err").textContent, $("help").textContent, $("play").getAttribute("aria-label")], ["Not now", "", "Play the call to prayer"]);
  // The causes cannot be asked: the reason of the refusal stays.
  sound = { speakers: ["Kitchen"], causes: ["clock"] };
  broken.add("/api/v1/start/sound");
  await click("play");
  eq([$("err").textContent, $("help").textContent], ["Not now", ""]);
  broken.delete("/api/v1/start/sound");
  // Not a refusal but a failure: never taken for a clock that is not set.
  refused.clear();
  broken.add("/api/test/dhuhr");
  await click("play");
  eq([$("err").textContent, $("help").textContent], ["Out of order", ""]);
});

test("calendar: after a failed request the next attempt opens the step", async () => {
  await open("sound");
  broken.add("/api/v1/profile/connections");
  await click("heard");
  eq([visible(), $("err").textContent], [["sound"], "Out of order"]);
  broken.delete("/api/v1/profile/connections");
  await click("heard");
  eq([visible(), $("err").textContent, !!$("con-add-apple")], [["calendar"], "", true]);
});

test("calendar: a request that fails after the step has appeared is reported there", async () => {
  await open("sound");
  const path = "/api/v1/profile/connections";
  held.set(path, () => {});
  await click("heard");
  for (const [fn, ms] of due.splice(0)) if (ms === 1500) fn();
  await settle();
  eq([visible(), $("err").textContent], [["calendar"], ""], "does not wait for ever");
  broken.add(path);
  held.get(path)!();
  await settle();
  eq($("err").textContent, "Out of order");
});

test("errors while a step loads stay on it: overview without an answer, place without its times", async () => {
  await open("devices");
  broken.add("/api/today");
  end("devices")[0].click();
  await settle();
  eq([visible(), $("err").textContent], [["ready"], "Out of order"]);
  await open("sound", "", { settings: { place: "Sampletown", latitude: 47.4, longitude: 8.5, timezone: "Europe/Zurich" } });
  broken.add("/api/v1/start/times");
  await click("back");
  eq([visible(), $("err").textContent], [["place"], "Out of order"]);
});

const sampletown = { settings: { place: "Sampletown", latitude: 47.4, longitude: 8.5, timezone: "Europe/Zurich" } };
const methodKeys = () => $("method").querySelectorAll("option").map((o) => o.getAttribute("value"));

test("place: missing calculation methods are reported although the times load, and come with the next opening", async () => {
  await open("sound", "", sampletown);
  broken.add("/api/v1/start/methods");
  await click("back");
  eq([visible(), $("today").hidden, $("err").textContent, methodKeys()], [["place"], false, "Out of order", []]);
  broken.delete("/api/v1/start/methods");
  await click("place-ok");
  times = { ...times, key: "mwl" };
  await click("back");
  eq([$("err").textContent, methodKeys(), $("method").value], ["", methods.map((m) => m.key), "pidash"], "the method of the times on the page");
});

test("place: missing calculation methods also come with the next place", async () => {
  await open("sound");
  broken.add("/api/v1/start/methods");
  await click("back");
  eq($("err").textContent, "Out of order");
  broken.delete("/api/v1/start/methods");
  await type("jakarta");
  await pick(1);
  eq([$("err").textContent, methodKeys(), $("method").value], ["", methods.map((m) => m.key), "pidash"]);
});

test("place: times that failed are loaded again on the next opening, with the calculation asked for", async () => {
  const path = "/api/v1/start/times";
  await open("sound", "", sampletown);
  broken.add(path);
  await click("back");
  eq([$("today").hidden, $("place-ok").hidden, $("err").textContent], [true, true, "Out of order"]);
  await click("place-skip");
  broken.delete(path);
  await click("back");
  eq([$("today").hidden, $("place-ok").hidden, $("place-ok").disabled, $("err").textContent], [false, false, false, ""]);

  broken.add(path);
  $("method").value = "mwl";
  $("method").fire("change");
  await settle();
  eq([$("place-ok").disabled, $("err").textContent], [true, "Out of order"]);
  await click("place-skip");
  broken.delete(path);
  await click("back");
  eq([asked.findLast((u) => u.startsWith(path))!.includes("calculation=mwl"), $("place-ok").disabled], [true, false]);
});

test("screen: names the address, notices a waiting screen and pairs it", async () => {
  await open("screens");
  eq([$("screen-url").textContent, $("screen-wait-text").textContent, end("screens")[0].textContent], ["http://pidash.local", EN.start.screens.waiting, "Later"]);
  server.waiting = 1;
  for (const [fn] of due.splice(0)) fn();
  await settle();
  eq([$("screen-wait").classList.contains("is-found"), $("screen-wait-text").textContent], [true, EN.start.screens.found.one]);
  $("screen-code").value = "123 456";
  $("screen-name").value = "Kitchen";
  server.waiting = 0;
  $("screen-form").fire("submit");
  await settle();
  eq(sent.at(-1), ["/api/v1/login/screens", { code: "123456", name: "Kitchen" }]);
  eq([$("screens-paired").hidden, $("screens-paired").textContent.includes("Kitchen"), end("screens")[0].textContent], [false, true, "Continue"]);
});

test("screen: with the device's own screen already paired, the step is about another one", async () => {
  const shown = () => [$("screens-title").textContent, $("screens-lead").hidden, $("screens-another").hidden, $("screen-pair").textContent];
  await open("screens");
  eq(shown(), [EN.start.screens.title, false, true, EN.prof.pairScreen]);
  await open("screens", "", { clients: [{ id: 2, kind: "screen", name: "Screen on the device" }] });
  eq(shown(), [EN.start.screens.titleMore, true, false, EN.start.screens.more]);
  eq(end("screens")[0].textContent, "Continue", "nothing more is needed");
});

test("ready: shows what is set up; a row leads there and then back to the overview", async () => {
  await open("ready", "", { have: { place: true, sound: true }, devices: { hue: true } });
  eq($("next").textContent, "Next call to prayer11:55Dhuhr · in 3 h 6 min");
  const rows = () => $("ready-list").querySelectorAll("small").map((e) => e.textContent);
  eq(rows(), [EN.start.ready.done, EN.start.ready.done, ...Array(3).fill(EN.start.ready.later)]);
  eq([$("close").hidden, $("step-now").textContent], [true, "Step 7 of 7"]);
  doc.querySelector('[data-go="devices"]')!.click();
  await settle();
  eq([visible(), $("steps").hidden, $("device-list").querySelectorAll("[disabled]").length], [["devices"], true, 1]);
  end("devices")[0].click();
  await settle();
  eq(visible(), ["ready"]);
  await click("finish");
  eq([server.step, went], ["done", ["/home"]]);
});

test("existing device: only what is missing; old keys first, for the owner to decide", async () => {
  await open("keys", "", { steps: ["keys", "calendar", "ready"], clients: [{ id: 4, kind: "key", name: "Stream Deck", undecided: true, created: 1, last_used: 1 }] });
  eq([visible(), $("step-now").textContent, $("back").hidden, end("keys")[0].textContent], [["keys"], "Step 2 of 4", true, "Later"]);
  end("keys")[0].click();
  await settle();
  eq([visible(), $("step-now").textContent], [["calendar"], "Step 3 of 4"]);
  await click("back");
  eq(visible(), ["keys"]);
});

test("closing and reopening: continues at the same step; when done, ?again starts over", async () => {
  await open("sound");
  $("close").click();
  await settle();
  doc.querySelector(".pl-modal__ok")!.click();
  await settle();
  eq([sent.at(-1), went], [["/api/v1/start", { step: "sound", paused: true }], ["/home"]]);
  await open("sound", "?again", { paused: true });
  eq([visible(), server.paused], [["sound"], false], "not from the beginning");
  await open("done", "?again");
  eq([sent[0][0], visible()], ["/api/v1/start/again", ["place"]]);
  popped.at(-1)!({ state: { step: "sound" } });
  await settle();
  eq([visible(), server.step], [["sound"], "sound"], "Forward in the browser");
});

test("Back in the browser: closes an open dialog first, then leads to the step before", async () => {
  const steps = () => entries.map((e) => (e as { step: string }).step);
  const open_ = () => !!doc.querySelector(".pl-modal");
  const goBack = async () => (back(), await settle());
  await open("place");
  await click("place-skip");
  await click("close");
  eq([open_(), steps()], [true, ["place", "sound", "sound"]]);
  await goBack();
  eq([open_(), visible(), steps()], [false, ["sound"], ["place", "sound"]], "only the dialog");
  // Closed with Cancel: its entry is used by the next dialog and the next step.
  for (let i = 0; i < 2; i++) {
    await click("close");
    doc.querySelector(".pl-modal__cancel")!.click();
  }
  eq(steps(), ["place", "sound", "sound"]);
  await click("heard");
  eq([visible(), steps()], [["calendar"], ["place", "sound", "calendar"]]);
  await click("close");
  doc.querySelector(".pl-modal__cancel")!.click();
  await goBack();
  eq([visible(), steps()], [["sound"], ["place", "sound"]], "no press without an effect");
});

test("a dialog closed while its request runs leaves the next dialog alone", async () => {
  await open("sound");
  const path = "/api/v1/start";
  held.set(path, () => {});
  await click("close");
  doc.querySelector(".pl-modal__ok")!.click();
  await settle();
  back();
  await click("close");
  const second = doc.querySelector(".pl-modal")!;
  held.get(path)!();
  await settle();
  eq(doc.querySelector(".pl-modal") === second, true, "the answer to the first one");
  held.delete(path);
  back();
  await settle();
  eq([doc.querySelector(".pl-modal"), visible()], [null, ["sound"]], "Back still closes it");
});

test("catching up: ?check=sound does not change the state and leads back", async () => {
  await open("done", "?check=sound");
  entries.splice(0, entries.length, null);
  opened.length = 0;
  await click("close");
  eq(opened, [undefined], "a dialog keeps the address, so a reload stays in the check");
  doc.querySelector(".pl-modal__cancel")!.click();
  eq([visible(), $("nav").hidden, $("sound-skip").hidden], [["sound"], true, true]);
  await click("heard");
  eq([sent, went], [[], ["/settings/prayer"]]);
});

test("German: calculation and time zone too", async () => {
  speak("de");
  await open("place");
  await type("jakarta");
  await pick(1);
  eq([$("town-hint").textContent, $("compare").textContent], ["Zeitzone Asia/Jakarta", "Vergleiche mit deiner Moschee."]);
  eq([$("place-ok").textContent, $("method").textContent.includes("Islamische Weltliga (18° / 17°)")], ["Diese Zeiten stimmen", true]);
});

test("texts: every calculation method and every cause has a name", () => {
  const src = (f: string) => Deno.readTextFileSync(new URL("../../src/" + f, import.meta.url));
  const calc = src("calculation.rs").split("pub static METHODS")[1].split("\n];")[0];
  const keys = [...calc.matchAll(/angles\(\s*("[\w-]+"|\w+),/g)].map((m) => m[1] === "UMM_AL_QURA" ? "umm-al-qura" : m[1].slice(1, -1));
  eq([...keys, "pidash"].toSorted(), Object.keys(EN.start.methods).toSorted());
  const causes = [...src("sound_check.rs").matchAll(/causes\.push\("(\w+)"\)/g)].map((m) => m[1]);
  eq([...causes, "none"].toSorted(), Object.keys(EN.start.causes).toSorted());
});
