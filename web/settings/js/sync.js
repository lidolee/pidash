/* sync.js – the speakers that play along (/api/v1/audio/sync): who is connected, who is missing,
   and whether each has the delay that was measured for it. Nothing here measures whether the
   speakers are in time: "drift" only means that the delay set in snapserver differs from the
   stored one, which the device corrects by itself. The milliseconds are under "Details", with the
   browsers the device muted. Refreshed by pages/settings.js (5 s, only while visible). Also the
   volume normalization. */
import { T } from "./i18n.js";
import { LI, listIcon, rowIcon } from "./icons.js";
import { $, esc, keepFocus, setBoxHtml, mutedBox } from "./dom.js";
import { fmtTs } from "./format.js";
import { api } from "./api.js";
import { fetchSpeakers } from "./speakers.js";
import { failedLoad } from "./load-error.js";
import { openModal } from "./modal.js";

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
  const { clients, playing, doubles, baseline } = data;
  if (!clients.length){ noList(T.noSpeakers); return; }
  drawn = true;
  const state = c => {
    const base = baseline[c.id], has = base && typeof base.latency_ms === "number";
    return { base, has, off: has ? c.latency_ms - base.latency_ms : 0 };
  };
  const name = c => esc(c.name || c.host || "?");
  const away = '<span class="badge">' + esc(T.sync.away) + '</span>';
  // Not for a speaker of the device itself (`own`): the device would start it again.
  const label = c => c.name || c.host || c.id;
  const forget = c => c.own ? '' : '<button type="button" class="btn btn--sm" data-forget="' + esc(c.id) + '" data-name="' + esc(label(c)) + '" aria-label="' + esc(T.removeName(label(c))) + '">' + esc(T.remove) + '</button>';
  keepFocus(box, () => setBoxHtml(box, '<div class="list__head">' + listIcon(LI.speaker) + '<span class="list__name">' + esc(T.sync.speakers) + '</span><span class="list__badge">' + playing.length + '</span></div>' + clients.map(c => {
    const s = state(c);
    return '<div class="trk trk--static">' + rowIcon(LI.speaker) + '<span class="trk__body"><span class="trk__title">' + name(c) + '</span></span>' +
      (!c.connected ? away + forget(c)
        : '<span class="badge ' + (s.off ? 'drift">' + esc(T.sync.notApplied) : s.has ? 'sync">' + esc(T.sync.applied) : 'conn">' + esc(T.sync.connected)) + '</span>') + '</div>';
  }).join("")));
  setBoxHtml($("sync-details"), [...clients, ...doubles].map(c => {
    const s = state(c), ms = n => n + ' <span class="unit">ms</span>';
    return '<div class="sr"><div class="host">' + name(c) + '<span class="cid">' + esc(c.id) + '</span></div>' +
      '<div class="lat"><span class="lbl">' + esc(T.sync.live) + '</span> ' + ms(esc(String(c.latency_ms))) + '</div>' +
      '<div class="lat"' + (s.has && s.base.ts ? ' title="' + esc(T.sync.baselineAt(fmtTs(s.base.ts))) + '"' : '') + '><span class="lbl">' + esc(T.sync.base) + '</span> ' +
        (s.has ? ms(s.base.latency_ms) : '<span class="none">–</span>') + '</div>' +
      (c.state === "double" ? '<span class="badge" title="' + esc(T.sync.doubleTitle) + '">' + esc(T.sync.double) + '</span>'
        : !c.connected ? away
        : !s.has ? '<span class="badge" title="' + esc(T.sync.noBaselineTitle) + '">' + esc(T.sync.noBaseline) + '</span>'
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
/** Asks, then removes a speaker that will not come back (DELETE /api/v1/audio/sync/{id}). What the
 *  device answers is shown in the dialog, which stays open then. */
const askForget = (id, name) => openModal({
  title: T.removeAsk(name), text: T.sync.removeText, okLabel: T.remove, danger: true,
  onOk: async () => {
    api.cancel("sync");
    try { await api.del("/api/v1/audio/sync/" + encodeURIComponent(id) + "?actor=manual"); } catch(e){ return e.message; }
    await loadSync();
    return null;
  },
});
export function init(){
  $("sync-clients").addEventListener("click", e => {
    const button = e.target.closest("[data-forget]");
    if (button) askForget(button.dataset.forget, button.dataset.name);
  });
  $("normalize").addEventListener("change", async e => {
    const want = e.target.checked;
    api.cancel("normalize");
    const r = await api.mutate(T.what.normalize, "POST", "/api/v1/audio/normalize?actor=manual", { enabled: want });
    if (!r.ok) e.target.checked = !want;
  });
}
