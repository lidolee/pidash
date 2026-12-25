// Interface: addresses, changing pages without a reload, and the first state in the HTML. What the
// first paint shows (title, navigation, tiles) must match what the modules draw afterwards;
// otherwise the page jumps while loading.
import { appHtml, Doc, El, loadApp } from "./dom.ts";
import { eq, flush, setGlobals } from "./fakes.ts";

const doc = new Doc();
let answer: (url: string) => Promise<Response> = () => new Promise(() => {});
let timers: (() => void)[] = [];
let store: Record<string, string> = {};
const on: Record<string, () => void> = {};
const entries: string[] = [];
const loc = { pathname: "/home", hash: "" };
const go = (url: string) => {
  const [p, h = ""] = url.split("#");
  Object.assign(loc, { pathname: p, hash: h && "#" + h });
};
setGlobals({
  document: doc,
  location: loc,
  history: { pushState: (_s: unknown, _t: string, url: string) => (entries.push(url), go(url)) },
  addEventListener: (t: string, fn: () => void) => on[t] = fn,
  localStorage: { getItem: (k: string) => store[k] ?? null, setItem: (k: string, v: string) => void (store[k] = v) },
  fetch: (url: string) => answer(url),
});
const realTimeout = globalThis.setTimeout;
loadApp(doc, "/home");
const JS = "../../web/settings/js/";
const { initNav, initMenu, revealAfter, currentPage } = await import(JS + "nav.js");
const { loadDesk } = await import(JS + "desk.js");
const { loadSystem } = await import(JS + "sysinfo.js");

const $ = (s: string) => doc.querySelector(s)!;
const PAGES = [...appHtml.matchAll(/data-path="([^"]+)"/g)].map((m) => m[1]);
const AREAS = ["home", "listen", "devices", "settings"];
const links = () => [...doc.querySelectorAll(".gh-tab"), ...doc.querySelectorAll(".st-sub__link")];
const state = () => ({
  pages: doc.querySelectorAll(".st-page").filter((p) => !p.hidden).map((p) => p.dataset.path),
  current: links().filter((a) => a.getAttribute("aria-current") === "page").map((a) => a.textContent),
  subnav: doc.querySelectorAll(".st-nav").filter((n) => !n.hidden).map((n) => n.dataset.in),
  search: !$("#search").hidden,
});

Deno.test("pages: every address shows exactly its page, its tab and its sub-navigation", () => {
  for (const path of PAGES) {
    loadApp(doc, path);
    const area = path.split("/")[1], title = $(`[data-path="${path}"]`).dataset.title;
    const s = state(), sub = path.startsWith("/settings/");
    eq(s.pages, [path], path);
    eq(s.current.length, sub ? 2 : 1, path + ": tab and subpage marked");
    eq(s.subnav, area === "settings" ? ["settings"] : [], path + ": sub-navigation");
    eq(["full", "menu"].map((c) => $("#layout").classList.contains("st-layout--" + c)), [area !== "settings", path === "/settings"], path + ": layout");
    eq($("#back").hidden, !sub, path + ": way back to the list");
    eq(s.search, area === "listen", path + ": search only under Listen");
    eq([$("#page-title").textContent, doc.title], [title, title + " – PiDash"], path + ": title");
  }
  loadApp(doc, "/does/not/exist");
  eq(state().pages, ["/home"], "unknown addresses end up on Home");
});

Deno.test("pages: each is reachable through a link, and no link leads nowhere", () => {
  const hrefs = links().map((a) => a.getAttribute("href")!);
  eq([...new Set(hrefs)].sort(), PAGES.toSorted());
  eq(doc.querySelectorAll(".gh-tab").map((a) => a.dataset.area), AREAS);
});

Deno.test("pages: a click changes the page without a reload; Back restores page and scroll position", () => {
  go("/settings/prayer");
  loadApp(doc, "/settings/prayer");
  doc.handlers = [];
  const shown: string[] = [];
  initNav((p: string) => shown.push(p));
  eq([shown, doc.activeElement === $("#page-title")], [["/settings/prayer"], false], "the first load takes no focus");
  $("#scroll").scrollTop = 420;
  $('.st-sub__link[href="/settings/speakers"]').click();
  eq([shown.at(-1), entries, currentPage()], ["/settings/speakers", ["/settings/speakers"], "/settings/speakers"], "click");
  eq([$("#scroll").scrollTop, doc.activeElement === $("#page-title")], [0, true], "at the top, focus on the title");
  go("/settings/prayer"); // Back
  on.popstate();
  eq([currentPage(), $("#scroll").scrollTop], ["/settings/prayer", 420], "back");

  // New tabs and foreign links belong to the browser.
  const plain = (sel: string, init = {}) => {
    let prevented = false;
    $(sel).fire("click", { ...init, preventDefault: () => prevented = true });
    return prevented;
  };
  eq(plain('.st-sub__link[href="/settings/speakers"]', { ctrlKey: true }), false, "Ctrl+click");
  eq(plain('.gh-footer a[href="/?wall"]'), false, "wall display");
  eq([currentPage(), entries.length], ["/settings/prayer", 1], "unchanged");
});

Deno.test("content: what is where; the volume slider exists exactly once, outside the pages", () => {
  loadApp(doc, "/listen");
  const at = (id: string) => $("#" + id).closest(".st-page")?.dataset.path ?? null;
  eq(["playlists", "radio", "livetv", "ltv-stations", "recent"].map(at), Array(5).fill("/listen"), "Listen");
  eq(["lamps", "desk-move", "displays"].map(at), Array(3).fill("/devices"), "Devices");
  eq(["profile-me", "sys-login", "climate", "devices"].map(at), ["/settings/account", "/settings/account", "/settings/screens", "/settings/devices"]);
  eq(at("vol"), null, "bar");
  eq(doc.querySelectorAll("input").filter((i) => /volume/i.test(i.getAttribute("aria-label") ?? "")).length, 1, "one slider");
  eq(doc.querySelector("#volume_percent"), null, "no master volume");
  eq(["sys-update", "sys-backup", "plf-import"].map(at), Array(3).fill("/settings/system"), "update and backup");
  eq(["help-problems", "history", "sys-box"].map(at), Array(3).fill("/settings/help"), "Help");
  const ids = [...appHtml.matchAll(/ id="([^"]+)"/g)].map((m) => m[1]);
  eq(ids.filter((x, i) => ids.indexOf(x) !== i), [], "no duplicate id");
});

Deno.test("html: every element is closed, nothing extra", () => {
  const open: string[] = [];
  const body = appHtml.replace(/<!--[\s\S]*?-->|<(script|style)\b[\s\S]*?<\/\1>/g, "");
  for (const [, end, tag, self] of body.matchAll(/<(\/?)([a-z][\w-]*)(?:"[^"]*"|[^">])*?(\/?)>/gi)) {
    if (self || /^(meta|link|input|br|img|hr|source)$/i.test(tag)) continue;
    if (!end) open.push(tag);
    else eq(open.pop(), tag, "closes " + tag);
  }
  eq(open, []);
});

Deno.test("html: the desk card is the first state of desk.js", () => {
  loadApp(doc, "/home");
  for (const box of doc.querySelectorAll("[data-desk]")) {
    eq(box.querySelector(".desk-card__sub")!.textContent, "loading …", "desk");
  }
  loadDesk(); // hangs: the placeholder stays
});

Deno.test("html: system placeholders have the same tiles and rows as the values", async () => {
  loadApp(doc, "/settings/help");
  const names = () => [
    doc.querySelectorAll(".sys-tile").map((t: El) => t.children.map((c) => c.className + (c.matches(".sys-tile__label") ? c.textContent : ""))),
    doc.querySelectorAll(".sysdl__row dt").map((d) => d.textContent),
  ];
  const before = names();
  const all = {
    cpu_percent: 1, mem_percent: 1, mem_used_mb: 1, mem_total_mb: 1, disk_percent: 1, disk_used_gb: 1, disk_total_gb: 1,
    temp_celsius: 1, version: "1", deployed_at: 1, os: "x", kernel: "x", cpu_model: "x", cores: 4,
    arch: "x", hostname: "x", ip: "x", uptime_s: 1,
  };
  answer = () => Promise.resolve(new Response(JSON.stringify(all)));
  await loadSystem();
  eq(names(), before);
});

Deno.test("html: the section below the loading list appears after loading, or when the time is up", async () => {
  const pending = () => $("#a").hasAttribute("data-loading");
  setGlobals({ setTimeout: (fn: () => void) => timers.push(fn) });
  try {
    for (const end of ["ok", "error", "deadline"]) {
      timers = [];
      doc.body.innerHTML = '<div id="a" data-loading></div>';
      let ok = () => {}, no = () => {};
      revealAfter("a", new Promise<void>((a, b) => (ok = a, no = b)));
      eq(pending(), true, "waiting");
      if (end === "ok") ok();
      else if (end === "error") no();
      else timers[0]();
      await Promise.resolve().then(() => {}).then(() => {});
      eq(pending(), false, end);
    }
  } finally {
    setGlobals({ setTimeout: realTimeout });
  }
  await flush();
});

/** One visit of a page with the list `#a` above the section `#b`; the load fills both. */
function visit() {
  const waits: number[] = [];
  setGlobals({ setTimeout: (fn: () => void, ms: number) => (waits.push(ms), timers.push(fn)) });
  timers = [];
  doc.body.innerHTML = '<div id="a" data-loading><p>Loading</p></div><div id="b"><p>Desk</p></div>';
  const a = $("#a"), b = $("#b");
  a.offsetWidth = 380;
  let arrive = () => {};
  revealAfter("a", new Promise<void>((ok) => arrive = ok), "b", "off");
  return {
    a,
    waits,
    state: () => [a.hasAttribute("data-loading"), a.getAttribute("data-held") === "list" && b.getAttribute("data-held") === "", a.style.minHeight ?? "", b.style.minHeight ?? ""],
    fill(ha: number, hb: number) {
      a.innerHTML = "<p>List</p>";
      a.rect.height = ha;
      b.rect.height = hb;
    },
    async end() {
      arrive();
      await flush();
    },
  };
}
const kept = () => JSON.parse(store["pd-heights"] ?? "{}").a?.slice(1);

Deno.test("html: a list that is late fills the space it had on the last visit", async () => {
  store = {};
  try {
    let v = visit();
    eq([v.waits, v.state()], [[5000], [true, true, "", ""]], "first visit: nothing known, what is below waits for the answer");
    v.fill(300.5, 120);
    await v.end();
    eq([v.state(), kept()], [[false, false, "", ""], [300.5, 120]], "the heights are remembered");

    v = visit();
    eq([v.waits, v.state()], [[1000], [true, true, "300.5px", "120px"]], "next visit: the space is held");
    timers[0]();
    eq(v.state(), [false, true, "300.5px", "120px"], "after 1 s the rest appears, below the held space");
    v.fill(340, 120);
    await v.end();
    eq([v.state(), kept()], [[false, false, "", ""], [340, 120]], "the answer fills it; the new height is remembered");
  } finally {
    setGlobals({ setTimeout: realTimeout });
  }
});

Deno.test("html: a load that ends with nothing on the page keeps the space for the next answer, and gives it up without one", async () => {
  store = {};
  try {
    let v = visit();
    v.fill(300, 120);
    await v.end();
    v = visit();
    timers[0]();
    await v.end(); // a poll has aborted the first request: nothing arrived
    eq([v.state(), kept(), v.waits], [[false, true, "300px", "120px"], [300, 120], [1000, 30000]], "still held, and the height of 'Loading' is not remembered");
    v.fill(280, 120);
    await flush();
    eq([v.state(), kept()], [[false, false, "", ""], [280, 120]], "released with the list");
    timers[1]();
    eq(kept(), [280, 120], "the time that was running changes nothing");

    v = visit();
    await v.end(); // failed, and nothing says so
    timers[1]();
    eq([v.state(), kept()], [[false, false, "", ""], [280, 120]], "given up after 30 s, the heights stay");
    v.fill(10, 120);
    await flush();
    eq(kept(), [280, 120], "a list that arrives after that is not measured");
  } finally {
    setGlobals({ setTimeout: realTimeout });
  }
});

Deno.test("html: heights from another width, language or set of plugins are not used, and nothing is remembered off the page", async () => {
  const root = doc.documentElement as El & { clientWidth: number; lang: string };
  store = {};
  try {
    Object.assign(root, { clientWidth: 412, lang: "en" });
    let v = visit();
    v.fill(300, 120);
    await v.end();
    for (const change of [() => root.clientWidth = 1350, () => root.lang = "de", () => root.dataset.off = "desk"]) {
      Object.assign(root, { clientWidth: 412, lang: "en" });
      root.removeAttribute("data-off");
      eq(visit().waits, [1000], "known");
      change();
      v = visit();
      eq([v.waits, v.state()], [[5000], [true, true, "", ""]], "unknown again");
    }
    Object.assign(root, { clientWidth: 412, lang: "en" });
    root.removeAttribute("data-off");
    v = visit();
    v.a.innerHTML = "<p>List</p>"; // someone has gone to another page meanwhile: nothing has a height
    v.a.rect.height = 0;
    $("#b").rect.height = 0;
    await v.end();
    eq(kept(), [300, 120], "the last heights stay");
    store["pd-heights"] = "{broken";
    eq(visit().waits, [5000], "unreadable memory counts as none");
  } finally {
    root.removeAttribute("data-off");
    setGlobals({ setTimeout: realTimeout });
  }
});

Deno.test("html: a load that a newer one replaced does not reveal the section", async () => {
  const pending = () => $("#a").hasAttribute("data-loading");
  const later = () => Promise.resolve().then(() => {}).then(() => {});
  setGlobals({ setTimeout: (fn: () => void) => timers.push(fn) });
  try {
    timers = [];
    doc.body.innerHTML = '<div id="a" data-loading></div>';
    let second = () => {};
    revealAfter("a", Promise.resolve()); // aborted by the next one: ends at once, with nothing on the page
    revealAfter("a", new Promise<void>((ok) => second = ok));
    await later();
    timers[0]();
    eq(pending(), true, "the first load and its deadline");
    second();
    await later();
    eq(pending(), false, "the newest load");
  } finally {
    setGlobals({ setTimeout: realTimeout });
  }
  await flush();
});

Deno.test("menu on the phone: the button opens and closes it, a choice closes it", () => {
  loadApp(doc, "/home");
  initMenu();
  const open = () => [$("#menu-toggle").getAttribute("aria-expanded"), $("#menu").classList.contains("is-open")].join();
  eq(open(), "false,false", "at the start");
  $("#menu-toggle").click();
  eq(open(), "true,true", "open");
  $("#menu-toggle").click();
  eq(open(), "false,false", "closed again");
  $("#menu-toggle").click();
  $("#theme-switch").click();
  eq(open(), "true,true", "light/dark leaves it open");
  $("#page-title").click();
  eq(open(), "false,false", "tapped outside");
  $("#menu-toggle").click();
  doc.querySelectorAll(".gh-tab")[0].click();
  eq(open(), "false,false", "chosen");
});

Deno.test("login page: h1 is the logo from the app header, with a name for screen readers", () => {
  const logo = (f: string) => Deno.readTextFileSync(new URL("../../web/" + f, import.meta.url)).match(/<svg class="brand-logo"[\s\S]*?<\/svg>/)![0];
  eq(logo("login.html"), logo("settings/app.html"), "logo");
  if (!logo("login.html").includes('role="img" aria-label="PiDash"')) throw new Error("without a name");
});

Deno.test("html: whatever hides something while loading reveals it again", () => {
  const js = ["", "pages/"].flatMap((d) => [...Deno.readDirSync(new URL(JS + d, import.meta.url))].filter((f) => f.isFile)
    .map((f) => Deno.readTextFileSync(new URL(JS + d + f.name, import.meta.url)))).join("");
  for (const [, id] of appHtml.matchAll(/ id="([^"]+)"[^>]* data-loading/g)) eq(js.includes(`revealAfter("${id}"`), true, id);
});

Deno.test("html: an empty section that holds its space stays in the page, and what stands below a list in its section waits for it", () => {
  const css = Deno.readTextFileSync(new URL("../../web/settings/settings.css", import.meta.url));
  eq(css.includes(".st-section:is([data-loading],[data-held]):empty{display:flow-root}"), true);
  eq(css.includes(":is([data-loading],[data-held=list]) > :is(.st-hint,.st-details),"), true);
});

Deno.test("html: a section that was empty holds the margin above its title too", async () => {
  store = {};
  setGlobals({ setTimeout: () => 0 });
  try {
    doc.body.innerHTML = '<div id="a" data-loading></div>';
    const a = $("#a") as El & { rect: { top: number; bottom: number; height: number } };
    a.offsetWidth = 380;
    revealAfter("a", Promise.resolve());
    a.innerHTML = "<h2>Title</h2>";
    // Filled, the box starts 32 px lower, below the margin of the title; as a box that lets no margin through it starts above it.
    Object.defineProperty(a, "rect", { get: () => a.style.display === "flow-root" ? { top: 100, bottom: 332, height: 232 } : { top: 132, bottom: 332, height: 200 } });
    await flush();
    eq([kept(), a.style.display], [[232], ""]);
  } finally {
    setGlobals({ setTimeout: realTimeout });
  }
});

Deno.test("html: the load of a page holds the space of every section it fills", () => {
  const page = (f: string) => Deno.readTextFileSync(new URL(JS + "pages/" + f, import.meta.url));
  eq(page("devices.js").includes('revealAfter("lamps-box", loaded, "desk-box", "displays-box")'), true, "devices");
  eq(page("listen.js").includes('revealAfter("lists", loaded, "radio", "tv", "recent")'), true, "listen");
  for (const id of ["desk-box", "displays-box", "radio", "tv", "recent"]) eq(appHtml.includes(` id="${id}"`), true, id);
});
