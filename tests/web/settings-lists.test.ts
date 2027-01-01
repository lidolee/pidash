// Lists of the settings pages against a small real DOM (dom.ts): the first ten rows, "Show all",
// moving across the limit, focus, menus and load errors.
import { Doc, El } from "./dom.ts";
import { eq, flush, setGlobals } from "./fakes.ts";
import { LANGUAGES } from "./texts.ts";

const doc = new Doc();
const windowHandlers: Record<string, (e: unknown) => void> = {};
let answer: (method: string, url: string, body: unknown) => unknown = () => ({});
const sent: [string, string, unknown][] = [];
setGlobals({
  document: doc,
  innerWidth: 1280,
  innerHeight: 800,
  addEventListener: (t: string, fn: (e: unknown) => void) => windowHandlers[t] = fn,
  localStorage: { getItem: () => null, setItem() {} },
  fetch: async (url: string, init: { method: string; body?: string }) => {
    const body = init.body ? JSON.parse(init.body) : undefined;
    if (init.method !== "GET") sent.push([init.method, url, body]);
    const data = answer(init.method, url, body);
    await Promise.resolve();
    if (data === undefined) return new Response('{"error":{"message":"broken"}}', { status: 503 });
    return new Response(JSON.stringify(data));
  },
});
const JS = "../../web/settings/js/";
const { state, openTracks } = await import(JS + "state.js");
const { renderPlaylists, loadPlaylists } = await import(JS + "playlists.js");
const { srcName } = await import(JS + "ambient.js");
const { renderTracks, markPlayingTracks } = await import(JS + "tracks.js");
const { loadRadio } = await import(JS + "radio.js");
const { loadLiveTv, renderLiveTv } = await import(JS + "livetv.js");
const { renderStations, matchStations } = await import(JS + "stations.js");
const { initAudioClicks } = await import(JS + "audio-clicks.js");
const { applyDownload } = await import(JS + "downloads.js");
const { positionMenu } = await import(JS + "menu.js");
const { onClick } = await import(JS + "clicks.js");
const { handlePlayerClick, handleRowClick } = await import(JS + "player-clicks.js");
const { connectLists } = await import(JS + "lists.js");
// Wired up as in pages/app.js and pages/listen.js.
onClick(handlePlayerClick);
onClick(handleRowClick, true);
initAudioClicks();
connectLists({ paint: () => doc.getElementById("livetv") && renderLiveTv(), reload: () => doc.getElementById("livetv") && loadLiveTv() });
/** Player parts that every page has. */
const PLAYER = '<b id="np-eyebrow"></b><b id="mp-src"></b><button id="np-play"></button><button id="mp-play"></button>' +
  '<button id="np-shuffle"></button><button id="np-loop"></button>';

const settle = async () => {
  for (let i = 0; i < 5; i++) {
    await flush();
    await new Promise((r) => setTimeout(r, 0));
  }
};
const $ = (s: string) => doc.querySelector(s)!;
/** History page without a filter. */
function historyPage() {
  doc.body.innerHTML = PLAYER + '<details id="history" open></details><select id="hist_cat"></select><select id="hist_actor"></select><div id="hist" data-list="history"></div>';
}
const track = (i: number, o = {}) => ({ yt_id: "v" + i, title: "Song " + i, file: "v" + i + ".mp3", duration: 60, ...o });
const ids = (n: number) => Array.from({ length: n }, (_, i) => "v" + (i + 1));

/** Page with one open playlist of `tracks`; the fake server remembers the order. */
async function page(tracks: Record<string, unknown>[]) {
  doc.body.innerHTML = PLAYER + '<div id="playlists"></div><div id="radio"></div><div id="livetv"></div><div id="ltv-stations"></div>';
  let list = tracks;
  answer = (method, url, body) => {
    if (url === "/api/v1/playlists") return state.playlists;
    if (url.endsWith("/order")) {
      list = (body as { order: string[] }).order.map((id) => list.find((t) => t.yt_id === id)!);
    }
    return url.endsWith("/tracks") && method === "GET" ? list : {};
  };
  sent.length = 0;
  state.playlists = [{ id: "p", name: "List", track_count: list.length }];
  state.amb = { source: "local" };
  state.np = { paused: false };
  openTracks.clear();
  openTracks.add("p");
  renderPlaylists(true);
  await settle();
}
/** Visible rows by the same rule as `.is-limited .is-over` in the CSS. */
const visible = () =>
  $("#trk-p").querySelectorAll(".trk").filter((r) =>
    !($("#trk-p").classList.contains("is-limited") && r.matches(".is-over:not(.trk--playing,.on)"))
  ).map((r) => r.getAttribute("data-yt"));
const more = () => $("#trk-p .list-more");
const collapse = () => more() && more().getAttribute("aria-expanded") === "true" && more().click();

Deno.test("local ambient: not offered without a music file", async () => {
  await page([]);
  // Must come first: only the first load fetches the state. The lists are there first; the entry
  // must not flash up until the answer arrives.
  const old = answer;
  answer = (method, url, body) => url === "/api/v1/ambient" ? { source: "local", local: false } : old(method, url, body);
  state.amb = { source: "local" };
  await loadPlaylists();
  eq([!!$("[data-pl=local]"), !!$("[data-pl=favorites]")], [false, true], "while loading");
  const shown = (local?: boolean) => {
    state.amb = { source: "local", local };
    renderPlaylists(false);
    return [!!$("[data-pl=local]"), !!$("[data-pl=favorites]"), srcName("local")];
  };
  eq(shown(false), [false, true, ""]);
  eq(shown(true), [true, true, "Local ambient"]);
});

Deno.test("source name: the sound of a browser tab is called YouTube, never by its id", () => {
  eq([srcName("tab:aqz-KE-bpKQ"), srcName("radio:none")], ["YouTube", "Radio"]);
});

Deno.test("css: the hiding rule is the one this test assumes", async () => {
  const css = await Deno.readTextFile(new URL("../../web/settings/settings.css", import.meta.url));
  if (!css.includes(".is-limited .is-over:not(.trk--playing,.on){display:none}")) throw new Error("rule missing");
});

Deno.test("css: on the phone the download state of a playlist leaves its name and menu in sight", async () => {
  const css = await Deno.readTextFile(new URL("../../web/settings/settings.css", import.meta.url));
  if (!css.includes(".list__head .list__state{flex:1 1 0;width:0;overflow:hidden")) throw new Error("rule missing");
});

Deno.test("list: ten rows, then Show all N; no button up to ten", async () => {
  await page(ids(10).map((_, i) => track(i + 1)));
  eq([visible().length, more()], [10, null], "ten songs");
  await page(ids(24).map((_, i) => track(i + 1, i === 20 ? { file: "", dl_error: "gone" } : i === 22 ? { file: "" } : {})));
  eq(visible(), ids(10), "shortened");
  eq(more().textContent, "Show all 24 · 1 downloading · 1 failed", "text");
  eq(more().getAttribute("aria-expanded"), "false", "aria");
  more().click();
  eq([visible().length, more().textContent, more().getAttribute("aria-expanded")], [24, "Show less", "true"], "open");
  more().click();
  eq(visible(), ids(10), "shortened again");
});

Deno.test("list: a download event updates the counter in the button", async () => {
  await page(ids(12).map((_, i) => track(i + 1, i === 11 ? { file: "" } : {})));
  eq(more().textContent, "Show all 12 · 1 downloading", "loading");
  applyDownload({ yt_id: "v12", phase: "failed", error: "x" });
  eq(doc.querySelector("[data-trkretry=v12]")!.getAttribute("aria-label")!.startsWith("Retry: "), true, "with the song");
  eq(more().textContent, "Show all 12 · 1 failed", "failed");
  applyDownload({ yt_id: "v12", phase: "done" });
});

Deno.test("list: the playing song beyond the first ten stays visible", async () => {
  await page(ids(24).map((_, i) => track(i + 1)));
  state.np = { paused: false, source: "p", yt_id: "v17" };
  markPlayingTracks();
  eq(visible(), [...ids(10), "v17"], "shortened plus playing");
});

Deno.test("list: stays expanded when cards and rows are rebuilt", async () => {
  await page(ids(24).map((_, i) => track(i + 1)));
  more().click();
  state.playlists[0].name = "Renamed"; // different HTML -> cards rebuilt
  renderPlaylists(false);
  eq([visible().length, $("#trk-p").querySelectorAll(".list-more").length], [24, 1], "cards rebuilt");
  answer = () => ids(25).map((_, i) => track(i + 1)); // `playlists` event: one more song
  await renderTracks("p");
  eq([visible().length, more().textContent], [25, "Show less"], "rows rebuilt");
  collapse();
});

Deno.test("move: across the limit by key in a shortened list; full order, focus stays", async () => {
  await page(ids(24).map((_, i) => track(i + 1)));
  $('.trk[data-yt="v10"] .trk__grip').focus();
  doc.activeElement.fire("keydown", { key: "ArrowDown" });
  await settle();
  const want = ids(24);
  want.splice(9, 2, "v11", "v10");
  eq(sent, [["POST", "/api/v1/playlists/p/order", { order: want }]], "all 24 saved");
  eq(visible(), want, "expanded, new order");
  eq(doc.activeElement.closest(".trk")?.getAttribute("data-yt"), "v10", "focus on the same row");
  eq(doc.activeElement.classList.contains("trk__grip"), true, "on the handle");
  collapse();
});

Deno.test("move: within the first ten the list stays shortened, everything is saved", async () => {
  await page(ids(24).map((_, i) => track(i + 1)));
  $('.trk[data-yt="v2"] .trk__grip').focus();
  doc.activeElement.fire("keydown", { key: "ArrowUp" });
  await settle();
  const want = ["v2", "v1", ...ids(24).slice(2)];
  eq((sent[0][2] as { order: string[] }).order, want, "all 24");
  eq(visible(), want.slice(0, 10), "shortened");
});

Deno.test("move: focus is not taken back if it has moved elsewhere", async () => {
  await page(ids(5).map((_, i) => track(i + 1)));
  $('.trk[data-yt="v2"] .trk__grip').focus();
  doc.activeElement.fire("keydown", { key: "ArrowUp" });
  const other = $('.trk[data-yt="v5"] .trk__fav');
  other.focus();
  await settle();
  eq(doc.activeElement.closest(".trk")?.getAttribute("data-yt"), "v5", "the new focus stays");
});

Deno.test("move: a tap does not expand the list, dragging from 5 px does", async () => {
  await page(ids(24).map((_, i) => track(i + 1)));
  const lay = () => $("#trk-p").querySelectorAll(".trk").forEach((r, i) => r.rect = { ...r.rect, top: i * 50, height: 50 });
  lay();
  const grip = $('.trk[data-yt="v3"] .trk__grip');
  const at = (clientY: number) => ({ pointerId: 1, button: 0, clientY });
  grip.fire("pointerdown", at(125));
  grip.fire("pointermove", at(128));
  grip.fire("pointerup", at(128));
  await settle();
  eq([visible().length, sent.length], [10, 0], "tapped");
  grip.fire("pointerdown", at(125));
  grip.fire("pointermove", at(140));
  eq(visible().length, 24, "everything there while dragging");
  grip.fire("pointermove", at(730)); // before v16 (middle at 775)
  grip.fire("pointerup", at(730));
  await settle();
  const want = ids(24).filter((v) => v !== "v3");
  want.splice(want.indexOf("v16"), 0, "v3");
  eq((sent[0][2] as { order: string[] }).order, want, "order");
  collapse();
});

Deno.test("rows: every action is also in the menu; an open menu survives the poll", async () => {
  await page(ids(3).map((_, i) => track(i + 1, i === 2 ? { file: "" } : {})));
  const menu = (yt: string) => $(`.trk[data-yt="${yt}"] .pl-menu__pop`).children.map((c) => c.textContent);
  eq(menu("v1"), ["Play next", "Add to queue", "Add to favorites", "Open on YouTube", "Remove from playlist"], "done");
  eq(menu("v3"), ["Add to favorites", "Open on YouTube", "Remove from playlist"], "still loading");
  const btn = $('.trk[data-yt="v1"] [data-menu]');
  btn.click();
  answer = () => ids(4).map((_, i) => track(i + 1));
  await renderTracks("p");
  eq([btn.isConnected, btn.getAttribute("aria-expanded")], [true, "true"], "menu still there");
  answer = () => ({});
  $('.trk[data-yt="v1"] [data-favitem]').click();
  await settle();
  eq(sent.at(-1), ["POST", "/api/v1/playlists/p/tracks/v1/favorite", { favorite: true }], "favorite from the menu");
  eq($('.trk[data-yt="v1"] [data-trkfav]').getAttribute("aria-pressed"), "true", "star next to it");
  eq($('.trk[data-yt="v1"] [data-favitem]').textContent, "Remove from favorites", "entry");
});

Deno.test("card: Shuffle in the menu switches button and entry together", async () => {
  await page(ids(5).map((_, i) => track(i + 1)));
  answer = (_m, url) => url === "/api/v1/playlists" ? undefined : {}; // do not reload the cards
  $('.pl-menu__item[data-pl-mode="shuffle"]').click();
  await settle();
  eq(sent[0], ["POST", "/api/v1/playlists/p/modes", { shuffle: false }], "command");
  eq([
    $('.btn[data-pl-mode="shuffle"]').getAttribute("aria-pressed"),
    $('.pl-menu__item[data-pl-mode="shuffle"]').getAttribute("aria-checked"),
  ], ["false", "false"], "both");
});

Deno.test("Live TV: only 'Starting' during the retries, the error text only at the end", () => {
  doc.body.innerHTML = PLAYER + '<div id="livetv"></div><div id="ltv-stations"></div>';
  state.liveTv = [{ id: "x", title: "Channel", is_live: true }];
  state.amb = { source: "livetv:x" };
  const show = (o: Record<string, unknown>) => {
    state.np = { livetv: { id: "x", hls_url: null, error: null, retry_in_ms: null, ...o } };
    renderLiveTv();
    return [$("#livetv .trk__meta").textContent, !!doc.querySelector("#livetv [role=progressbar]")];
  };
  eq(show({ state: "starting" }), ["Starting …", true], "start");
  eq(show({ state: "error", error: "bot_check", retry_in_ms: 4000 }), ["Starting …", true], "attempt scheduled");
  eq(show({ state: "error", error: "bot_check", retry_in_ms: 0 }), ["Starting …", true], "attempt at once");
  eq(show({ state: "error", error: "bot_check" }), ["YouTube blocked playback (bot check)", false], "given up");
  eq(!!doc.querySelector("#livetv [data-ltv-play]"), true, "given up: Play starts again");
  const live = { livetv: { id: "x", hls_url: "u", height: 1080 } };
  eq([false, true].map((paused) => (state.np = { ...live, paused }, renderLiveTv(), $("#livetv .trk__meta").textContent)), ["Playing · 1080p", "Paused · 1080p"]);
  eq($('#livetv [data-menu="livetv:x"]').getAttribute("aria-label"), "Video options: Channel");
  Object.assign(state, { liveTv: null, np: null, amb: { source: "local" } });
});

Deno.test("load error: playlists, radio, Live TV and songs report it with Retry", async () => {
  doc.body.innerHTML = PLAYER + '<div id="playlists">loading …</div><div id="radio">loading …</div><div id="livetv">loading …</div><div id="ltv-stations"></div>';
  Object.assign(state, { radioStations: null, liveTv: null, playlists: [] });
  answer = () => undefined;
  await Promise.all([loadPlaylists(), loadRadio(), loadLiveTv()]);
  for (const id of ["playlists", "radio", "livetv"]) {
    const box = $("#" + id);
    if (!/^Could not load/.test(box.textContent)) throw new Error(id + ": " + box.textContent);
    eq(box.querySelector("[role=alert]") !== null, true, id + " reported");
  }
  answer = (_m, url) => url === "/api/v1/radio" ? [{ id: "radio:x", name: "Station X" }] : undefined;
  $("#radio [data-retry]").click();
  await settle();
  eq($("#radio").querySelectorAll(".trk").length, 1, "radio after Retry");
  $("#livetv [data-retry]").click();
  await settle();
  eq($("#livetv [data-retry]").disabled, false, "another error: Retry stays usable");
  answer = () => undefined;
  await loadRadio();
  eq($("#radio").querySelectorAll(".trk").length, 1, "a later error keeps the current state");

  await page([track(1)]);
  answer = () => undefined;
  await renderTracks("p");
  eq($("#trk-p").querySelectorAll(".trk").length, 1, "loaded songs stay");
});

Deno.test("menu: opens upwards when there is no room below", () => {
  const make = (top: number, h: number) => {
    const menu = new El(doc, "div");
    menu.innerHTML = '<button></button><div class="pl-menu__pop"></div>';
    const [btn, pop] = menu.children;
    btn.rect = { top, bottom: top + 32, left: 1200, right: 1232, height: 32 };
    Object.assign(pop, { offsetHeight: h, offsetWidth: 200 });
    positionMenu(menu, btn);
    return [pop.style.top, pop.style.left];
  };
  eq(make(100, 300), ["137px", "1032px"], "room: below");
  eq(make(600, 300), ["295px", "1032px"], "no room: above");
  eq(make(200, 900), ["8px", "1032px"], "taller than the window: at the top edge");
});

Deno.test("menu: Escape closes it and returns the focus to the button", async () => {
  await page([track(1)]);
  const btn = $(".trk [data-menu]");
  btn.click();
  $(".trk .pl-menu__pop").querySelectorAll(".pl-menu__item").forEach((i) => i.offsetHeight = 40);
  const key = (k: string) => windowHandlers.keydown({ key: k, preventDefault() {}, stopPropagation() {} });
  key("ArrowDown");
  eq(doc.activeElement.textContent, "Play next", "first entry");
  key("ArrowUp");
  eq(doc.activeElement.textContent, "Remove from playlist", "wraps around");
  key("Escape");
  eq([doc.activeElement === btn, btn.getAttribute("aria-expanded")], [true, "false"], "closed");
});

Deno.test("live tv: directory with countries and star", async () => {
  doc.body.innerHTML = PLAYER + '<div id="livetv"></div><div id="ltv-stations"></div>';
  const stations = [
    ...Array.from({ length: 12 }, (_, i) => ({ id: "tv-de" + i, title: "Regional " + i, group: "Germany" })),
    { id: "tv-daserste", title: "Das Erste", group: "Germany" },
    { id: "tv-munchen0", title: "München TV", group: "Germany" },
    { id: "tv-onetvlib", title: "One TV", group: "Lebanon" },
    { id: "tv-tvonexxx", title: "TV One", group: "Lebanon" },
  ];
  let saved: Record<string, unknown>[] = [];
  let gets = 0, broken = true;
  answer = (method, url, body) => {
    if (url === "/api/v1/livetv/stations") {
      gets++;
      return broken ? undefined : stations;
    }
    if (url === "/api/v1/ambient") return state.amb;
    if (url === "/api/v1/livetv" && method === "GET") return saved;
    if (url === "/api/v1/livetv") {
      const s = stations.find((x) => x.id === (body as { station: string }).station)!;
      const row = { ...s, is_live: true, station: true };
      saved = [...saved, row];
      return row;
    }
    if (method === "DELETE") saved = saved.filter((s) => !url.endsWith(String(s.id)));
    return {};
  };
  sent.length = 0;
  state.amb = { source: "local" };
  state.np = { paused: false };
  state.liveTv = null;
  await loadLiveTv();
  await settle();
  const box = $("#ltv-stations");
  const titles = () => box.querySelectorAll(".trk__title").map((t) => t.textContent);
  eq([gets, titles()], [0, []], "collapsed: nothing loaded");

  // Load error: the notice survives the next poll, Retry loads.
  box.querySelector("[data-tog]")!.click();
  await settle();
  renderStations();
  eq(box.querySelectorAll("[data-retry]").length, 1, "load error");
  broken = false;
  box.querySelector("[data-retry]")!.click();
  await settle();
  const heads = () => box.querySelectorAll("[data-ltv-group]").map((g) => g.textContent);
  eq([heads(), titles()], [["Germany14", "Lebanon2"], []], "countries collapsed");

  // Accordion: the focus stays on the country, long countries are shortened.
  const country = (i: number) => box.querySelectorAll("[data-ltv-group] [data-tog]")[i];
  country(0).click();
  eq([titles().length, box.querySelector(".list-more")!.textContent], [14, "Show all 14"], "Germany");
  country(1).focus();
  country(1).click();
  eq([titles(), country(1).getAttribute("aria-expanded"), country(0).getAttribute("aria-expanded")], [["One TV", "TV One"], "true", "false"], "Lebanon");
  eq(doc.activeElement === country(1), true, "focus stays");

  // Search (search.js): ignores accents, needs all words, prefix matches first; a single request.
  const found = (q: string) => matchStations(q).map((x: { title: string }) => x.title);
  eq(found("tv one"), ["TV One", "One TV"], "order");
  eq(found("MUNCHEN"), ["München TV"], "accents");
  eq(found("zdf"), [], "nothing found");
  eq(gets, 2, "one failure, one request");

  // The star saves and removes; the channel appears at the top of the card.
  country(0).click();
  const star = () => box.querySelector('[data-ltv-fav="tv-daserste"]')!;
  eq(star().getAttribute("aria-pressed"), "false", "star off");
  star().click();
  await settle();
  eq([star().getAttribute("aria-pressed"), $("#livetv .trk__title").textContent], ["true", "Das Erste"], "saved");
  eq($("#livetv").querySelectorAll("[data-menu]").length, 0, "channel: star instead of a menu");
  $("#livetv [data-ltv-fav]").click();
  await settle();
  eq([star().getAttribute("aria-pressed"), $("#livetv").querySelectorAll(".trk").length], ["false", 0], "removed");
  // The star lights up even if another view is reloading the list right now.
  const calls = [...sent];
  star().click();
  await Promise.resolve();
  const other = loadLiveTv();
  await settle();
  await other;
  eq(star().getAttribute("aria-pressed"), "true", "saved despite the overtaking request");
  star().click();
  await settle();
  sent.splice(0, sent.length, ...calls);
  eq(sent, [["POST", "/api/v1/livetv", { station: "tv-daserste" }], ["DELETE", "/api/v1/livetv/tv-daserste", undefined]], "calls");

  // Star removed by keyboard: the focus never lands on the star of another channel.
  saved = ["tv-daserste", "tv-onetvlib", "tv-tvonexxx"].map((id) => ({ ...stations.find((s) => s.id === id)!, is_live: true, station: true }));
  await loadLiveTv();
  const second = $("#livetv").querySelectorAll("[data-ltv-fav]")[1];
  second.focus();
  second.click();
  second.click(); // a double click counts once
  await settle();
  eq([sent.length, doc.activeElement === $("#livetv [data-tog]")], [3, true], "focus on the header");
  saved = [];
  sent.length = 2;
  await loadLiveTv();

  // Playing without a star: the row shows the start and then Stop.
  box.querySelector('[data-ltv-play="tv-daserste"]')!.click();
  await settle();
  eq(sent[2].slice(0, 2), ["POST", "/api/v1/livetv/tv-daserste/play"], "Play");
  state.np = { paused: false, livetv: { id: "tv-daserste", state: "playing", hls_url: "/x", height: 1080 } };
  renderLiveTv();
  eq($("#livetv").querySelectorAll("[data-ltv-stop]").length, 0, "YouTube fallback: nothing extra without station");
  state.np.livetv.station = true;
  state.np.livetv.title = "Das Erste · Tagesschau";
  renderLiveTv();
  eq([$("#livetv .trk__title").textContent, $("#livetv [data-ltv-fav]").getAttribute("aria-pressed")], ["Das Erste · Tagesschau", "false"], "playing without a star: at the top with Stop");
  eq([$('#ltv-stations [data-row="tv-daserste"] .trk__meta').textContent, box.querySelectorAll("[data-ltv-stop]").length], ["Playing · 1080p", 1], "playing");
});

Deno.test("history: ten entries; filter and poll work on the whole list", async () => {
  const { loadHistory, init: initHistory } = await import(JS + "history.js");
  historyPage();
  initHistory();
  const row = (i: number) => ({
    ts: 1_700_000_000 + i, category: i % 2 ? "light" : "desk", actor: "manual", source: "intern", action: "on", detail: "d" + i, result: "ok",
  });
  let count = 40;
  answer = (_m, url) => {
    const cat = new URL(url, "http://x").searchParams.get("category");
    return Array.from({ length: count }, (_, i) => row(i)).filter((r) => !cat || r.category === cat);
  };
  const seen = () => {
    const box = $("#hist"), limited = box.classList.contains("is-limited");
    return box.querySelectorAll("tbody tr").filter((r) => !limited || !r.classList.contains("is-over")).length;
  };
  const btn = () => $("#hist .list-more");
  await loadHistory();
  eq([seen(), btn().textContent, $("#hist .list__badge").textContent], [10, "Show all 40", "40"], "shortened");
  btn().click();
  btn().focus();
  count = 41; // 5 s poll with a new event
  await loadHistory();
  eq([seen(), btn().textContent, doc.activeElement === btn()], [41, "Show less", true], "stays open, focus stays");
  Object.assign($("#hist_cat"), { value: "light" });
  $("#hist_cat").fire("change");
  await settle();
  eq([seen(), $("#hist .list__badge").textContent], [20, "20"], "filter, expanded");
  btn().click();
  eq([seen(), btn().textContent], [10, "Show all 20"], "filter, shortened");
  count = 12;
  await loadHistory();
  eq([seen(), btn()], [6, null], "no button up to ten");
});

Deno.test("history: the names of PiDash's own actions belong to their area; reported rows keep their words", async () => {
  const { loadHistory } = await import(JS + "history.js");
  historyPage();
  // [area, action, origin, detail] -> what the row says. The areas are the ones src/ logs with.
  const cases: [string, string, string, string, string][] = [
    ["settings", "saved", "intern", "", "Settings saved"],
    ["audio", "bt_volume", "snapserver", "40% · muted", "Volume|40% · Muted"],
    ["ambient", "ambient_source", "intern", "local", "Ambient source|local"],
    ["audio", "calibration-click", "intern", "", "Calibration click"],
    ["light", "blink_end", "intern", "ceiling", "Warning blink ended|ceiling"],
    // Written before the actions were renamed, by a version that could not migrate them.
    ["settings", "gespeichert", "intern", "", "Settings saved"],
    ["audio", "bt_lautstärke", "snapserver", "40% · stumm", "Volume|40% · Muted"],
    ["ambient", "quelle", "intern", "local", "Ambient source|local"],
    ["audio", "kalibrier-klick", "intern", "", "Calibration click"],
    ["light", "blink_ende", "intern", "ceiling", "Warning blink ended|ceiling"],
    // Another program reports the same word about something of its own.
    ["desk", "saved", "ingest", "preset 2", "saved|preset 2"],
    ["sensor", "bt_volume", "ingest", "40%", "bt_volume|40%"],
    ["desk", "ambient_source", "ingest", "", "ambient_source"],
    ["desk", "calibration-click", "ingest", "", "calibration-click"],
    ["desk", "blink_end", "ingest", "", "blink_end"],
    // The migration leaves its rows alone, and so does the page.
    ["desk", "gespeichert", "ingest", "", "gespeichert"],
    ["settings", "gespeichert", "ingest", "", "gespeichert"],
    ["ambient", "quelle", "ingest", "Bach", "quelle|Bach"],
    ["audio", "bt_lautstärke", "ingest", "40% · stumm", "bt_lautstärke|40% · stumm"],
    // Everything else as before.
    ["light", "on", "intern", "", "Light on"],
    ["desk", "move", "ingest", "", "Desk move"],
    ["settings", "add", "intern", "", "Device added"],
  ];
  answer = () => cases.map(([category, action, source, detail], i) => ({ ts: 1_700_000_000 + i, category, actor: "manual", source, action, detail: detail || null, result: "ok" }));
  await loadHistory();
  const said = $("#hist").querySelectorAll("tbody tr").map((r) => [r.querySelector(".a")!.textContent, r.querySelector(".d")?.textContent].filter(Boolean).join("|"));
  eq(said, cases.map((c) => c[4]));
});

Deno.test("history: PiDash's own details are words, a refused command is marked", async () => {
  const { loadHistory } = await import(JS + "history.js");
  historyPage();
  const cases: [string, string, string, string, string][] = [
    ["audio", "sleep", "Off", "ok", "Sleep timer|Off|ok"],
    ["audio", "sleep", "EndOfTrack", "ok", "Sleep timer|End of this song|ok"],
    ["audio", "sleep", "Minutes(30)", "ok", "Sleep timer|30 minutes|ok"],
    ["display", "config", "1 displays", "saved", "Displays saved|1 display|saved"],
    ["display", "config", "3 displays", "saved", "Displays saved|3 displays|saved"],
    ["display", "power", "d true", "nak", "Power|d true|refused!"],
    ["display", "power", "d true", "bad reply", "Power|d true|unclear answer!"],
    ["display", "power", "d true", "unreachable", "Power|d true|unreachable!"],
    ["audio", "prayer audio played", "Asr", "ok", "Call to prayer played|Asr|ok"],
  ];
  answer = () => cases.map(([category, action, detail, result], i) => ({ ts: 1_700_000_000 + i, category, actor: "manual", source: "engine", action, detail, result }));
  await loadHistory();
  const rows = $("#hist").querySelectorAll("tbody tr");
  eq(rows.map((r) => [".a", ".d", ".hist-result"].map((q) => r.querySelector(q)!.textContent).join("|") + (r.querySelector(".hist-result.bad") ? "!" : "")), cases.map((c) => c[4]));
  eq(rows.filter((r) => r.querySelector(".src-tag")).length, 0, "the engine is PiDash itself");
});

Deno.test("history: the renamed actions have a name in every language, under their area", () => {
  const own = ["audio:bt_volume", "settings:saved", "ambient:ambient_source", "audio:calibration-click", "light:blink_end"];
  for (const lang of LANGUAGES) {
    const file = Deno.readTextFileSync(new URL(JS + "i18n/" + lang + ".js", import.meta.url));
    const act = JSON.parse(file.slice(file.indexOf("{"), file.lastIndexOf("}") + 1)).hist.act;
    for (const k of own) eq([typeof act[k], k.split(":")[1] in act], ["string", false], lang + " " + k);
  }
});

Deno.test("room climate: choose a room per wall display", async () => {
  const { loadClimate, init } = await import(JS + "climate.js");
  doc.body.innerHTML = '<div id="climate"></div>';
  init();
  const asked: string[] = [];
  let data: unknown = { rooms: ["Office"], walls: [] };
  answer = (m, url) => {
    asked.push(m + " " + url);
    return m === "PUT" ? null : data;
  };
  const text = () => $("#climate").textContent;
  await loadClimate();
  eq(text().includes("No wall display"), true, "empty but explained");
  const wall = (o: unknown) => Object.assign({ address: "10.0.0.1", name: null, room: null, connected: true, temp_c: null, humidity: null }, o);
  data = { rooms: ["Office"], walls: [
    wall({ name: "wall-1", room: "Attic <1>", connected: false }), wall({ address: "10.0.0.2", room: "Office", temp_c: 21.46, humidity: 45 }),
  ] };
  await loadClimate();
  eq($("#climate").querySelectorAll(".trk__title").map((e) => e.textContent), ["wall-1", "10.0.0.2"]);
  eq($("#climate").querySelectorAll(".trk__meta").map((e) => e.textContent), [
    "10.0.0.1 · Not connected · No sensor value in this room yet", "Connected · 21.5 °C · 45%",
  ]);
  const options = $("#climate").querySelectorAll("select")[0].querySelectorAll("option");
  eq(options.map((o) => [o.textContent, o.hasAttribute("selected")]), [["None", false], ["Office", false], ["Attic <1>", true]], "an unknown room stays");
  sent.length = 0;
  for (const value of ["Office", ""]) {
    const sel = $("#climate").querySelectorAll("select")[0];
    Object.assign(sel, { value });
    sel.fire("change");
    await settle();
  }
  eq(sent, [["PUT", "/api/v1/climate/walls/10.0.0.1", { room: "Office" }], ["PUT", "/api/v1/climate/walls/10.0.0.1", { room: null }]]);
});

Deno.test("rooms: one card per room, a missing value stays a dash, an outage hides them", async () => {
  const { loadRooms } = await import(JS + "rooms.js");
  doc.body.innerHTML = '<div id="home-rooms"></div>';
  let rooms: unknown = [
    { room: "Living <1>", temp_c: 23, humidity: null }, { room: "Office", temp_c: 21.46, humidity: 45.4 },
  ];
  answer = () => rooms;
  const cards = () => $("#home-rooms").querySelectorAll(".kpi").map((c) =>
    [".kpi__label", ".kpi__room", ".kpi__value"].map((q) => c.querySelector(q)?.textContent ?? ""));
  await loadRooms();
  eq(cards(), [["Living <1>", "–", "23.0°C"], ["Office", "45% humidity", "21.5°C"]]);
  rooms = undefined;
  await loadRooms();
  eq(cards().length, 2, "a single failure keeps the values");
  for (let i = 0; i < 2; i++) await loadRooms();
  eq(cards().length, 0, "do not show old values as current");
});

Deno.test("help: names which drive is meant", async () => {
  const { loadSystem } = await import(JS + "sysinfo.js");
  doc.body.innerHTML = '<div id="sys-box"></div><div id="sys-details"></div>';
  answer = (_m, url) => url === "/api/v1/status" ? { media_disk: { total_bytes: 100e9, avail_bytes: 26e9 } }
    : { mem_used_mb: 512, mem_total_mb: 8192, disk_percent: 22, disk_used_gb: 11, disk_total_gb: 50 };
  await loadSystem();
  const tile = $("#sys-box").querySelectorAll(".sys-tile")[2];
  eq([tile.querySelector(".sys-tile__label")!.textContent, tile.querySelector(".sys-tile__sub")!.textContent], ["System storage", "11.0 / 50.0 GB"]);
  eq($("#sys-box").querySelectorAll(".sys-tile")[1].querySelector(".sys-tile__sub")!.textContent, "0.5 / 8.0 GB", "same unit as the drive");
  eq($("#sys-details").querySelectorAll(".sysdl__row").at(-1)!.textContent, "Music storage26.0 GB free");
});

Deno.test("speakers: the list says who plays, who is missing and whose delay is set; the numbers are under Details", async () => {
  const { loadSync, init } = await import(JS + "sync.js");
  doc.body.innerHTML = '<div id="sync-clients"></div><div id="sync-details"></div><input type="checkbox" id="normalize">';
  const c = (id: string, latency_ms: number, o = {}) => ({ id, name: "S" + id, host: "h" + id, connected: true, latency_ms, state: "connected", ...o });
  const gone = { connected: false, state: "missing" }, web = { host: "Snapweb client" };
  let clients = [c("1", 20), c("2", 35), c("3", 0), c("4", 0, { ...web, state: "double" }), c("5", 0, gone), c("6", 0, { ...web, connected: false, state: "stale" }), c("7", 0, web), c("8", 0, { ...gone, own: true })];
  const asked: string[] = [];
  let refuse = false;
  answer = (method, url) => {
    if (method === "DELETE") { asked.push(url); if (refuse) return undefined; clients = clients.filter((x) => x.id !== "5"); return null; }
    return { clients, baseline: { 1: { latency_ms: 20 }, 2: { latency_ms: 30 } } };
  };
  await loadSync();
  const rows = () => $("#sync-clients").querySelectorAll(".trk").map((r) => r.textContent);
  eq(rows(), ["S1delay set", "S2delay not set", "S3connected", "S5not connectedRemove", "S7connected", "S8not connected"], "a browser alone on its machine is a speaker; a muted or replaced one is not; a speaker of the device cannot be removed");
  eq($("#sync-clients").querySelector(".list__badge")!.textContent, "4", "only those that play are counted");
  eq($("#sync-clients").textContent.includes("ms"), false);
  eq(/in sync|synchron/i.test($("#sync-clients").textContent), false, "nothing measures that");
  eq($("#sync-details").querySelectorAll(".sr").map((r) => r.querySelector(".badge")?.textContent ?? ""), ["", "Drift +5 ms", "no baseline", "not connected", "no baseline", "not connected", "muted"]);
  // Gone for good: the owner removes it after being asked, and the list follows.
  init();
  const button = () => $("#sync-clients").querySelector("[data-forget]")!;
  eq([button().getAttribute("data-forget"), button().getAttribute("aria-label")], ["5", "Remove S5"]);
  const dialog = () => doc.querySelector(".pl-modal");
  button().click();
  await settle();
  eq([dialog()!.querySelector("#pl-modal-t")!.textContent, asked], ["Remove “S5”?", []], "one click removes nothing");
  dialog()!.querySelector(".pl-modal__cancel")!.click();
  await settle();
  eq([dialog(), asked, rows().length], [null, [], 6], "cancelled");
  // The device refuses: the dialog stays and says why.
  refuse = true;
  button().click();
  dialog()!.querySelector(".pl-modal__ok")!.click();
  await settle();
  eq([dialog()!.querySelector(".pl-modal__err")!.textContent, rows().length], ["broken", 6]);
  refuse = false;
  dialog()!.querySelector(".pl-modal__ok")!.click();
  await settle();
  eq([dialog(), asked, rows().length], [null, ["/api/v1/audio/sync/5?actor=manual", "/api/v1/audio/sync/5?actor=manual"], 5]);
});

Deno.test("local ambient: only plays when a file is really running", async () => {
  await page([]);
  const local = () => ($("[data-pl=local] .pl-eq") ? "playing" : "silent") + "/" + !!$("[data-pl=local] [data-pl-pause]");
  // As in `dto` (src/now_playing.rs): the title is "Local ambient" even without a file.
  const now = (source: string, paused: boolean) => (state.np = { source, paused, title: "Local ambient", yt_id: "" }, renderPlaylists(false), local());
  eq(now("", false), "silent/false", "no file there");
  eq(now("local", false), "playing/true");
  eq(now("local", true), "silent/false", "paused");
});

Deno.test("rename: cancel and errors show the name again", async () => {
  await page([track(1)]);
  const name = () => $('.list[data-pl="p"] .list__name')?.textContent;
  const edit = (value: string, key: string) => {
    $("[data-rename=p]").click();
    const input = $(".list__rename");
    input.value = value;
    input.fire("keydown", { key });
  };
  edit("New", "Escape");
  eq(name(), "List", "at once");
  await settle();
  eq(name(), "List", "after loading");
  answer = () => undefined;
  edit("New", "Enter");
  eq(name(), "New", "at once");
  await settle();
  eq([name(), !!doc.querySelector(".list__rename")], ["List", false], "failed, and so did loading");
});

Deno.test("menu: what arrived meanwhile appears after closing", async () => {
  await page([track(1)]);
  $('.trk[data-yt="v1"] [data-menu]').click();
  state.playlists = [...state.playlists, { id: "q", name: "Second", track_count: 0 }];
  await loadPlaylists();
  await settle();
  eq(!!doc.querySelector('.list[data-pl="q"]'), false, "the menu stays open");
  doc.body.click();
  await new Promise((r) => setTimeout(r, 1100));
  await settle();
  eq(!!doc.querySelector('.list[data-pl="q"]'), true, "caught up");
});
