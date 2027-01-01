/* live.js – one live connection (server-sent events) for all pages.
   Unnamed 'message' events: volume. Named:
     'nowplaying' – data = JSON as in GET /api/v1/audio/nowplaying
     'playlists'  – playlists, radio stars or Live TV have changed
     'download'   – progress of a video (see downloads.js)
     'sunrise'    – Sunrise TV opened or closed
     'youtube'    – a video from YouTube opened or closed on the screens
     'appearance' – color and fonts, also right after connecting
   The server also sends volume and nowplaying right after connecting, so no polling is needed;
   only without a connection it polls every 5 s.
   The browser does not always report a dead connection (network gone, device asleep): the server
   sends something at least every 15 s ('ping'), and after QUIET_MS of silence the connection is
   rebuilt.
   In a hidden tab the connection is closed. */
import { useAccent, useFont } from "../../pages/look.js";
import { api } from "./api.js";
import { every } from "./tick.js";
import { lists } from "./lists.js";
import { applyVolumeSnapshot, loadVolume } from "./volume.js";
import { applyNowPlaying, loadNowPlaying } from "./player.js";
import { loadAmbient, syncToggles } from "./ambient.js";
import { loadSleep } from "./queue.js";
import { loadSunrise } from "./sunrise-state.js";

/** Reconnect when the browser gives up (HTTP error instead of an abort, e.g. 502 during a
 *  restart): 5 s, then twice as long each time up to 60 s. */
const RETRY_MIN_MS = 5000, RETRY_MAX_MS = 60000, FALLBACK_MS = 5000, QUIET_MS = 40000;

let es = null, up = false, opened = false, retryMs = RETRY_MIN_MS, retry = null, later = null, heard = 0;

function close(){
  clearTimeout(retry);
  if (es) es.close();
  es = null; up = false;
}
/** Passes the JSON of an event to `fn`; unreadable events are skipped. */
const json = fn => e => {
  let d;
  try { d = JSON.parse(e.data); } catch(_e){ return; }
  fn(d);
};
/** During a command of our own, an event would overwrite the change already shown: skip it and
 *  fetch the state afterwards. */
function catchUp(){
  clearTimeout(later);
  later = setTimeout(() => api.pending() ? catchUp() : loadNowPlaying(), 300);
}
/** Lists, shuffle/repeat and the sleep timer may have been changed elsewhere. */
function reload(){
  lists.reload();
  loadSleep(); loadSunrise();
  // During a command of our own, what the player already shows applies.
  if (api.pending() === 0) loadAmbient().then(syncToggles);
}
function connect(){
  close();
  if (document.hidden) return;
  const s = es = new EventSource("/api/v1/audio/events");
  const mark = () => { heard = Date.now(); };
  mark();
  const listen = (name, fn) => s.addEventListener(name, e => { if (s === es){ mark(); fn(e); } });
  s.onopen = () => {
    if (s !== es) return;
    mark();
    up = true; retryMs = RETRY_MIN_MS;
    if (opened) reload();   // catch up on what was missed during the interruption
    opened = true;
  };
  listen("message", json(applyVolumeSnapshot));   // unnamed
  listen("nowplaying", json(d => { if (api.pending() === 0) applyNowPlaying(d); else catchUp(); }));
  listen("playlists", reload);
  listen("download", json(lists.download));
  listen("sunrise", loadSunrise);
  listen("youtube", () => lists.youtube());
  listen("appearance", json(d => { useFont(d.app); useAccent(d.accent); dispatchEvent(new CustomEvent("pidash:appearance", { detail: d })); }));
  listen("ping", () => {});
  // After an abort the browser reconnects by itself; if it gives up (CLOSED), we do.
  s.onerror = () => {
    if (s !== es) return;
    up = false;
    if (es.readyState !== 2) return;   // 2 = EventSource.CLOSED
    close();
    retry = setTimeout(connect, retryMs);
    retryMs = Math.min(retryMs * 2, RETRY_MAX_MS);
  };
}

export function startLive(){
  connect();
  document.addEventListener("visibilitychange", connect);
  every(FALLBACK_MS, () => { loadNowPlaying(); loadVolume(); loadSunrise(); }, () => !up && api.pending() === 0);
  // Math.abs: the clock may jump.
  every(FALLBACK_MS, connect, () => es && Math.abs(Date.now() - heard) > QUIET_MS);
}
