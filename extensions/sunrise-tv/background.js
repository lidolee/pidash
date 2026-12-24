/* background.js – opens and closes the Sunrise window and talks to the Pi (an https page may
   not do that itself). Only the address of the player page, pause and position are sent,
   never cookies or credentials. */
importScripts("local.js");

const START = "https://www.sunrisetv.ch/de/home";
const API = "/api/v1/sunrise";
const TIMEOUT_MS = 3000;

/** { win: window, opened: last id handled, server, screen, token: proof for the frame };
    in memory only, until the browser exits. */
const load = () => chrome.storage.session.get(["win", "opened", "server", "screen", "token"]);
const save = v => chrome.storage.session.set(v);

// One after the other: two messages at once would open two windows.
let queue = Promise.resolve();
const inOrder = fn => (queue = queue.then(fn, fn));

async function closeWindow(win) {
  // Forget it first, so that onRemoved does not take it for a close by hand. Only this one:
  // the next window may already be open.
  if ((await load()).win === win) { await save({ win: null }); await lend(null); }
  if (win != null) await chrome.windows.remove(win).catch(() => {});
}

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

/** Reports `change` (if any) and fetches the shared state. `null` = Pi unreachable. */
async function onSync(change, windowId) {
  const s = await inOrder(load);   // a window that is just being created is known by then
  // A Sunrise TV the user opened is none of PiDash's business.
  if (s.win == null || s.win !== windowId) return { off: true };
  try {
    const sent = change && (await call(s, "/state", change)).ok;
    const t0 = Date.now();
    const r = await call(s, "?screen=" + encodeURIComponent(s.screen));
    const rtt = Date.now() - t0;
    if (!r.ok) return null;
    const state = await r.json();
    if (state.open == null) inOrder(() => closeWindow(s.win));
    return { state, sent, rtt, server: s.server, offset: state.now - (t0 + rtt / 2) };
  } catch (_e) { return null; }
}

chrome.runtime.onMessage.addListener((m, sender, reply) => {
  if (!sender.tab) return false;
  if (m.type === "wall") {
    const server = new URL(sender.url).origin;
    if (pidashLocal(server)) inOrder(() => onWall(m.open, server, m.token));
    return false;
  }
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
}));

/** Do not reload the router's page, which also lives at "/". */
const isPidash = origin => fetch(origin + "/api/v1/login", { credentials: "omit", signal: AbortSignal.timeout(TIMEOUT_MS) })
  .then(r => r.json()).then(r => typeof r.setup === "boolean" && "signed_in" in r, () => false);

// Newly installed or updated: a wall that is already open has no wall.js yet (or only the
// old, disconnected one). Reload it once, otherwise Sunrise TV would stay closed.
chrome.runtime.onInstalled.addListener(async ({ reason }) => {
  if (reason !== "install" && reason !== "update") return;
  // On update Chrome forgets our window; the wall opens a new one right away.
  const { popup } = await chrome.storage.local.get(["popup"]);
  const w = popup != null && await chrome.windows.get(popup).catch(() => null);
  if (w && w.type === "popup" && w.state === "fullscreen") await chrome.windows.remove(popup).catch(() => {});
  for (const tab of await chrome.tabs.query({ url: ["http://*/", "http://*/?*"] })) {
    const { origin } = new URL(tab.url);
    if (pidashLocal(origin) && await isPidash(origin)) chrome.tabs.reload(tab.id).catch(() => {});
  }
});
