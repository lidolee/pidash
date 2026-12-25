/* history.js – history (audit log from /api/v1/events). Shows only events that were actually
   recorded; the labels are plain translations of stored values, nothing is made up. */
import { T, said } from "./i18n.js";
import { $, esc } from "./dom.js";
import { fmtTs } from "./format.js";
import { api } from "./api.js";
import { LI, listIcon } from "./icons.js";
import { setListHtml } from "./limit.js";
import { onClick } from "./clicks.js";

const HIST_ACTORS = ["manual","automatic","routine","external","system"];
// Origin of the entry (a fact, not the declared actor): OWN_SOURCES = PiDash did it itself;
// "beobachtet" = observed on the snapserver; "gemeldet" = reported from outside (ingest). Makes
// external rows, which can be forged, distinguishable from real PiDash actions.
const OWN_SOURCES = ["intern", "engine"];   // "engine": the part of PiDash that plays the sound
const srcText = s => OWN_SOURCES.includes(s) ? "" : T.hist.src[s] || s;
/* Older entries (kept for 90 days) still contain German actions, results and details; here they
   become the current ones. Details per action, so that names from user data (playlists, titles)
   are never translated. The old actions are PiDash's own: what another program reported keeps its
   word, as in the database (src/db/migrations.rs), and their names are looked up with the area
   they are logged in (i18n, hist.act "area:action"), so that the same word elsewhere stays as it is. */
const OLD_ACTION = { "bt_lautstärke": "bt_volume", gespeichert: "saved", quelle: "ambient_source", "kalibrier-klick": "calibration-click", blink_ende: "blink_end" };
const OLD_RESULT = { fehler: "error", gestartet: "started", angefordert: "requested", Warnsignal: "warning signal" };
const onOff = d => ({ an: T.on, on: T.on, aus: T.off, off: T.off })[d] || d;
const DETAIL = {
  shuffle: onOff, normalize: onOff,
  skip: () => "", resume: () => "",   // the action already says it
  test_trigger: d => / noch nie gesehen$/.test(d) ? T.server.log_never
    : d.replace(/^\S+-Poll vor (-?\d+)s$/, (_, n) => T.server.log_poll(n)),
  library_import: d => d.replace(/^(\d+) Playlists neu, (\d+) Tracks$/, (_, lists, links) => T.server.log_import({ lists, links })),
  sleep: d => d === "Off" ? T.off : d === "EndOfTrack" ? T.app.sleepEnd
    : d.replace(/^Minutes\((\d+)\)$/, (_, n) => T.app.minutes(n)),
  config: d => d.replace(/^(\d+) displays$/, (_, n) => T.hist.displays(Number(n))),
  bt_volume: d => d.replace(/ · (?:stumm|muted)$/, () => " · " + T.muted),
};

// An error is a state of its own with "Retry", neither "loading" nor "No events".
function histError(msg){
  return '<div class="st-note" role="alert">'+esc(T.histLoadFailed(msg))+
    ' <button type="button" class="btn" data-hist-retry>'+esc(T.retry)+'</button></div>';
}
function histRows(rows){
  const body = rows.map(e=>{
    const cl = T.hist.cat[e.category]||e.category;
    const action = e.source !== "ingest" && OLD_ACTION[e.action] || e.action;
    const al = T.hist.act[e.category+":"+action]||T.hist.act[action]||e.action;
    const wl = T.hist.who[e.actor]||e.actor;
    // Class only from a fixed allowlist (attribute context, never the raw server value).
    const wc = HIST_ACTORS.includes(e.actor) ? e.actor : "external";
    const src = srcText(e.source);
    // Checks the stored value: German (older entries) or English.
    const bad = e.result && /fehler|verfehlt|n\/a|error|fail|missed|nak|bad reply|unreachable/i.test(e.result);
    const result = T.hist.result[OLD_RESULT[e.result] || e.result] || e.result || "";
    const detail = said(e, "detail") !== e.detail ? said(e, "detail") : e.detail && DETAIL[action] ? DETAIL[action](e.detail) : e.detail;
    return '<tr>'+
      '<td class="hist-time">'+esc(fmtTs(e.ts))+'</td>'+
      '<td class="hist-cat">'+esc(cl)+'</td>'+
      '<td><span class="who '+wc+'">'+esc(wl)+'</span></td>'+
      '<td><div class="hist-ev"><span class="a">'+esc(al)+'</span>'+
        (detail ? '<span class="d">'+esc(detail)+'</span>' : '')+
        (src ? '<span class="src-tag">'+esc(src)+'</span>' : '')+'</div></td>'+
      '<td class="hist-result'+(bad?' bad':'')+'">'+esc(result)+'</td>'+
    '</tr>';
  }).join("");
  return '<div class="list__head">'+listIcon(LI.history)+'<span class="list__name">'+esc(T.histEvents)+'</span><span class="list__badge">'+rows.length+'</span></div>'+
    '<div class="gh-tablewrap" tabindex="0" role="region" aria-label="'+esc(T.histEvents)+'"><table class="gh-table"><thead><tr>'+
      '<th>'+T.histTime+'</th><th>'+T.histArea+'</th><th>'+T.histActor+'</th><th>'+T.histEvent+'</th><th>'+T.histResult+'</th>'+
    '</tr></thead><tbody>'+body+'</tbody></table></div>';
}
/** Only while it is expanded: the history is collapsed until someone wants to see it. */
export async function loadHistory(){
  if (!$("history").open) return;
  const box = $("hist"), cat = $("hist_cat").value, who = $("hist_actor").value;
  let url = "/api/v1/events?limit=150";
  if (cat) url += "&category="+encodeURIComponent(cat);
  if (who) url += "&actor="+encodeURIComponent(who);
  let rows;
  try { rows = await api.getLatest("history", url); }
  catch(e){
    if (e.aborted) return;
    setListHtml(box, histError(e.message));
    return;
  }
  if (!Array.isArray(rows)){ setListHtml(box, histError(T.errBadResponse)); return; }
  setListHtml(box, rows.length
    ? histRows(rows)
    : '<div class="st-note">'+esc(T.histNone)+'</div>');
}

/** Wire up expanding, filters and "Retry". */
export function init(){
  $("history").addEventListener("toggle", loadHistory);
  $("hist_cat").addEventListener("change", loadHistory);
  $("hist_actor").addEventListener("change", loadHistory);
  onClick(e => { if (!e.target.closest("[data-hist-retry]")) return false; loadHistory(); return true; });
}
