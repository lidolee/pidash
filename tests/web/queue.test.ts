// "Up next" and the sleep timer in the player: what is sent, and what the keyboard and a screen
// reader get.
import { $, clock, doc, Fail, JS, sent, server, texts } from "./app.ts";
import { eq, flush, settle } from "./fakes.ts";

const { onClick } = await import(JS + "clicks.js");
const { handlePlayerClick, handleRowClick, handleRowKey } = await import(JS + "player-clicks.js");
const { initQueue, loadSleep, onQueueRev, onStopAfter, songMenuHtml } = await import(JS + "queue.js");
const { state } = await import(JS + "state.js");
onClick(handlePlayerClick);
onClick(handleRowClick, true);
doc.addEventListener("keydown", handleRowKey);
const QUEUE = "/api/v1/audio/queue";
const items = [{ yt_id: "q1", title: "Queued", queued: true, queue_index: 0, duration: 60 }, { yt_id: "n1", title: "Next", queued: false, duration: 60 }];
let sleep: Record<string, unknown> = { end_of_track: false, remaining_secs: null };
const answers = (u: string, m: string) => m !== "GET" ? (u.includes("/sleep") ? sleep : {}) : u.startsWith(QUEUE) ? { rev: 1, items } : sleep;
server.answer = answers;
initQueue();

Deno.test("queue: Play next and Add to queue say where the song goes", async () => {
  doc.body.append(Object.assign(doc.createElement("div"), { innerHTML: songMenuHtml("s1", "Rain") }));
  for (const next of [1, 0]) {
    $(`[data-qadd=s1][data-next="${next}"]`).click();
    await flush();
  }
  eq(sent, [true, false].map((next) => ["POST", QUEUE + "?actor=manual", { yt_id: "s1", next }]));
});

Deno.test("queue: remove one, clear all, load again only for a new state", async () => {
  $("#np-queue-btn").click();
  await settle();
  eq([texts("#np-queue-list .trk__title"), $("#np-queue-clear").hidden], [["Queued", "Next"], false]);
  eq($("[data-qdel]").getAttribute("aria-label"), "Remove from queue: Queued");
  sent.length = 0;
  $("[data-qdel]").click();
  await flush();
  $("#np-queue-clear").click();
  await flush();
  eq(sent, [["DELETE", QUEUE + "/0?yt=q1", undefined], ["DELETE", QUEUE, undefined]]);
  server.answer = () => ({ rev: 2, items: [] });
  onQueueRev(1);
  await flush();
  eq(texts("#np-queue-list .trk__title").length, 2, "the state is known");
  onQueueRev(2);
  await flush();
  eq(texts("#np-queue-list .trk__title"), []);
  server.answer = answers;
  await clock.advance(300);
});

Deno.test("queue: Enter and Space on a song of the playlist play it, a queued one waits its turn", async () => {
  onQueueRev(3);
  await settle();
  const [queued, next] = doc.querySelectorAll("#np-queue-list .trk__title");
  eq([queued.hasAttribute("tabindex"), next.getAttribute("role"), next.getAttribute("tabindex"), next.getAttribute("aria-label")], [false, "button", "0", "Play Next"]);
  sent.length = 0;
  for (const key of ["Enter", " "]) {
    state.amb = { source: "p" };
    next.fire("keydown", { key });
    await settle();
  }
  queued.fire("keydown", { key: "Enter" });
  await settle();
  eq(sent.map((s) => s[1]), Array(2).fill("/api/v1/playlists/p/tracks/n1/play"));
});

Deno.test("sleep timer: each choice sends what the server understands", async () => {
  sent.length = 0;
  for (const v of ["30", "end", "off"]) {
    $(`[data-sleep="${v}"]`).click();
    await flush();
  }
  eq(sent.map((s) => s[2]), [{ minutes: 30 }, { end_of_track: true }, { off: true }]);
});

Deno.test("sleep timer: a screen reader hears when it is set, changed or over, not every second", async () => {
  const said = () => $("#np-sleepsay").textContent;
  const set = async (v: string, state: Record<string, unknown>) => {
    sleep = state;
    $(`[data-sleep="${v}"]`).click();
    await flush();
  };
  eq($("#np-sleepinfo").hasAttribute("aria-live"), false, "the line that counts down");
  await set("15", { end_of_track: false, remaining_secs: 90 });
  const first = said(), shown = $("#np-sleepinfo").textContent;
  eq([first.includes("2"), first], [true, shown]);
  sleep = { end_of_track: false, remaining_secs: 30 };
  await clock.advance(60_000);
  eq([said() === first, $("#np-sleepinfo").textContent === shown], [true, false], "only the line counts");
  await set("off", { end_of_track: false, remaining_secs: null });
  eq([said(), $("#np-sleepinfo").textContent], ["Sleep timer off", ""]);
  onStopAfter(true);
  eq(said() !== "Sleep timer off", true, "set on another device");
  sleep = { end_of_track: false, remaining_secs: null };
  await loadSleep();
  eq(said(), "Sleep timer off", "over");
});

Deno.test("queue: a load that failed says so, songs that are there stay", async () => {
  server.answer = () => new Fail(503);
  onQueueRev(9);
  await flush();
  eq([texts("#np-queue-list .trk__title"), !!doc.querySelector("#np-queue-list [data-retry]")], [["Queued", "Next"], false]);
});
