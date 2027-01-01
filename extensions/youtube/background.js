// Background worker for "Play on the speakers now": starts and stops the relay of a YouTube tab's
// sound to PiDash and lets it follow the tab from video to video.
//
// Chrome suspends this worker when nothing happens, while the offscreen document (offscreen.js)
// goes on sending. So nothing is kept in variables: what runs is in chrome.storage.session, and it
// only counts while the offscreen document exists.
"use strict";

importScripts("host.js", "video.js", "follow.js");

const DEFAULT_HOST = "pidash.local";
const OFFSCREEN = "offscreen.html";

// As in popup.js: validated on every use, an invalid value falls back to the default.
async function getHost() {
  const { host } = await chrome.storage.sync.get({ host: DEFAULT_HOST });
  const v = PidashHost.normalizeHost(host || DEFAULT_HOST);
  return v.ok ? v.host : DEFAULT_HOST;
}
async function keyHeaders() {
  const { apiKey } = await chrome.storage.local.get({ apiKey: "" });
  return apiKey ? { Authorization: `Bearer ${apiKey}` } : {};
}

// One thing at a time: a burst of tab changes, a Stop and the relay ending by itself must not
// overtake each other.
let work = Promise.resolve();
function inOrder(fn) {
  const p = work.then(fn);
  work = p.catch(() => {});
  return p;
}

const toOffscreen = (msg) => chrome.runtime.sendMessage({ target: "offscreen", ...msg });

async function hasOffscreen() {
  const found = await chrome.runtime.getContexts({ contextTypes: ["OFFSCREEN_DOCUMENT"] });
  return found.length > 0;
}
async function closeOffscreen() {
  if (await hasOffscreen()) await chrome.offscreen.closeDocument().catch(() => {});
}

async function save(relay) {
  if (relay) await chrome.storage.session.set({ relay });
  else await chrome.storage.session.remove("relay");
  // A note on the icon: the popup is closed most of the time while the relay runs.
  await chrome.action.setBadgeText({ text: relay ? "♪" : "" }).catch(() => {});
}

// The running relay, or null. Leftovers of one that ended without this worker are cleared away.
async function current() {
  const { relay } = await chrome.storage.session.get({ relay: null });
  const open = await hasOffscreen();
  if (relay && open) return relay;
  if (open) await closeOffscreen();
  if (relay) await save(null);
  return null;
}

async function end(tell) {
  if (await hasOffscreen()) {
    if (tell !== null) await toOffscreen({ type: "release", tell }).catch(() => {});
    await closeOffscreen();
  }
  await save(null);
}

async function start({ tabId, url, title }) {
  const id = PidashVideo.videoId(url);
  if (!Number.isInteger(tabId) || !id) return { ok: false, code: "capture" };
  if (!(await hasOffscreen())) {
    await chrome.offscreen.createDocument({
      url: OFFSCREEN,
      reasons: ["USER_MEDIA"],
      justification: "Sends the sound of the YouTube tab to PiDash while the popup is closed.",
    });
  }
  const clean = PidashVideo.cleanTitle(title);
  // PiDash first: a wrong key or address shows before the tab falls silent. "open" also lets go
  // of a relay that still runs in another tab.
  const answer = await toOffscreen({ type: "open", base: `http://${await getHost()}`, headers: await keyHeaders(), id, title: clean });
  if (!answer.ok) {
    await end(null);
    return answer;
  }
  try {
    // Asked for last: the id is only good for a few seconds.
    const streamId = await chrome.tabCapture.getMediaStreamId({ targetTabId: tabId });
    const got = await toOffscreen({ type: "capture", streamId });
    if (!got.ok) throw new Error(got.message || "capture");
  } catch (e) {
    await end(true);
    return { ok: false, code: "capture", message: String((e && e.message) || e) };
  }
  const relay = { tabId, id, title: clean, pending: null };
  await save(relay);
  return { ok: true, relay };
}

// Runs inside the YouTube tab (Chrome carries it over as text, so it uses nothing from this
// file). Only reads the player: where the video is, whether it is paused, whether an ad shows.
function readPlayer() {
  const video = document.querySelector("video.html5-main-video") || document.querySelector("video");
  if (!video) return null;
  const player = document.querySelector(".html5-video-player");
  return {
    pos: video.currentTime,
    paused: video.paused,
    ad: Boolean(player && player.classList.contains("ad-showing")),
  };
}

// Where the video of the relayed tab is. Answers without a reading when there is no relay, no
// player, or Chrome no longer lets the extension look at the tab: the relay goes on either way.
async function position() {
  const relay = await current();
  if (!relay) return { ok: false };
  try {
    const [frame] = await chrome.scripting.executeScript({ target: { tabId: relay.tabId }, func: readPlayer });
    const seen = frame && frame.result;
    return seen ? { ok: true, seen } : { ok: false };
  } catch {
    return { ok: false };
  }
}

let recheck = null; // timer for a video whose title is not there yet

async function follow(tabId) {
  const relay = await current();
  if (!relay || relay.tabId !== tabId) return;
  let tab;
  try {
    tab = await chrome.tabs.get(tabId);
  } catch {
    return; // closed: onRemoved and the offscreen document deal with it
  }
  const { relay: next, action } = PidashFollow.step(relay, tab, Date.now());
  if (action.type === "stop") return end(true);
  let now = next;
  let again = action.type === "wait" ? action.ms : 0;
  if (action.type === "announce") {
    const answer = await toOffscreen({ type: "announce", id: action.id, title: action.title }).catch(() => ({ ok: false }));
    if (answer.ok) now = PidashFollow.announced(next, action.id, action.title);
    else again = PidashFollow.TITLE_WAIT_MS; // PiDash did not take it: the old session goes on, try again
  }
  if (now !== relay) await save(now);
  clearTimeout(recheck);
  recheck = again ? setTimeout(() => inOrder(() => follow(tabId)), again + 50) : null;
}

chrome.tabs.onUpdated.addListener((tabId, change) => {
  // Other changes (loading icon, sound on or off) say nothing about which video plays.
  if (!("url" in change) && !("title" in change) && change.status !== "complete") return;
  inOrder(() => follow(tabId));
});

chrome.tabs.onRemoved.addListener((tabId) => {
  inOrder(async () => {
    const relay = await current();
    if (relay && relay.tabId === tabId) await end(true);
  });
});

chrome.runtime.onMessage.addListener((msg, _sender, reply) => {
  // Messages go to every page of the extension; only those for this worker are answered here.
  if (!msg || msg.target !== "background") return false;
  const run = {
    status: async () => ({ ok: true, relay: await current() }),
    start: () => start(msg),
    stop: async () => {
      await end(true);
      return { ok: true, relay: null };
    },
    // From the offscreen document: the relay ended by itself and has let go of everything.
    ended: async () => {
      await end(null);
      return { ok: true };
    },
  }[msg.type];
  if (msg.type === "position") {
    // Only reads, so it does not wait behind a start or stop.
    position().then(reply, () => reply({ ok: false }));
    return true;
  }
  if (!run) return false;
  inOrder(run).then(reply, (e) => reply({ ok: false, code: "capture", message: String((e && e.message) || e) }));
  return true; // the answer comes later
});
