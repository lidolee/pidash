// Settings, pages Account, Calendars and Screens: account, calendars (connect, on/off, disconnect), screens, signing out.
import { Doc, loadApp } from "./dom.ts";
import { catalogue } from "./texts.ts";
import { eq, flush, setGlobals, settle, testsAfter } from "./fakes.ts";

const doc = new Doc();
const went: string[] = [], sent: [string, string, unknown][] = [];
const json = (body: unknown, status = 200) => new Response(status === 204 ? null : JSON.stringify(body), { status });
const store = new Map<string, string>();
let google = true, revoked = true, ok = true, error: Record<string, string> = { message: "disk full" };
const clients = [{ id: 1, kind: "device", name: "iPhone", last_used: 1797870000 }, { id: 7, kind: "screen", name: "Wall", last_used: 1797870000 }];
const connections: Record<string, unknown>[] = [
  { id: "f1", provider: "other", kind: "link", name: "", problem: null, reconnect: false, last_sync: 1797870000, calendars: [] },
  { id: "l1", provider: "apple", kind: "link", name: "Fam <b>", problem: "calendar_link_gone", reconnect: false, last_sync: 1797870000, calendars: [] },
  { id: "o1", provider: "outlook", kind: "account", name: "alex@example.com", problem: "calendar_reconnect", reconnect: true, last_sync: null,
    calendars: [{ id: "m", name: "Main", color: null, primary: true, selected: true, problem: false }, { id: "n", name: "Work", color: 'red" onclick="x', primary: false, selected: false, problem: true }] },
  { id: "g1", provider: "google", kind: "account", name: "sam@example.com", problem: "calendar_reconnect", reconnect: true, last_sync: 1797870000,
    calendars: [{ id: "h", name: "Holidays <b>", color: "#9fe1e7", primary: false, selected: true, problem: true }] },
];
let outlook = true, flow: Record<string, unknown> | null = null;
const waiting = { state: "waiting", code: "ABCD-EFGH", url: "https://microsoft.example/device", expires_in: 900 };
const here = { pathname: "/settings/calendars", hash: "", search: "?calendar=denied", assign: (u: string) => went.push(u) };
setGlobals({
  document: doc,
  location: here,
  addEventListener() {},
  history: { replaceState: (_s: unknown, _t: string, to: string) => (here.search = "", went.push(to)) },
  sessionStorage: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => store.set(k, v), removeItem: (k: string) => store.delete(k) },
  setTimeout: () => 0,
  clearTimeout: () => {},
  fetch: (url: string, init: { method: string; body?: string }) => {
    if (init.method !== "GET") {
      sent.push([init.method, url, init.body && JSON.parse(init.body)]);
      if (ok && url.endsWith("/outlook")) return Promise.resolve(init.method === "POST" ? json(flow = waiting) : (flow = null, json(null, 204)));
      if (ok && init.method === "DELETE" && url.includes("/connections/")) return Promise.resolve(json({ revoked }));
      return Promise.resolve(ok ? json(null, 204) : json({ error }, 500));
    }
    if (url.endsWith("/connections")) return Promise.resolve(json({ google, outlook, connections }));
    if (url.endsWith("/outlook")) return Promise.resolve(json(flow));
    return Promise.resolve(json(url.endsWith("/clients") ? { clients } : { username: "alex.example" }));
  },
});
loadApp(doc, "/settings/calendars");
const { init, show } = await import("../../web/settings/js/profile.js");
const $ = (s: string) => doc.querySelector(s)!;
const open = async (path = "/settings/calendars") => (here.pathname = path, show(path), await settle());
const flip = async (id: string, on: boolean) => {
  $("#" + id).checked = on;
  $("#" + id).fire("change");
  await settle();
};
init();
await open();
/** What opening the page with the result from Google did to the address. */
const cleaned = went.slice();
const test = testsAfter(async () => {
  doc.querySelector(".pl-modal__cancel")?.click();
  google = revoked = ok = outlook = true;
  error = { message: "disk full" };
  flow = null;
  store.clear();
  loadApp(doc, "/settings/calendars");
  init();
  await open("/settings/account");
  await open();
  went.length = sent.length = 0;
});

test("profile: name; the result from Google is shown and no longer in the address", async () => {
  await open("/settings/account");
  eq([$(".profile-me__name").textContent, $(".profile-me__pic").textContent], ["alex.example", "AE"]);
  eq($("#profile-me").hasAttribute("data-loading"), false);
  await open();
  eq([cleaned, $("#con-result").getAttribute("role")], [["/settings/calendars"], "alert"]);
  eq($("#con-result").textContent.includes("allow both permissions"), true);
  eq($("#profile-connections").textContent.includes("visible on all paired screens"), true, "who sees the appointments");
  eq($("#profile-connections").hasAttribute("data-loading"), false);
});

test("account: the page waits for the list of devices below it too", async () => {
  $("#profile-me").setAttribute("data-loading", "");
  let listed = () => {};
  show("/settings/account", new Promise<void>((ok) => listed = ok));
  await settle();
  eq([$(".profile-me__name").textContent, $("#profile-me").hasAttribute("data-loading")], ["alex.example", true], "the name is there, the list is not");
  listed();
  await settle();
  eq($("#profile-me").hasAttribute("data-loading"), false);
});

const text = (s: string) => $(s).textContent;
test("connections: name, origin, problem with the last state; each can be disconnected", async () => {
  await open();
  const cards = doc.querySelectorAll("#profile-connections .con");
  eq(cards.map((c) => c.querySelector(".list__name")!.textContent), ["Calendar", "Fam <b>", "alex@example.com", "sam@example.com"]);
  eq(cards[3].querySelectorAll(".trk__title").map((e) => e.textContent), ["Holidays <b>"], "foreign text stays text");
  eq(doc.querySelectorAll("#profile-connections .cal-dot").map((e) => e.getAttribute("style")), [null, null, "--cal:#9fe1e7"], "only real colors");
  const broken = "Can’t be loaded right now";
  eq([cards[2], cards[3]].map((c) => c.textContent.includes(broken)), [false, true], "only what is on");
  eq(cards.map((c) => !!c.querySelector("[data-off]")), [true, true, true, true]);
  eq(cards[0].querySelector(".trk__meta")!.textContent.startsWith("Calendar link · "), true);
  eq(cards[1].textContent.includes("Copy it again. The last known events are still shown."), true);
  eq([cards[2].textContent.includes("last known"), !!cards[2].querySelector("[data-again]")], [false, true], "never loaded");
});

test("google: connect, another account, reconnect; disconnecting gives the access back", async () => {
  $("#con-add-google").click();
  $("#con-again-3").click();
  eq([went.splice(0), sent.length], [["/login/google/calendar", "/login/google/calendar"], 0]);
  $("#con-off-3").click();
  eq(text(".pl-modal__text").includes("gives its access back to Google"), true);
  $(".pl-modal__ok").click();
  await settle();
  eq(sent.splice(0), [["DELETE", "/api/v1/profile/connections/g1", undefined]]);
  google = false;
  await open();
  eq(!!doc.querySelector("#con-again-3"), false, "without a client file");
});

test("connections: adding a link with instructions and a warning; errors stay in the dialog", async () => {
  google = false;
  await open();
  for (const [id, step] of [["google", "Secret address"], ["apple", "Public Calendar"], ["other", ".ics"]]) {
    $("#con-add-" + id).click();
    eq([text(".pl-modal__steps").includes(step), text(".pl-modal").includes("Anyone who has this link can see this calendar.")], [true, true], id);
    eq(text(".pl-modal").includes("Signing in to Google is not set up on this PiDash."), id === "google", "why there is no sign-in");
    $(".pl-modal__cancel").click();
  }
  $("#con-add-apple").click();
  $(".pl-modal__ok").click();
  await settle();
  eq([text(".pl-modal .pl-modal__err"), sent.length], ["Paste the link first.", 0]);
  $(".pl-modal__input").value = "webcal://p1.example.com/x";
  ok = false;
  $(".pl-modal__ok").click();
  await settle();
  eq(text(".pl-modal .pl-modal__err"), "disk full");
  ok = true;
  sent.length = 0;
  $(".pl-modal__ok").click();
  await settle();
  eq(sent.splice(0), [["POST", "/api/v1/profile/connections", { provider: "apple", url: "webcal://p1.example.com/x" }]]);
  eq(doc.querySelector(".pl-modal"), null);
});

test("connections: the switch sends what is off; disconnecting says what stays with the provider", async () => {
  await flip("con-2-1", true);
  eq(sent.splice(0), [["PUT", "/api/v1/profile/connections/o1", { off: [] }]]);
  ok = false;
  await flip("con-2-0", false);
  eq([sent.splice(0)[0][2], $("#con-2-0").checked], [{ off: ["m"] }, true], "jumps back");
  ok = true;
  $("#con-off-1").click();
  eq(text(".pl-modal__text").includes("turn off “Public Calendar”"), true);
  $(".pl-modal__ok").click();
  await settle();
  eq(sent.splice(0), [["DELETE", "/api/v1/profile/connections/l1", undefined]]);
});

test("outlook: code, blocked, connected; only the link without an app ID", async () => {
  $("#con-add-outlook").click();
  await settle();
  eq(sent.splice(0), [["POST", "/api/v1/profile/outlook", {}]]);
  eq([text("#con-code"), $("#con-flow a").getAttribute("href")], ["ABCD-EFGH", waiting.url]);
  flow = { ...waiting, state: "blocked" };
  await open();
  eq([text("#con-flow").includes("Your company must approve"), !!doc.querySelector("#con-code"), !!doc.querySelector("#con-retry")], [true, false, false]);
  $("#con-link").click();
  await settle();
  eq([sent.splice(0)[0][0], text(".pl-modal__steps").includes("ICS link")], ["DELETE", true]);
  $(".pl-modal__cancel").click();
  $("#con-again-2").click();
  await settle();
  eq(sent.splice(0)[0][2], { connection: "o1" });
  flow = { ...waiting, state: "connected" };
  await open();
  eq([doc.querySelector("#con-flow"), sent.splice(0)[0][0]], [null, "DELETE"]);
  outlook = google = false;
  await open();
  eq(!!doc.querySelector("[data-again]"), false);
  $("#con-add-outlook").click();
  eq([sent.length, text(".pl-modal__title")], [0, "Add a calendar from Outlook"]);
  $(".pl-modal__cancel").click();
});

test("connections: code and values from the server become a sentence", async () => {
  await open();
  ok = false;
  $("#con-add-apple").click();
  const say = async (e: Record<string, unknown>) => {
    error = e as Record<string, string>;
    $(".pl-modal__input").value = "https://x.example/a.ics";
    $(".pl-modal__ok").click();
    await settle();
    return text(".pl-modal .pl-modal__err");
  };
  eq(await say({ code: "calendar_limit", values: { max: 20 }, message: "raw" }), "You can connect at most 20 calendars.");
  eq(await say({ code: "calendar_known", message: "raw" }), "This calendar is already connected.");
  eq(await say({ code: "constructor", message: "raw" }), "raw", "unknown code");
  $(".pl-modal__cancel").click();
  error = { message: "disk full" };
  ok = true;
  sent.length = 0;
});

test("connections: the link is back after the password prompt", async () => {
  const link = "webcal://p1.example.com/x";
  const back = async () => { const m = await import("../../web/settings/js/connections.js?again" + Math.random()); m.initConnections(() => {}); await m.loadConnections(); await settle(); };
  await open();
  error = { code: "reauth_required", message: "Please confirm" };
  ok = false;
  $("#con-add-apple").click();
  $(".pl-modal__input").value = link;
  $(".pl-modal__ok").click();
  await settle();
  eq(went.splice(0), ["/login?again&next=/settings/calendars"]);
  $(".pl-modal__cancel").click();
  await back();   // page reloaded
  eq([text(".pl-modal__title"), $(".pl-modal__input").getAttribute("value"), store.size], ["Add a calendar from Apple", link, 0]);
  $(".pl-modal__cancel").click();
  await back();
  eq(doc.querySelector(".pl-modal"), null, "only once");
  error = { message: "disk full" };
  ok = true;
  sent.length = 0;
});

test("texts: every calendar code has a sentence in the catalogue", async () => {
  const known = catalogue("en").server;
  for (const f of ["fetch", "feeds", "accounts", "link", "microsoft"]) {
    const src = await Deno.readTextFile(new URL(`../../src/plugins/calendar/${f}.rs`, import.meta.url));
    for (const [, code] of src.matchAll(/"((?:calendar|outlook)_[a-z_]+)"/g)) eq(typeof known[code], "string", code);
  }
});

test("screens: pair with code and name; the detour through the login page keeps the input; remove", async () => {
  await open("/settings/screens");
  eq(doc.querySelectorAll("#screen-list .trk__title").map((e) => e.textContent), ["Wall"], "only screens");
  const pair = async (code: string, name: string) => {
    $("#screen-code").value = code;
    $("#screen-name").value = name;
    $("#screen-form").fire("submit");
    await settle();
    return $("#screen-err").textContent;
  };
  eq([(await pair("", "Kitchen")) !== "", (await pair("482 913", " ")) !== "", sent.length], [true, true, 0]);
  eq(await pair("482 913", " Kitchen "), "");
  eq(sent.splice(0), [["POST", "/api/v1/login/screens", { code: "482913", name: "Kitchen" }]]);
  eq([$("#screen-code").value, store.size], ["", 0]);
  ok = false;
  eq([await pair("1", "Kitchen"), store.size], ["disk full", 0]);
  error = { code: "reauth_required", message: "Please confirm" };
  await pair("482913", "Kitchen");
  eq(went.splice(0), ["/login?again&next=/settings/screens"]);
  ok = true;
  sent.length = 0;
  $("#profile-screens").innerHTML = ""; // back: page reloaded
  ($("#profile-screens") as unknown as { _html: string })._html = "";
  await open("/settings/screens");
  eq([$("#screen-code").value, $("#screen-name").value, store.size], ["482913", "Kitchen", 0]);
  $("[data-screen]").click();
  $(".pl-modal__ok").click();
  await settle();
  eq(sent.splice(0), [["DELETE", "/api/v1/login/clients/7", undefined]]);
});

test("password: change it; errors are shown, input stays", async () => {
  await open("/settings/account");
  eq($("#password-form").hidden, true);
  $("#password-open").click();
  eq([$("#password-form").hidden, $("#password-open").getAttribute("aria-expanded")], [false, "true"]);
  const change = async (old: string, fresh: string) => {
    $("#password-old").value = old;
    $("#password-new").value = fresh;
    $("#password-form").fire("submit");
    await settle();
    return $("#password-err").textContent;
  };
  eq([(await change("", "long enough")) !== "", (await change("old", "short")) !== "", sent.length], [true, true, 0]);
  ok = false;
  error = { code: "wrong_login", message: "Wrong password." };
  eq([await change("old", "long enough"), $("#password-new").value], ["Wrong password.", "long enough"]);
  ok = true;
  sent.length = 0;
  eq(await change("old", "long enough"), "");
  eq(sent.splice(0), [["POST", "/api/v1/login/password", { current: "old", new: "long enough" }]]);
  eq([$("#password-old").value, $("#password-new").value, $("#password-form").hidden], ["", "", true]);
});

test("profile: signing out leads to the login page", async () => {
  $("#profile-out").click();
  await settle();
  eq([sent.splice(0), went], [[["POST", "/api/v1/login/logout", {}]], ["/login"]]);
});
