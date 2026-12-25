/* sync.js – multiroom sync (read-only: /api/v1/audio/sync). Mirrors the Snapcast clients with live
   and baseline latency. "Drift" = the measured live latency differs from the saved baseline; the
   list only says whether a speaker is in sync, the milliseconds are under "Details". Refreshed by
   pages/settings.js (5 s, only while visible). Also the volume normalization. */
import { T } from "./i18n.js";
import { LI, listIcon, rowIcon } from "./icons.js";
import { $, esc, setBoxHtml, mutedBox } from "./dom.js";
import { fmtTs } from "./format.js";
import { api } from "./api.js";
import { fetchSpeakers } from "./speakers.js";
import { failedLoad } from "./load-error.js";

/** A sentence instead of the list; then there are no numbers for "Details" either. */
let drawn = false;
function noList(text){
  drawn = false;
  setBoxHtml($("sync-clients"), mutedBox(text));
  setBoxHtml($("sync-details"), "");
}

export async function loadSync(){
  const box = $("sync-clients");
  let data;
  try { data = await fetchSpeakers("sync"); }
  catch(e){
    if (e.aborted) return;
    // snapserver unreachable -> 503 in the {"error":{"message":…}} envelope. A dropout: the last state stays.
    if (!drawn || e.lasting) noList(e.status ? (e.message || ("HTTP " + e.status)) : T.netLoadFailed);
    return false;
  }
  if (!data){ noList(T.unreadable); return false; }
  const { clients, baseline } = data;
  if (!clients.length){ noList(T.noSpeakers); return; }
  drawn = true;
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
  const el = $("normalize"), error = $("normalize-error");
  try {
    const d = await api.getLatest("normalize", "/api/v1/audio/normalize");
    el.checked = !!(d && d.enabled);
    el.disabled = false;   // off in app.html until the state is known
    setBoxHtml(error, "");
  } catch(e){ failedLoad(e, !el.disabled, error, "normalize", T.load.normalize, loadNormalize); }
}
export function init(){
  $("normalize").addEventListener("change", async e => {
    const want = e.target.checked;
    api.cancel("normalize");
    const r = await api.mutate(T.what.normalize, "POST", "/api/v1/audio/normalize?actor=manual", { enabled: want });
    if (!r.ok) e.target.checked = !want;
  });
}
