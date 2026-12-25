/* login.js – "Login" section under Settings → Account (#sys-login): which devices are connected.
   Name and password are above it (profile.js). Rules: src/login.rs. */
import { T } from "./i18n.js";
import { $, esc, setBoxHtml } from "./dom.js";
import { fmtDay } from "./format.js";
import { api, confirmedFor } from "./api.js";
import { openModal } from "./modal.js";
import { toast } from "./toast.js";

const URL_BASE = "/api/v1/login";
const POLL_MS = 15000;
const KINDS = ["device", "screen", "key"];

let clients = null;
let onlyOld = false, onOld = () => {};   // in the setup wizard (pages/start/keys.js)

const row = c => '<div class="trk"><div class="trk__body"><span class="trk__title" dir="auto">'+esc(c.current ? T.acc.current(c.name) : c.name)+
  '</span><span class="trk__meta">'+esc(T.acc[c.kind]+" · "+T.acc.lastUsed(fmtDay(c.last_used, {})))+'</span></div>'+
  '<button type="button" class="btn btn--sm" data-login-del="'+esc(c.id)+'" aria-label="'+esc(T.removeName(c.name))+'">'+T.remove+'</button></div>';

/** Keys from before the account are only valid once the owner keeps them. */
const nameOf = c => c.name || T.acc[c.kind];
const oldRow = c => '<div class="trk"><div class="trk__body"><span class="trk__title" dir="auto">'+esc(nameOf(c))+
  '</span><span class="trk__meta">'+esc(T.acc.added(fmtDay(c.created, {})))+'</span></div>'+
  '<button type="button" class="btn btn--sm" data-login-keep="'+esc(c.id)+'" aria-label="'+esc(T.acc.keepName(nameOf(c)))+'">'+T.acc.keep+'</button>'+
  '<button type="button" class="btn btn--sm" data-login-del="'+esc(c.id)+'" aria-label="'+esc(T.acc.deleteName(nameOf(c)))+'">'+T.acc.delete+'</button></div>';
const undecided = () => (clients || []).filter(c => c.undecided);
const oldHtml = () => undecided().length ? '<div id="login-old"><h3 class="st-subhead">'+T.acc.old+'</h3><p class="st-hint">'+T.acc.oldHint+
  '</p><div class="list">'+undecided().map(oldRow).join("")+'</div></div>' : "";

function html(){
  if (onlyOld) return oldHtml();
  const rows = KINDS.map(kind => clients.filter(c => c.kind === kind && !c.undecided).map(row).join("")).join("");
  return '<h2 class="st-section__title">'+T.acc.title+'</h2>'+oldHtml()+
    (rows ? '<h3 class="st-subhead">'+T.acc.devices+'</h3><div class="list">'+rows+'</div>' : "");
}

async function refresh(){
  const box = $("sys-login");
  try {
    clients = (await api.get(URL_BASE + "/clients")).clients;
  } catch(e){
    if (!clients) setBoxHtml(box, '<h2 class="st-section__title">'+T.acc.title+'</h2><p class="st-hint" role="alert">'+esc(e.message)+'</p>');
    return false;
  }
  setBoxHtml(box, html());
  onOld(undecided().length);
}

async function onKeep(btn){
  const c = clients.find(x => String(x.id) === btn.dataset.loginKeep);
  if (!c) return;
  btn.disabled = true;
  if ((await api.mutate(T.acc.keep, "POST", URL_BASE + "/clients/" + c.id, {})).ok) toast.show(T.acc.kept(nameOf(c)), "ok");
  btn.disabled = false;
  await refresh();
}

function onClick(e){
  const keep = e.target.closest("[data-login-keep]");
  if (keep) return onKeep(keep);
  const btn = e.target.closest("[data-login-del]"), c = btn && clients.find(x => String(x.id) === btn.dataset.loginDel);
  if (c) openModal({
    title: c.undecided ? T.acc.deleteAsk(nameOf(c)) : T.removeAsk(c.name), okLabel: c.undecided ? T.acc.delete : T.remove, danger: true,
    text: c.current ? T.acc.removeCurrent : c.kind === "device" ? T.acc.removeDevice
      : c.kind === "screen" ? T.acc.removeScreen : T.acc.removeKey,
    onOk: async () => {
      try { await (c.current ? api.post(URL_BASE + "/logout", {}) : api.del(URL_BASE + "/clients/" + c.id)); }
      catch(x){ return x.message; }
      if (c.current) location.assign("/login");
      else await refresh();
      return null;
    },
  });
}

/** `old`: show only the earlier devices; it is told how many are still waiting. */
export function init(old){
  if (old){ onlyOld = true; onOld = old; }
  const box = $("sys-login");
  if (!box) return;
  box.addEventListener("click", onClick);
  const loaded = refresh();
  loaded.then(() => { if (confirmedFor(URL_BASE) || undecided().length) box.scrollIntoView({ block: "start" }); });   // back from the login page, or there is something to decide
  setInterval(() => { if (!document.hidden && box.offsetParent !== null) refresh(); }, POLL_MS);
  return loaded;
}
