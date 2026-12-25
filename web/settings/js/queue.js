/* queue.js – queue ("Up next") and sleep timer in the player. Source: GET /api/v1/audio/queue (the
   engine delivers the preview; `rev` counts every change and nowplaying.queue_rev says when to
   reload), GET/POST /api/v1/audio/sleep.
   Looks: the same .trk rows as the playlists, menus like .pl-menu. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { named, songThumb } from "./format.js";
import { api } from "./api.js";
import { every } from "./tick.js";
import { toast } from "./toast.js";
import { menuItemHtml } from "./menu.js";
import { setListHtml } from "./limit.js";
import { failedLoad } from "./load-error.js";
import { QUEUE_ADD_SVG, PLAY_NEXT_SVG, DOTS_SVG } from "./icons.js";

let lastRev = null;
let items = [];
const OPEN_KEY = "pd-queue-open";

/** Menu of a song row: "Play next"/"Add to queue" (action in player-clicks.js).
 *  `phone` = further entries for the buttons that do not fit on the phone. Without a finished file
 *  (`queue` false) only these remain, and the menu exists only there. */
export function songMenuHtml(yt, title, { phone = "", queue = true } = {}){
  const attrs = next => 'data-qadd="'+esc(yt)+'" data-next="'+next+'" data-title="'+esc(title || "")+'"';
  return '<div class="pl-menu trk__qmenu'+(queue?'':' only-phone')+'">'+
    '<button type="button" class="trk__q" data-menu="q:'+esc(yt)+'" title="'+esc(T.songMenu)+'" aria-label="'+esc(named(T.songMenu, title))+'" aria-haspopup="true" aria-expanded="false">'+
      '<span class="only-wide">'+QUEUE_ADD_SVG+'</span><span class="only-phone">'+DOTS_SVG+'</span></button>'+
    '<div class="pl-menu__pop" role="menu">'+
      (queue ? menuItemHtml(PLAY_NEXT_SVG, T.playNext, attrs(1)) + menuItemHtml(QUEUE_ADD_SVG, T.addToQueue, attrs(0)) : '')+
      phone+
    '</div>'+
  '</div>';
}

export async function addToQueue(yt, next, title){
  const r = await api.mutate(T.what.queue, "POST", "/api/v1/audio/queue?actor=manual", { yt_id: yt, next: !!next });
  if (!r.ok) return;
  toast.show(next ? T.playNextToast(title || yt) : T.queuedToast(title || yt), "ok");
  setTimeout(loadQueue, 300);   // the engine takes over the command in its next cycle
}
export async function removeFromQueue(index, yt){
  const r = await api.mutate(T.what.queue, "DELETE", "/api/v1/audio/queue/" + encodeURIComponent(index) + "?yt=" + encodeURIComponent(yt));
  if (r.ok) setTimeout(loadQueue, 300);
}
async function clearQueue(){
  const r = await api.mutate(T.what.queue, "DELETE", "/api/v1/audio/queue");
  if (r.ok) setTimeout(loadQueue, 300);
}

/** Watch nowplaying.queue_rev: fetch the list only for a new value. */
export function onQueueRev(rev){
  if (rev == null || rev === lastRev) return;
  lastRev = rev;
  if (!$("np-queue").hidden) loadQueue();
}

async function loadQueue(){
  if (!$("np-queue-list")) return;
  let d;
  try { d = await api.getLatest("queue", "/api/v1/audio/queue"); }
  catch(e){
    return failedLoad(e, !!items.length, $("np-queue-list"), "queue", T.load.queue, loadQueue);
  }
  items = (d && Array.isArray(d.items)) ? d.items : [];
  if (d && d.rev != null) lastRev = d.rev;
  renderQueue();
}

function renderQueue(){
  const box = $("np-queue-list");
  if (!box) return;
  const queued = items.filter(i => i.queued).length;
  if ($("np-queue-clear")) $("np-queue-clear").hidden = queued === 0;
  if (!items.length){
    setListHtml(box, '<div class="tracks__empty">'+esc(T.queueEmpty)+'</div>');
    return;
  }
  const html = items.map(it => {
    const yt = it.yt_id || "";
    const title = it.title || yt;
    const tag = it.queued ? '<span class="trk__tag">'+esc(T.queued)+'</span>' : '';
    return '<div class="trk trk--static" data-yt="'+esc(yt)+'"'+(it.queued?' data-noplay="1"':'')+'>'+
      songThumb(yt, it.duration)+
      '<div class="trk__body">'+
        // A queued song waits its turn; the others play on a click, so their title is a button too.
        '<div class="trk__line"><span class="trk__title"'+(it.queued ? '' : ' role="button" tabindex="0" aria-label="'+esc(T.playTrack(title))+'"')+'>'+esc(title)+'</span></div>'+
        '<span class="trk__meta">'+tag+(it.queued ? '' : esc(T.fromPlaylist))+'</span>'+
      '</div>'+
      (it.queued
        ? '<button class="trk__x" type="button" data-qdel="'+it.queue_index+'" data-yt="'+esc(yt)+'" title="'+esc(T.queueRemove)+'" aria-label="'+esc(named(T.queueRemove, title))+'">×</button>'
        : '')+
    '</div>';
  }).join("");
  setListHtml(box, html);
}

function setQueueOpen(open){
  const wrap = $("np-queue"), btn = $("np-queue-btn");
  if (!wrap || !btn) return;
  wrap.hidden = !open;
  btn.classList.toggle("on", open);
  btn.setAttribute("aria-expanded", String(open));
  btn.title = open ? T.queueHide : T.queueShow;
  btn.setAttribute("aria-label", btn.title);
  try { localStorage.setItem(OPEN_KEY, open ? "1" : "0"); } catch(_e){ /* only a convenience */ }
  if (open) loadQueue();
}
function toggleQueue(){ const w = $("np-queue"); if (w) setQueueOpen(w.hidden); }

// ---------------------------- Sleep timer ----------------------------------
let sleep = { end_of_track: false, remaining_secs: null };
let sleepAt = 0;

function sleepRemaining(){
  if (sleep.remaining_secs == null) return null;
  return Math.max(0, sleep.remaining_secs - Math.floor((Date.now() - sleepAt) / 1000));
}
/** Line below the title: state of the sleep timer (empty if off). */
function sleepText(){
  const r = sleepRemaining();
  if (r != null) return r >= 60 ? T.sleepMin(Math.ceil(r / 60)) : T.sleepSec(r);
  if (sleep.end_of_track) return T.sleepEndActive;
  return "";
}
let wasActive = null;   // null = first state, nothing to announce
/** `chosen`: someone has just set the timer. The line counts down for the eye only; a screen reader
 *  hears when the timer is set, changed or over. */
function paintSleep(chosen){
  const b = $("np-sleep");
  const active = sleepRemaining() != null || sleep.end_of_track;
  if (chosen || (wasActive != null && active !== wasActive)) $("np-sleepsay").textContent = sleepText() || T.sleepOff;
  wasActive = active;
  if (b){
    b.classList.toggle("on", active);
    b.setAttribute("aria-pressed", String(active));
    b.title = active ? sleepText() : T.sleep;
  }
  const sub = $("np-sleepinfo");
  if (sub && sub.textContent !== sleepText()) sub.textContent = sleepText();
}
export async function loadSleep(){
  try { sleep = await api.getLatest("sleep", "/api/v1/audio/sleep"); sleepAt = Date.now(); } catch(_e){ return; }
  paintSleep();
}
export async function setSleep(v){
  const body = v === "off" ? { off: true } : v === "end" ? { end_of_track: true } : { minutes: Number(v) };
  api.cancel("sleep");
  const r = await api.mutate(T.what.sleep, "POST", "/api/v1/audio/sleep?actor=manual", body);
  if (r.ok && r.data && typeof r.data === "object"){ sleep = r.data; sleepAt = Date.now(); }
  paintSleep(r.ok);
}
/** Mirror nowplaying.stop_after_current (the engine resets it after stopping). */
export function onStopAfter(v){
  if (typeof v !== "boolean" || v === sleep.end_of_track) return;
  sleep.end_of_track = v; paintSleep();
}

export function initQueue(){
  if ($("np-queue-btn")) $("np-queue-btn").addEventListener("click", toggleQueue);
  if ($("np-queue-clear")) $("np-queue-clear").addEventListener("click", clearQueue);
  let open = false;
  try { open = localStorage.getItem(OPEN_KEY) === "1"; } catch(_e){ /* default: closed */ }
  setQueueOpen(open);
  every(1000, ()=>{ paintSleep(); if (sleepRemaining() === 0) setTimeout(loadSleep, 2000); }, () => sleepRemaining() != null);
  loadSleep();
}
