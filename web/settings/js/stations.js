/* stations.js – channel directory below the Live TV card: all channels, expandable by country.
   Loaded only when first opened or searched (GET /api/v1/livetv/stations), then filtered in the
   browser only (search.js). The star saves a channel: it then appears in the Live TV card above. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { state } from "./state.js";
import { setListHtml } from "./limit.js";
import { showLoadError } from "./load-error.js";
import { named } from "./format.js";
import { hay, match } from "./text.js";
import { rowState, playButton } from "./tv.js";
import { STAR_SVG, STAR_OUTLINE_SVG, CHEVRON_SVG, EQ_HTML, LI, listIcon } from "./icons.js";

export function starButton(id, title, on){
  const label = on ? T.favRemove : T.favAdd;
  return '<button type="button" class="trk__fav" data-ltv-fav="'+esc(id)+'" aria-pressed="'+on+'" title="'+esc(label)+'" aria-label="'+esc(named(label, title))+'">'+(on ? STAR_SVG : STAR_OUTLINE_SVG)+'</button>';
}

export const loadBar = s => s.starting
  ? '<div class="trk__load" role="progressbar" aria-label="'+esc(T.liveTvStarting)+'"><i></i></div>' : '';

let all = null;       // [{id, title, group, hay}] in display order
let loading = null;   // request in progress
let failed = false;   // request failed: the notice with "Retry" stays
let open = false;     // card expanded
let country = "";     // expanded country (accordion)

/** Load the directory (once); also resolves on an error, see stationsFailed(). */
export function loadStations(){
  if (all) return Promise.resolve();
  if (loading) return loading;
  failed = false;
  loading = api.get("/api/v1/livetv/stations")
    .then(list => { all = list.map(s => ({ ...s, hay: hay(s.title + " " + s.group) })); })
    .catch(() => { failed = true; })
    .then(() => { loading = null; renderStations(); });
  return loading;
}
export const stationsFailed = () => failed;
/** Search hits; none until the directory is loaded. */
export const matchStations = q => match(all || [], q);
/** Row of a search hit (with the country, because there is no country group). */
export const stationRow = s => rowHtml(s, favorites(), s.group);
const favorites = () => new Set((state.liveTv || []).map(v => v.id));

function rowHtml(v, favs, meta){
  const s = rowState(v.id), text = s.text || meta;
  return '<div class="trk ltv-row'+(s.playing ? ' on' : '')+'" data-row="'+esc(v.id)+'">'+
    '<div class="trk__body"><span class="trk__title">'+esc(v.title)+'</span>'+
      (text ? '<span class="trk__meta">'+esc(text)+'</span>' : '')+loadBar(s)+'</div>'+
    (s.playing ? EQ_HTML : '')+
    playButton(v.id, v.title, s)+
    starButton(v.id, v.title, favs.has(v.id))+
  '</div>';
}

function countriesHtml(favs){
  const groups = new Map();
  for (const s of all){ if (!groups.has(s.group)) groups.set(s.group, []); groups.get(s.group).push(s); }
  return [...groups].map(([name, list]) => {
    const on = name === country;
    return '<div class="ltv-grp" data-list="'+esc("stations:"+name)+'">'+
      '<div class="ltv-grp__head" data-ltv-group="'+esc(name)+'">'+
        '<span class="list__name" role="button" tabindex="0" data-tog aria-expanded="'+on+'">'+esc(name)+'</span>'+
        '<span class="list__badge" title="'+esc(T.liveTvItems(list.length))+'">'+list.length+'</span>'+CHEVRON_SVG+
      '</div>'+
      (on ? list.map(s => rowHtml(s, favs, "")).join("") : '')+
    '</div>';
  }).join("");
}

export function renderStations(){
  const box = $("ltv-stations");
  if (open && failed){
    showLoadError(box, "stations", T.load.stations, () => { loadStations(); renderStations(); });
    return;
  }
  const count = all ? all.length : 0;
  setListHtml(box,
    '<div class="list'+(open ? '' : ' collapsed')+'">'+
      '<div class="list__head list__head--clickable" data-ltv-stations>'+
        listIcon(LI.tv)+
        '<span class="list__name" role="button" tabindex="0" data-tog aria-expanded="'+open+'">'+esc(T.stationsAll)+'</span>'+
        (all ? '<span class="list__badge" title="'+esc(T.liveTvItems(count))+'">'+count+'</span>' : '')+CHEVRON_SVG+
      '</div>'+
      (!open ? '' : '<div class="tracks">'+(all ? countriesHtml(favorites()) : '<div class="tracks__empty">'+esc(T.loading)+'</div>')+'</div>')+
    '</div>');
}

/** Clicks on the card and the countries; `true` if the click belonged here. */
export function handleStationsClick(e){
  const g = e.target.closest("[data-ltv-group]");
  if (g){
    const name = g.getAttribute("data-ltv-group");
    country = country === name ? "" : name;
    renderStations(); return true;
  }
  if (!e.target.closest("[data-ltv-stations]")) return false;
  open = !open;
  if (open) loadStations();
  renderStations(); return true;
}
