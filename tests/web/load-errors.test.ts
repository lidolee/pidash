// A load that failed is neither "empty" nor "off": what the pages say, and how they recover.
import { $, clock, doc, Fail, JS, open, server, texts } from "./app.ts";
import { eq, flush, settle } from "./fakes.ts";

const { state } = await import(JS + "state.js");
const { onClick } = await import(JS + "clicks.js");
const { handleRetryClick } = await import(JS + "load-error.js");
const { loadDevices } = await import(JS + "devices-state.js");
onClick(handleRetryClick);
const down = () => new Fail(503);
const notLoaded = (what: string) => `Could not load ${what} — check the connection and try again.`;
const retry = async (box: string) => ($(box + " [data-retry]").click(), await settle());

Deno.test("devices: a new browser says that the devices could not be loaded, and tries again by itself", async () => {
  open("/devices");
  eq(doc.documentElement.dataset.has, undefined, "nothing is known yet");
  server.answer = down;
  await loadDevices();
  eq([doc.documentElement.dataset.has, texts("#devices-wait .err"), texts("#devices .err")],
    [undefined, [notLoaded("your devices")], [notLoaded("your devices")]]);
  server.answer = () => ({ hue: true });
  await clock.advance(5000);
  eq([doc.documentElement.dataset.has, $("#devices-wait").textContent], ["any devices hue lights", ""]);
  server.answer = down;
  await loadDevices();
  eq([doc.documentElement.dataset.has, $("#devices-wait").textContent], ["any devices hue lights", ""], "a dropout later changes nothing");
});

Deno.test("prayer page: no switch says 'off' before the settings are known", async () => {
  open("/settings/prayer");
  const { init: initPrayers } = await import(JS + "prayers.js"), { init: initSettingsForm, loadSettings } = await import(JS + "settings-form.js");
  initPrayers();
  initSettingsForm();
  eq($("#settings-wait").textContent, "loading …", "until the first answer");
  server.answer = down;
  await loadSettings();
  eq([$("#settings-form").hidden, texts("#settings-wait .err")], [true, [notLoaded("the settings")]]);
  const settings = { latitude: 1, longitude: 2, timezone: "UTC", enable_fajr: true };
  server.answer = (u) => u.startsWith("/api/settings") ? settings : [];
  await retry("#settings-wait");
  eq([$("#settings-form").hidden, $("#enable_fajr").checked, $("#settings-wait").textContent], [false, true, ""]);
  server.answer = down;
  await loadSettings();
  eq([$("#settings-form").hidden, $("#msg").textContent !== ""], [false, true], "what is there stays, with a message");
});

Deno.test("speakers: the level setting cannot be used before its state is known", async () => {
  open("/settings/speakers");
  const { init: initSync, loadNormalize } = await import(JS + "sync.js");
  initSync();
  server.answer = down;
  await loadNormalize();
  eq([$("#normalize").disabled, texts("#normalize-error .err")], [true, [notLoaded("this setting")]]);
  server.answer = () => ({ enabled: true });
  await retry("#normalize-error");
  eq([$("#normalize").disabled, $("#normalize").checked, $("#normalize-error").textContent], [false, true, ""]);
});

Deno.test("speakers: one failed poll changes nothing; without a speaker the details are empty too", async () => {
  const { loadSync } = await import(JS + "sync.js");
  const speaker = { id: "1", name: "Kitchen", host: "h", connected: true, latency_ms: 20, state: "connected" };
  server.answer = () => ({ clients: [speaker], baseline: {} });
  await loadSync();
  server.answer = down;
  await loadSync();
  eq([texts("#sync-clients .trk__title"), texts("#sync-details .sr").length], [["Kitchen"], 1]);
  await loadSync();
  await loadSync();
  eq([texts("#sync-clients .trk__title"), texts("#sync-details .sr")], [[], []], "it lasts");
  server.answer = () => ({ clients: [speaker], baseline: {} });
  await loadSync();
  server.answer = () => ({ clients: [{ ...speaker, connected: false, state: "stale" }], baseline: {} });
  await loadSync();
  eq([texts("#sync-clients .trk__title"), $("#sync-details").textContent], [[], ""]);
});

Deno.test("account, backup and updates: an error has a Retry button", async () => {
  open("/settings/system");
  server.answer = down;
  const parts: [string, string, string][] = [
    ["login.js", "#sys-login", notLoaded("the connected devices")],
    ["backup.js", "#sys-backup", notLoaded("the state of the backups")],
    ["update.js", "#sys-update", notLoaded("the state of the updates")],
  ];
  for (const [file, box, text] of parts) {
    const m = await import(JS + file);
    m.init();
    await settle();
    eq([texts(box + " .err"), !!doc.querySelector(box + " [data-retry]")], [[text], true], file);
  }
  server.answer = () => ({ daily_count: 0, daily_latest: null, copy: null, safety_copy: null, last_restore: null });
  await retry("#sys-backup");
  eq(texts("#sys-backup .err"), [], "after Retry");
});

Deno.test("home: a countdown that is over does not stand still while the device is away", async () => {
  open("/home");
  const { loadPrayer, paintPrayer } = await import(JS + "home.js");
  const at = clock.now / 1000;
  server.answer = (u) => u === "/api/today" ? { server_epoch: at, next: { epoch: at + 90, label: "Asr", time: "14:24" } } : {};
  await loadPrayer();
  const card = () => [$("#next-time").textContent, $("#next-label").textContent];
  eq(card(), ["14:24", "Asr · in 2 min"]);
  server.answer = down;
  await loadPrayer();
  eq(card(), ["14:24", "Asr · in 2 min"], "still to come");
  clock.now += 100_000;
  paintPrayer();
  await flush();
  eq(card()[0], "–");
});

Deno.test("home: the next prayer says when its call is switched off", async () => {
  const { loadPrayer } = await import(JS + "home.js");
  const at = clock.now / 1000;
  let settings: Record<string, unknown> = { enable_asr: false, enable_isha: true };
  server.answer = (u) => u === "/api/today" ? { server_epoch: at, next: { epoch: at + 60, label: "Asr", time: "14:24" } } : settings;
  await loadPrayer();
  eq($("#next-label").textContent, "Asr · in 1 min · no call to prayer");
  settings = { enable_asr: true };
  await loadPrayer();
  eq($("#next-label").textContent, "Asr · in 1 min");
});

Deno.test("home: the tile of Sunrise TV stays when the favorites cannot be loaded", async () => {
  open("/home");
  const { loadFavs } = await import(JS + "home.js");
  doc.documentElement.dataset.has = "sunrise";
  Object.assign(state, { radioStations: [], playlists: [], liveTv: [], favCount: 0 });
  server.answer = down;
  await loadFavs();
  const now = () => [texts("#favs .fav__name"), texts("#favs .err"), texts("#favs .st-hint").length];
  eq(now(), [["Sunrise TV"], [notLoaded("the favorites")], 0]);
  server.answer = () => [];
  await retry("#favs");
  eq(now(), [["Sunrise TV"], [], 1]);
  server.answer = down;
  doc.documentElement.dataset.has = "";
  await loadFavs();
  eq(now(), [[], [notLoaded("the favorites")], 0]);
  server.answer = () => [];
  await retry("#favs");
});

Deno.test("search: own songs that could not be loaded are not '0 songs'", async () => {
  open("/listen");
  const { initSearch } = await import(JS + "search.js");
  Object.assign(state, { radioStations: [], playlists: [], liveTv: [] });
  server.answer = (u) => u === "/api/v1/library" ? new Fail(503) : [];
  initSearch();
  $("#lib-search").fire("focus");
  $("#lib-search").value = "rain";
  $("#lib-search").fire("input");
  await clock.advance(200);
  eq(texts("#search-results .tracks__empty.err"), [notLoaded("the songs")]);
  eq($("#search-status").textContent, notLoaded("the songs") + " 0 radio stations, 0 TV channels, 0 YouTube results", "what a screen reader says");
});

Deno.test("search: a space behind the words does not stop the search on YouTube", async () => {
  let arrive = (_v: unknown) => {};
  server.answer = (u) => u.startsWith("/api/v1/youtube") ? new Promise((r) => arrive = r) : [];
  const type = (v: string) => ($("#lib-search").value = v, $("#lib-search").fire("input"));
  type("adele");
  await clock.advance(700);
  type("adele ");
  arrive([{ yt_id: "y1", title: "Adele live" }]);
  await clock.advance(100);
  eq(texts("#search-results .trk__title"), ["Adele live"]);
});

Deno.test("status: without a speaker nothing 'works', and the hint says what to do", async () => {
  open("/home");
  const { initProblems } = await import(JS + "problems.js");
  let clients: unknown[] = [], problems: unknown[] = [];
  server.answer = (u) => u === "/api/v1/problems" ? problems : u === "/api/v1/audio/sync" ? { clients, baseline: {} } : {};
  initProblems();
  await settle();
  const now = () => [$("#status-label").textContent, texts("#status-list strong"), texts("#help-problems strong")];
  eq(now(), ["1 problem", ["No speakers are connected."], ["No speakers are connected."]]);
  problems = [{ id: "speaker", level: "error", text: "No speaker for the call", hint: null }];
  await clock.advance(60_000);
  eq(now()[1], ["No speaker for the call"], "the device says it itself: once is enough");
  problems = [];
  clients = [{ id: "1", host: "h", connected: true, state: "connected" }];
  await clock.advance(60_000);
  eq(now(), ["Online", [], []]);
});

