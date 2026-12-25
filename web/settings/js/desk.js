/* desk.js – "Standing desk" card (Home and Devices, every `[data-desk]`): next move in minutes
   (counts down live), menu to skip the next move, pause for 1, 2 or 4 h, or resume.
   Source: GET /api/v1/automations/desk/status. The routine on the PC reports the time; if it
   reports none, the card says so instead of guessing. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { every } from "./tick.js";
import { onClick } from "./clicks.js";
import { has } from "./devices-state.js";
import { pageVisible } from "./nav.js";
import { setListHtml } from "./limit.js";
import { closeMenus } from "./menu.js";
import { LI, listIcon, DOTS_SVG } from "./icons.js";

let st = null, failed = false, at = 0;

const left = s => Math.max(0, s - Math.floor((Date.now() - at) / 1000));
function dur(s){
  if (s >= 3600){ const h = Math.floor(s / 3600), m = Math.floor(s % 3600 / 60); return h + " h " + m + " min"; }
  if (s >= 60) return Math.ceil(s / 60) + " min";
  return s + " s";
}

function view(){
  if (!st) return { big: "–", sub: failed ? T.loadFailed(T.load.desk) : T.loading };
  if (st.pause_s > 0) return { big: T.desk.paused, sub: T.desk.pausedLeft(dur(left(st.pause_s))), paused: true };
  if (!st.alive) return { big: "–", sub: T.desk.offline };
  if (st.state === "paused") return { big: T.desk.paused, sub: st.reason || T.desk.routinePaused };
  if (st.next_in_s == null) return { big: "–", sub: T.desk.noReport };
  const s = left(st.next_in_s);
  return { big: s >= 60 ? Math.ceil(s / 60) + " min" : s + " s", sub: st.skip_pending ? T.desk.willSkip : T.desk.nextMove };
}

function render(){
  const v = view();
  const items = [
    ["skip", T.desk.skip],
    ["1", T.desk.pauseFor(1)], ["2", T.desk.pauseFor(2)], ["4", T.desk.pauseFor(4)],
  ];
  if (st && st.pause_s > 0) items.push(["0", T.desk.resume]);
  const menu = '<div class="pl-menu">'+
    '<button type="button" class="btn btn--icon" data-menu="desk" aria-haspopup="true" aria-expanded="false" title="'+esc(T.desk.options)+'" aria-label="'+esc(T.desk.options)+'">'+DOTS_SVG+'</button>'+
    '<div class="pl-menu__pop" role="menu">'+items.map(([k, l]) =>
      '<button type="button" class="pl-menu__item" role="menuitem" data-desk-act="'+k+'">'+esc(l)+'</button>').join("")+'</div>'+
  '</div>';
  const html =
    '<div class="list desk-card'+(v.paused ? ' desk-card--paused' : '')+'">'+
      '<div class="list__head">'+listIcon(LI.desk)+'<span class="list__name">'+esc(T.desk.title)+'</span>'+
        '<div class="list__actions">'+menu+'</div></div>'+
      '<div class="desk-card__body"><span class="desk-card__big">'+esc(v.big)+'</span>'+
        '<span class="desk-card__sub">'+esc(v.sub)+'</span></div>'+
    '</div>';
  for (const box of document.querySelectorAll("[data-desk]")) setListHtml(box, html);
}

export async function loadDesk(){
  try { st = await api.getLatest("desk", "/api/v1/automations/desk/status"); at = Date.now(); failed = false; }
  catch(e){ if (e.aborted) return; st = null; failed = true; }
  render();
  return !failed;
}

async function act(k){
  closeMenus();
  const r = k === "skip"
    ? await api.mutate(T.what.deskSkip, "POST", "/api/v1/automations/desk/skip?actor=manual")
    : await api.mutate(k === "0" ? T.what.deskResume : T.what.deskPause, "POST", "/api/v1/automations/desk/pause?actor=manual", { hours: Number(k) });
  if (r.ok && r.data && typeof r.data === "object"){ st = r.data; at = Date.now(); render(); }
}

/** Requests a move; the routine on the PC carries it out. */
async function move(btn){
  const note = $("desk-note");
  btn.disabled = true; note.className = "muted"; note.textContent = T.desk.requesting;
  const r = await api.mutate(T.what.desk, "POST", "/api/v1/automations/desk/trigger?actor=manual");
  const alive = r.ok && r.data && r.data.routine_alive;
  note.className = alive ? "ok" : "warn";
  note.textContent = !r.ok ? T.desk.notMoved : alive ? T.desk.requested : T.desk.silent;
  setTimeout(() => { btn.disabled = false; }, 2000);   // no duplicate request
}

let started = false;
/** Status every 10 s, countdown every second; only while the card is visible. */
export function initDesk(){
  if (started) return;
  started = true;
  const here = () => has("desk") && (pageVisible("/home") || pageVisible("/devices"));
  onClick(e => {
    const b = e.target.closest("[data-desk-act]"), m = e.target.closest("#desk-move");
    if (b) act(b.getAttribute("data-desk-act"));
    else if (m) move(m);
    return !!(b || m);
  });
  every(10000, loadDesk, here);
  every(1000, render, here);
}
