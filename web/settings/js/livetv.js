/* livetv.js – Live TV card (saved channels and YouTube videos) on the "Listen" page, with the
   channel directory below it (stations.js). Looks like the radio card: head with icon and count,
   rows with picture, play/stop, star (channel) or three-dot menu (remove video). While a video
   plays, the dashboard shows it instead of the prayer times; the sound comes via Snapcast like
   radio and music. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { named } from "./format.js";
import { state } from "./state.js";
import { openModal } from "./modal.js";
import { closeMenus } from "./menu.js";
import { setListHtml } from "./limit.js";
import { failedLoad } from "./load-error.js";
import { fetchLiveTv, tvImg } from "./sources.js";
import { lists } from "./lists.js";
import { isOff } from "./plugins.js";
import { SRC, rowState, playButton, refresh } from "./tv.js";
import { loadBar, starButton, renderStations, handleStationsClick } from "./stations.js";
import { CHEVRON_SVG, PLUS_SVG, DOTS_SVG, DEL_SVG, EQ_HTML, LI, listIcon } from "./icons.js";

/** Loads the list (poll, SSE `playlists`, after actions) and redraws it. */
export async function loadLiveTv(){
  if (isOff("livetv")) return;
  try { await fetchLiveTv(); }
  catch(e){
    if (!e.aborted) renderLiveTv();   // a dropout: the last state stays
    return failedLoad(e, !!state.liveTv, $("livetv"), "livetv", T.load.liveTv, loadLiveTv);
  }
  renderLiveTv();
}

/** Draws the card from the cache (playing/stopped marker). */
export function renderLiveTv(){
  if (isOff("livetv")) return;
  renderStations();
  const box = $("livetv");
  if (!state.liveTv) return;
  const np = state.np || {};
  // A channel that plays without a star is listed too: otherwise Stop could not be found.
  const lt = np.livetv, saved = new Set(state.liveTv.map(v => v.id));
  const extra = lt && lt.station && !saved.has(lt.id) && state.amb.source === SRC(lt.id) ? [lt] : [];
  const rows = [...extra, ...state.liveTv].map(v => {
    const s = rowState(v.id);
    return '<div class="trk ltv-row'+(s.playing?' on':'')+'" data-row="'+esc(v.id)+'">'+
      '<div class="trk__thumb">'+tvImg(v.id, v.poster)+'</div>'+
      '<div class="trk__body"><span class="trk__title">'+esc(v.title)+'</span>'+
      '<span class="trk__meta">'+esc(s.text || (v.is_live ? T.liveTvLive : v.stored ? T.liveTvStored : T.liveTvVideo))+'</span>'+loadBar(s)+
      '</div>'+
      (s.playing ? EQ_HTML : '')+
      playButton(v.id, v.title, s)+
      (v.station ? starButton(v.id, v.title, saved.has(v.id)) :
      '<div class="pl-menu">'+
        '<button type="button" class="btn btn--icon" data-menu="'+esc(SRC(v.id))+'" title="'+esc(T.liveTvOptions)+'" aria-label="'+esc(named(T.liveTvOptions, v.title))+'" aria-haspopup="true" aria-expanded="false">'+DOTS_SVG+'</button>'+
        '<div class="pl-menu__pop" role="menu">'+
          '<button type="button" class="pl-menu__item pl-danger" role="menuitem" data-ltv-del="'+esc(v.id)+'"><span class="pl-menu__ic">'+DEL_SVG+'</span>'+esc(T.remove)+'</button>'+
        '</div>'+
      '</div>')+
    '</div>';
  }).join("");
  const n = state.liveTv.length;
  const anyPlaying = (extra.length || state.liveTv.some(v => state.amb.source === SRC(v.id))) && !np.paused;
  const body = rows ? rows : '<div class="st-note">'+esc(T.liveTvEmpty)+'</div>';
  const html =
    '<div class="list'+(state.liveTvOpen?'':' collapsed')+(anyPlaying?' list--playing':'')+'">'+
      '<div class="list__head list__head--clickable" data-ltv-toggle title="'+esc(state.liveTvOpen?T.liveTvCollapse:T.liveTvExpand)+'">'+
        listIcon(LI.star)+
        '<span class="list__name" role="button" tabindex="0" data-tog aria-expanded="'+state.liveTvOpen+'">'+esc(T.favorites)+'</span>'+
        '<span class="list__badge" title="'+esc(T.liveTvItems(n))+'">'+n+'</span>'+
        (anyPlaying ? EQ_HTML : '')+
        '<div class="list__actions">'+
          '<button type="button" class="btn btn--icon" data-ltv-add title="'+esc(T.liveTvAdd)+'" aria-label="'+esc(T.liveTvAdd)+'">'+PLUS_SVG+'</button>'+
        '</div>'+CHEVRON_SVG+
      '</div>'+
      '<div class="tracks" data-list="livetv"'+(state.liveTvOpen?'':' hidden')+'>'+body+'</div>'+
    '</div>';
  setListHtml(box, html);
}

/** Star: save or unsave a channel (if it is playing, it keeps playing). */
const favBusy = new Set();
async function toggleFav(id){
  if (favBusy.has(id)) return;
  favBusy.add(id);
  const on = (state.liveTv || []).some(v => v.id === id);
  const r = await (on
    ? api.mutate(T.what.liveTv, "DELETE", "/api/v1/livetv/"+encodeURIComponent(id))
    : api.mutate(T.what.liveTv, "POST", "/api/v1/livetv", { station: id }));
  // Show at once, in the search too; a request from before would bring back the old state.
  if (r.ok){
    api.cancel("livetv");
    const rest = (state.liveTv || []).filter(v => v.id !== id);
    state.liveTv = on || !r.data ? rest : [...rest, r.data];
    lists.paint();
  }
  favBusy.delete(id);
  await loadLiveTv();
}

function openAddModal(){
  openModal({
    title: T.liveTvAddTitle,
    text: T.liveTvAddText,
    field: { label: T.liveTvUrlLabel, placeholder: "https://www.youtube.com/watch?v=…", required: T.liveTvUrlRequired },
    okLabel: T.liveTvAddOk,
    onOk: async (url) => {
      try { await api.post("/api/v1/livetv", { url }); }
      catch(e){ return T.errPrefix(e.message); }
      state.liveTvOpen = true;
      await loadLiveTv();
      return null;
    }
  });
}

function openRemoveModal(id){
  const v = (state.liveTv || []).find(x => x.id === id);
  openModal({
    title: T.liveTvRemoveTitle,
    text: T.liveTvRemoveText(v ? v.title : T.liveTvFallback),
    okLabel: T.remove, danger: true,
    onOk: async () => {
      try { await api.del("/api/v1/livetv/"+encodeURIComponent(id)); }
      catch(e){ return T.errPrefix(e.message); }
      await refresh();
      return null;
    }
  });
}

/** Clicks in the card; `true` if the click belonged here (audio-clicks.js). */
export function handleLiveTvClick(e){
  const f = e.target.closest("[data-ltv-fav]");
  if (f){ toggleFav(f.getAttribute("data-ltv-fav")); return true; }
  if (handleStationsClick(e)) return true;
  if (e.target.closest("[data-ltv-add]")){ openAddModal(); return true; }
  const d = e.target.closest("[data-ltv-del]");
  if (d){ closeMenus(); openRemoveModal(d.getAttribute("data-ltv-del")); return true; }
  if (e.target.closest("[data-ltv-toggle]")){
    state.liveTvOpen = !state.liveTvOpen; renderLiveTv(); return true;
  }
  return false;
}
