/* backup.js – download and restore the backup file (#sys-backup). The file is binary, hence its own
   fetch instead of api.js (which only handles JSON). */
import { T, said, tell } from "./i18n.js";
import { $, esc, setBoxHtml } from "./dom.js";
import { fmtDay, fmtTs } from "./format.js";
import { api, confirmedFor, signInFor } from "./api.js";
import { openModal } from "./modal.js";
import { failedLoad } from "./load-error.js";

const URL_BASE = "/api/v1/backup";
const FILE_MS = 60000;                     // transfer and check the file
const RESTART_POLL_MS = 1500, RESTART_TRIES = 60;

let status = null;

/** `read` takes what is needed out of the answer; without it only the success counts. */
async function send(path, init, read = () => null){
  let r;
  try {
    r = await fetch(URL_BASE + path, Object.assign({ signal: AbortSignal.timeout(FILE_MS) }, init));
    if (r.ok) return await read(r);
  } catch(_){ throw new Error(T.errNetwork); }   // the browser words it for programmers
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

/** Drawn once, so that a button keeps the focus and the dialog finds back to it. The file input stays
 *  too: it would otherwise lose the selection. */
function frame(){
  const t = T.backup, button = (what, text, cls = "", more = "") => '<button type="button" class="btn' + cls + '" data-bak="' + what + '"' + more + '>' + text + '</button>';
  return '<h2 class="st-section__title">' + t.title + '</h2>' +
    '<p class="st-hint">' + t.about + '</p>' +
    '<div class="cfg-io" style="margin:var(--sp-4) 0">' +
      button("download", t.download, " btn--primary") + button("choose", t.choose) + button("safety-copy", t.safety, "", " hidden") +
      '<span class="st-hint" style="margin:0" id="bak-msg" role="status"></span></div>' +
    '<div id="bak-state"></div>' +
    '<input type="file" accept=".pidash-backup" aria-label="' + esc(t.file) + '" hidden>';
}

function stateHtml(){
  const t = T.backup, l = status.last_restore;
  const row = (k, v) => '<div class="sysdl__row"><dt>' + k + '</dt><dd>' + esc(v) + '</dd></div>';
  return '<dl class="sysdl">' +
      row(t.daily, status.daily_latest ? t.dailyLast(fmtTs(status.daily_latest)) : t.dailyNone) +
      row(t.copy, copyText(status.copy)) +
      (l ? row(t.last, (l.ok ? t.lastOk : t.lastFailed)(fmtTs(l.at))) : "") + '</dl>' +
    (l && !l.ok ? '<p class="st-hint" role="alert">' + t.failed + '</p>' : "");
}
function render(){
  $("sys-backup").querySelector('[data-bak="safety-copy"]').hidden = !status.safety_copy;
  setBoxHtml($("bak-state"), stateHtml());
}
/** What is going on. While it works, the buttons only say so: disabled, one would lose the focus. */
function show(text, busy){
  $("bak-msg").textContent = text;
  for (const b of $("sys-backup").querySelectorAll("[data-bak]")) b.setAttribute("aria-disabled", String(!!busy));
}

async function refresh(){
  try { status = await api.get(URL_BASE); }
  catch(e){ return failedLoad(e, !!status, $("bak-state"), "backup", T.load.backup, refresh); }
  render();
}

async function download(path){
  show(T.backup.preparing, true);
  try {
    const { name, file } = await send("/" + path, {}, async r => ({
      name: /filename="([^"]+)"/.exec(r.headers.get("content-disposition") || ""), file: await r.blob() }));
    const url = URL.createObjectURL(file);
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
    render();
    show("");
    return;
  }
  show(T.backup.notBack);
}

async function choose(file){
  show(T.backup.checking, true);
  let sum;
  try { sum = await send("/check", { method: "POST", body: file }, r => r.json()); }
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
  box.innerHTML = frame();
  const input = box.lastElementChild;
  box.addEventListener("click", e => {
    const b = e.target.closest("[data-bak]"), what = b && b.getAttribute("data-bak");
    if (!b || b.getAttribute("aria-disabled") === "true") return;
    if (what === "choose") input.click();
    else download(what);
  });
  input.addEventListener("change", () => {
    const f = input.files && input.files[0];
    if (f) choose(f).finally(() => { input.value = ""; });   // the same file can be chosen again
  });
  refresh().then(() => { if (confirmedFor(URL_BASE)) box.scrollIntoView({ block: "start" }); });
}
