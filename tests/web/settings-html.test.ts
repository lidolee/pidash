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

/** One visit of a page with the list `#a` above the section `#b`; the load fills both. `column` is
 *  the width of the page, `window` the one the media queries see; `styles` are inline styles the
 *  sections already have. */
const width = { column: 380, window: 412 };
function visit(styles: Record<string, string>[] = []) {
  const waits: number[] = [];
  setGlobals({ setTimeout: (fn: () => void, ms: number) => (waits.push(ms), timers.push(fn)), innerWidth: width.window });
  timers = [];
  doc.body.innerHTML = '<div class="st-page" id="page"><div id="a" data-loading><p>Loading</p></div><div id="b"><p>Desk</p></div></div>';
  const a = $("#a"), b = $("#b");
  [a, b].forEach((p, i) => Object.assign(p.style, styles[i]));
  a.offsetWidth = 380;
  ($("#page") as El & { clientWidth: number }).clientWidth = width.column;
  let arrive = (_r?: unknown) => {};
  revealAfter("a", new Promise<unknown>((ok) => arrive = ok), "b", "off");
  return {
    a,
    waits,
    busy: () => $("#page").getAttribute("aria-busy"),
    state: () => [a.hasAttribute("data-loading"), a.getAttribute("data-held") === "list" && b.getAttribute("data-held") === "", a.style.minHeight ?? "", b.style.minHeight ?? ""],
    fill(ha: number, hb: number) {
      a.innerHTML = "<p>List</p>";
      a.rect.height = ha;
      b.rect.height = hb;
    },
    /** The load ends: with `false` it has failed, with nothing a newer request has aborted it. */
    async end(result?: unknown) {
      arrive(result);
      await flush();
    },
  };
}
const kept = () => JSON.parse(store["pd-heights"] ?? "{}").a?.[0].slice(1);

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
    await v.end(); // aborted, and no answer follows
    timers[1]();
    eq([v.state(), kept()], [[false, false, "", ""], [280, 120]], "given up after 30 s, the heights stay");
    v.fill(10, 120);
    await flush();
    eq(kept(), [280, 120], "a list that arrives after that is not measured");
  } finally {
    setGlobals({ setTimeout: realTimeout });
  }
});

Deno.test("html: a load that failed gives the space up at once", async () => {
  store = {};
  try {
    let v = visit();
    v.fill(300, 120);
    await v.end();
    const fails: [string, (v: ReturnType<typeof visit>) => Promise<void>][] = [
      ["false", (v) => v.end(false)],
      ["one of several", (v) => v.end([undefined, [true, false]])],
      ["rejected", (v) => v.end(Promise.reject(new Error("module gone")))],
    ];
    for (const [how, fail] of fails) {
      v = visit();
      eq(v.state(), [true, true, "300px", "120px"], how + ": held");
      await fail(v);
      eq([v.state(), v.waits, kept()], [[false, false, "", ""], [1000], [300, 120]], how + ": revealed and released, no long wait, the heights stay");
    }
    v = visit();
    v.a.innerHTML = '<p role="alert">Failed</p>';
    v.a.rect.height = 40;
    await v.end(false);
    eq([v.state(), kept()], [[false, false, "", ""], [300, 120]], "the height of an error message is not remembered");
    v = visit();
    await v.end([undefined, [true, undefined]]);
    eq([v.state()[1], v.waits], [true, [1000, 30000]], "several loads, none failed: aborted, the space waits");
    revealAfter("a", Promise.resolve(false), "b");
    await flush();
    eq(v.state(), [false, false, "", ""], "the load that aborted it has failed: nothing to wait for");
  } finally {
    setGlobals({ setTimeout: realTimeout });
  }
});

Deno.test("html: heights are used again where the layout is the same, and only there", async () => {
  const root = doc.documentElement as El & { lang: string };
  const at = (column: number, window: number) => Object.assign(width, { column, window });
  const first = () => visit().waits[0] === 5000;
  const learn = async (ha: number) => {
    const v = visit();
    v.fill(ha, 120);
    await v.end();
  };
  store = {};
  try {
    root.lang = "en";
    // Wider than the container the column has one width: every such window is the same layout.
    at(948, 1350);
    await learn(300);
    for (const window of [1350, 1366, 1920, 2560]) {
      at(948, window);
      eq([first(), visit().state().slice(2)], [false, ["300px", "120px"]], "wide window " + window);
    }
    // Below it the column follows the window: every width is its own layout.
    at(380, 412);
    eq(first(), true, "phone, upright");
    await learn(520);
    at(883, 915);
    eq(first(), true, "phone, turned");
    await learn(410);
    for (const [column, window, ha] of [[380, 412, 520], [883, 915, 410], [948, 1350, 300]]) {
      at(column, window);
      eq(visit().state()[2], ha + "px", "each layout has its own heights: " + window);
    }
    at(381, 413);
    eq(first(), true, "one pixel wider wraps differently");
    // The same column can stand in two layouts: beside the navigation, or alone on a phone.
    at(540, 901);
    await learn(700);
    at(540, 572);
    eq(first(), true, "same column, other media queries");
    at(540, 900);
    eq(first(), true, "the last width of the phone layout");
    at(540, 901);
    eq(first(), false);
    for (const change of [() => root.lang = "de", () => root.dataset.off = "desk"]) {
      root.lang = "en";
      root.removeAttribute("data-off");
      eq(first(), false, "known");
      change();
      eq(first(), true, "other language or set of plugins");
    }
    root.lang = "en";
    root.removeAttribute("data-off");
    // Only a few layouts are kept: the ones seen last.
    for (const w of [300, 305, 310, 315, 320, 325, 330, 335, 340, 350]) {
      at(w, w + 32);
      await learn(w);
    }
    eq(JSON.parse(store["pd-heights"]).a.length, 8, "kept");
    at(540, 901);
    eq(first(), true, "the oldest is forgotten");
    at(350, 382);
    eq(first(), false, "the newest is known");

    at(380, 412);
    await learn(300);
    const v = visit();
    v.a.innerHTML = "<p>List</p>"; // someone has gone to another page meanwhile: nothing has a height
    v.a.rect.height = 0;
    $("#b").rect.height = 0;
    await v.end();
    eq(kept(), [300, 120], "the last heights stay");
    store["pd-heights"] = "{broken";
    eq(first(), true, "unreadable memory counts as none");
    store["pd-heights"] = JSON.stringify({ a: ["412 en ", 300, 120] });
    eq(first(), true, "so does one that was written per window width");
    await learn(300);
    eq(first(), false, "and it is replaced");
  } finally {
    Object.assign(width, { column: 380, window: 412 });
    root.removeAttribute("data-off");
    setGlobals({ setTimeout: realTimeout });
  }
});

Deno.test("html: the widths that change the layout are the ones the stylesheets name", () => {
  const css = ["settings/settings.css", "fonts/base.css"].map((f) => Deno.readTextFileSync(new URL("../../web/" + f, import.meta.url))).join("");
  // The last width before the layout changes: (max-width:N) applies up to N, (min-width:N) from N on.
  const named = [...css.matchAll(/@media[^{]*\((max|min)-width: ?(\d+)px\)/g)].map(([, side, n]) => Number(n) - (side === "min" ? 1 : 0));
  const nav = Deno.readTextFileSync(new URL(JS + "nav.js", import.meta.url));
  const BREAKS: number[] = JSON.parse(nav.match(/^const BREAKS = (\[[\d, ]+\]);$/m)![1]);
  eq(BREAKS, [...new Set(named)].sort((x, y) => x - y));
  eq(/@media[^{]*-width: ?[\d.]+(?!\d|px)/.test(css), false, "all of them in px");
  // Wider than all of them the column is as wide as the container allows, whatever the window.
  const max = Number(css.match(/--container-max: ?(\d+)px/)![1]);
  eq([max > BREAKS.at(-1)!, css.includes(".gh-container{width:100%;max-width:var(--container-max);")], [true, true]);
});

Deno.test("html: while a load hides part of a page, the page says it is busy", async () => {
  store = {};
  try {
    const ends: [string, (v: ReturnType<typeof visit>) => unknown][] = [
      ["loaded", (v) => v.end()],
      ["failed", (v) => v.end(false)],
      ["rejected", (v) => v.end(Promise.reject(new Error("x")))],
      ["time is up", () => timers[0]()],
    ];
    for (const [how, end] of ends) {
      const v = visit();
      eq([v.busy(), v.state()[0]], ["true", true], how + ": busy while hidden");
      await end(v);
      eq([v.busy(), v.state()[0]], [null, false], how + ": over");
    }
    // A newer load takes over: busy until that one ends, however the older one ends.
    const v = visit();
    let second = () => {};
    revealAfter("a", new Promise<void>((ok) => second = ok));
    await v.end();
    timers[0]();
    eq(v.busy(), "true", "the older load and its time change nothing");
    second();
    await flush();
    eq(v.busy(), null, "the newest load");
    revealAfter("a", Promise.resolve());
    eq(v.busy(), null, "a later load hides nothing");

    // Two lists on one page: busy until the last one shows what is below it.
    doc.body.innerHTML = '<div class="st-page" id="page"><div id="a" data-loading></div><div id="c" data-loading></div></div><div id="x" data-loading></div>';
    timers = [];
    revealAfter("a", Promise.resolve());
    revealAfter("c", new Promise(() => {}));
    revealAfter("x", Promise.resolve()); // outside every page: nothing to mark
    await flush();
    eq([$("#a").hasAttribute("data-loading"), $("#page").getAttribute("aria-busy")], [false, "true"], "one of two");
    timers[1]();
    eq($("#page").getAttribute("aria-busy"), null, "both");
  } finally {
    setGlobals({ setTimeout: realTimeout });
  }
});

Deno.test("html: leaving a page ends its busy state, coming back while it loads starts it again", async () => {
  loadApp(doc, "/settings/appearance");
  timers = [];
  doc.handlers = [];
  setGlobals({ setTimeout: (fn: () => void) => timers.push(fn) });
  try {
    const page = (path: string) => $(`[data-path="${path}"]`);
    const busy = () => doc.querySelectorAll(".st-page[aria-busy]").map((p) => p.dataset.path);
    const hang = new Promise(() => {});
    initNav((path: string) => {
      if (path === "/settings/appearance") revealAfter("appearance-language", hang);
    });
    eq([busy(), $("#appearance-language").hasAttribute("data-loading")], [["/settings/appearance"], true], "loading");
    doc.querySelector('.gh-tab[href="/home"]')!.click();
    eq([page("/home").hidden, busy()], [false, []], "gone: no hidden page stays busy");
    doc.querySelector('a[href="/settings/appearance"]')!.click();
    eq(busy(), ["/settings/appearance"], "back, and still loading");
    timers.at(-1)!();
    eq(busy(), [], "revealed");
  } finally {
    setGlobals({ setTimeout: realTimeout });
  }
  await flush();
});

Deno.test("html: long labels wrap on a phone instead of being cut or widening the page", () => {
  const css = Deno.readTextFileSync(new URL("../../web/settings/settings.css", import.meta.url));
  for (const sel of [".cfg-io > .btn", "#sys-login .trk__meta"]) {
    const at = css.indexOf("  " + sel + "{");
    eq(at > 0 && css.slice(at, css.indexOf("}", at)).includes("white-space:normal"), true, sel);
  }
});

Deno.test("html: what a load hides is hidden from the keyboard too", () => {
  const css = Deno.readTextFileSync(new URL("../../web/settings/settings.css", import.meta.url));
  // visibility:hidden takes an element out of the tab order and out of what a screen reader reads;
  // opacity or a clip would leave its buttons reachable.
  const rule = css.slice(css.indexOf("html:not([data-shown]) #scroll,"), css.indexOf(".st-section:empty{display:none}"));
  eq(rule.match(/\{[^}]*\}/g), ["{visibility:hidden}", "{visibility:hidden}"]);
  eq(rule.includes("[data-loading] ~ .st-section,[data-loading] ~ .btn,"), true);
});

Deno.test("html: holding a space leaves the inline styles of a section as they were", async () => {
  store = {};
  try {
    const styled: Record<string, string>[] = [{ minHeight: "40px" }, { minHeight: "3em", display: "grid" }];
    const inline = () => [$("#a").style.minHeight, $("#b").style.minHeight, $("#b").style.display];
    let v = visit(styled);
    v.fill(300, 120);
    await v.end();
    eq(inline(), ["40px", "3em", "grid"], "first visit");
    v = visit(styled);
    eq(inline(), ["300px", "120px", "grid"], "held");
    v.fill(300, 120);
    await v.end();
    eq(inline(), ["40px", "3em", "grid"], "released");
    v = visit(styled);
    await v.end(false);
    eq(inline(), ["40px", "3em", "grid"], "failed");
    v = visit(styled);
    await v.end();
    timers[1]();
    eq(inline(), ["40px", "3em", "grid"], "given up");

    // Measuring an empty section switches its display for a moment.
    doc.body.innerHTML = '<div class="st-page"><div id="a" data-loading></div></div>';
    const a = $("#a") as El & { rect: { top: number; bottom: number; height: number } };
    a.offsetWidth = 380;
    a.style.display = "grid";
    revealAfter("a", Promise.resolve());
    a.innerHTML = "<h2>Title</h2>";
    Object.defineProperty(a, "rect", { get: () => a.style.display === "flow-root" ? { top: 100, bottom: 332, height: 232 } : { top: 132, bottom: 332, height: 200 } });
    await flush();
    eq([kept(), a.style.display], [[232], "grid"]);
  } finally {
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
    a.style.display = ""; // as a browser reads it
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
