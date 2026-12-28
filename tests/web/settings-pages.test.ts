// Search, favorites on Home, prayer and place settings, desk and status dot against the real
// app.html and a small made-up server.
import { Doc, loadApp } from "./dom.ts";
import { eq, FakeClock, flush, setGlobals } from "./fakes.ts";

const clock = new FakeClock();
const doc = new Doc();
const sent: [string, string, unknown][] = [];
const gets: string[] = [];
const store: Record<string, string> = {};
let answer: (url: string, method: string, body: unknown) => unknown = () => ({});
Date.now = () => clock.now;
const onNowPlaying: (() => void)[] = [];
setGlobals({
  document: doc,
  location: { pathname: "/home", hash: "" },
  innerWidth: 1280,
  innerHeight: 800,
  addEventListener: (t: string, fn: () => void) => { if (t === "pidash:nowplaying") onNowPlaying.push(fn); },
  dispatchEvent: (e: Event) => { if (e.type === "pidash:nowplaying") onNowPlaying.forEach((fn) => fn()); return true; },
  localStorage: { getItem: (k: string) => store[k] ?? null, setItem: (k: string, v: string) => store[k] = v },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  fetch: async (url: string, init: { method: string; body?: string; signal?: AbortSignal }) => {
    const body = init.body ? JSON.parse(init.body) : undefined;
    if (init.method === "GET") gets.push(url);
    else sent.push([init.method, url, body]);
    const data = await answer(url, init.method, body);
    if (init.signal?.aborted) throw new DOMException("x", "AbortError");
    const [out, status] = data instanceof Fail ? [{ error: { message: data.text } }, data.status] : [data, 200];
    return new Response(JSON.stringify(out), { status });
  },
});
class Fail {
  constructor(public status: number, public text = "broken") {}
}
loadApp(doc, "/home");
doc.documentElement.dataset.has = "desk displays hue ikea lights sunrise";
const JS = "../../web/settings/js/";
const { state } = await import(JS + "state.js");
const { onClick } = await import(JS + "clicks.js");
const { handlePlayerClick, handleRowClick } = await import(JS + "player-clicks.js");
const { initAudioClicks } = await import(JS + "audio-clicks.js");
const { initSearch, clearSearch } = await import(JS + "search.js");
const { loadFavs, renderFavs, loadPrayer, paintPrayer } = await import(JS + "home.js");
const { init: initPrayers } = await import(JS + "prayers.js");
const { init: initSettingsForm, loadSettings } = await import(JS + "settings-form.js");
const { initDesk, loadDesk } = await import(JS + "desk.js");
const { initLamps, lampKinds, loadLamps, showLamps } = await import(JS + "lamps.js");
const { initProblems } = await import(JS + "problems.js");
const { connectLists } = await import(JS + "lists.js");
const { initSunrise, onSunrise } = await import(JS + "sunrise.js");
const { loadSunrise } = await import(JS + "sunrise-state.js");
const { initPlayer, applyNowPlaying } = await import(JS + "player.js");
const { initVolume, applyVolumeSnapshot } = await import(JS + "volume.js");
const { initNav } = await import(JS + "nav.js");
onClick(handlePlayerClick);
onClick(handleRowClick, true);
initAudioClicks();
initLamps();
connectLists({ paint: renderFavs, sunrise: onSunrise });

const $ = (s: string) => doc.querySelector(s)!;
const texts = (s: string) => doc.querySelectorAll(s).map((e) => e.textContent);

/* ---- Search ---- */
const SEARCH: Record<string, unknown> = {
  "/api/v1/library": { playlists: [{ id: "p", name: "Calm", tracks: [{ yt_id: "s1", title: "Jazz at night", duration: 60 }, { yt_id: "s2", title: "Rain", duration: 60 }] }] },
  "/api/v1/livetv/stations": [
    { id: "tv-jazz", title: "Jazz TV", group: "France" },
    ...Array.from({ length: 150 }, (_, i) => ({ id: "tv-x" + i, title: "Channel " + i, group: "Germany" })),
  ],
  "/api/v1/ambient": { source: "local" },
};
const groups = () => texts("#search-results .list__name");
let field = $("#lib-search");
const type = (v: string) => {
  field.value = v;
  field.fire("input");
};
function searchPage(path: string) {
  loadApp(doc, path);
  clock.now += 60_000;
  field = $("#lib-search");
  state.radioStations = [{ id: "radio:jazz", name: "90s90s Jazz", hay: "90s90s jazz" }];
  state.playlists = [{ id: "p", name: "Calm" }];
  state.liveTv = [];
  state.amb = { source: "local" };
  sent.length = gets.length = 0;
  initSearch();
}
const yt = () => gets.filter((u) => u.startsWith("/api/v1/youtube/search"));

Deno.test("search: one field finds songs, radio, TV and YouTube; every result has Play", async () => {
  searchPage("/listen");
  const hits = [{ yt_id: "y1", title: "Jazz Live", channel: "C", views: 1200, duration: 5 }];
  answer = (u) => u.startsWith("/api/v1/youtube") ? hits : SEARCH[u] ?? {};
  type("jazz");
  await clock.advance(150);
  eq(groups(), ["Your songs", "Radio stations", "TV channels", "YouTube"], "at once, YouTube still without results");
  eq([yt().length, $("#layout").hidden, $("#search-clear").hidden], [0, true, false], "the page steps back");
  await clock.advance(450);
  eq(yt(), ["/api/v1/youtube/search?q=jazz"], "after the typing pause");
  eq(texts("#search-results .trk__title"), ["Jazz at night", "90s90s Jazz", "Jazz TV", "Jazz Live"], "results");
  const r = $("#search-results");
  eq([".trk[data-yt=s1]", "[data-play-src]", '[data-ltv-play="tv-jazz"]', "[data-ytplay=y1]"].map((s) => !!r.querySelector(s)), Array(4).fill(true), "play");
  eq($("#search-status").textContent, "1 song, 1 radio station, 1 TV channel, 1 YouTube result", "announcement");

  r.querySelector(".trk[data-yt=s1] .trk__title")!.click();
  await flush();
  eq(sent.at(-1)?.slice(0, 2), ["POST", "/api/v1/playlists/p/tracks/s1/play"], "song");
  r.querySelector("[data-play-src]")!.click();
  await flush();
  eq(sent.at(-1), ["POST", "/api/v1/ambient?actor=manual", { source: "radio:jazz" }], "radio");
  $("#search-results [data-ltv-play]").click();
  await flush();
  eq(sent.at(-1)?.slice(0, 2), ["POST", "/api/v1/livetv/tv-jazz/play"], "TV");

  $("#search-clear").click();
  eq([$("#layout").hidden, $("#search-results").hidden, field.value], [false, true, ""], "cleared");
});

Deno.test("search: the first results bring the field to the top once, the player above fills the screen", async () => {
  searchPage("/listen");
  answer = (u) => SEARCH[u] ?? {};
  let moved = 0;
  $("#search").scrollIntoView = () => moved++;
  type("jazz");
  await clock.advance(150);
  type("jazz at");
  await clock.advance(700);
  eq(moved, 1);
  $("#search-clear").click();
  eq(moved, 1, "cleared: the page stays");
  const css = Deno.readTextFileSync(new URL("../../web/settings/settings.css", import.meta.url));
  eq(css.includes("#search:has(> .search-res:not([hidden]))"), true, "few results: still room to scroll");
});

Deno.test("header on the phone: the count of problems leaves room for the logo", () => {
  const css = Deno.readTextFileSync(new URL("../../web/settings/settings.css", import.meta.url));
  eq(/^ *\.gh-apistatus \.pd-status__label\{position:absolute;width:1px/m.test(css), true, "only read out");
});

Deno.test("search: long groups are shortened", async () => {
  searchPage("/listen");
  type("c");
  await clock.advance(150);
  const box = $("[data-list=search-tv]");
  eq([box.querySelectorAll(".trk").length, /first 100/.test(box.textContent)], [100, true], "at most 100 in the document");
  clearSearch();
});

Deno.test("search: YouTube never per keystroke, never below three characters; old answers expire", async () => {
  searchPage("/listen");
  const late: Record<string, (v: unknown) => void> = {};
  answer = (u) => u.startsWith("/api/v1/youtube") ? new Promise((r) => late[decodeURIComponent(u.split("q=")[1])] = r) : SEARCH[u] ?? {};
  for (const v of ["r", "ra"]) type(v), await clock.advance(700);
  eq(yt().length, 0, "too short");
  for (const v of ["rai", "rain", "rainy"]) type(v), await clock.advance(100);
  await clock.advance(600);
  eq(yt(), ["/api/v1/youtube/search?q=rainy"], "one request per typing pause");
  type("rainy x");
  field.fire("keydown", { key: "Enter" });
  await flush();
  eq(yt().length, 2, "Enter at once");
  late["rainy x"]([{ yt_id: "new", title: "New" }]);
  await flush();
  late["rainy"]([{ yt_id: "old", title: "Old" }]);
  await flush();
  eq(doc.querySelectorAll("#search-results [data-ytplay]").map((b) => b.dataset.ytplay), ["new"], "old answer discarded");
  await clock.advance(2000);
  eq(yt().length, 2, "no straggler");
  clearSearch();
});

Deno.test("search: a YouTube result plays through Live TV, even if it is already listed there", async () => {
  for (const status of [200, 409, 400]) {
    searchPage("/listen");
    answer = (u, m) =>
      u.startsWith("/api/v1/youtube") ? [{ yt_id: "y1", title: "Clip" }]
        : u === "/api/v1/livetv" && m === "POST" && status !== 200 ? new Fail(status) : SEARCH[u] ?? {};
    type("clip");
    await clock.advance(600);
    $("[data-ytplay=y1]").click();
    await flush();
    const calls = sent.map((s) => s[1]);
    eq(sent[0], ["POST", "/api/v1/livetv", { url: "https://www.youtube.com/watch?v=y1" }], "add");
    eq(calls.includes("/api/v1/livetv/y1/play"), status !== 400, "status " + status);
    clearSearch();
  }
});

/* ---- Sunrise TV ---- */
Deno.test("Sunrise TV: remote control, channels and guide", async () => {
  loadApp(doc, "/listen");
  // deno-lint-ignore no-explicit-any
  let s: any = { open: null, screens: 0, volume: 100, playing: {} };
  const now = Math.floor(clock.now / 1000);
  answer = (u, m) => {
    if (m === "POST"){
      if (u.endsWith("/open")) s = { ...s, open: 1 };
      if (u.endsWith("/close")) s = { ...s, open: null, screens: 0 };
      if (u.endsWith("/play")) s = { ...s, open: 1, screens: 2, pos: 5, playing: { channel: "SV1", name: "SRF 1", title: "Tagesschau", start: now - 60, end: now + 60, time: now, live: true } };
      return null;
    }
    if (u.endsWith("/channels")) return [{ id: "SV1", name: "SRF 1", number: 1, now: "Tagesschau" }, { id: "SV2", name: "Télé <b>", number: 2, now: null }];
    if (u.includes("/programme")) return [{ id: "e1", title: "Earlier", start: now - 7200, end: now - 60 }, { id: "e2", title: "Tagesschau", start: now - 60, end: now + 60 }];
    return s;
  };
  initSunrise();
  await loadSunrise();
  const text = () => $("#sunrise .trk__meta").textContent;
  eq(text(), "On all screens, in sync");
  sent.length = 0;
  $("#sunrise [data-sunrise]").click();
  eq(text(), "Opening on the screens …", "at once");
  await flush();
  clock.now += 16000;
  await loadSunrise();
  eq(text(), "No screen answers. Is the PiDash TV extension installed there?");
  $("#sr-channels [data-sr-channels]").click();
  await flush();
  eq(doc.querySelectorAll("#sr-channels .trk").length, 2);
  $('#sr-channels [data-sr-channel="SV1"]').click();
  await flush();
  eq($("#sunrise .trk__title").textContent, "SRF 1 · Tagesschau");
  eq(text().endsWith(" · Live"), true, text());
  named("#sunrise [data-sr]");
  for (const b of doc.querySelectorAll("#sunrise [data-sr]")){ b.click(); await flush(); }
  eq($('#sr-channels [data-row="sr-SV1"] .pl-play').hasAttribute("data-sunrise"), true, "the playing channel offers Stop");
  $("#sunrise [data-sr-guide]").click();
  await flush();
  eq(doc.querySelectorAll("#sunrise [data-sr-event]").map((e) => e.getAttribute("data-sr-event")), ["e2", "e1"], "newest first");
  $('#sunrise [data-sr-event="e1"]').click();
  await flush();
  $("#sunrise [data-sunrise]").click();
  await flush();
  eq(text(), "On all screens, in sync");
  eq(sent.map((x) => [x[1].split("/").pop(), x[2]]), [
    ["open", undefined], ["play", { channel: "SV1" }],
    ...["start", { seek: -600 }, { seek: -30 }, "pause", { seek: 30 }, { seek: 600 }, "live"].map((c) => ["control", c]),
    ["play", { channel: "SV1", event: "e1" }], ["close", undefined],
  ]);
});

/** The accessible name contains every visible text (voice control). */
function named(sel: string){
  for (const b of doc.querySelectorAll(sel)) {
    const name = b.getAttribute("aria-label")!.toLowerCase(), parts = b.querySelectorAll("span").filter((x) => !x.querySelector("span"));
    for (const t of (parts.length ? parts : [b]).map((x) => x.textContent.trim().toLowerCase())) eq(name.includes(t), true, name + " without " + t);
  }
}

/* ---- Home ---- */
Deno.test("home: favorite tiles for playlists, starred radio and TV; a tap plays, another pauses", async () => {
  loadApp(doc, "/home");
  const lists: Record<string, unknown> = {
    "/api/v1/playlists": [{ id: "p", name: "Calm" }],
    "/api/v1/favorites": [{ yt_id: "a" }, { yt_id: "b" }],
    "/api/v1/radio": [{ id: "radio:a", name: "Starred", favorite: true }, { id: "radio:b", name: "Plain", favorite: false }],
    "/api/v1/livetv": [{ id: "tv-x", title: "Channel" }],
    "/api/v1/ambient": { source: "p" },
  };
  answer = (u) => lists[u] ?? {};
  state.amb = { source: "local" };
  state.np = { paused: false };
  await loadFavs();
  eq(texts(".fav__name"), ["Sunrise TV", "Favorites", "Calm", "Starred", "Channel"]);
  named(".fav");
  eq(state.radioStations[0].hay, "starred", "can be found by the search");
  sent.length = 0;
  $('.fav[data-fav="p"]').focus();
  $('.fav[data-fav="p"]').click();
  eq($('.fav[data-fav="p"]').classList.contains("fav--on"), true, "marked at once");
  eq(doc.activeElement.dataset.fav, "p", "focus stays");
  await flush();
  $('.fav[data-fav="p"]').click();
  await flush();
  eq(sent, [
    ["POST", "/api/v1/ambient?actor=manual", { source: "p" }],
    ["POST", "/api/v1/audio/transport?actor=manual", { action: "pause" }],
  ], "commands");
  $('.fav[data-fav="livetv:tv-x"]').click();
  await flush();
  eq(sent.at(-1)?.slice(0, 2), ["POST", "/api/v1/livetv/tv-x/play"], "TV");
});

Deno.test("home: the next prayer counts down with the device's clock and then fetches the one after it", async () => {
  let day = { server_epoch: 1000, next: { epoch: 1000 + 3 * 3600 + 5 * 60, label: "Asr", time: "14:24" } };
  answer = () => day;
  await loadPrayer();
  eq([$("#next-time").textContent, $("#next-label").textContent], ["14:24", "Asr · in 3 h 5 min"]);
  clock.now += 3 * 3600_000;
  paintPrayer();
  eq($("#next-label").textContent, "Asr · in 5 min", "keeps counting locally");
  day = { server_epoch: 20000, next: { epoch: 20060, label: "Maghrib", time: "16:40" } };
  clock.now += 5 * 60_000;
  paintPrayer();
  await flush();
  eq($("#next-label").textContent, "Maghrib · in 1 min", "the next one");
});

Deno.test("calls: the row of the next prayer names the minute the home page names", async () => {
  // After Isha on 24 December in Zurich: today's Fajr was at 06:30, the next call is at 06:31.
  const times = { fajr: "06:30", sunrise: "08:11", dhuhr: "12:30", asr: "14:11", maghrib: "16:42", isha: "18:20" };
  const next = { epoch: 1000 + 6 * 3600, label: "Fajr", time: "06:31" };
  const { loadPrayerTimes } = await import(JS + "prayers.js");
  initPrayers();
  const shown = async (server_epoch: number) => {
    answer = () => ({ server_epoch, times, next });
    await loadPrayer();
    await loadPrayerTimes();
    return [$("#next-time").textContent, $("#time-fajr").textContent, $("#time-dhuhr").textContent];
  };
  eq(await shown(1000), ["06:31", "06:31", "12:30"]);
  eq(await shown(next.epoch), ["–", "06:30", "12:30"], "an answer from after the call names no next prayer");
});

Deno.test("lights: one switch per room; an outage is explained in plain words", async () => {
  loadApp(doc, "/home");
  const lamp = (id: string, room: string, on: boolean) => ({ id, name: id, room, kind: "light", on });
  answer = (u) => u === "/api/v1/lights/devices" ? [lamp("a", "Bath", true), lamp("b", "Bath", false), lamp("c", "Hall", false)] : {};
  await loadLamps();
  eq(texts("#home-lights .trk__meta"), ["1 of 2 on", "All off"]);
  sent.length = 0;
  const sw = $("[data-home-room=Bath]");
  sw.checked = false;
  sw.fire("change");
  await flush();
  eq(sent.map((s) => [s[1], s[2]]), [
    ["/api/v1/light-devices/a?actor=manual", { action: "off" }],
    ["/api/v1/light-devices/b?actor=manual", { action: "off" }],
  ], "only this room");
  eq(texts("#home-lights .trk__meta")[0], "All off", "at once");
  clock.now += 20_000;
  answer = () => new Fail(503);
  await loadLamps();
  await loadLamps();
  eq(texts("#home-lights .trk__meta").length, 2, "a single failure keeps the state");
  await loadLamps();
  eq($("#home-lights .st-note").textContent, "Lights are offline", "permanent");
});

Deno.test("lights: a device without a connection is offline, does not count as on and cannot be switched", async () => {
  loadApp(doc, "/devices");
  const lamp = { room: "Bath", kind: "light", on: true, level: 40, can_level: true };
  answer = () => [
    { ...lamp, id: "x1", name: "Away", offline: true },
    { ...lamp, id: "x2", name: "Near" },
    { id: "x3", name: "Window", room: "Bath", kind: "sensor", sensor: "door", open: false, offline: true },
  ];
  await loadLamps();
  eq(texts("#lamps .trk__meta").map((t) => t.split(" · ")[0]), ["Offline", "On"], "lamps first");
  eq(doc.querySelectorAll('[data-dev="x1"] input').length, 0, "no sliders");
  eq(texts("#lamps .list__state")[0], "1 on");
  eq(lampKinds().map((k: { id: string; count: number }) => [k.id, k.count]), [["lights", 2], ["sensors", 1]], "only the kinds there are");
  showLamps("sensors");
  eq(texts("#lamps .trk__meta").map((t) => t.split(" · ")[0]), ["Offline"]);
  showLamps("plugs");
  eq(texts("#lamps .trk__title"), ["Away", "Near"], "a kind that is gone gives way to the first");
});

/* ---- Devices: desk ---- */
Deno.test("desk: one button requests the move and says plainly whether it will happen", async () => {
  loadApp(doc, "/devices");
  initDesk();
  for (const [reply, want] of [
    [{ routine_alive: true }, /then the desk moves/],
    [{ routine_alive: false }, /does not answer/],
    [new Fail(500), /did not get the request/],
  ] as [unknown, RegExp][]) {
    answer = () => reply;
    $("#desk-move").click();
    await flush();
    eq(want.test($("#desk-note").textContent), true, $("#desk-note").textContent);
    eq($("#desk-move").disabled, true, "no second request");
    await clock.advance(2000);
    eq($("#desk-move").disabled, false, "available again");
  }
  answer = () => ({ alive: true, next_in_s: 125, pause_s: 0 });
  await loadDesk();
  eq(texts(".st-page [data-desk] .desk-card__big"), ["3 min", "3 min"], "Home and Devices show the same");
});

/* ---- Settings ---- */
Deno.test("settings: only the changed field is saved, the rest stays as on the server", async () => {
  loadApp(doc, "/settings/prayer");
  let server: Record<string, unknown> = {
    latitude: 47.4, longitude: 8.5, timezone: "Europe/Zurich", place: "Sampletown", madhab: "shafi", fajr_angle: 18, isha_angle: 17,
    adj_fajr: 0, adj_sunrise: 0, adj_dhuhr: 0, adj_asr: 0, adj_maghrib: 0, adj_isha: 0, friday_after_dhuhr_minutes: 60,
    friday_morning_time: "06:00", friday_after_dhuhr_playlist: "nasheed", native_audio: true, volume_percent: 80,
    enable_fajr: true,
  };
  const method = { key: "egypt", fajr_angle: 20, isha_angle: 18, isha_minutes: 0, corrections: [0, 0, 0, 0, 0, 0] };
  answer = (u, m, body) => {
    if (u.startsWith("/api/settings") && m === "PATCH") Object.assign(server, body);
    if (u.startsWith("/api/settings")) return server;
    if (u.startsWith("/api/v1/geocode")) return [{ name: "Newtown", region: "Region, Country", latitude: 1.5, longitude: 2.5, timezone: "Europe/Berlin", country_code: "XX" }];
    if (u.startsWith("/api/v1/start/methods")) return [method];
    if (u.startsWith("/api/v1/start/times")) return { key: "egypt", settings: { calculation: "egypt", fajr_angle: 20, isha_angle: 18, madhab: "shafi", adj_asr: 3 } };
    return {};
  };
  initPrayers();
  initSettingsForm();
  await loadSettings();
  eq([$("#place-now").textContent, $("#fajr_angle").value], ["Sampletown", 18], "loaded");

  const before = { ...server };
  server.enable_isha = false; // changed elsewhere meanwhile
  const set = (id: string, v: string) => {
    $("#" + id).value = v;
    $("#" + id).fire("change");
  };
  set("adj_asr", "3");
  await flush();
  eq(server, { ...before, enable_isha: false, adj_asr: 3 }, "only adj_asr");

  sent.length = 0;
  set("fajr_angle", "");
  await flush();
  eq([sent.length, $("#fajr_angle").getAttribute("aria-invalid")], [0, "true"], "empty never becomes 0");
  $("#fajr_angle").fire("input");
  eq($("#fajr_angle").getAttribute("aria-invalid"), null, "marking gone");

  // Search for a place and choose it.
  $("#place-search").value = "new";
  $("#place-search").fire("input");
  await clock.advance(400);
  $("[data-place]").click();
  await flush();
  eq([server.latitude, server.longitude, server.timezone, server.place], [1.5, 2.5, "Europe/Berlin", "Newtown, Region, Country"], "place");
  eq([$("#place-now").textContent, $("#latitude").value, server.adj_asr], ["Newtown, Region, Country", 1.5, 3], "display");
  eq([server.fajr_angle, server.calculation], [18, undefined], "calculation unchanged");

  // Another calculation only on request; the server says what belongs to it.
  $("#calculation").value = "egypt";
  $("#calculation").fire("change");
  await flush();
  await flush();
  eq([server.calculation, server.fajr_angle, server.isha_angle, server.madhab, server.adj_asr], ["egypt", 20, 18, "shafi", 3], "applied, the correction stays");
  set("latitude", "10");
  await flush();
  eq([server.latitude, server.place, $("#place-now").textContent], [10, "", "10, 2.5"], "by hand: the name is gone");

  // Two quick changes: neither is lost.
  set("adj_fajr", "1");
  set("adj_isha", "2");
  await flush();
  await flush();
  eq([server.adj_fajr, server.adj_isha], [1, 2], "one after the other");

  // Server gone: the field shows what applies again, and the message says saving failed.
  answer = () => new Fail(503, "gone");
  set("adj_asr", "7");
  await flush();
  await flush();
  eq([$("#adj_asr").value, $("#msg").textContent, server.adj_asr], [3, "Not saved: gone", 3], "not saved");
});

Deno.test("place: errors and an empty answer appear as a sentence", async () => {
  const search = async (a: unknown) => {
    answer = () => a;
    $("#place-search").value = "xx";
    $("#place-search").fire("input");
    await clock.advance(400);
    return $("#place-results").textContent;
  };
  eq(await search([]), "No place found. Try the postcode or the nearest town.");
  eq(await search(new Fail(503, "PiDash cannot search for places right now.")), "PiDash cannot search for places right now.");
});

Deno.test("test button: while the call plays it shows and is named 'Stop', then 'Test' again", async () => {
  loadApp(doc, "/settings/prayers");
  initPrayers();
  answer = () => ({});
  sent.length = 0;
  const b = () => $("[data-test=asr]"), name = () => [b().dataset.run, b().getAttribute("aria-label"), b().getAttribute("title")];
  const test = ["0", "Test Al Asr", "Test Al Asr"], stop = ["1", "Stop Al Asr", "Stop Al Asr"];
  eq(name(), test);
  b().click();
  await flush();
  eq(name(), stop, "playing");
  $("[data-test=isha]").click();
  await flush();
  eq(name(), test, "another call replaces it");
  b().click();
  await flush();
  b().click();
  await flush();
  eq([name(), sent.map((x) => x[1])], [test, ["/api/test/asr", "/api/test/isha", "/api/test/asr", "/api/stop"]], "stopped");
  b().click();
  await clock.advance(150_000);
  eq(name(), test, "ended");
  b().click();
  await flush();
  applyNowPlaying({ event: "asr", event_test: true });
  await clock.advance(200_000);
  eq(name(), stop, "a long call still plays");
  applyNowPlaying({ event: null, event_test: false });
  eq(name(), test, "over, or stopped elsewhere");
  answer = () => new Fail(500);
  b().click();
  await flush();
  eq(name(), test, "failed");
  // The stop icon is hidden only while idle.
  const css = Deno.readTextFileSync(new URL("../../web/settings/settings.css", import.meta.url));
  const hides = [...css.matchAll(/^\s*(\S.*\.ic--stop)\{display:none\}/gm)].map((m) => m[1]);
  eq(hides, ['.trk .tbtn:not([data-run="1"]) .ic--stop']);
});

Deno.test("player: offers Play when nothing is playing (empty source)", () => {
  loadApp(doc, "/home");
  const label = (source: string) => (applyNowPlaying({ source, title: "Local ambient", paused: false }), $("#np-play").getAttribute("aria-label"));
  eq([label("local"), label(""), label("local")], ["Pause", "Play", "Pause"]);
});

/* ---- Header ---- */
Deno.test("status: the dot shows problems; without the list (404) it counts as online", async () => {
  loadApp(doc, "/home");
  let reply: unknown = new Fail(404);
  answer = (u) => u === "/api/v1/problems" ? reply : {};
  initProblems();
  await flush();
  const now = () => [$("#apistatus").className.split(" ")[1], $("#status-label").textContent];
  eq(now(), ["is-online", "Online"], "404");
  reply = [{ id: "x", level: "warn", text: "Disk is nearly full", hint: "Delete songs" }];
  await clock.advance(60_000);
  eq([now(), $("#status-list li").textContent], [["is-warn", "1 problem"], "Disk is nearly fullDelete songs"]);
  reply = [{ id: "x", level: "warn", text: "a", hint: null }, { id: "y", level: "error", text: "b", hint: null }];
  await clock.advance(60_000);
  eq(now(), ["is-offline", "2 problems"], "error");
  reply = new Fail(0);
  answer = () => Promise.reject(new TypeError("gone"));
  await clock.advance(60_000);
  eq(now(), ["is-offline", "Offline"], "no answer");
  answer = () => [];
  await clock.advance(5_000);
  eq(now(), ["is-online", "Online"], "back after 5 s");
});

Deno.test("status: what the app cannot load is listed at the dot and clears by itself", async () => {
  const { api } = await import(JS + "api.js");
  loadApp(doc, "/home");
  const now = () => [$("#apistatus").className.split(" ")[1], $("#status-label").textContent];
  const load = (key: string, url: string) => api.getLatest(key, url).catch(() => {});
  let reloads = 0;
  connectLists({ reload: () => reloads++ });
  answer = () => [];
  await clock.advance(60_000);
  eq(now(), ["is-online", "Online"]);
  answer = (u) => u === "/api/v1/problems" ? [] : new Fail(500);
  await load("radio", "/api/v1/radio");
  await load("today", "/api/today");
  await load("geocode", "/api/v1/geocode?q=xx"); // a search is not a status
  await flush();
  eq([now(), texts("#status-list li strong")], [["is-warn", "2 problems"], ["Could not load the radio stations.", "Could not load the prayer times."]]);
  answer = (u) => u === "/api/v1/problems" || u === "/api/today" ? [] : new Fail(500);
  await load("today", "/api/today");
  await flush();
  eq(now(), ["is-warn", "1 problem"], "gone at the next success");
  // This page does not reload the stations itself.
  answer = () => [];
  await clock.advance(60_000);
  eq([now(), reloads], [["is-online", "Online"], 1], "by itself, and the open lists reload");
});

/* ---- Changes during use ---- */
Deno.test("search: leaving it brings every other page back, even with a late answer", async () => {
  searchPage("/listen");
  let late = (_v: unknown) => {};
  answer = (u) => u.startsWith("/api/v1/youtube") ? new Promise((r) => late = r) : SEARCH[u] ?? {};
  type("jazz");
  await clock.advance(700);
  eq($("#layout").hidden, true, "results replace the page");
  (globalThis as unknown as { showPage(p: string): void }).showPage("/home");
  eq($("#layout").hidden, false, "Home");
  late([{ yt_id: "y1", title: "Jazz" }]);
  await flush();
  eq($("#layout").hidden, false, "the answer arrives after the change");
});

Deno.test("search: your own songs stay after 'Add to playlist'", async () => {
  searchPage("/listen");
  answer = (u) => u.startsWith("/api/v1/youtube") ? [{ yt_id: "y1", title: "New jazz" }] : SEARCH[u] ?? {};
  type("jazz");
  await clock.advance(700);
  eq($('[data-menu="add:y1"]').getAttribute("aria-label"), "Add to playlist: Jazz");
  $("[data-ytadd=y1]").click();
  await flush();
  eq(groups(), ["Your songs", "Radio stations", "TV channels", "YouTube"]);
  eq(gets.filter((u) => u === "/api/v1/library").length, 2, "reloaded");
  clearSearch();
});

const lampOf = (o: Record<string, unknown> = {}) => ({ id: "a", name: "a", room: "Bath", kind: "light", on: true, level: 40, can_level: true, can_temp: true, temp: 2700, temp_range: [2200, 4000], ...o });

Deno.test("lights: a dragged slider survives the poll; focus and values stay", async () => {
  loadApp(doc, "/devices");
  let hub = lampOf(), ok = true;
  answer = (_u, m) => m === "GET" ? [hub] : ok ? {} : new Fail(503);
  await loadLamps();
  const level = () => $("[data-dev-level]");
  const held = level();
  eq(held.getAttribute("style")!.startsWith("--fill:39."), true, "bar filled");
  held.fire("pointerdown");
  hub = lampOf({ level: 90 });
  await loadLamps();
  eq(level() === held, true, "the same slider under the finger");
  sent.length = 0;
  held.value = "62";
  held.fire("pointerup");
  held.fire("change");
  await flush();
  eq(sent[0]?.[2], { level: 62 }, "sent");
  eq(level().getAttribute("value"), "62", "shown");
  $("[data-dev-temp]").value = "3000";
  $("[data-dev-temp]").fire("change");
  await flush();
  await loadLamps(); // the hub still reports the old state
  eq([level(), $("[data-dev-temp]")].map((e) => e.getAttribute("value")), ["62", "3000"], "both pending values");
  ok = false;
  $("[data-dev-temp]").value = "3500";
  $("[data-dev-temp]").fire("change");
  await flush();
  eq([level(), $("[data-dev-temp]")].map((e) => e.getAttribute("value")), ["62", "3000"], "only the failed value reverts");
  ok = true;
  $("[data-dev-power]").focus();
  $("[data-dev-power]").checked = false;
  $("[data-dev-power]").fire("change");
  await flush();
  eq(doc.activeElement === $("[data-dev-power]"), true, "focus stays on the switch");
});

Deno.test("displays: dragging, a short failure and an overtaken poll", async () => {
  const { initDisplays, loadDisplays } = await import(JS + "displays.js");
  loadApp(doc, "/devices");
  initDisplays();
  const status = { power: true, brightness: 50, backlight: 50, volume: 20, source: "hdmi1", mute: false, energy_saving: "off", network_standby: true };
  const server = (o = {}) => [{ id: "d", name: "Left", status: { ...status, ...o } }];
  answer = () => server();
  await loadDisplays();
  const at = (a: string) => $('[data-disp-action="' + a + '"]');
  const held = at("volume");
  held.fire("pointerdown");
  answer = () => server({ volume: 30 });
  await loadDisplays();
  eq(at("volume") === held, true, "the slider stays");
  held.fire("change");
  answer = () => new Fail(503);
  await loadDisplays();
  eq(!!at("volume"), true, "a single failure keeps the state");
  // A poll started earlier arrives after the command.
  let late = (_v: unknown) => {};
  answer = (_u, m) => m === "GET" ? new Promise((r) => late = r) : {};
  const poll = loadDisplays();
  at("mute").checked = true;
  at("mute").fire("change");
  await flush();
  late(server());
  await poll;
  eq(at("mute").hasAttribute("checked"), true, "mute does not jump back");
  // Off or gone: the reason once, not "Not reachable – display unreachable".
  const gone = (o = {}) => (answer = () => [{ id: "d", name: "Left", ...o }], loadDisplays());
  await gone({ error: "display unreachable: connection closed" });
  eq($("#displays .disp-err").textContent, "display unreachable: connection closed");
  await gone();
  eq($("#displays .disp-err").textContent, "Not reachable");
});

Deno.test("settings: typing and pending changes survive saving; 'Saved' disappears", async () => {
  loadApp(doc, "/settings/prayer");
  const server: Record<string, unknown> = { adj_fajr: 0, adj_asr: 0, enable_fajr: true, enable_isha: true, latitude: 1, longitude: 2 };
  const waiting: (() => void)[] = [];
  answer = (_u, m, body) => {
    if (m !== "PATCH") return { ...server };
    return new Promise((r) => waiting.push(() => (Object.assign(server, body), r({}))));
  };
  initPrayers(); // draws the switches; the form already listens on the document
  await loadSettings();
  const set = (id: string, on: boolean) => {
    $("#" + id).checked = on;
    $("#" + id).fire("change");
  };
  set("enable_fajr", false);
  set("enable_isha", false);
  const f = $("#adj_asr");
  f.focus();
  f.value = "12";
  f.fire("input");
  await flush();
  waiting.shift()!();
  await flush();
  eq([f.value, $("#enable_fajr").checked, $("#enable_isha").checked], ["12", false, false], "nothing jumps back");
  waiting.shift()!();
  await flush();
  eq([server.enable_isha, $("#msg").textContent], [false, "Saved"]);
  await clock.advance(4000);
  eq($("#msg").textContent, "", "message gone");
});

Deno.test("home: if the first prayer time fails, it arrives with the next poll", async () => {
  loadApp(doc, "/home");
  const home = await import(JS + "home.js?new"); // no prayer loaded yet
  answer = () => new Fail(503);
  await home.loadPrayer();
  answer = () => ({ server_epoch: 0, next: { epoch: 600, label: "Asr", time: "14:24" } });
  home.paintPrayer();
  await flush();
  eq($("#next-label").textContent, "Asr · in 10 min");
});

Deno.test("Live TV: if the start fails, the old source applies again", async () => {
  loadApp(doc, "/home");
  answer = () => new Fail(503);
  state.amb = { source: "p" };
  state.np = { paused: true };
  state.liveTv = [{ id: "tv-x", title: "Channel" }];
  renderFavs();
  $('.fav[data-fav="livetv:tv-x"]').click();
  eq(state.amb.source, "livetv:tv-x", "at once");
  await flush();
  eq([state.amb.source, state.np.paused, !!doc.querySelector(".fav--on")], ["p", true, false], "back");
});

Deno.test("Sunrise TV: player and header show and control it on every page, then the music again", async () => {
  loadApp(doc, "/home");
  // deno-lint-ignore no-explicit-any
  let s: any = { open: null, screens: 1, volume: 60, paused: false, pos: 1, playing: {} };
  answer = (u, m, body) => {
    if (!u.startsWith("/api/v1/sunrise")) return {};
    if (m !== "POST") return s;
    if (u.endsWith("/close")) s = { ...s, open: null };
    else if (typeof body === "string") s = { ...s, paused: body === "pause" };
    else if (body && "volume" in (body as object)) s = { ...s, ...body as object };
    return null;
  };
  state.amb = { source: "radio:a" };
  state.radioStations = [{ id: "radio:a", name: "Station" }];
  initPlayer();
  initVolume();
  applyVolumeSnapshot({ bt_percent: 20, bt_ok: true });
  applyNowPlaying({ source: "radio:a", title: "Station", stream_title: "Song", paused: true });
  await flush();
  const bar = () => [$("#np-eyebrow").textContent, $("#np-title").textContent, $("#mp-play").title, $("#vol").value];
  const music = ["Station", "Song", "Play", 20];
  eq(bar(), music, "radio with the current song");
  s = { ...s, open: 1, playing: { channel: "SV1", name: "SRF 1", title: "Tagesschau", live: true } };
  await loadSunrise();
  eq(bar(), ["Sunrise TV · SRF 1", "Tagesschau", "Pause", 20]);
  eq(["np-prev", "np-next", "np-shuffle", "np-loop"].map((id) => $("#" + id).disabled), [true, true, true, true]);
  applyVolumeSnapshot({ bt_percent: 25, bt_ok: true });
  applyNowPlaying({ source: "radio:a", title: "Station", stream_title: "Song", paused: true });
  eq(bar().slice(1), ["Tagesschau", "Pause", 25], "the music reports in the background, the volume stays that of the speaker");
  sent.length = 0;
  $("#mp-play").click();
  eq($("#mp-play").title, "Play", "at once");
  await flush();
  $("#vol").value = "70";
  $("#vol").fire("input");
  await flush();
  $("#np-stop").click();
  await flush();
  eq(sent.map((x) => [x[1].split("/v1/")[1], x[2]]), [
    ["sunrise/control", "pause"], ["volume?actor=manual", { percent: 70, muted: false }], ["sunrise/close", undefined],
  ]);
  eq(bar().slice(0, 3), music.slice(0, 3), "back");
});

Deno.test("station row: a tap plays; what is playing keeps playing", async () => {
  loadApp(doc, "/listen");
  answer = () => ({});
  $("#radio").innerHTML = '<div class="tracks"><div class="trk radio-row"><b>A</b><button data-play-src="radio:a"></button></div>' +
    '<div class="trk radio-row on"><b>B</b><button data-pl-pause="radio:b"></button></div></div>';
  sent.length = 0;
  for (const b of $("#radio").querySelectorAll("b")){ b.click(); await flush(); }
  eq(sent.map((x) => x[2]), [{ source: "radio:a" }]);
});

Deno.test("home: the next four appointments; no card without appointments", async () => {
  const { loadEvents } = await import(JS + "home.js");
  loadApp(doc, "/home");
  const event = (o: object) => ({ day: "2026-12-24", summary: "Dentist <b>", until: null, all_day: false, time_label: "15:30", ...o });
  let list: unknown = [event({}), event({ summary: "Busy", all_day: true }), event({ until: "2027-01-02" }), event({}), event({})];
  answer = () => list;
  await loadEvents();
  const rows = () => texts("#home-events .trk");
  eq(rows(), ["Dentist <b>Thu 24 Dec15:30", "BusyThu 24 Decall day", "Dentist <b>Thu 24 Decuntil 2 Jan", "Dentist <b>Thu 24 Dec15:30"]);
  list = [];
  await loadEvents();
  eq($("#home-events").innerHTML, "");
});

Deno.test("settings: every row of the list names its state; what does not load stays empty", async () => {
  const { loadMenu } = await import(JS + "menu-state.js");
  loadApp(doc, "/settings");
  const cal = (selected: boolean) => ({ selected });
  const server: Record<string, unknown> = {
    "/api/settings": { latitude: 46.9, longitude: 7.4, place: "Bern, Switzerland", enable_fajr: true, enable_isha: true },
    "/api/v1/profile/connections": { connections: [{ provider: "google", calendars: [cal(true), cal(false)] }, { provider: "other", calendars: [cal(true)] }] },
    "/api/v1/audio/sync": { clients: [{ connected: true, host: "a", state: "connected" }, { connected: true, host: "Snapweb client", state: "double" }, { connected: false, host: "b", state: "missing" }, { connected: false, host: "Snapweb client", state: "stale" }] },
    "/api/v1/profile": { username: "alex" },
    "/api/v1/login/clients": { clients: [{ kind: "screen", name: "Kitchen" }, { kind: "device", name: "iPhone" }] },
    "/api/v1/update": { installed: "0.11.0-1.el10", check: { result: "available", available: "0.12.0-1.el10" } },
  };
  answer = (u) => server[u] ?? new Fail(500);
  await loadMenu();
  const of = (id: string) => $("#menu-" + id).textContent;
  eq(["prayer", "calendars", "speakers", "screens", "account", "system"].map(of),
    ["Bern · 2 calls on", "Google, Calendar · 2 shown", "1 connected", "Kitchen", "alex", "Version 0.12.0 is ready"]);
  Object.assign(server, {
    "/api/settings": { latitude: 0, longitude: 0, enable_fajr: true }, "/api/v1/profile/connections": { connections: [] },
    "/api/v1/audio/sync": { clients: [] }, "/api/v1/login/clients": { clients: [{ kind: "key", name: "Old", undecided: true }] },
  });
  await loadMenu();
  eq([of("calendars"), of("speakers"), of("screens")], ["None connected yet", "No speakers are connected.", "None paired yet"]);
  eq([of("prayer").endsWith("1 call on"), of("account")], [true, "alex · Devices from before your account"]);
});
