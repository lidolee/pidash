/* downloads.js – live progress of track downloads.
   Source: GET /api/v1/downloads (state on load) + SSE `event: download`
   (per video: {yt_id, phase, percent, bytes, total_bytes, eta_secs, error}).
   Phases: queued → downloading → converting → done | failed.
   The progress arrives up to 4×/s, so this only updates the affected rows (bar width, text)
   without rebuilding the track list: scroll position, drag and focus stay untouched. tracks.js
   uses the same view for normal rendering, so both always look the same. */
import { T, said } from "./i18n.js";
import { esc, ytSel } from "./dom.js";
import { api } from "./api.js";
import { named } from "./format.js";
import { limitList } from "./limit.js";
import { isOff } from "./plugins.js";

/** yt_id -> last state (finished videos are removed, their state is in the database). */
const PROG = new Map();

const MB = n => (n / 1e6).toFixed(1);

/** View of a row without a finished file: text, bar, retry button. `dbError` is the final error
 *  reason stored in the database (Track.dl_error). */
export function loadView(yt, dbError){
  // Nothing fetches: no bar that runs, no "downloading" in the counts, and no button whose answer
  // would be "switched off".
  if (isOff("youtube")){
    return { cls: dbError ? "trk--failed" : "trk--off", meta: dbError ? T.dlFailedWhy(dbError) : T.dlOff, bar: "", retry: false };
  }
  const p = PROG.get(yt);
  const failed = (p && p.phase === "failed") || (!p && dbError);
  if (failed){
    const reason = p && said(p, "error") || dbError || "";
    return { cls: "trk--failed", meta: reason ? T.dlFailedWhy(reason) : T.dlFailed, bar: "", retry: true };
  }
  if (!p || p.phase === "queued"){
    // Waiting for a reason (e.g. too little disk space): not a failure, no retry needed.
    const meta = p && p.error ? T.dlWaitingFor(said(p, "error")) : T.dlQueued;
    return { cls: "trk--loading", meta, bar: barHtml(null), retry: false };
  }
  const pct = typeof p.percent === "number" ? p.percent : null, full = pct == null ? null : pct.toFixed(0);
  let meta;
  if (p.phase === "converting") meta = pct == null ? T.dlConverting : T.dlConvertingPct(full);
  else {
    const size = (typeof p.bytes === "number" && typeof p.total_bytes === "number")
      ? MB(p.bytes) + " / " + MB(p.total_bytes) + " MB" : "";
    meta = [pct == null ? T.dlDownloading : T.dlDownloadingPct(full), size].filter(Boolean).join(" · ");
  }
  return { cls: "trk--loading", meta, bar: barHtml(pct), retry: false };
}

/** Bar: determinate with a percentage, otherwise (size unknown or waiting) a running light instead
 *  of an invented number. */
function barHtml(pct){
  if (pct == null) return '<div class="trk__load" role="progressbar" aria-label="'+esc(T.dlBusy)+'"><i></i></div>';
  const { width, now } = barAt(pct);
  return '<div class="trk__load trk__load--det" role="progressbar" aria-label="'+esc(T.dlBusy)+'" aria-valuemin="0" aria-valuemax="100" aria-valuenow="'+now+'"><i style="width:'+width+'"></i></div>';
}
/** Width of the bar, and the whole number a screen reader says. */
function barAt(pct){
  const v = Math.max(0, Math.min(100, pct));
  return { width: v + "%", now: String(Math.round(v)) };
}

/** Fetch the state on opening and after an interruption (everything else arrives via SSE). */
export async function loadDownloads(){
  try {
    const list = await api.getLatest("downloads", "/api/v1/downloads");
    const before = [...PROG.keys()];
    PROG.clear();
    if (Array.isArray(list)) for (const p of list) if (p && p.yt_id) PROG.set(p.yt_id, p);
    for (const yt of new Set([...before, ...PROG.keys()])) patchRows(yt);
  } catch(_e){ /* network error: the next SSE state catches up */ }
}

/** Applies an SSE `download` event. Returns true when the video is finished (the caller then
 *  reloads the track list, so that duration and file appear). */
export function applyDownload(p){
  if (!p || typeof p.yt_id !== "string") return false;
  if (p.phase === "done"){ PROG.delete(p.yt_id); return true; }
  PROG.set(p.yt_id, p);
  patchRows(p.yt_id);
  return false;
}

/** Update all rows of this video (also in several playlists, also hidden ones). */
function patchRows(yt){
  for (const row of document.querySelectorAll('.trk[data-yt="'+ytSel(yt)+'"]')){
    if (!row.classList.contains("trk--loading") && !row.classList.contains("trk--failed")) continue; // already finished
    const v = loadView(yt, row.getAttribute("data-dlerr") || "");
    row.classList.toggle("trk--loading", v.cls === "trk--loading");
    row.classList.toggle("trk--failed", v.cls === "trk--failed");
    const meta = row.querySelector(".trk__meta");
    if (meta) meta.textContent = v.meta;
    const body = row.querySelector(".trk__body");
    const old = row.querySelector(".trk__load");
    const det = old && old.classList.contains("trk__load--det");
    const pct = PROG.get(yt) && typeof PROG.get(yt).percent === "number";
    if (old && det && pct && v.bar){
      // Change only the width: the bar glides (CSS transition) instead of jumping.
      const i = old.querySelector("i"), { width, now } = barAt(PROG.get(yt).percent);
      if (i) i.style.width = width;
      old.setAttribute("aria-valuenow", now);
    } else {
      if (old) old.remove();
      if (v.bar && body) body.insertAdjacentHTML("beforeend", v.bar);
    }
    const btn = row.querySelector("[data-trkretry]");
    if (v.retry && !btn){
      const x = row.querySelector(".trk__x");
      if (x) x.insertAdjacentHTML("beforebegin", retryButton(yt, row.getAttribute("data-pl") || "", row.querySelector(".trk__title").textContent));
    } else if (!v.retry && btn) btn.remove();
    limitList(row.closest("[data-list]"));   // "· N downloading · N failed" in the button
  }
}

/** Retry button (action in audio-clicks.js). */
export function retryButton(yt, pl, title){
  return '<button class="trk__retry" type="button" data-trkretry="'+esc(yt)+'" data-pl="'+esc(pl)+'" title="'+esc(T.retry)+'" aria-label="'+esc(named(T.retry, title))+'">'+esc(T.retry)+'</button>';
}
