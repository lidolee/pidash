// Popup: sends the single current YouTube video to a list (a PiDash collection) on the home
// network, or plays the tab's sound on the speakers right away (the background worker does that,
// the popup only asks it). Only local HTTP calls to the Pi.
"use strict";

const DEFAULT_HOST = "pidash.local";
const $ = (id) => document.getElementById(id);

let pollTimer = null; // live count after sending (see the sendBtn handler)

function stopPolling() {
  if (pollTimer !== null) {
    clearInterval(pollTimer);
    pollTimer = null;
  }
}
window.addEventListener("pagehide", stopPolling);

let currentUrl = "";
let currentTab = null;
let videoUrl = ""; // clean canonical single-video URL, or "" if none
let sending = false;

// Validated again on every use, since storage.sync may have been changed from outside. An
// invalid value falls back to the default instead of reaching an unknown host.
async function getHost() {
  const { host } = await chrome.storage.sync.get({ host: DEFAULT_HOST });
  const v = PidashHost.normalizeHost(host || DEFAULT_HOST);
  return v.ok ? v.host : DEFAULT_HOST;
}
// The API key (options page) goes with every call, reading ones too: once PiDash has an account,
// it answers nothing without one.
async function keyHeaders() {
  const { apiKey } = await chrome.storage.local.get({ apiKey: "" });
  return apiKey ? { Authorization: `Bearer ${apiKey}` } : {};
}
const writeHeaders = async () => ({ "Content-Type": "application/json", ...await keyHeaders() });
const api = (host, path) => `http://${host}${path}`;

const { isYouTube, videoId: extractVideoId } = PidashVideo; // video.js

// Build the clean canonical single-video URL, stripping list/index/pp/t and
// every other param.
function canonicalVideoUrl(u) {
  const id = extractVideoId(u);
  return id ? `https://www.youtube.com/watch?v=${id}` : "";
}

// Readable text from an error response. PiDash returns {"error":{"message":"…"}}; extractor
// and proxy errors arrive as plain text or HTML.
async function httpErrorMessage(r) {
  if (r.status === 401) return (await keyHeaders()).Authorization ? t("keyRefused") : t("keyMissing");
  const body = await r.text().catch(() => "");
  try {
    const j = JSON.parse(body);
    const m = j && j.error && (j.error.message || j.error);
    if (m) return String(m);
  } catch {
    /* not JSON */
  }
  const plain = body.trim();
  if (plain && !plain.startsWith("<") && plain.length <= 200) return plain;
  return `HTTP ${r.status}`;
}

// Make network errors (fetch throws TypeError "Failed to fetch") understandable.
function describeError(e) {
  if (e instanceof TypeError) return t("unreachable");
  return (e && e.message) || String(e);
}

function status(msg, isErr) {
  const s = $("status");
  s.textContent = msg;
  s.className = isErr ? "err" : "ok";
}

// --- Play on the speakers now -------------------------------------------------------------
// The relay belongs to the background worker and outlives this popup, so the popup shows what
// the worker says: a relay running in any tab, or the button to start one for this tab.
const toBackground = (msg) => chrome.runtime.sendMessage({ target: "background", ...msg });

function showRelay(relay) {
  $("relay").hidden = !relay;
  $("relayTitle").textContent = relay ? relay.title || "YouTube" : "";
  $("playBtn").hidden = Boolean(relay) || !videoUrl;
}

async function loadRelay() {
  let relay = null;
  try {
    relay = (await toBackground({ type: "status" })).relay;
  } catch {
    /* the worker does not answer: nothing runs */
  }
  showRelay(relay);
}

async function relayError(answer) {
  if (answer.code === "capture") return t("relayNoCapture");
  if (answer.status === 401) return (await keyHeaders()).Authorization ? t("keyRefused") : t("keyMissing");
  if (!answer.status) return t("unreachable");
  // An older PiDash does not know the address at all.
  if (answer.status === 404 || answer.status === 405) return t("relayTooOld");
  return t("failed", answer.message || `HTTP ${answer.status}`);
}

$("playBtn").addEventListener("click", async () => {
  $("playBtn").disabled = true;
  status(t("relayStarting"), false);
  try {
    const answer = await toBackground({ type: "start", tabId: currentTab.id, url: currentUrl, title: currentTab.title || "" });
    if (answer.ok) {
      showRelay(answer.relay);
      status(t("relayStarted"), false);
    } else {
      status(await relayError(answer), true);
    }
  } catch (e) {
    status(t("failed", describeError(e)), true);
  }
  $("playBtn").disabled = false;
});

$("stopBtn").addEventListener("click", async () => {
  $("stopBtn").disabled = true;
  try {
    await toBackground({ type: "stop" });
    status(t("relayStopped"), false);
  } catch (e) {
    status(t("failed", describeError(e)), true);
  }
  $("stopBtn").disabled = false;
  await loadRelay();
});

// The relay can end while the popup is open (the tab was closed, PiDash plays something else).
chrome.storage.session.onChanged.addListener((changes) => {
  if ("relay" in changes) showRelay(changes.relay.newValue || null);
});

async function init() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  currentTab = tab || null;
  currentUrl = (tab && tab.url) || "";
  if (isYouTube(currentUrl)) videoUrl = canonicalVideoUrl(currentUrl);
  // Also from a tab that is not YouTube: a relay running elsewhere can be stopped from anywhere.
  await loadRelay();
  if (!isYouTube(currentUrl)) {
    $("vid").textContent = t("noYouTube");
    $("sendBtn").disabled = true;
    return;
  }
  $("vid").textContent = (tab && tab.title) || currentUrl;
  if (!videoUrl) {
    status(t("noVideo"), true);
  }
  await loadGroups();
}

async function fetchGroups(host) {
  const r = await fetch(api(host, "/api/v1/playlists"), { cache: "no-store", headers: await keyHeaders() });
  if (!r.ok) throw new Error(await httpErrorMessage(r));
  return r.json();
}

function showGroups(pls) {
  const sel = $("group");
  const prev = sel.value; // keep the user's selection across refreshes
  sel.innerHTML = "";
  if (!pls.length) {
    const o = document.createElement("option");
    o.textContent = t("noList");
    o.disabled = true;
    o.selected = true;
    sel.appendChild(o);
  }
  for (const p of pls) {
    const o = document.createElement("option");
    o.value = p.id;
    // Live count: total songs, and "ready/total" while some are still caching.
    const total = p.track_count || 0;
    const ready = p.ready_count != null ? p.ready_count : total;
    const n = total ? ` (${ready < total ? ready + "/" + total : total})` : "";
    o.textContent = p.name + n;
    sel.appendChild(o);
  }
  if (pls.length && prev) sel.value = prev;
  $("sendBtn").disabled = sending || !videoUrl || !pls.length;
}

async function loadGroups() {
  const host = await getHost();
  try {
    showGroups(await fetchGroups(host));
  } catch (e) {
    status(e instanceof TypeError ? t("unreachableAt", host) : describeError(e), true);
    $("sendBtn").disabled = true;
  }
}

// After sending, only the counts move: the message about the video stays, also when PiDash is
// briefly away.
async function refreshCounts() {
  try {
    showGroups(await fetchGroups(await getHost()));
  } catch {
    /* the next round tries again */
  }
}

$("toggleNew").addEventListener("click", () => {
  const n = $("newgroup");
  n.style.display = n.style.display === "block" ? "none" : "block";
  if (n.style.display === "block") $("newname").focus();
});

$("createBtn").addEventListener("click", async () => {
  const name = $("newname").value.trim();
  if (!name) return;
  const host = await getHost();
  try {
    const r = await fetch(api(host, "/api/v1/playlists"), {
      method: "POST",
      headers: await writeHeaders(),
      body: JSON.stringify({ name, url: "" }), // empty URL = manual list
    });
    if (!r.ok) throw new Error(await httpErrorMessage(r));
    $("newname").value = "";
    $("newgroup").style.display = "none";
    const done = t("created", name);
    await loadGroups();
    status(done, false);
  } catch (e) {
    status(t("createFailed", describeError(e)), true);
  }
});

$("sendBtn").addEventListener("click", async () => {
  const id = $("group").value;
  if (!id) return;
  if (!videoUrl) {
    status(t("noVideo"), true);
    return;
  }
  const host = await getHost();
  sending = true;
  $("sendBtn").disabled = true;
  status(t("sending"), false);
  try {
    const r = await fetch(api(host, `/api/v1/playlists/${encodeURIComponent(id)}/add`), {
      method: "POST",
      headers: await writeHeaders(),
      body: JSON.stringify({ url: videoUrl }),
    });
    if (!r.ok) throw new Error(await httpErrorMessage(r));
    status(t("sent"), false);
    // Refresh the count immediately, then poll briefly so it ticks up live while
    // the popup stays open (closing the popup cancels the interval naturally).
    await refreshCounts();
    // Only one poller at a time: a second "Send" must not add another interval to the running one.
    stopPolling();
    let ticks = 0;
    pollTimer = setInterval(async () => {
      ticks += 1;
      await refreshCounts();
      if (ticks >= 10) stopPolling();
    }, 2000);
  } catch (e) {
    status(t("failed", describeError(e)), true);
  }
  sending = false;
  $("sendBtn").disabled = false;
});

init();
