// The "YouTube" tab of the player (web/settings/js/youtube.js): it searches only when asked, plays
// a hit on the wall displays, is their remote control, and says what the displays could not play.
import { Doc } from "./dom.ts";
import { pageHtml } from "./texts.ts";
import { eq, setGlobals, settle } from "./fakes.ts";

const doc = new Doc();
const WATCH = "/api/v1/youtube/watch";
const NOW = Date.UTC(2026, 11, 21, 10, 0, 0);
Date.now = () => NOW;
const hit = { yt_id: "aaaaaaaaaaa", title: "Late jazz", channel: "A channel", duration: 60, views: 1200 };
const closed = { open: null, screens: 0, now: NOW, rev: 0, id: null, title: "", paused: false, pos: 0, at: 0, duration: null, error: null };
let view: Record<string, unknown> = closed;
const asked: string[] = [], sent: [string, unknown][] = [];
setGlobals({
  document: doc,
  location: { pathname: "/listen", host: "pidash.local", origin: "http://pidash.local", hash: "", search: "" },
  window: { addEventListener() {}, dispatchEvent: () => true },
  addEventListener() {},
  setTimeout: () => 0,
  clearTimeout() {},
  fetch: (url: string, init: { method?: string; body?: string } = {}) => {
    if (init.method === "POST") {
      sent.push([url, JSON.parse(init.body!)]);
      return Promise.resolve(new Response(null, { status: 204 }));
    }
    asked.push(url);
    return Promise.resolve(new Response(JSON.stringify(url.startsWith(WATCH) ? view : [hit])));
  },
});
const html = pageHtml("settings/app.html", "en", "");
doc.body.innerHTML = html.slice(html.indexOf("<main"), html.lastIndexOf("</main>") + 7);
const { initYoutube, loadYoutube } = await import("../../web/settings/js/youtube.js");
const $ = (sel: string) => doc.querySelector(sel)!;
const text = (sel: string) => $(sel).textContent.replace(/\s+/g, " ").trim();
const click = async (sel: string) => ($(sel).click(), await settle());
const playing = { ...closed, open: 7, screens: 2, rev: 3, id: hit.yt_id, title: hit.title, pos: 20, at: NOW - 5000, duration: 60 };

Deno.test("YouTube tab: without YouTube the page has no such panel", () => {
  eq(pageHtml("settings/app.html", "en", "youtube").includes('id="youtube-box"'), false);
});

Deno.test("YouTube tab: nothing is searched while typing, only when asked", async () => {
  initYoutube();
  await loadYoutube();
  eq([text("#yt-watch .trk__title"), text("#yt-watch .trk__meta")], ["YouTube", "Nothing is playing"]);
  eq($("#yt-watch [data-ytw]"), null, "nothing to control");
  const field = doc.getElementById("yt-search")!;
  field.value = "jazz";
  field.fire("input");
  await settle();
  eq(asked.filter((u) => u.includes("search")), []);
  doc.getElementById("yt-search-form")!.fire("submit");
  await settle();
  eq(asked.filter((u) => u.includes("search")), ["/api/v1/youtube/search?q=jazz"]);
  eq([text("#yt-hits .trk__title"), text("#yt-hits .trk__meta")], ["Late jazz", "A channel · 1.2k views"]);
  doc.getElementById("yt-search-form")!.fire("submit");
  await settle();
  eq(asked.filter((u) => u.includes("search")).length, 1, "the same words are not asked twice");
});

Deno.test("YouTube tab: a hit plays on the displays, and the card is their remote control", async () => {
  view = playing;
  await click("#yt-hits [data-ytw-play]");
  eq(sent.splice(0), [[WATCH + "/play", { id: hit.yt_id, title: "Late jazz", duration: 60 }]]);
  eq([text("#yt-watch .trk__title"), text("#yt-watch .trk__meta")], ["Late jazz", "On 2 displays"]);
  eq($("#yt-hits .trk").classList.contains("on"), true, "the hit that plays is marked");
  // 20 s at the start, 5 s ago: now at 25 s.
  await click('#yt-watch [data-ytw="ahead"]');
  await click('#yt-watch [data-ytw="back"]');
  await click('#yt-watch [data-ytw="pause"]');
  eq(sent.splice(0), [
    [WATCH + "/control", { action: "seek", pos: 55 }],
    [WATCH + "/control", { action: "seek", pos: 0 }],
    [WATCH + "/control", { action: "pause" }],
  ]);
  view = { ...playing, paused: true, screens: 1 };
  await loadYoutube();
  eq(text("#yt-watch .trk__meta"), "Paused · On 1 display");
  await click('#yt-watch [data-ytw="resume"]');
  eq(sent.splice(0), [[WATCH + "/control", { action: "resume" }]]);
});

Deno.test("YouTube tab: it says when no display is open or the video does not play, and stops", async () => {
  view = { ...playing, screens: 0 };
  await loadYoutube();
  eq(text("#yt-watch .trk__meta"), "No wall display is open");
  view = { ...playing, error: 150 };
  await loadYoutube();
  eq(text("#yt-watch .trk__meta"), "This video cannot be played on the displays. Its owner may not allow that.");
  view = closed;
  await click('#yt-watch [data-ytw="close"]');
  eq(sent.splice(0), [[WATCH + "/close", {}]]);
  eq([text("#yt-watch .trk__meta"), $("#yt-watch [data-ytw]")], ["Nothing is playing", null]);
});
