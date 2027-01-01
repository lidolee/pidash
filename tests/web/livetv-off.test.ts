// Without live TV and without Mecca: the server leaves their parts out of the pages, a hit of the
// YouTube search has no button that plays it with picture, and no script asks a route that is gone.
import { Doc } from "./dom.ts";
import { pageHtml } from "./texts.ts";
import { eq, setGlobals, settle } from "./fakes.ts";

const doc = new Doc();
const asked: string[] = [], timers: (() => void)[] = [];
const here = { pathname: "/listen", host: "pidash.local", origin: "http://pidash.local", hash: "", search: "" };
const hit = { yt_id: "aaaaaaaaaaa", title: "Late jazz", channel: "A channel", duration: 60 };
setGlobals({
  document: doc,
  location: here,
  window: { addEventListener() {}, dispatchEvent: () => true },
  history: { state: null, pushState() {}, replaceState() {} },
  sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
  addEventListener() {},
  scrollTo() {},
  setTimeout: (run: () => void) => timers.push(run),
  clearTimeout() {},
  setInterval: () => 0,
  fetch: (url: string) => {
    asked.push(url);
    const path = url.split("?")[0];
    const body = path === "/api/v1/library" ? { playlists: [] } : path === "/api/v1/youtube/search" ? [hit] : [];
    return Promise.resolve(new Response(JSON.stringify(body)));
  },
});
const OFF = "livetv mecca";
doc.documentElement.dataset.off = OFF;

/** The page as the server delivers it (src/pages.rs, `plugin_parts`). */
const html = pageHtml("settings/app.html", "en", OFF);
doc.body.innerHTML = html.slice(html.indexOf("<main"), html.lastIndexOf("</main>") + 7);
for (const page of doc.querySelectorAll(".st-page")) page.hidden = page.dataset.path !== "/listen";
const JS = "../../web/settings/js/";
const gone = () => asked.filter((url) => /livetv|stations/.test(url));

Deno.test("pages: the lists of live TV and the script of Mecca are missing, with both on they are there", () => {
  for (const id of ["#livetv", "#ltv-stations"]) eq(doc.querySelector(id), null, id);
  const on = pageHtml("settings/app.html", "en", "");
  eq([on.includes('id="livetv"'), on.includes('id="ltv-stations"')], [true, true]);
  eq([pageHtml("index.html", "en", "").includes("mecca.js"), pageHtml("index.html", "en", "mecca").includes("mecca.js")], [true, false]);
});

Deno.test("search: a YouTube hit can be added but not played with picture, and nothing asks live TV", async () => {
  const { initSearch, renderSearch } = await import(JS + "search.js");
  const field = doc.getElementById("lib-search")!;
  initSearch();
  field.fire("focus");
  await settle();
  field.value = "jazz";
  field.fire("input");
  // The typing pauses are over. Only those: the next timer would be the time limit of the request.
  for (const run of timers.splice(0)) run();
  await settle();
  renderSearch();
  const box = doc.getElementById("search-results")!;
  eq(box.querySelectorAll("[data-list]").map((e) => e.dataset.list), ["search-yt"]);
  eq(box.querySelectorAll("[data-row]").map((e) => e.dataset.row), [hit.yt_id]);
  eq(box.querySelector("[data-ytplay]"), null);
  eq(asked.some((url) => url.startsWith("/api/v1/youtube/search")), true);
  eq(gone(), []);
});

Deno.test("listen page: without live TV the tab for pictures needs a Sunrise TV account", async () => {
  const page = await import(JS + "pages/listen.js");
  const tabs = () => doc.querySelectorAll("#listen-tabs [data-tab]").map((t) => t.dataset.tab);
  page.init();
  page.show();
  await settle();
  eq(tabs(), ["playlists", "radio", "youtube", "recent"]);
  eq(doc.getElementById("tv")!.hidden, true);
  doc.documentElement.dataset.has = "any sunrise";
  page.show();
  await settle();
  eq(tabs(), ["playlists", "radio", "tv", "youtube", "recent"]);
  delete doc.documentElement.dataset.has;
  eq(gone(), []);
});

Deno.test("home: playlists and stations that did not load are an error, not an empty list", async () => {
  const { loadFavs } = await import(JS + "home.js");
  const page = doc.body.innerHTML, answers = globalThis.fetch;
  doc.body.innerHTML = '<div id="favs"></div><b id="np-eyebrow"></b><b id="mp-src"></b>';
  setGlobals({ fetch: () => Promise.resolve(new Response("{}", { status: 503 })) });
  eq([await loadFavs(), doc.querySelectorAll("#favs [data-retry]").length], [false, 1]);
  setGlobals({ fetch: answers });
  eq([await loadFavs(), doc.querySelectorAll("#favs [data-retry]").length, doc.querySelectorAll("#favs .st-hint").length], [undefined, 0, 1], "nothing starred: the hint");
  doc.body.innerHTML = page;
});

Deno.test("settings: the lists of live TV load nothing, and the prayer page has no row for Mecca", async () => {
  const { loadLiveTv, renderLiveTv } = await import(JS + "livetv.js");
  await loadLiveTv();
  renderLiveTv();
  await settle();
  eq(gone(), []);
  const { ENABLE_KEY } = await import(JS + "prayers.js");
  eq("mecca" in ENABLE_KEY, false);
});
