// Dialogs, focus and what a screen reader hears.
import { $, doc, Fail, here, JS, late, open, sent, server, texts } from "./app.ts";
import { eq, flush, settle } from "./fakes.ts";

const { openFrame, openModal } = await import(JS + "modal.js");
const { state, openTracks } = await import(JS + "state.js");
const { onClick } = await import(JS + "clicks.js");
const { handlePlayerClick } = await import(JS + "player-clicks.js");
const { initAudioClicks } = await import(JS + "audio-clicks.js");
const { renderPlaylists } = await import(JS + "playlists.js");
onClick(handlePlayerClick);
initAudioClicks();
const press = (key: string, shiftKey = false) => doc.activeElement.fire("keydown", { key, shiftKey } as never);
const dialog = () => !!doc.querySelector(".pl-modal");

Deno.test("dialog: Shift+Tab from its heading stays inside", () => {
  open("/home");
  const { close } = openFrame('<h3 id="pl-modal-t" tabindex="-1">Title</h3><button id="one">1</button><button id="two">2</button>');
  $("#pl-modal-t").focus();
  press("Tab", true);
  eq(doc.activeElement.id, "two");
  press("Tab");
  eq(doc.activeElement.id, "one", "forwards from the last one");
  close();
});

Deno.test("dialog: while the command runs it cannot be closed, so an error is always seen", async () => {
  const answer = late();
  openModal({ title: "Delete?", okLabel: "Delete", danger: true, onOk: () => answer.answer });
  $(".pl-modal__ok").click();
  $(".pl-modal__cancel").click();
  $(".pl-modal").click();
  press("Escape");
  eq([dialog(), $(".pl-modal__cancel").disabled], [true, true]);
  answer.arrive("disk full");
  await flush();
  eq([$(".pl-modal__err").textContent, $(".pl-modal__cancel").disabled], ["disk full", false]);
  $(".pl-modal__cancel").click();
  eq(dialog(), false);
});

/** One playlist and its cards on the Player page. */
function playlist() {
  open("/listen");
  Object.assign(state, { playlists: [{ id: "p", name: "Calm", track_count: 0 }], amb: { source: "local" }, np: {} });
  server.answer = (u) => u === "/api/v1/playlists" ? state.playlists : [];
  openTracks.clear();
  renderPlaylists(false);
}

Deno.test("rename: with Enter and Escape the focus goes back to the menu of the card", async () => {
  playlist();
  for (const key of ["Enter", "Escape"]) {
    $("[data-rename=p]").click();
    $(".list__rename").focus();
    $(".list__rename").value = "New";
    press(key);
    await settle();
    eq([doc.activeElement.hasAttribute("data-menu"), doc.activeElement.closest(".list")?.dataset.pl], [true, "p"], key);
  }
});

Deno.test("playlist: an empty one opens and says how a song gets in", async () => {
  playlist();
  $('.list[data-pl="p"] [data-tog]').click();
  await settle();
  eq(texts('.list[data-pl="p"] .tracks__empty'), ["No songs yet. Search for a song above and tap +."]);
});

Deno.test("playlist: Delete goes to the playlist it asks about; an error stays in the dialog", async () => {
  playlist();
  server.answer = (_u, m) => m === "DELETE" ? new Fail(500, "disk full") : state.playlists;
  $("[data-delmodal=p]").click();
  eq($(".pl-modal").textContent.includes("Calm"), true);
  $(".pl-modal__ok").click();
  await settle();
  eq([sent, $(".pl-modal__err").textContent], [[["DELETE", "/api/v1/playlists/p", undefined]], "disk full"]);
  $(".pl-modal__cancel").click();
});

Deno.test("songs: Remove and the star go to the right playlist, a star that failed goes back", async () => {
  playlist();
  const song = { yt_id: "a/b", title: "Rain", file: "r.mp3", duration: 60 };
  const lists: Record<string, unknown> = { "/api/v1/playlists/p/tracks": [song], "/api/v1/favorites": [{ ...song, playlist_id: "home" }] };
  server.answer = (u, m) => m === "GET" ? lists[u] ?? state.playlists : {};
  state.playlists[0].track_count = state.favCount = 1;
  renderPlaylists(false);
  $("[data-tracks=p]").click();
  await settle();
  $("#trk-p .trk__x[data-trkdel]").click();
  $(".pl-modal__ok").click();
  await settle();
  eq([sent.at(-1), dialog()], [["DELETE", "/api/v1/playlists/p/tracks/a%2Fb", undefined], false]);
  server.answer = (u, m) => m === "GET" ? lists[u] ?? state.playlists : new Fail(503);
  $("#trk-p [data-trkfav]").click();
  eq($("#trk-p [data-trkfav]").getAttribute("aria-pressed"), "true", "at once");
  await settle();
  eq($("#trk-p [data-trkfav]").getAttribute("aria-pressed"), "false");
  $("[data-tracks=favorites]").click();
  await settle();
  $("#trk-favorites [data-trkfav]").click();
  await settle();
  eq(sent.at(-1), ["POST", "/api/v1/playlists/home/tracks/a%2Fb/favorite", { favorite: false }], "the playlist it comes from");
});

Deno.test("playlists and songs: every button names what it belongs to", async () => {
  playlist();
  const name = (s: string) => $(s).getAttribute("aria-label");
  const song = { yt_id: "a", title: "Rain", file: "r.mp3", duration: 60 };
  server.answer = (u, m) => m !== "GET" ? {} : u.endsWith("/tracks") ? [song] : state.playlists;
  state.playlists[0].track_count = 3;
  state.amb.source = "other";
  renderPlaylists(false);
  const card = '.list[data-pl="p"] ';
  eq([".pl-play", "[data-pl-mode=loop]", "[data-pl-mode=shuffle]", "[data-menu=p]"].map((s) => name(card + s)),
    ["Play: Calm", "Repeat: Calm", "Shuffle: Calm", "More: Calm"]);
  $("[data-tracks=p]").click();
  await settle();
  eq([".trk__x", ".trk__fav", ".trk__yt"].map((s) => name("#trk-p " + s)), ["Remove song: Rain", "Add to favorites: Rain", "Open on YouTube: Rain"]);
  $("#trk-p .trk__fav").click();
  eq(name("#trk-p .trk__fav"), "Remove from favorites: Rain");
  await settle();
});

Deno.test("songs: an order that was refused is not shown", async () => {
  playlist();
  const songs = ["a", "b"].map((yt_id) => ({ yt_id, title: yt_id, file: yt_id + ".mp3", duration: 60 }));
  server.answer = (u, m) => m !== "GET" ? new Fail(503) : u.endsWith("/tracks") ? songs : state.playlists;
  state.playlists[0].track_count = 2;
  renderPlaylists(false);
  $("[data-tracks=p]").click();
  await settle();
  $("#trk-p .trk__grip").focus();
  press("ArrowDown");
  await settle();
  eq([sent.at(-1), texts("#trk-p .trk__title")], [["POST", "/api/v1/playlists/p/order", { order: ["b", "a"] }], ["a", "b"]]);
});

Deno.test("backup: the pressed button keeps the focus while it works, and errors are in the language of the page", async () => {
  open("/settings/system");
  const backup = await import(JS + "backup.js"), file = late();
  server.answer = (u) => u.endsWith("/download") ? file.answer : { daily_count: 0, daily_latest: null, copy: null, safety_copy: null, last_restore: null };
  backup.init();
  await settle();
  const button = $('[data-bak="download"]');
  button.focus();
  button.click();
  eq([doc.activeElement === button, button.isConnected, button.getAttribute("aria-disabled")], [true, true, "true"]);
  button.click(); // busy: nothing is sent twice
  file.arrive(new Fail(0));
  await settle();
  eq([$("#bak-msg").textContent, button.getAttribute("aria-disabled")], ["Network error – is the device reachable?", "false"]);
});

Deno.test("downloads: the bar has a name and counts in whole numbers", async () => {
  const { applyDownload, loadView } = await import(JS + "downloads.js");
  applyDownload({ yt_id: "v", phase: "downloading", percent: 12.345 });
  doc.body.innerHTML = '<div class="trk trk--loading" data-yt="v"><div class="trk__body"><i class="trk__meta"></i>' + loadView("v").bar + "</div></div>";
  const bar = () => ["aria-label", "aria-valuenow"].map((a) => $(".trk__load").getAttribute(a));
  eq(bar(), ["Download in progress", "12"]);
  applyDownload({ yt_id: "v", phase: "downloading", percent: 56.789 });
  eq(bar(), ["Download in progress", "57"]);
});

Deno.test("desk: a failure names what was asked for", async () => {
  open("/devices");
  doc.documentElement.dataset.has = "desk";
  const { initDesk, loadDesk } = await import(JS + "desk.js");
  server.answer = (_u, m) => m === "GET" ? { alive: true, paused: false } : new Fail(500, "disk full");
  initDesk();
  await loadDesk();
  const box = doc.createElement("div");
  box.innerHTML = '<button data-desk-act="2"></button><button data-desk-act="0"></button><button data-desk-act="skip"></button>';
  doc.body.append(box);
  const said = [];
  for (const b of box.children) {
    b.click();
    await flush();
    said.push(texts(".pd-toast").at(-1));
  }
  eq(said, ["Pausing the desk", "Resuming the desk", "Skipping the next move"].map((what) => what + " failed: disk full"));
});

Deno.test("calendars: how an attempt ended is gone once another one works", async () => {
  open("/settings/calendars");
  here.search = "?calendar=denied";
  const { init, show } = await import(JS + "profile.js");
  server.answer = (u) => u.endsWith("/connections") ? { google: true, outlook: true, connections: [] } : u.endsWith("/outlook") ? null : {};
  init();
  show("/settings/calendars");
  await settle();
  eq(!!doc.querySelector("#con-result"), true, "came back from Google without permission");
  $("#con-add-apple").click();
  $(".pl-modal__input").value = "webcal://p1.example.com/x";
  $(".pl-modal__ok").click();
  await settle();
  eq([dialog(), doc.querySelector("#con-result")], [false, null]);
});
