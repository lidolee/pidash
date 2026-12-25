/* radio.js – card of radio stations (SRF 1 and the 90s90s channels) in the playlist accordion. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { lists } from "./lists.js";
import { state } from "./state.js";
import { setListHtml } from "./limit.js";
import { showLoadError } from "./load-error.js";
import { match } from "./text.js";
import { fetchRadio, radioLogo } from "./sources.js";
import { SVG_PLAY, SVG_PAUSE, STAR_SVG, STAR_OUTLINE_SVG, CHEVRON_SVG, EQ_HTML, LI, listIcon } from "./icons.js";

// A station plays the same way as a playlist (data-play-src sets the source). The star puts it on
// Home.
export async function loadRadio(){
  try { await fetchRadio(); }
  catch(e){
    if (e.aborted) return;
    if (!state.radioStations) showLoadError($("radio"), "radio", T.load.radio, loadRadio);
    return false;
  }
  renderRadio();
}
/** Row of a station (card and search). */
export function radioRow(s){
  const isCurrent = state.amb.source === s.id;
  const playing = isCurrent && !(state.np && state.np.paused);
  const star = (s.favorite ? T.favRemove : T.favAdd) + ": " + s.name;
  return '<div class="trk radio-row'+(playing?' on':'')+'" data-row="'+esc(s.id)+'">'+
    '<div class="trk__thumb"><img src="'+radioLogo(s.id)+'" alt="" loading="lazy" draggable="false"></div>'+
    '<div class="trk__body"><span class="trk__title">'+esc(s.name)+'</span>'+
    '<span class="trk__meta">'+esc(T.radioMeta)+'</span></div>'+
    (playing ? EQ_HTML : '')+
    (playing
      ? '<button type="button" class="btn btn--icon pl-play" data-pl-pause="'+esc(s.id)+'" title="'+T.pause+'" aria-label="'+T.pause+'">'+SVG_PAUSE+'</button>'
      : '<button type="button" class="btn btn--icon pl-play" data-'+(isCurrent?'pl-resume':'play-src')+'="'+esc(s.id)+'" title="'+T.play+'" aria-label="'+esc(T.play+" "+s.name)+'">'+SVG_PLAY+'</button>')+
    '<button type="button" class="trk__fav" data-radio-fav="'+esc(s.id)+'" aria-pressed="'+!!s.favorite+'" title="'+esc(s.favorite ? T.favRemove : T.favAdd)+'" aria-label="'+esc(star)+'">'+(s.favorite?STAR_SVG:STAR_OUTLINE_SVG)+'</button>'+
  '</div>';
}
export const matchRadio = q => match(state.radioStations || [], q);

/** Star: show at once, revert on error (toast from api.mutate). */
export async function toggleRadioFavorite(id){
  const s = (state.radioStations || []).find(x => x.id === id);
  if (!s) return;
  const paint = on => { s.favorite = on; lists.paint(); };
  api.cancel("radio");
  paint(!s.favorite);
  const r = await api.mutate(T.what.favorite, "POST", "/api/v1/radio/"+encodeURIComponent(id)+"/favorite", { favorite: s.favorite });
  if (!r.ok) paint(!s.favorite);
}
export function renderRadio(){
  const box = $("radio");
  if (!state.radioStations) return;
  if (!state.radioStations.length){
    setListHtml(box, '<div class="st-note">'+esc(T.noStations)+'</div>');
    return;
  }
  const rows = state.radioStations.map(radioRow).join("");
  // A card like a playlist: collapsible (click on the head).
  const n = state.radioStations.length;
  const anyPlaying = state.radioStations.some(s => state.amb.source === s.id) && !(state.np && state.np.paused);
  const html =
    '<div class="list'+(state.radioOpen?'':' collapsed')+(anyPlaying?' list--playing':'')+'">'+
      // The head can be operated by keyboard and screen reader.
      '<div class="list__head list__head--clickable" data-radio-toggle title="'+(state.radioOpen?T.collapseStations:T.expandStations)+'">'+
        listIcon(LI.radio)+
        '<span class="list__name" role="button" tabindex="0" data-tog aria-expanded="'+state.radioOpen+'">'+esc(T.stationsName)+'</span>'+
        '<span class="list__badge" title="'+esc(T.stations(n))+'">'+n+'</span>'+
        (anyPlaying ? EQ_HTML : '')+CHEVRON_SVG+
      '</div>'+
      '<div class="tracks" data-list="radio"'+(state.radioOpen?'':' hidden')+'>'+rows+'</div>'+
    '</div>';
  setListHtml(box, html);
}
