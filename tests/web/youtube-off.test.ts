// Without the YouTube plugin: the search is what the device has, and songs without a file wait
// without a bar and without a button. No script asks a route that is gone.
import { Doc } from "./dom.ts";
import { pageHtml } from "./texts.ts";
import { eq, flush, setGlobals } from "./fakes.ts";

const doc = new Doc();
const asked: string[] = [], timers: (() => void)[] = [];
const here = { pathname: "/listen", host: "pidash.local", origin: "http://pidash.local", hash: "", search: "" };
const library = { playlists: [{ id: "jazz", name: "Jazz", tracks: [{ yt_id: "aaaaaaaaaaa", title: "Late jazz", duration: 60 }] }] };
const tracks = [
  { yt_id: "aaaaaaaaaaa", title: "Late jazz", file: "aaaaaaaaaaa.mp3", duration: 60 },
  { yt_id: "bbbbbbbbbbb", title: "Waits", file: "" },
  { yt_id: "ccccccccccc", title: "Failed", file: "", dl_error: "Video unavailable" },
];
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
    const body = path === "/api/v1/library" ? library : path.endsWith("/tracks") ? tracks : [];
    return Promise.resolve(new Response(JSON.stringify(body)));
  },
});
doc.documentElement.dataset.off = "youtube";

/** The page as the server delivers it (src/pages.rs, `plugin_parts`). */
const html = pageHtml("settings/app.html", "en", "youtube");
doc.body.innerHTML = html.slice(html.indexOf("<main"), html.lastIndexOf("</main>") + 7);
for (const page of doc.querySelectorAll(".st-page")) page.hidden = page.dataset.path !== "/listen";
const settle = async () => { for (let i = 0; i < 8; i++) await flush(); };
const JS = "../../web/settings/js/";

Deno.test("search: the field names what is searched, and YouTube is neither shown nor asked", async () => {
  const field = doc.getElementById("lib-search")!;
  eq([field.getAttribute("placeholder"), field.getAttribute("aria-label")], ["Songs, radio, TV", "Search songs, radio stations and TV channels"]);
  const { initSearch, renderSearch, handleSearchClick } = await import(JS + "search.js");
  initSearch();
  field.fire("focus");
  await settle();
  field.value = "jazz";
  field.fire("input");
  while (timers.length) timers.shift()!();   // the typing pauses are over
  field.fire("keydown", { key: "Enter", preventDefault() {} });
  await settle();
  renderSearch();
  const box = doc.getElementById("search-results")!;
  eq(box.querySelectorAll("[data-list]").map((e) => e.dataset.list), ["search-songs"]);
  eq(box.querySelector("[data-ytsearch]"), null);
  eq(doc.getElementById("search-status")!.textContent, "1 song, 0 radio stations, 0 TV channels");
  eq(handleSearchClick({ target: field }), false);
  eq(asked.filter((url) => url.includes("youtube")), []);
});

Deno.test("songs without a file: a calm line, no bar, no retry", async () => {
  const { loadView } = await import(JS + "downloads.js");
  eq(loadView("bbbbbbbbbbb", ""), { cls: "trk--off", meta: "YouTube is off: not downloaded", bar: "", retry: false });
  eq(loadView("ccccccccccc", "Video unavailable"), { cls: "trk--failed", meta: "Download failed: Video unavailable", bar: "", retry: false });
});
