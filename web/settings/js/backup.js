/* backup.js – download and restore the backup file (#sys-backup). The file is binary, hence its own
   fetch instead of api.js (which only handles JSON). */
import { T, said, tell } from "./i18n.js";
import { $, esc, setBoxHtml } from "./dom.js";
import { fmtDay, fmtTs } from "./format.js";
import { api, confirmedFor, signInFor } from "./api.js";
import { openModal } from "./modal.js";

const URL_BASE = "/api/v1/backup";
const FILE_MS = 60000;                     // transfer and check the file
const RESTART_POLL_MS = 1500, RESTART_TRIES = 60;

let status = null, msg = "", working = false;

async function send(path, init){
  const r = await fetch(URL_BASE + path, Object.assign({ signal: AbortSignal.timeout(FILE_MS) }, init));
  if (r.ok) return r;
  let err = null;
  try { err = (await r.json()).error; } catch(_){ /* not JSON */ }
  if (err) signInFor(err.code, URL_BASE);
  throw new Error(err && (tell(err) || err.message) || "HTTP " + r.status);
}

function copyText(c){
  if (!c) return T.backup.copyOff;
  if (!c.last) return T.backup.copyNone(c.dir);
  return c.last.ok ? c.dir + " – " + fmtTs(c.last.at) : said(c.last, "message");
}

function html(){
  const t = T.backup, s = status || {}, l = s.last_restore;
  const row = (k, v) => '<div class="sysdl__row"><dt>' + k + '</dt><dd>' + esc(v) + '</dd></div>';
  const off = working ? " disabled" : "";
  return '<h2 class="st-section__title">' + t.title + '</h2>' +
    '<p class="st-hint">' + t.about + '</p>' +
    '<div class="cfg-io" style="margin:var(--sp-4) 0">' +
      '<button type="button" class="btn btn--primary" data-bak="download"' + off + '>' + t.download + '</button>' +
      '<button type="button" class="btn" data-bak="choose"' + off + '>' + t.choose + '</button>' +
      (s.safety_copy ? '<button type="button" class="btn" data-bak="safety-copy"' + off + '>' + t.safety + '</button>' : "") +
      '<span class="st-hint" style="margin:0" role="status">' + esc(msg) + '</span></div>' +
    (status ? '<dl class="sysdl">' +
      row(t.daily, s.daily_latest ? t.dailyLast(fmtTs(s.daily_latest)) : t.dailyNone) +
      row(t.copy, copyText(s.copy)) +
      (l ? row(t.last, (l.ok ? t.lastOk : t.lastFailed)(fmtTs(l.at))) : "") + '</dl>' : "") +
    (l && !l.ok ? '<p class="st-hint" role="alert">' + t.failed + '</p>' : "");
}

function render(){ setBoxHtml($("sys-backup").children[0], html()); }
function show(text, busy){ msg = text; working = !!busy; render(); }

async function refresh(){
  try { status = await api.get(URL_BASE); }
  catch(e){ if (!msg) msg = e.message; }
  render();
}

async function download(path){
  show(T.backup.preparing, true);
  try {
    const r = await send("/" + path);
    const name = /filename="([^"]+)"/.exec(r.headers.get("content-disposition") || "");
    const url = URL.createObjectURL(await r.blob());
    const a = document.createElement("a");
    a.href = url; a.download = name ? name[1] : "pidash.pidash-backup";
    document.body.appendChild(a); a.click(); a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    show(T.backup.downloaded);
  } catch(e){ show(e.message); }
}

/** PiDash restarts to restore the backup: wait until the result is there. */
async function waitForRestart(before){
  show(T.backup.restoring, true);
  for (let i = 0; i < RESTART_TRIES; i++){
    await new Promise(done => setTimeout(done, RESTART_POLL_MS));
    let s;
    try { s = await api.get(URL_BASE); } catch(_){ continue; }
    if (!s.last_restore || s.last_restore.at === before) continue;
    if (s.last_restore.ok){ location.reload(); return; }
    status = s;
    show("");
    return;
  }
  show(T.backup.notBack);
}

async function choose(file){
  show(T.backup.checking, true);
  let sum;
  try { sum = await (await send("/check", { method: "POST", body: file })).json(); }
  catch(e){ show(e.message); return; }
  show("");
  const t = T.backup, before = status && status.last_restore ? status.last_restore.at : 0;
  openModal({
    title: t.ask,
    text: [t.askWhat({ date: fmtDay(sum.created_at), playlists: t.playlists(sum.playlists), songs: t.songs(sum.tracks), calendars: t.calendars(sum.calendars) }),
      sum.skipped ? t.skipped(sum.skipped) : "", t.askText].filter(Boolean).join(" "),
    okLabel: t.ok, danger: true,
    onOk: async () => {
      try { await send("/restore", { method: "POST", body: file }); }
      catch(e){ return e.message; }
      waitForRestart(before);
      return null;
    },
  });
}

export function init(){
  const box = $("sys-backup");
  if (!box) return;
  // The file input sits next to the content: a rebuild would otherwise lose the selection.
  box.innerHTML = '<div></div><input type="file" accept=".pidash-backup" aria-label="' + esc(T.backup.file) + '" hidden>';
  const input = box.lastElementChild;
  box.addEventListener("click", e => {
    const b = e.target.closest("[data-bak]"), what = b && b.getAttribute("data-bak");
    if (what === "choose") input.click();
    else if (what) download(what);
  });
  input.addEventListener("change", () => {
    const f = input.files && input.files[0];
    if (f) choose(f).finally(() => { input.value = ""; });   // the same file can be chosen again
  });
  render();
  refresh().then(() => { if (confirmedFor(URL_BASE)) box.scrollIntoView({ block: "start" }); });
}
