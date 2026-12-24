// Login: the login page, the way back to the requested page, and the "Login" section.
import { pageHtml } from "./texts.ts";
import { Doc } from "./dom.ts";
import { eq, flush, setGlobals } from "./fakes.ts";

const doc = new Doc();
const went: string[] = [];
const store = new Map<string, string>();
const sent: [string, string, unknown][] = [];
let answer: (url: string, method: string) => Response = () => json({});
const json = (body: unknown, status = 200) => new Response(status === 204 ? null : JSON.stringify(body), { status });
const fail = (status: number, error: unknown) => json({ error }, status);
setGlobals({
  document: doc,
  location: { pathname: "/devices", hash: "", search: "?next=/listen", assign: (u: string) => went.push(u), replace: (u: string) => went.push(u) },
  navigator: { cookieEnabled: true, userAgent: "Mozilla/5.0 (X11; Linux x86_64) Chrome/140 Safari/537" },
  sessionStorage: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => store.set(k, v), removeItem: (k: string) => store.delete(k) },
  window: { addEventListener() {}, dispatchEvent: () => true },
  setTimeout: () => 0,
  clearTimeout: () => {},
  setInterval: () => 0,
  fetch: (url: string, init: { method: string; body?: string }) => {
    if (init.method !== "GET") sent.push([init.method, url, init.body && JSON.parse(init.body)]);
    return Promise.resolve(answer(url, init.method));
  },
});
const { api, confirmedFor } = await import("../../web/settings/js/api.js");
const $ = (id: string) => doc.getElementById(id)!;
const settle = async () => { for (let i = 0; i < 5; i++) await flush(); };

const $$ = (sel: string) => doc.querySelectorAll(sel);

Deno.test("api: without a login to the login page, the password again if the login is too old; always with a way back", async () => {
  for (const f of [fail(401, { message: "Bearer missing" }), fail(403, { code: "forbidden", message: "no" })]) {
    answer = () => f;
    await api.post("/x", {}).catch(() => {});
  }
  eq(went, []);
  answer = () => fail(401, { code: "login_required", message: "Please sign in" });
  const err = await api.post("/x", {}).catch((e: Error) => e);
  eq([err.status, err.message, went], [401, "Please sign in to PiDash.", ["/login?next=/devices"]]);
  went.length = 0;
  answer = () => fail(403, { code: "reauth_required", message: "Please confirm" });
  await api.post("/api/v1/login/keys", {}).catch(() => {});
  eq(went, ["/login?again&next=/devices"]);
  eq([confirmedFor("/api/v1/backup"), confirmedFor("/api/v1/login"), confirmedFor("/api/v1/login")], [false, true, false], "once, only in that section");
});

const html = pageHtml("login.html");
const status = { setup: false, signed_in: false, username: null as string | null, problem: null as string | null };
let page = 0;
/** Opens the login page; `answer` is already set. */
async function open(search: string, hostname = "pidash.lan") {
  doc.body.innerHTML = html.slice(html.indexOf("<main"), html.indexOf("</main>") + 7);
  doc.documentElement.removeAttribute("data-screen");
  went.length = sent.length = 0;
  Object.assign(globalThis.location, { search, hostname, reload: () => went.push("reload") });
  const m = await import("../../web/pages/login/login.js?" + ++page);
  await settle();
  return m;
}

Deno.test("login page: keeps asking by itself while the device does not answer yet", async () => {
  const timers = globalThis.setTimeout, waits: (() => void)[] = [];
  Object.assign(globalThis, { setTimeout: (go: () => void) => waits.push(go) });
  try {
    let down = true;
    answer = () => { if (down) throw new TypeError("Failed to fetch"); return json(status); };
    await open("");
    eq([$("err").textContent !== "", waits.length > 0], [true, true], "reports it and waits");
    down = false;
    waits.splice(0).forEach(go => go());
    await settle();
    eq($("err").textContent, "", "the message is gone");
  } finally { Object.assign(globalThis, { setTimeout: timers }); }
});
const submit = async (id: string, values: Record<string, string>) => {
  for (const [k, v] of Object.entries(values)) $(k).value = v;
  $(id).fire("submit");
  await settle();
};

Deno.test("login page: never redirects to itself; without a code from the device it shows the field with a hint", async () => {
  const before = globalThis.location.pathname;
  Object.assign(globalThis.location, { pathname: "/login" });
  // Opened as "localhost", but the connection comes from elsewhere (port forwarding).
  answer = (url) => url.endsWith("/setup-code") ? fail(401, { code: "login_required", message: "Please sign in" }) : json({ ...status, setup: true });
  await open("", "localhost");
  eq([went, $("setup").hidden, doc.documentElement.hasAttribute("data-screen"), $("err").textContent], [[], false, false, ""]);
  if (!$("setup").textContent.includes("sudo pidash setup-code")) throw new Error("hint missing");
  answer = () => fail(403, { code: "reauth_required", message: "Please confirm" });
  await api.post("/x", {}).catch(() => {});
  eq(went, []);
  Object.assign(globalThis.location, { pathname: before });
});

Deno.test("login page: switching the language, even with a code already entered", async () => {
  answer = () => json({ ...status, setup: true });
  Object.assign(doc.documentElement, { lang: "de" });
  await open("");
  eq($("lang").value, "de");
  $("setup-code").value = "7654 3210";
  $("lang").value = "en";
  $("lang").fire("change");
  await settle();
  eq([went, globalThis.location.hash], [["reload"], "code=76543210"]);
  if (!/^pidash_lang=en; path=\/;/.test(String(Object(doc).cookie))) throw new Error("not remembered");
  Object.assign(globalThis.location, { hash: "" });
});

Deno.test("login page: signing in with a way back; errors are shown; never to foreign targets", async () => {
  if (/https?:\/\//.test(html)) throw new Error("the login page loads something external");
  // Without scripts the password would otherwise end up in the address.
  eq((html.match(/<form[^>]*method="post"/g) ?? []).length, 2);
  let reply = () => json(null, 204);
  answer = (_url, method) => method === "GET" ? json(status) : reply();
  const { nextPage } = await open("?next=/listen");
  eq([$("login").hidden, $("setup").hidden, went], [false, true, []]);
  reply = () => fail(403, { code: "wrong_login", message: "Wrong username or password." });
  await submit("login", { username: "owner", password: "wrong" });
  eq([$("err").textContent, went], ["Wrong username or password.", []]);
  reply = () => json(null, 204);
  await submit("login", { password: "three odd socks" });
  eq(sent.at(-1), ["POST", "/api/v1/login", { username: "owner", password: "three odd socks" }]);
  eq([$("err").textContent, went], ["", ["/listen"]]);
  eq(nextPage("/login/google/calendar"), "/login/google/calendar", "on to Google after the password");
  for (const bad of [null, "//evil.example", "https://evil.example", "/home/../x", "/login"]) eq(nextPage(bad), "/home", String(bad));

  // After the update from 0.10.1 the account already exists.
  answer = (url, method) => url.endsWith("/clients") ? json({ clients: [{ undecided: true }] }) : method === "GET" ? json(status) : json(null, 204);
  await open("?next=/listen");
  await submit("login", { username: "owner", password: "three odd socks" });
  eq(went, ["/start"], "devices from before: decide first");

  answer = () => json({ ...status, signed_in: true, username: "owner" });
  await open("?next=/profile");
  eq(went, ["/profile"], "already signed in, old address");
  // Location from the redirect page: it is only passed on to the setup assistant.
  for (const [to, want] of [["/start", "/start#place=1&state=2"], ["/home", "/home"]]) {
    Object.assign(globalThis.location, { hash: "#place=1&state=2" });
    await open("?next=" + to);
    eq(went, [want]);
  }
  Object.assign(globalThis.location, { hash: "" });
  await open("?again&next=/settings/system");
  eq([went, $("who").hidden, $("lead").hidden], [[], true, false], "the password again");
  answer = () => json(null, 204);
  await submit("login", { password: "three odd socks" });
  eq(sent, [["POST", "/api/v1/login/confirm", { password: "three odd socks" }]]);
  eq(went, ["/settings/system"]);
  answer = () => json({ ...status, problem: "PiDash is locked." });
  await open("");
  eq([$("err").textContent, went], ["PiDash is locked.", []]);
});

Deno.test("first start: create an account; only the screen on the device shows the code", async () => {
  let asked = 0, setup = true, qr: unknown = null;
  answer = (url, method) => {
    if (url.endsWith("/setup-code")) asked++;
    return method === "POST" ? json(null, 204) : url.endsWith("/setup-code") ? json({ code: "01234567", qr }) : json({ ...status, setup });
  };
  const screen = () => doc.documentElement.hasAttribute("data-screen");
  const hidden = () => [$("login").hidden, $("setup").hidden, $("screen").hidden, screen()];
  await open("?screen");
  eq([hidden(), asked], [[true, false, true, false], 0], "on the wall display too: create, do not pair");
  if (!/anywhere else/.test($("new-password-hint").textContent)) throw new Error("password hint missing");
  await submit("setup", { "setup-code": "0123 4567", "new-username": "owner", "new-password": "three odd socks" });
  eq(sent, [["POST", "/api/v1/login/setup", { code: "0123 4567", username: "owner", password: "three odd socks" }]]);
  eq(went, ["/start"], "on to the setup assistant");

  let due: (() => void)[] = [];
  const quiet = globalThis.setTimeout;
  setGlobals({ setTimeout: (fn: () => void, ms: number) => (ms === 5000 && due.push(fn), 0) });
  const tick = async () => { const d = due; due = []; d.forEach((f) => f()); await settle(); };
  await open("?screen", "localhost");
  eq([$("code").textContent, screen(), asked], ["0123 4567", true, 1]);
  eq($("qr").hasAttribute("hidden"), true, "no QR code without an address");
  qr = { size: 29, path: "M0,0h1v1h-1z" };
  await tick();
  eq([$("qr").hasAttribute("hidden"), $("qr").getAttribute("viewBox")], [false, "0 0 29 29"], "QR code");
  eq($("back").hidden, true, "the screen has no keyboard");
  await tick();
  eq(went, []);
  setup = false;
  await tick();
  eq(went, ["reload"], "created elsewhere");
  setup = true;
  await open("", "localhost");
  eq([screen(), $("setup-code").value], [false, "0123 4567"], "opened on the device itself: the form, with the code already filled in");
  // Scanned with a phone: the code is already filled in and disappears from the address.
  setup = true;
  const cleared: string[] = [];
  setGlobals({ history: { replaceState: (_s: unknown, _t: string, to: string) => cleared.push(to) } });
  Object.assign(globalThis.location, { hash: "#code=76543210" });
  await open("");
  eq([screen(), $("setup-code").value, cleared.length], [false, "7654 3210", 1]);
  Object.assign(globalThis.location, { hash: "" });
  setGlobals({ setTimeout: quiet });
});

Deno.test("screen: shows a code, replaces an expired one, goes to the wall display once approved; Back ends it", async () => {
  let state = "waiting", codes = 0, due: (() => void)[] = [];
  const quiet = globalThis.setTimeout;
  setGlobals({ setTimeout: (fn: () => void, ms: number) => (ms === 3000 && due.push(fn), 0) });
  const tick = async () => { const d = due; due = []; d.forEach((f) => f()); await settle(); };
  answer = (url, method) => json(url === "/api/v1/login" ? status : method === "POST" ? { code: ["482913", "771204", "K7QX"][codes++], expires: 600 } : { state });
  await open("");
  const screen = () => doc.documentElement.hasAttribute("data-screen");
  eq([sent.length, screen()], [0, false], "only on request");
  $("screen").click();
  await settle();
  eq([$("code").textContent, screen()], ["482 913", true]);
  state = "expired";
  await tick();
  eq([$("code").textContent, codes], ["771 204", 2], "new code by itself");
  $("back").click();
  await tick();
  eq([screen(), codes, went], [false, 2, []], "back");
  state = "ok";
  $("screen").click();
  await settle();
  await tick();
  eq([$("code").textContent, went], ["K7QX", ["/"]]);
  setGlobals({ setTimeout: quiet });
});

Deno.test("settings: who is signed in and all connected devices, nothing to set up", async () => {
  const clients = [
    { id: 2, kind: "key", name: "Deck <b>", last_used: 1797870000, current: false },
    { id: 3, kind: "screen", name: "Wall", last_used: 1797870000, current: false },
    { id: 1, kind: "device", name: "iPhone · Safari", last_used: 1797870000, current: true },
  ];
  answer = (url, method) => method === "GET" ? json(url.endsWith("/clients") ? { clients } : { ...status, signed_in: true, username: "alex" }) : json(null, 204);
  const { init } = await import("../../web/settings/js/login.js");
  const show = async () => {
    doc.body.innerHTML = '<div id="sys-login"></div>';
    init();
    await settle();
    return $("sys-login").textContent;
  };
  const text = await show();
  if (/client|secret|api|key|json/i.test(text)) throw new Error("technical terms in the interface: " + text);
  eq($$("input").length + $$("form").length, 0);
  eq($$(".trk__title").map((e) => e.textContent), ["iPhone · Safari (this browser)", "Wall", "Deck <b>"]);
  eq($$(".trk__meta").map((e) => e.textContent.split(" · ")[0]), ["Browser", "Screen", "Other device"]);
  const remove = async (i: number) => {
    sent.length = went.length = 0;
    $$("[data-login-del]")[i].click();
    $$(".pl-modal__ok")[0].click();
    await settle();
    return [sent.map((s) => s.slice(0, 2).join(" ")), [...went]];
  };
  eq(await remove(1), [["DELETE /api/v1/login/clients/3"], []]);
  eq(await remove(0), [["POST /api/v1/login/logout"], ["/login"]], "this browser signs out");
});

Deno.test("devices from before: keep or delete, then never again", async () => {
  let clients = [
    { id: 4, kind: "key", name: "Desk <b>", created: 1797000000, last_used: 1797870000, current: false, undecided: true },
    { id: 5, kind: "key", name: "", created: 1797000000, last_used: 1797870000, current: false, undecided: true },
    { id: 6, kind: "key", name: "Deck", created: 1797000000, last_used: 1797870000, current: false, undecided: false },
  ];
  answer = (url, method) => {
    if (method === "GET") return json(url.endsWith("/clients") ? { clients } : { ...status, signed_in: true, username: "alex" });
    const id = Number(url.split("/").pop());
    clients = method === "POST" ? clients.map((c) => c.id === id ? { ...c, undecided: false } : c) : clients.filter((c) => c.id !== id);
    return json(null, 204);
  };
  const { init } = await import("../../web/settings/js/login.js?old");
  doc.body.innerHTML = '<div id="sys-login"></div>';
  let shown = 0;
  $("sys-login").scrollIntoView = () => shown++;
  sent.length = 0;
  init();
  await settle();
  eq([$$("#login-old .trk__title").map((e) => e.textContent), shown], [["Desk <b>", "Other device"], 1]);
  eq($$("#login-old .trk__meta")[0].textContent.startsWith("added "), true);
  eq($$(".trk__title").length, 3, "none twice");
  $$("[data-login-keep]")[0].click();
  await settle();
  $$("#login-old [data-login-del]")[0].click();
  eq(sent.length, 1, "deleting asks first");
  $$(".pl-modal__ok")[0].click();
  await settle();
  eq(sent.map((s) => s.slice(0, 2).join(" ")), ["POST /api/v1/login/clients/4", "DELETE /api/v1/login/clients/5"]);
  eq([doc.querySelector("#login-old"), $$(".trk__title").map((e) => e.textContent)], [null, ["Desk <b>", "Deck"]]);
});
