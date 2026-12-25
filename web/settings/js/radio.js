/* radio.js – radio stations in groups (Switzerland, 90s). Only one group is open at a time. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { lists } from "./lists.js";
import { state } from "./state.js";
import { setListHtml } from "./limit.js";
import { showLoadError } from "./load-error.js";
import { match } from "./text.js";
import { fetchRadio, radioLogo } from "./sources.js";
import { sourceButton } from "./player.js";
import { STAR_SVG, STAR_OUTLINE_SVG, EQ_HTML, LI, listIcon, CHEVRON_SVG } from "./icons.js";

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
    sourceButton(s.id, isCurrent, playing, T.play+" "+s.name)+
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
  if (open === undefined) open = groupOf(state.amb.source) || state.radioStations[0].group;
  const groups = [...new Set(state.radioStations.map(s => s.group))];
  setListHtml(box, groups.map(groupCard).join(""));
}

/** The open group, "" for none; at first the one that is playing, otherwise the first. */
let open;
const groupOf = id => ((state.radioStations || []).find(s => s.id === id) || {}).group;

function groupCard(group){
  const stations = state.radioStations.filter(s => s.group === group), n = stations.length;
  const isOpen = open === group;
  const playing = groupOf(state.amb.source) === group && !(state.np && state.np.paused);
  return '<div class="list'+(isOpen?'':' collapsed')+(playing?' list--playing':'')+'">'+
    '<div class="list__head list__head--clickable" data-radio-group="'+esc(group)+'">'+
      listIcon(LI.radio)+
      '<span class="list__name" role="button" tabindex="0" data-tog aria-expanded="'+isOpen+'">'+esc(T.radioGroups[group])+'</span>'+
      '<span class="list__badge" title="'+esc(T.stations(n))+'">'+n+'</span>'+
      (playing ? EQ_HTML : '')+
      CHEVRON_SVG+
    '</div>'+
    // Without data-list: an open group shows all of its stations.
    '<div class="tracks"'+(isOpen?'':' hidden')+'>'+(isOpen ? stations.map(radioRow).join("") : "")+'</div>'+
  '</div>';
}

/** Click on the head of a group: opens it and closes the other one, or closes it. */
export function toggleRadioGroup(group){
  open = open === group ? "" : group;
  renderRadio();
  // Closing a long group above moves the head out of the window.
  const head = $("radio").querySelector('[data-radio-group="'+group+'"]'), scroller = head && head.closest(".pd-scroll");
  if (scroller && head.getBoundingClientRect().top < scroller.getBoundingClientRect().top) head.scrollIntoView({ block: "start" });
}
