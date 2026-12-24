/* ambient.js – loads and sets the ambient state (source, shuffle, loop) and mirrors it to the
   player switches. A module of its own, because player, playlists, tracks and radio all read or
   change it, while it only depends on the API and the state. */
import { T } from "./i18n.js";
import { $ } from "./dom.js";
import { api } from "./api.js";
import { state, FAV_ID } from "./state.js";
import { fetchPlaylists, fetchRadio } from "./sources.js";
import { currentPage } from "./nav.js";
import { sr, sunriseOpen, sunriseName } from "./sunrise-state.js";

export function srcName(id){
  if (!id || id === "local") return state.amb.local === false ? "" : T.localAmbient;
  if (id === FAV_ID) return T.favorites;
  if (id.indexOf("radio:") === 0){
    const s = (state.radioStations || []).find(x => x.id === id);
    return s ? s.name : T.radio;
  }
  if (id.indexOf("livetv:") === 0){
    const v = (state.liveTv || []).find(x => "livetv:" + x.id === id);
    return v ? v.title : (state.np.livetv && state.np.livetv.title) || T.liveTv;
  }
  const p = state.playlists.find(x => x.id === id);
  return p ? p.name : state.playlists.length ? id : "";   // list not there yet: never show the id
}

/** Fetches the name of the current source. Home and "Listen" load the lists themselves. */
export async function nameSource(){
  const id = state.amb.source || "";
  if (/^\/(home|listen)/.test(currentPage())) return;
  const load = id.startsWith("radio:") ? !state.radioStations && fetchRadio
    : id && id !== "local" && id !== FAV_ID && !id.startsWith("livetv:") && !state.playlists.length && fetchPlaylists;
  if (load) await load().catch(() => {});   // without a name the line stays empty
  paintSourceName();
}

/** Source name above the title (player card and bar). It can only be resolved once the playlists
 *  are loaded; before that the id would show. */
export function paintSourceName(){
  if (sunriseOpen()){
    $("np-eyebrow").textContent = sunriseName();
    $("mp-src").textContent = [sunriseName(), sr.paused ? T.paused : ""].filter(Boolean).join(" · ");
    return;
  }
  const name = srcName(state.amb.source);
  $("np-eyebrow").textContent = name;
  const { event, stalled, paused } = state.np;
  $("mp-src").textContent = [name, event ? T.callToPrayer : paused ? T.paused : stalled ? T.reconnecting : ""].filter(Boolean).join(" · ");
}

export async function loadAmbient(){
  try {
    const a = await api.getLatest("ambient", "/api/v1/ambient");
    if (a && typeof a === "object") state.amb = a;
  } catch(_e){ /* keep the old state; a superseded response (aborted) is not an error */ }
}
let first = null;
/** The first state, fetched once for everyone: it also tells whether "Local ambient" exists. */
export const ambientReady = () => first ||= loadAmbient();
/** true on success. An error shows a toast; the caller reverts an optimistic display. */
export async function setAmbient(patch, what){
  api.cancel("ambient");
  const r = await api.mutate(what || T.what.ambient, "POST", "/api/v1/ambient?actor=manual", patch);
  if (r.ok) Object.assign(state.amb, patch);
  return r.ok;
}

// Optimistic changes drop running poll requests that would bring back the old state (sequence
// guard in api.getLatest).
export function cancelPolls(){ api.cancel("nowplaying"); api.cancel("ambient"); api.cancel("playlists"); }
// Reflect the shuffle and loop state onto the transport buttons.
export function syncToggles(){
  // Shuffle and repeat make no sense for a station: disable them.
  const radio = sunriseOpen() || /^(radio|livetv):/.test(state.amb.source);
  const sh = $("np-shuffle"), lp = $("np-loop");
  if (sh){ sh.classList.toggle("on", !radio && !!state.amb.shuffle); sh.disabled = radio; sh.setAttribute("aria-pressed", String(!radio && !!state.amb.shuffle)); }
  if (lp){ lp.classList.toggle("on", !radio && !!state.amb.loop); lp.disabled = radio; lp.setAttribute("aria-pressed", String(!radio && !!state.amb.loop)); }
}
