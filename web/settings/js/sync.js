/* sync.js – multiroom sync (read-only: /api/v1/audio/sync). Mirrors the Snapcast clients with live
   and baseline latency. "Drift" = the measured live latency differs from the saved baseline; the
   list only says whether a speaker is in sync, the milliseconds are under "Details". Refreshed by
   pages/settings.js (5 s, only while visible). Also the volume normalization. */
import { T } from "./i18n.js";
import { LI, listIcon, rowIcon } from "./icons.js";
import { $, esc, setBoxHtml, mutedBox } from "./dom.js";
import { fmtTs } from "./format.js";
import { api } from "./api.js";

/** Only the fixed, native speakers: connected, and not a transient Snapweb browser client (these
 *  report the host "Snapweb client" and come and go with every browser tab, which would make the
 *  list fluctuate). */
export const isSpeaker = c => c.connected && c.host !== "Snapweb client";

export async function loadSync(){
  const box = $("sync-clients");
  let data;
  try { data = await api.getLatest("sync", "/api/v1/audio/sync"); }
  catch(e){
    if (e.aborted) return;
    // snapserver unreachable -> 503 in the {"error":{"message":…}} envelope.
    setBoxHtml(box, mutedBox(e.status ? (e.message || ("HTTP " + e.status)) : T.netLoadFailed));
    return false;
  }
  if (!data || typeof data !== "object"){ setBoxHtml(box, mutedBox(T.unreadable)); return false; }
  const clients = (Array.isArray(data.clients) ? data.clients : []).filter(isSpeaker);
  const baseline = data.baseline || {};
  if (!clients.length){ setBoxHtml(box, mutedBox(T.noSpeakers)); return; }
  const state = c => {
    const base = baseline[c.id], has = base && typeof base.latency_ms === "number";
    return { base, has, off: has ? c.latency_ms - base.latency_ms : 0 };
  };
  const name = c => esc(c.name || c.host || "?");
  setBoxHtml(box, '<div class="list__head">' + listIcon(LI.speaker) + '<span class="list__name">' + esc(T.sync.speakers) + '</span><span class="list__badge">' + clients.length + '</span></div>' + clients.map(c => {
    const s = state(c);
    return '<div class="trk trk--static">' + rowIcon(LI.speaker) + '<span class="trk__body"><span class="trk__title">' + name(c) + '</span></span>' +
      '<span class="badge ' + (s.off ? 'drift">' + esc(T.sync.off) : s.has ? 'sync">' + esc(T.sync.inSync) : 'conn">' + esc(T.sync.connected)) + '</span></div>';
  }).join(""));
  setBoxHtml($("sync-details"), clients.map(c => {
    const s = state(c), ms = n => n + ' <span class="unit">ms</span>';
    return '<div class="sr"><div class="host">' + name(c) + '<span class="cid">' + esc(c.id) + '</span></div>' +
      '<div class="lat"><span class="lbl">' + esc(T.sync.live) + '</span> ' + ms(esc(String(c.latency_ms))) + '</div>' +
      '<div class="lat"' + (s.has && s.base.ts ? ' title="' + esc(T.sync.baselineAt(fmtTs(s.base.ts))) + '"' : '') + '><span class="lbl">' + esc(T.sync.base) + '</span> ' +
        (s.has ? ms(s.base.latency_ms) : '<span class="none">–</span>') + '</div>' +
      (!s.has ? '<span class="badge" title="' + esc(T.sync.noBaselineTitle) + '">' + esc(T.sync.noBaseline) + '</span>'
        : s.off ? '<span class="badge drift">' + esc(T.sync.drift((s.off > 0 ? "+" : "") + s.off)) + '</span>' : '') +
    '</div>';
  }).join(""));
}

/** Volume normalization (GET/POST /api/v1/audio/normalize). */
export async function loadNormalize(){
  try { const d = await api.getLatest("normalize", "/api/v1/audio/normalize"); $("normalize").checked = !!(d && d.enabled); }
  catch(_e){ /* keep the last state */ }
}
export function initSync(){
  $("normalize").addEventListener("change", async e => {
    const want = e.target.checked;
    api.cancel("normalize");
    const r = await api.mutate(T.what.normalize, "POST", "/api/v1/audio/normalize?actor=manual", { enabled: want });
    if (!r.ok) e.target.checked = !want;
  });
}
