// Without Live TV and Sunrise TV there are no channels: the search names songs, radio and YouTube.
import { Doc } from "./dom.ts";
import { pageHtml } from "./texts.ts";
import { eq, flush, setGlobals } from "./fakes.ts";

const OFF = "livetv mecca sunrise";
const doc = new Doc();
const asked: string[] = [], timers: (() => void)[] = [];
const here = { pathname: "/listen", host: "pidash.local", origin: "http://pidash.local", hash: "", search: "" };
const library = { playlists: [{ id: "jazz", name: "Jazz", tracks: [{ yt_id: "aaaaaaaaaaa", title: "Late jazz", duration: 60 }] }] };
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
    return Promise.resolve(new Response(JSON.stringify(url.split("?")[0] === "/api/v1/library" ? library : [])));
  },
});
doc.documentElement.dataset.off = OFF;
const html = pageHtml("settings/app.html", "en", OFF);
doc.body.innerHTML = html.slice(html.indexOf("<main"), html.lastIndexOf("</main>") + 7);
for (const page of doc.querySelectorAll(".st-page")) page.hidden = page.dataset.path !== "/listen";
const settle = async () => { for (let i = 0; i < 8; i++) await flush(); };

Deno.test("search: field and count speak of songs, radio and YouTube, and no channel is asked for", async () => {
  const field = doc.getElementById("lib-search")!;
  const { initSearch, renderSearch } = await import("../../web/settings/js/search.js");
  initSearch();
  eq([field.getAttribute("placeholder"), field.getAttribute("aria-label")], ["Songs, radio, YouTube", "Search songs, radio stations and YouTube"]);
  field.fire("focus");
  await settle();
  field.value = "jazz";
  field.fire("input");
  while (timers.length) timers.shift()!();   // the typing pauses are over
  await settle();
  renderSearch();
  eq(doc.getElementById("search-status")!.textContent, "1 song, 0 radio stations, 0 YouTube results");
  eq(asked.filter((url) => /livetv|sunrise/.test(url)), []);
});
