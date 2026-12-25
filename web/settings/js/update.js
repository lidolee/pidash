/* update.js – version of PiDash and system packages, checking and installing (#sys-update). A separate service on the Pi
   does the installation; PiDash restarts during it, so a missing answer counts as normal then. */
import { T, said } from "./i18n.js";
import { $, esc, setBoxHtml } from "./dom.js";
import { fmtTs, version } from "./format.js";
import { api } from "./api.js";
import { openModal } from "./modal.js";
import { failedLoad } from "./load-error.js";

const URL_BASE = "/api/v1/update";
const BUSY_MS = 2000, IDLE_MS = 60000;

let status = null;      // last answer
let asked = null;       // our own request until a new result is there: { check, last, system }
let error = "";
let timer = 0;

const at = x => x ? x.at : 0;
const busy = () => !!(status && status.running) || !!asked;

function availableText(c){
  if (!c) return T.upd.notChecked;
  if (c.result === "available") return version(c.available);
  if (c.result === "current") return T.upd.current;
  return T.upd.unknown;
}

function lastText(l){
  if (!l) return "";
  const from = version(l.from), to = version(l.to), date = fmtTs(l.at), message = said(l, "message");
  return l.result === "ok" ? T.upd.done({ from, to, date }) : to ? T.upd.lastTo({ to, date, message }) : T.upd.last({ date, message });
}

function systemCountText(c){
  if (!c) return T.upd.notChecked;
  return c.result === "available" ? T.upd.systemCount(Number(c.count)) : c.result === "current" ? T.upd.current : T.upd.unknown;
}
function systemLastText(l){
  if (!l) return "";
  const date = fmtTs(l.at);
  return l.result === "ok" ? T.upd.systemDone(date) : T.upd.systemLast({ date, message: said(l, "message") });
}

function html(){
  const t = T.upd, s = status, c = s.check, sys = s.system_check, sysLast = s.system_last;
  const row = (k, v) => '<div class="sysdl__row"><dt>' + k + '</dt><dd>' + esc(v) + '</dd></div>';
  const hint = (t, alert) => t ? '<p class="st-hint"' + (alert ? ' role="alert"' : "") + '>' + esc(t) + '</p>' : "";
  let h = '<h2 class="st-section__title">' + t.title + '</h2><dl class="sysdl">' +
    row(t.installed, version(s.installed)) + (s.supported ? row(t.available, availableText(c)) + row(t.system, systemCountText(sys)) : "") + '</dl>';
  if (!s.supported)
    return h + hint(t.unsupported);
  if (busy()) return h + '<p class="st-hint" role="status">' + esc(t[s.running] || t.queued) + '</p>';
  const ready = c && c.result === "available";
  if (c && c.result === "no_repo")
    h += hint(t.noRepo);
  else if (c && c.result === "unsigned") h += hint(t.unsigned);
  else if (c && c.result === "error") h += hint(said(c, "message"), true);
  if (c && c.list_old === "yes") h += hint(t.listOld(fmtTs(Number(c.list_at))));
  const sysReady = sys && sys.result === "available";
  if (sysReady) h += hint(t.systemHint);
  if (sysReady && sys.overdue === "yes") h += hint(t.systemOverdue(fmtTs(Number(sys.since))), true);
  if (sys && sys.result === "error" && c && c.result !== "error") h += hint(said(sys, "message"), true);
  if (sys && sys.restart === "yes") h += hint(t.systemRestart);
  if ((ready || sysReady) && s.blocked) h += hint(said(s, "blocked"));
  h += hint(lastText(s.last), s.last && s.last.result === "rollback_failed") +
    hint(systemLastText(sysLast), sysLast && sysLast.result !== "ok") + hint(error, true);
  return h + '<div class="cfg-io" style="margin-top:var(--sp-4)">' +
    (ready ? '<button type="button" class="btn btn--primary" data-upd="install"' + (s.blocked ? " disabled" : "") + '>' + t.install + '</button>' : "") +
    (sysReady ? '<button type="button" class="btn" data-upd="system"' + (s.blocked ? " disabled" : "") + '>' + t.systemInstall + '</button>' : "") +
    '<button type="button" class="btn" data-upd="check">' + t.check + '</button></div>';
}

function render(){ if (status) setBoxHtml($("sys-update"), html()); }

async function refresh(){
  clearTimeout(timer);
  let s = null;
  try { s = await api.get(URL_BASE); }
  catch(e){ failedLoad(e, !!status, $("sys-update"), "update", T.load.update, refresh); }
  if (s){
    const installed = status && s.last && s.last.at !== at(status.last) && s.last.result === "ok";
    const changed = asked && (at(s.check) !== asked.check || at(s.last) !== asked.last || at(s.system_last) !== asked.system);
    if (asked && !s.running){
      if (!changed) error = T.upd.noAnswer;
      asked = null;
    }
    status = s;
    // The new version also brings a new user interface.
    if (installed && !s.running) location.reload();
  }
  render();
  timer = setTimeout(refresh, busy() ? BUSY_MS : IDLE_MS);
  return !!s;
}

async function start(kind){
  error = "";
  await api.post(URL_BASE + "/" + kind, {});
  asked = { check: at(status.check), last: at(status.last), system: at(status.system_last) };
  render();
  clearTimeout(timer);
  timer = setTimeout(refresh, BUSY_MS);
}

function onClick(e){
  const b = e.target.closest("[data-upd]");
  if (!b) return;
  const kind = b.getAttribute("data-upd"), system = kind === "system";
  if (kind === "check"){
    start("check").catch(err => { error = err.message; render(); });
    return;
  }
  openModal({
    title: system ? T.upd.systemAsk : T.upd.ask(version(status.check.available)),
    text: system ? T.upd.systemAskText : T.upd.askText,
    okLabel: T.upd.ok,
    onOk: async () => { try { await start(kind); return null; } catch(err){ return err.message; } },
  });
}

export function init(){
  const box = $("sys-update");
  if (!box) return;
  box.addEventListener("click", onClick);
  return refresh();
}
