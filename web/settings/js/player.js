/* player.js – the player (on Home and at the top of its own page) and the pause button in the header
   show the same state (state.np). Transport, time slider, source changes (shown at once, reverted on error),
   single songs, keyboard shortcuts. The lists learn about it only through lists.js. */
import { T } from "./i18n.js";
import { $, fillRange, esc } from "./dom.js";
import { fmtDur, ytThumb } from "./format.js";
import { api } from "./api.js";
import { every } from "./tick.js";
import { state, seekState, FAV_ID } from "./state.js";
import { SVG_PLAY, SVG_PAUSE, LI } from "./icons.js";
import { radioLogo } from "./sources.js";
import { sr, sunriseOpen, sunriseTitle, sunriseStatus, sendSunrise, pauseSunrise, closeSunrise } from "./sunrise-state.js";
import { DUR_CACHE, PENDING_T, wantsTitle, displayTitle, fetchTitle, ytPicture } from "./titles.js";
import { loadAmbient, setAmbient, syncToggles, cancelPolls, paintSourceName, nameSource } from "./ambient.js";
import { lists, connectLists } from "./lists.js";
import { onQueueRev, onStopAfter } from "./queue.js";
import { rowState } from "./tv.js";

/** Show play/pause everywhere at once (buttons, source, list rows from the cache). */
function paintPlayState(){
  const tv = sunriseOpen(), paused = tv ? !!sr.paused : !!state.np.paused, still = paused || !!state.np.event;
  // Freeze the time slider at once, or let it continue from the current position.
  if (seekState.paused !== still){ seekState.pos = seekNow(); seekState.at = Date.now(); seekState.paused = still; }
  for (const b of [$("np-play"), $("mp-play")]){
    b.innerHTML = paused ? SVG_PLAY : SVG_PAUSE;
    b.title = paused ? T.play : T.pause;
    b.setAttribute("aria-label", b.title);
  }
  const np = state.np;
  $("np-sub").textContent = tv ? sunriseStatus() : np.event ? (paused ? T.callToPrayer : T.callContinues)
    : np.stalled && !paused ? T.reconnecting
    : np.livetv && !np.livetv.hls_url && !paused ? rowState(np.livetv.id).text
    : np.track != null && np.tracks != null ? T.track({ n: np.track, all: np.tracks }) : "";
  paintSourceName();
}
const repaint = () => { paintPlayState(); lists.paint(); };
/** Optimistic pause/resume; reverts on error (toast from transport). */
export async function setPaused(paused){
  if (sunriseOpen()){ pauseSunrise(paused); return; }
  const was = !!state.np.paused;
  cancelPolls();
  state.np.paused = paused; repaint();
  if (!(await transport(paused ? "pause" : "play"))){ state.np.paused = was; repaint(); return; }
  loadNowPlaying();
}
const togglePaused = () => setPaused(!(sunriseOpen() ? sr : state.np).paused);
/** Switch the source (playlist/radio/local): show it at once as current and playing. */
export async function playSource(id){
  const prevSrc = state.amb.source, prevPaused = !!state.np.paused;
  cancelPolls();
  state.amb.source = id; state.np.paused = false;
  repaint();
  if (!(await setAmbient({source:id}))){
    state.amb.source = prevSrc; state.np.paused = prevPaused;
    repaint();
    return;
  }
  // A playlist brings its own shuffle/repeat -> reload the player state.
  await loadAmbient(); syncToggles();
  lists.reload(); loadNowPlaying();
}
/** Play, pause or resume for the row of a source; the clicks are in player-clicks.js. */
export function sourceButton(id, current, playing, label = T.play){
  return playing
    ? '<button type="button" class="btn btn--icon pl-play" data-pl-pause="'+esc(id)+'" title="'+T.pause+'" aria-label="'+T.pause+'">'+SVG_PAUSE+'</button>'
    : '<button type="button" class="btn btn--icon pl-play" data-'+(current ? 'pl-resume' : 'play-src')+'="'+esc(id)+'" title="'+T.play+'" aria-label="'+esc(label)+'">'+SVG_PLAY+'</button>';
}
/** Play the song of a row (playlist, favorites, history, search, preview in the player). */
export async function playTrack(row){
  if (!row || row._busy || row.hasAttribute("data-noplay")) return;
  const pl = row.getAttribute("data-pl") || state.amb.source || "", yt = row.getAttribute("data-yt");
  if (!pl || pl === "local" || pl.startsWith("radio:")) return;
  row._busy = true;
  api.cancel("nowplaying"); api.cancel("ambient");
  const url = pl === FAV_ID
    ? "/api/v1/favorites/"+encodeURIComponent(yt)+"/play"
    : "/api/v1/playlists/"+encodeURIComponent(pl)+"/tracks/"+encodeURIComponent(yt)+"/play";
  const r = await api.mutate(T.what.playTrack, "POST", url, {});
  row._busy = false;
  if (!r.ok) return;
  await loadAmbient(); syncToggles();
  loadNowPlaying(); lists.reload();
}
export async function loadNowPlaying(){
  let d;
  try { d = await api.getLatest("nowplaying", "/api/v1/audio/nowplaying"); } catch(_e){ return; }
  applyNowPlaying(d);
}

/** Name the API gives the music file of the device (src/now_playing.rs). */
const LOCAL_TITLE = "Local ambient";
let title = "";   // of the music, even while Sunrise TV is in front
function paintTitle(text){
  title = text;
  $("np-title").textContent = (sunriseOpen() ? sunriseTitle() : title) || "–";
}
let lastNpKey = null;

/** Shows a nowplaying state, whether polled or pushed via SSE. */
export function applyNowPlaying(data){
  const prevSource = state.np.source, prevRev = state.np.ui_rev;
  // The first state knows the source before /ambient has answered.
  if (prevSource === undefined && data && data.source) state.amb.source = data.source;
  const np = state.np = (data && typeof data === "object") ? data : { paused:false };
  // The call to prayer always pauses the music; the buttons show and set what applies afterwards.
  if (np.event && np.user_paused != null) np.paused = np.user_paused;
  if (np.source === "") np.paused = true;   // nothing is playing, e.g. no music file
  // Sometimes the backend only knows the name of the MP3 file.
  let npId = (np.yt_id || "").trim();
  if (!npId){ const base = (np.file || np.title || "").replace(/\.[a-z0-9]+$/i,""); if (/^[A-Za-z0-9_-]{11}$/.test(base)) npId = base; }
  // Radio: the current song; the station is already shown above it.
  paintTitle(npId ? displayTitle(npId, np.title) : np.stream_title || (np.title === LOCAL_TITLE ? T.localAmbient : np.title));
  if (wantsTitle(npId, np.title)){
    PENDING_T.add(npId);
    fetchTitle(npId).then(t => { if (state.np === np) paintTitle(t || displayTitle(npId, np.title)); })
      .finally(()=>PENDING_T.delete(npId));
  }
  // Position and duration in seconds; if the database has no duration, the one measured in the browser counts.
  const pos = Number(np.position);
  let dur = Number(np.duration);
  if (!(dur > 0) && npId && DUR_CACHE.has(npId)) dur = DUR_CACHE.get(npId);
  const seekable = !isRadio() && Number.isFinite(pos) && dur > 0;
  Object.assign(seekState, seekable ? { pos, dur, at: Date.now(), paused: !!np.paused || !!np.event } : { dur: 0, paused: !!np.paused || !!np.event });
  // Set the picture only when the song changes (it would reload every time). A broken one removes itself.
  state.npImg = np.livetv ? np.livetv.poster_url || "" : isRadio() ? radioLogo(np.source || state.amb.source) : npId ? ytPicture(npId) : ytThumb(np);
  paintFrame();
  dispatchEvent(new Event("pidash:nowplaying"));
  onQueueRev(np.queue_rev);
  onStopAfter(np.stop_after_current);
  syncToggles();
  repaint();
  const key = (np.source || "") + "/" + (np.yt_id || "");
  if (key !== lastNpKey){ lastNpKey = key; lists.track(); }
  if (prevRev && np.ui_rev && np.ui_rev !== prevRev) dispatchEvent(new Event("pidash:updated"));
  // Source changed elsewhere (Stream Deck, another browser).
  if (prevSource !== undefined && np.source !== prevSource)
    loadAmbient().then(() => { syncToggles(); nameSource(); lists.reload(); });
}

/** Picture, time slider and skipping: present only where they have an effect. */
function paintFrame(){
  const tv = sunriseOpen(), url = tv ? "" : state.npImg || "", key = tv + url;
  if (key !== state.npThumb){
    state.npThumb = key;
    const logo = url.includes("/logo-") ? ' class="logo"' : "";
    const img = url ? '<img src="'+esc(url)+'"'+logo+' alt="" referrerpolicy="no-referrer" onerror="this.remove()">' : "";
    $("np-thumb").innerHTML = '<span class="pg">'+(tv ? LI.tv : LI.music)+'</span>' + img;
  }
  $("np-seekwrap").style.visibility = !tv && seekState.dur > 0 ? "" : "hidden";
  for (const id of ["np-prev", "np-next"]) $(id).disabled = tv || isRadio() || !!state.np.livetv;
  renderSeek();
}
/** Sunrise TV opened or closed, or something else is on. */
function onSunrise(){ paintTitle(title); paintFrame(); syncToggles(); paintPlayState(); }

/* ---- Time: advances locally, dragging = seeking ---- */
/** np.source is current at the event; state.amb follows only with loadAmbient. */
const isRadio = () => String(state.np.source || state.amb.source).startsWith("radio:");
function seekNow(){
  if (seekState.paused) return seekState.pos;
  return Math.min(seekState.dur, seekState.pos + (Date.now() - seekState.at) / 1000);
}
function renderSeek(){
  const on = seekState.dur > 0 && !sunriseOpen(), pos = seekNow();
  if (!on || seekState.dragging) return;
  const el = $("np-seek");
  el.max = String(Math.round(seekState.dur));
  el.value = String(Math.round(pos));
  $("np-cur").textContent = fmtDur(+el.value);
  $("np-dur").textContent = fmtDur(seekState.dur);
  fillRange(el);
}
/** Seek at once; if the command fails, the old position continues. */
async function seekTo(target){
  const prev = { pos: seekState.pos, at: seekState.at };
  Object.assign(seekState, { pos: target, at: Date.now() }); renderSeek();
  if (await transport("seek", { position: target }, T.what.seek)) loadNowPlaying();
  else { Object.assign(seekState, prev); renderSeek(); }
}

/** Transport command; true on success, otherwise a toast (the caller reverts the optimistic change). */
async function transport(action, extra, what){
  api.cancel("nowplaying");
  const r = await api.mutate(what || T.what.transport, "POST", "/api/v1/audio/transport?actor=manual",
    Object.assign({action}, extra || {}));
  return r.ok;
}
/** Prev/next: position to 0 at once (a new title starts), back on error; then fetch the state. */
async function skip(action){
  const prev = { pos: seekState.pos, at: seekState.at };
  Object.assign(seekState, { pos: 0, at: Date.now() }); renderSeek();
  if (!(await transport(action))){ Object.assign(seekState, prev); renderSeek(); return; }
  setTimeout(loadNowPlaying, 700);   // the engine switches asynchronously; usually the event arrives first
}

/* Keyboard shortcuts (everywhere except in input fields and on controls): Space = play/pause,
   ←/→ = 10 s, Shift+←/→ = previous/next title. */
function onKey(e){
  if (e.ctrlKey || e.metaKey || e.altKey || e.defaultPrevented) return;
  if (e.target.closest('input,textarea,select,button,a,summary,[role=button],[tabindex]:not([tabindex="-1"]),.pl-modal')) return;
  const back = e.key === "ArrowLeft";
  const tv = sunriseOpen();
  if (e.key === " "){ e.preventDefault(); togglePaused(); }
  else if (tv && (back || e.key === "ArrowRight")){ e.preventDefault(); if (!e.shiftKey) sendSunrise("/control", { seek: back ? -10 : 10 }); }
  else if (back || e.key === "ArrowRight"){
    e.preventDefault();
    if (e.shiftKey) skip(back ? "prev" : "next");
    else if (seekState.dur > 0) seekTo(Math.round(Math.max(0, Math.min(seekState.dur - 1, seekNow() + (back ? -10 : 10)))));
  }
}

/** Wires up the time slider, the buttons and the keyboard. */
export function initPlayer(){
  connectLists({ sunrise: onSunrise });
  every(1000, renderSeek, () => seekState.dur > 0 && !seekState.paused);
  const el = $("np-seek");
  el.addEventListener("input", () => { seekState.dragging = true; $("np-cur").textContent = fmtDur(+el.value); fillRange(el); });
  el.addEventListener("change", () => { seekState.dragging = false; seekTo(+el.value); });
  $("np-prev").addEventListener("click", () => skip("prev"));
  $("np-next").addEventListener("click", () => skip("next"));
  for (const id of ["np-play", "mp-play"]) $(id).addEventListener("click", togglePaused);
  $("np-stop").addEventListener("click", stopAll);
  $("np-shuffle").addEventListener("click", async ()=>{
    const prev = !!state.amb.shuffle;
    cancelPolls();
    state.amb.shuffle = !prev; syncToggles();
    if (!(await setAmbient({shuffle: !prev}, T.what.shuffle))){ state.amb.shuffle = prev; syncToggles(); return; }
    lists.reload();   // the backend also saves it in the current playlist
  });
  $("np-loop").addEventListener("click", async ()=>{
    const prev = !!state.amb.loop;
    cancelPolls();
    state.amb.loop = !prev; syncToggles();
    if (!(await transport("loop", { on: !prev }, T.what.repeat))){ state.amb.loop = prev; syncToggles(); return; }
    await loadAmbient(); syncToggles();
    lists.reload();
  });
  document.addEventListener("keydown", onKey);
}
/** Stop: ends the music and a call to prayer in progress (including a test). */
async function stopAll(){
  if (sunriseOpen()){ closeSunrise(); return; }
  const r = await Promise.all([transport("stop"), api.mutate(T.what.stop, "POST", "/api/stop")]);
  if (r[0]) loadNowPlaying();
}
