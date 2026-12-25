/* sources.js – load what can be played (playlists, radio, saved Live TV) and store it in `state`.
   Home and "Player" each draw their view from it. */
import { api } from "./api.js";
import { state } from "./state.js";
import { hay } from "./text.js";
import { isOff } from "./plugins.js";

const list = d => Array.isArray(d) ? d : [];

export async function fetchPlaylists(){
  const [pls, favs] = await Promise.all([
    api.getLatest("playlists", "/api/v1/playlists"),
    // It continues without favorites; only an outdated answer does not count.
    api.getLatest("favorites", "/api/v1/favorites").catch(e => { if (e.aborted) throw e; return null; }),
  ]);
  state.playlists = list(pls);
  if (Array.isArray(favs)) state.favCount = favs.length;
}
export async function fetchRadio(){
  state.radioStations = list(await api.getLatest("radio", "/api/v1/radio")).map(s => ({ ...s, hay: hay(s.name) }));
}
export async function fetchLiveTv(){
  if (isOff("livetv")) return;   // its route is gone with it
  state.liveTv = list(await api.getLatest("livetv", "/api/v1/livetv"));
}
export const radioLogo = id => id === "radio:srf1" ? "/settings/logo-srf1.svg" :
  id.startsWith("radio:90s90s") ? "/settings/logo-90s90s.png" : "/settings/logo-radio.svg";
/** Preview image from the Pi first (immediate, current frame of the stream), otherwise from YouTube.
 *  `poster === false`: the Pi has none, so it is not asked. */
export const tvImg = (id, poster) => {
  const alt = id.startsWith("tv-") ? "" : "https://i.ytimg.com/vi/" + encodeURIComponent(id) + "/mqdefault.jpg";
  const own = poster !== false;
  if (!own && !alt) return "";
  return '<img src="'+(own ? "/livetv/poster/"+encodeURIComponent(id)+".jpg" : alt)+'" alt="" loading="lazy" draggable="false" referrerpolicy="no-referrer" data-fallback="'+(own ? alt : "")+'" onerror="if(this.dataset.fallback){this.src=this.dataset.fallback;this.dataset.fallback=\'\'}else this.remove()">';
};
