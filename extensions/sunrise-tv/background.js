/* background.js – opens and closes the Sunrise window and talks to the Pi (an https page may
   not do that itself). Only the address of the player page, pause and position are sent,
   never cookies or credentials. */
importScripts("local.js");

const START = "https://www.sunrisetv.ch/de/home";
const API = "/api/v1/sunrise";
const TIMEOUT_MS = 3000;
/** Ask the wall for a new proof this often at most. */
const RENEW_MS = 10000;

/** { win: window, opened: last id handled, server, screen, token: proof for the frame,
    waiting: an update is ready }; in memory only, until the browser exits or the extension is
    updated. */
const load = () => chrome.storage.session.get(["win", "opened", "server", "screen", "token", "waiting"]);
const save = v => chrome.storage.session.set(v);

// One after the other: two messages at once would open two windows.
let queue = Promise.resolve();
const inOrder = fn => (queue = queue.then(fn, fn));

async function closeWindow(win) {
  // Forget it first, so that onRemoved does not take it for a close by hand. Only this one:
  // the next window may already be open.
  if ((await load()).win === win) { await save({ win: null }); await lend(null); }
  if (win != null) await chrome.windows.remove(win).catch(() => {});
  update();
}

/** Chrome replaces an extension only while it is idle, and an open window never lets it be. So
    reload as soon as the window is closed; that installs the waiting update. */
const update = () => inOrder(async () => {
  const s = await load();
  if (!s.waiting || s.win != null) return;
  // Closed here by hand: the new version must not open it again.
  await chrome.storage.local.set({ closed: s.opened ?? null });
  chrome.runtime.reload();
});
chrome.runtime.onUpdateAvailable.addListener(async () => { await save({ waiting: true }); update(); });

/** Adds the proof to the frame's requests in this tab, to PiDash only. That keeps it out of
    every address and hidden from the Sunrise page. No tab: remove it. */
async function lend(tab, server, token) {
  const action = { type: "modifyHeaders", requestHeaders: [{ header: "authorization", operation: "set", value: "Bearer " + token }] };
  const to = { tabIds: [tab], urlFilter: "|" + server + "/" }, sunrise = ["sunrisetv.ch"];
  await chrome.declarativeNetRequest.updateSessionRules({
    removeRuleIds: [1, 2],
    addRules: tab == null || !token ? [] : [
      // The Sunrise page may load only the frame itself; the frame loads everything else.
      { id: 1, action, condition: { ...to, initiatorDomains: sunrise, resourceTypes: ["sub_frame"] } },
      { id: 2, action, condition: { ...to, excludedInitiatorDomains: sunrise } },
    ],
  });
}

async function onWall(open, server, given) {
  const s = await load();
  // Cannot be fetched right now: the previous one stays valid.
  const token = given === undefined && s.server === server ? s.token : given;
  const same = s.token === token || s.win == null;
  await save({ server, token, screen: s.screen || crypto.randomUUID() });
  // Without a proof the window would stay blank. The wall itself says what is missing, and asks
  // again every minute.
  if (token === undefined) await chrome.storage.session.remove(["token"]);
  if (open && token === undefined && s.win == null) return;
  if (!open) { if (s.win != null) await closeWindow(s.win); return; }
  if (s.opened === open && same) return;   // already open, or closed here by hand
  if (s.win != null) await closeWindow(s.win);
  const w = await chrome.windows.create({ url: START, type: "popup", state: "fullscreen" });
  await lend(w.tabs[0].id, server, token);
  await save({ win: w.id, opened: open });
  await chrome.storage.local.set({ popup: w.id });
}

/** With the proof of the paired screen: PiDash does not answer without it. */
const call = (s, path, body) => fetch(s.server + API + path, {
  credentials: "omit",
  method: body ? "POST" : "GET",
  headers: { ...body && { "content-type": "application/json" }, ...s.token && { authorization: "Bearer " + s.token } },
  body: body && JSON.stringify(body),
  cache: "no-store",
  signal: AbortSignal.timeout(TIMEOUT_MS),
});

/** PiDash refuses the proof: the screen was paired again, or not at all since there is an account.
    Get a new one from the wall. If it has none either, it shows why, so do not cover it. */
let renewedAt = -Infinity;
async function renew(s) {
  if (Date.now() - renewedAt < RENEW_MS) return;
  renewedAt = Date.now();
  let token;
  for (const tab of await walls()) {
    if (new URL(tab.url).origin !== s.server) continue;
    const r = await chrome.tabs.sendMessage(tab.id, { type: "proof" }).catch(() => null);
    if (r && r.token !== undefined) token = r.token;
  }
  if (token === s.token) return;   // the window says so
  await inOrder(async () => {
    if ((await load()).win !== s.win) return;
    if (token !== undefined) return onWall(s.opened, s.server, token);
    await closeWindow(s.win);
    await chrome.storage.session.remove(["opened", "token"]);
  });
}

/** Reports `change` (if any) and fetches the shared state. `denied`: the proof does not count,
    `down`: Pi unreachable. */
async function onSync(change, windowId) {
  const s = await inOrder(load);   // a window that is just being created is known by then
  // A Sunrise TV the user opened is none of PiDash's business.
  if (s.win == null || s.win !== windowId) return { off: true };
  try {
    const sent = change && (await call(s, "/state", change)).ok;
    const t0 = Date.now();
    const r = await call(s, "?screen=" + encodeURIComponent(s.screen));
    const rtt = Date.now() - t0;
    if (r.status === 401 || r.status === 403) { renew(s); return { denied: true }; }
    if (!r.ok) return { down: true };
    const state = await r.json();
    if (state.open == null) inOrder(() => closeWindow(s.win));
    return { state, sent, rtt, server: s.server, offset: state.now - (t0 + rtt / 2) };
  } catch (_e) { return { down: true }; }
}

chrome.runtime.onMessage.addListener((m, sender, reply) => {
  if (!sender.tab) return false;
  if (m.type === "wall") {
    const server = new URL(sender.url).origin;
    if (pidashLocal(server)) inOrder(() => onWall(m.open, server, m.token));
    return false;
  }
  if (m.type === "outdated") { chrome.runtime.requestUpdateCheck().catch(() => {}); update(); return false; }
  if (m.type === "failed" || m.type === "channels") {
    const [path, body] = m.type === "failed" ? ["/failed", { rev: m.rev, failed: m.yes }] : ["/channels", m.list];
    load().then(s => s.win === sender.tab.windowId && call(s, path, body)).then(r => reply(!!r && r.ok), () => reply(false));
    return true;
  }
  if (m.type === "sync") { onSync(m.change, sender.tab.windowId).then(reply); return true; }
  return false;
});

// Window closed by hand: close it everywhere, like Stop in PiDash.
chrome.windows.onRemoved.addListener(id => inOrder(async () => {
  const s = await load();
  if (s.win !== id) return;
  await save({ win: null });
  await lend(null);
  await call(s, "/close", {}).catch(() => {});
  update();
}));

/** Tabs that may show the wall; the caller checks the address. */
const walls = () => chrome.tabs.query({ url: ["http://*/", "http://*/?*"] });

/** Leave alone the router's page, which also lives at "/". */
const isPidash = origin => fetch(origin + "/api/v1/login", { credentials: "omit", signal: AbortSignal.timeout(TIMEOUT_MS) })
  .then(r => r.json()).then(r => typeof r.setup === "boolean" && "signed_in" in r, () => false);

// Newly installed or updated: a wall that is already open has no wall.js yet (or only the
// old, disconnected one). Put it in, otherwise Sunrise TV would stay closed. Not by reloading:
// the wall may be playing sound, and a call to prayer may be close.
chrome.runtime.onInstalled.addListener(async ({ reason }) => {
  if (reason !== "install" && reason !== "update") return;
  // On update Chrome forgets our window; the wall opens a new one right away.
  const { popup, closed } = await chrome.storage.local.get(["popup", "closed"]);
  if (closed != null) { await save({ opened: closed }); await chrome.storage.local.set({ closed: null }); }
  const w = popup != null && await chrome.windows.get(popup).catch(() => null);
  if (w && w.type === "popup" && w.state === "fullscreen") await chrome.windows.remove(popup).catch(() => {});
  for (const tab of await walls()) {
    const { origin } = new URL(tab.url);
    if (!pidashLocal(origin) || !await isPidash(origin)) continue;
    await chrome.scripting.executeScript({ target: { tabId: tab.id }, files: ["local.js", "wall.js"] })
      .catch(() => chrome.tabs.reload(tab.id)).catch(() => {});
  }
});
