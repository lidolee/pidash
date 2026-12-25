/* home.js – cards of the home page: favorite tiles (tap to play, tap again to pause or stop), next
   prayer and next appointments. */
import { T } from "./i18n.js";
import { $, esc, setBoxHtml } from "./dom.js";
import { inTime } from "./format.js";
import { api } from "./api.js";
import { state, FAV_ID } from "./state.js";
import { fetchPlaylists, fetchRadio, fetchLiveTv, radioLogo, tvImg } from "./sources.js";
import { SRC, rowState } from "./tv.js";
import { has } from "./devices-state.js";
import { isOff } from "./plugins.js";
import { sr, sunriseOpen, sunriseStatus } from "./sunrise-state.js";
import { paintSourceName } from "./ambient.js";
import { ENABLE_KEY } from "./prayers.js";
import { loadErrorHtml } from "./load-error.js";
import { SVG_PLAY, SVG_PAUSE, STOP_SVG, LI, listIcon } from "./icons.js";

const tileHtml = (id, act, verb, on, name, meta, img, icon) =>
  '<button type="button" class="fav'+(on ? " fav--on" : "")+'" data-fav="'+esc(id)+'" '+act+' aria-label="'+esc(verb+" "+name+", "+meta)+'">'+
    '<span class="fav__img">'+img+'</span>'+
    '<span class="fav__txt"><span class="fav__name">'+esc(name)+'</span> <span class="fav__meta">'+esc(meta)+'</span></span>'+
    '<span class="fav__act" aria-hidden="true">'+icon+'</span></button>';
/** Sunrise TV: opens with the last channel watched, another tap closes it. */
function sunriseTile(){
  const on = sunriseOpen();
  return tileHtml("sunrise", "data-sunrise", on ? T.liveTvStop : T.play, on, "Sunrise TV",
    on ? sr.playing.name || sunriseStatus() : T.liveTv, LI.tv, on ? STOP_SVG : SVG_PLAY);
}
function tile(id, name, meta, img){
  const current = state.amb.source === id, tv = id.startsWith("livetv:") ? id.slice(7) : "";
  const s = tv ? rowState(tv) : null;
  const on = s ? s.current && !s.failed : current && !state.np.paused;
  const act = tv ? (on ? "data-ltv-stop" : 'data-ltv-play="'+esc(tv)+'"')
    : on ? "data-pl-pause" : current ? "data-pl-resume" : 'data-play-src="'+esc(id)+'"';
  const verb = on ? (tv ? T.liveTvStop : T.pause) : T.play;
  return tileHtml(id, act, verb, on, name, s && s.text || meta, img, on ? (tv ? STOP_SVG : SVG_PAUSE) : SVG_PLAY);
}

/** Everything with a star, and the playlists. */
function favTiles(){
  const tiles = [];
  if (state.favCount) tiles.push(tile(FAV_ID, T.favorites, T.songs(state.favCount), LI.star));
  for (const p of state.playlists) tiles.push(tile(p.id, p.name, T.playlist, LI.playlist));
  for (const s of state.radioStations || []) if (s.favorite) tiles.push(tile(s.id, s.name, T.radio, '<img src="'+radioLogo(s.id)+'" alt="" loading="lazy">'));
  for (const v of state.liveTv || []) tiles.push(tile(SRC(v.id), v.title, T.liveTv, tvImg(v.id, v.poster)));
  return tiles;
}
let incomplete = false;   // a list did not arrive: without a tile nobody knows whether something is starred
export function renderFavs(){
  const box = $("favs"), starred = favTiles();
  const note = starred.length ? "" : incomplete ? loadErrorHtml("favs", T.load.favorites, loadFavs) : '<p class="st-hint">'+esc(T.favsHint)+'</p>';
  // Sunrise TV needs none of the lists: its tile stays when they cannot be loaded.
  const tiles = (has("sunrise") ? sunriseTile() : "") + starred.join("");
  const html = (tiles || !incomplete ? '<div class="favs">'+tiles+'</div>' : "") + note;
  if (box._html === html) return;
  const a = document.activeElement, id = a && box.contains(a) ? a.dataset.fav : null;
  setBoxHtml(box, html);
  if (id){ const el = [...box.querySelectorAll(".fav")].find(x => x.dataset.fav === id); if (el) el.focus({ preventScroll: true }); }
}
export async function loadFavs(){
  const loads = [fetchPlaylists(), fetchRadio(), ...isOff("livetv") ? [] : [fetchLiveTv()]];
  const missing = (await Promise.allSettled(loads)).filter(r => r.status === "rejected").map(r => r.reason);
  incomplete = missing.some(e => !e.aborted);
  if (missing.length && !incomplete && !favTiles().length) return;   // a newer load draws
  renderFavs();
  paintSourceName();
  if (incomplete && (missing.length === loads.length || !favTiles().length)) return false;
}

let next = null, skew = 0;   // skew: device clock minus the clock of this browser (s)
let calls = null;            // settings of the device: which calls are switched on
const secondsLeft = () => next.epoch - (Date.now() / 1000 + skew);
/** Nobody waits for a call that is switched off. */
const silent = () => !!calls && calls[ENABLE_KEY[next.label.toLowerCase()]] === false;
function noPrayer(){
  next = null;
  $("next-time").textContent = "–";
  $("next-label").textContent = T.prayerUnavailable;
}
/** Recompute the countdown; if the prayer has come or none is known yet, fetch the next one. */
export function paintPrayer(){
  if (isOff("prayer")) return;
  if (!next){ loadPrayer(); return; }
  const left = secondsLeft();
  if (left <= 0){ loadPrayer(); return; }
  $("next-label").textContent = next.label + " · " + inTime(Math.ceil(left / 60)) + (silent() ? " · " + T.noCall : "");
}
export async function loadPrayer(){
  if (isOff("prayer")) return;
  let d;
  try { d = await api.getLatest("today", "/api/today"); }
  catch(e){ if (!e.aborted && (!next || secondsLeft() <= 0)) noPrayer(); return; }   // a countdown that is over would stand still
  next = d && d.next && d.next.epoch > d.server_epoch ? d.next : null;
  if (!next){ noPrayer(); return; }
  skew = d.server_epoch - Date.now() / 1000;
  $("next-time").textContent = next.time;
  paintPrayer();
  try { calls = await api.getLatest("next-call", "/api/settings"); } catch(_e){ return; }   // the last known state stays
  paintPrayer();
}

/* ---- Next appointments, the same as on the wall ---- */
const EVENTS = 4;
/** Puts YYYY-MM-DD into a text: "Fri 30 Oct" or "until 2 Nov". */
const dayText = (text, date) => {
  const d = new Date(date);
  return text({ weekday: T.wall.weekdaysShort[d.getUTCDay()], day: d.getUTCDate(), month: T.wall.monthsShort[d.getUTCMonth()] });
};
const eventRow = e => '<div class="trk trk--static"><span class="trk__body"><span class="trk__title" dir="auto">'+esc(e.summary === "Busy" ? T.wall.busy : e.summary)+'</span>'+
  '<span class="trk__meta">'+esc(dayText(T.wall.apptDay, e.day))+'</span></span>'+
  '<span class="prayer-row__time">'+esc(e.until ? dayText(T.wall.until, e.until) : e.all_day ? T.wall.allDay : e.time_label)+'</span></div>';
/** Without a calendar or appointments the card is missing. */
export async function loadEvents(){
  if (isOff("calendar")) return;
  let list = [], ok = true;
  try { list = await api.getLatest("events-next", "/api/appointments"); }
  catch(e){
    if (e.aborted) return;
    if (!e.lasting) return false;   // a dropout: the last state stays
    ok = false;
  }
  if (!Array.isArray(list)) list = [];
  setBoxHtml($("home-events"), !list.length ? "" : '<div class="list home-card"><div class="list__head">'+listIcon(LI.calendar)+
    '<h2 class="list__name">'+esc(T.wall.appointments)+'</h2></div><div class="tracks">'+list.slice(0, EVENTS).map(eventRow).join("")+'</div></div>');
  return ok;
}
