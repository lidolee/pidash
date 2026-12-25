/* playlists.js – playlist cards: building (without flicker), sorting, renaming, deleting,
   creating. Song rows are in tracks.js, radio is in radio.js. */
import { T } from "./i18n.js";
import { $, esc, keepFocus } from "./dom.js";
import { api } from "./api.js";
import { modeText } from "./format.js";
import { sortable } from "./sortable.js";
import { openModal } from "./modal.js";
import { closeMenus } from "./menu.js";
import { limitList } from "./limit.js";
import { showLoadError } from "./load-error.js";
import { state, openTracks, FAV_ID } from "./state.js";
import { LI, listIcon, GRIP_SVG, SVG_PLAY, SVG_PAUSE, DOTS_SVG, EDIT_SVG, DEL_SVG, SHUF_SVG, LOOP_SVG, EQ_HTML } from "./icons.js";
import { ambientReady, loadAmbient, syncToggles, paintSourceName } from "./ambient.js";
import { renderTracks, attachTrackSort } from "./tracks.js";
import { menuItemHtml } from "./queue.js";
import { loadNowPlaying } from "./player.js";
import { lists } from "./lists.js";
import { fetchPlaylists } from "./sources.js";
import { isOff } from "./plugins.js";

/* Is something being dragged or renamed, or is a menu open? Then do not rebuild the innerHTML (it
   would break off the drag, the input field or the menu). loadPlaylists retries every second
   until things are quiet again. */
let later = null;
function uiBusy(){
  const busy = sortable.busy()
    || !!document.querySelector('.list__rename')
    || !!document.querySelector('.pl-menu.open');
  if (busy){ clearTimeout(later); later = setTimeout(loadPlaylists, 1000); }
  return busy;
}
export async function loadPlaylists(){
  const wrap = $("playlists");
  if (uiBusy()) return;
  try { await Promise.all([fetchPlaylists(), ambientReady()]); }
  catch(e){
    // Report only on the first load; afterwards the last state stays.
    if (e.aborted) return;
    if (!wrap.querySelector(".list")) showLoadError(wrap, "playlists", T.load.playlists, loadPlaylists);
    return false;
  }
  paintSourceName();
  renderPlaylists(true);
}

/* Repeat/shuffle in the menu: replaces the two buttons in the head on the phone. */
function modeItemHtml(mode, id, on){
  const loop = mode === "loop";
  return '<button type="button" class="pl-menu__item only-phone" role="menuitemcheckbox" aria-checked="'+on+'" data-pl-mode="'+mode+'" data-pl="'+esc(id)+'">'+
    '<span class="pl-menu__ic">'+(loop?LOOP_SVG:SHUF_SVG)+'</span><span>'+modeText(loop, on)+'</span></button>';
}

/* Builds the playlist cards from the cache (state.playlists/state.amb/state.np). Unchanged HTML is
   not set again (no flicker; focus and scroll position stay). */
export function renderPlaylists(withTracks){
  if (uiBusy()) return;   // also after an await: a drag may have started meanwhile
  const wrap = $("playlists");
  const pls = state.playlists;
  // "Local ambient" exists only with a music file of one's own (ambient.mp3).
  const localCurrent = state.amb.source === "local";
  // `np.source` is what is really playing: without a music file it stays empty, even when not paused.
  const localPlaying = localCurrent && state.np.source === "local" && !state.np.paused;
  let html = state.amb.local === false ? "" :
    '<div class="list collapsed'+(localPlaying?' list--playing':'')+'" data-pl="local">'+
      '<div class="list__head">'+
        listIcon(LI.music)+
        '<span class="list__name">'+esc(T.localAmbient)+'</span>'+
        '<span class="list__badge">'+esc(T.builtIn)+'</span>'+
        (localPlaying ? EQ_HTML : '')+
        '<div class="list__actions">'+
          (localPlaying
            ? '<button type="button" class="btn btn--icon pl-play" data-pl-pause="local" title="'+T.pause+'" aria-label="'+T.pause+'">'+SVG_PAUSE+'</button>'
            : '<button type="button" class="btn btn--icon pl-play" data-'+(localCurrent?'pl-resume':'play-src')+'="local" title="'+T.play+'" aria-label="'+T.play+'">'+SVG_PLAY+'</button>')+
          '<button type="button" class="btn btn--icon pl-dots--off" disabled aria-hidden="true" title="'+esc(T.builtIn)+'">'+DOTS_SVG+'</button>'+
        '</div>'+
      '</div>'+
    '</div>';

  // Favorites: built-in list of all starred songs (fixed below "Local ambient").
  {
    const n = state.favCount || 0;
    const cur = state.amb.source === FAV_ID;
    const playing = cur && !(state.np && state.np.paused);
    const open = n >= 1 && openTracks.has(FAV_ID);
    const headAttr = n >= 1 ? ' list__head--clickable" data-tracks="'+FAV_ID+'" title="'+(open?T.collapseSongs:T.expandSongs)+'"' : '"';
    const nameAttr = n >= 1 ? ' role="button" tabindex="0" data-tog aria-expanded="'+open+'"' : '';
    html +=
      '<div class="list'+(open?'':' collapsed')+(playing?' list--playing':'')+'" data-pl="'+FAV_ID+'">'+
        '<div class="list__head'+headAttr+'>'+
          listIcon(LI.star)+
          '<span class="list__name"'+nameAttr+'>'+esc(T.favorites)+'</span>'+
          '<span class="list__badge" title="'+esc(T.songs(n))+'">'+n+'</span>'+
          (playing ? EQ_HTML : '')+
          '<div class="list__actions">'+
            (playing
              ? '<button type="button" class="btn btn--icon pl-play" data-pl-pause="'+FAV_ID+'" title="'+T.pause+'" aria-label="'+T.pause+'">'+SVG_PAUSE+'</button>'
              : (n >= 1
                ? '<button type="button" class="btn btn--icon pl-play" data-'+(cur?'pl-resume':'play-src')+'="'+FAV_ID+'" title="'+T.play+'" aria-label="'+T.play+'">'+SVG_PLAY+'</button>'
                : ''))+
            '<button type="button" class="btn btn--icon pl-dots--off" disabled aria-hidden="true" title="'+esc(T.builtIn)+'">'+DOTS_SVG+'</button>'+
          '</div>'+
        '</div>'+
        '<div class="tracks" id="trk-'+FAV_ID+'" data-list="'+FAV_ID+'"'+(open?'':' hidden')+'></div>'+
      '</div>';
  }

  for (const p of pls) {
    const isCurrent = state.amb.source === p.id;
    const playing = isCurrent && !(state.np && state.np.paused);
    // Saved setting of the playlist (never set, or an older backend = on).
    const loopOn = p.loop !== false;
    const shufOn = p.shuffle !== false;
    const count = (p.track_count != null ? p.track_count : 0);
    const readyCount = (p.ready_count != null ? p.ready_count : count);
    const caching = Math.max(0, count - readyCount);
    // Expandable as soon as the list has at least one song (click on the head).
    const expandable = count >= 1;
    const open = expandable && openTracks.has(p.id);
    let stateHtml = "";
    if (p.status === "syncing" && !isOff("youtube")) stateHtml = '<span class="list__state syncing">'+esc(T.downloading)+'</span>';
    else if (p.status === "error") stateHtml = '<span class="list__state error">'+esc(T.errorState)+'</span>';
    // The clickable head can be operated by keyboard (role/tabindex/aria-expanded).
    const headAttr = expandable
      ? ' list__head--clickable" data-tracks="'+esc(p.id)+'" title="'+(open?T.collapseSongs:T.expandSongs)+'"'
      : '"';
    // Only the name is the keyboard and screen reader control: the head contains other buttons and
    // must not have the role "button" itself (nesting is invalid).
    const nameAttr = expandable ? ' role="button" tabindex="0" data-tog aria-expanded="'+open+'"' : '';
    html +=
      '<div class="list'+(open?'':' collapsed')+(playing?' list--playing':'')+'" data-pl="'+esc(p.id)+'">'+
        '<div class="list__head'+headAttr+'>'+
          '<span class="list__grip" role="button" tabindex="0" title="'+esc(T.dragToSort)+'" aria-label="'+esc(T.dragToSort)+'">'+GRIP_SVG+'</span>'+
          listIcon(LI.playlist)+
          '<span class="list__name"'+nameAttr+'>'+esc(p.name)+'</span>'+
          '<span class="list__badge" title="'+esc(T.songs(count)+(caching>0&&!isOff("youtube")?' · '+T.caching(caching):''))+'">'+count+'</span>'+
          (playing ? EQ_HTML : '')+
          '<div class="list__actions">'+
            stateHtml+
            // Repeat and shuffle per playlist, only with more than 2 songs (pointless with 1–2).
            (count > 2
              ? '<button type="button" class="btn btn--icon pl-mode'+(loopOn?' on':'')+'" data-pl-mode="loop" data-pl="'+esc(p.id)+'" aria-pressed="'+loopOn+'" title="'+esc(modeText(true, loopOn))+'" aria-label="'+T.repeat+'">'+LOOP_SVG+'</button>'+
                '<button type="button" class="btn btn--icon pl-mode'+(shufOn?' on':'')+'" data-pl-mode="shuffle" data-pl="'+esc(p.id)+'" aria-pressed="'+shufOn+'" title="'+esc(modeText(false, shufOn))+'" aria-label="'+T.shuffle+'">'+SHUF_SVG+'</button>'
              : '')+
            (playing
              ? '<button type="button" class="btn btn--icon pl-play" data-pl-pause="'+esc(p.id)+'" title="'+T.pause+'" aria-label="'+T.pause+'">'+SVG_PAUSE+'</button>'
              : '<button type="button" class="btn btn--icon pl-play" data-'+(isCurrent?'pl-resume':'play-src')+'="'+esc(p.id)+'" title="'+T.play+'" aria-label="'+T.play+'">'+SVG_PLAY+'</button>')+
            '<div class="pl-menu">'+
              '<button type="button" class="btn btn--icon pl-menu__btn" data-menu="'+esc(p.id)+'" title="'+T.more+'" aria-label="'+T.more+'" aria-haspopup="true" aria-expanded="false">'+DOTS_SVG+'</button>'+
              '<div class="pl-menu__pop" role="menu">'+
                (count > 2 ? modeItemHtml("shuffle", p.id, shufOn) + modeItemHtml("loop", p.id, loopOn) : '')+
                menuItemHtml(EDIT_SVG, T.rename, 'data-rename="'+esc(p.id)+'"')+
                menuItemHtml(DEL_SVG, T.del, 'data-delmodal="'+esc(p.id)+'"', "pl-danger")+
              '</div>'+
            '</div>'+
          '</div>'+
        '</div>'+
        '<div class="tracks" id="trk-'+esc(p.id)+'" data-list="'+esc(p.id)+'"'+(open?'':' hidden')+'></div>'+
      '</div>';
  }
  if (wrap._html !== html){
    // Keep open song lists across the rebuild: move the existing rows (including loaded images) to
    // the new card.
    const keep = {};
    for (const id of openTracks){
      const b = document.getElementById("trk-"+id);
      if (b) keep[id] = { nodes: [...b.childNodes], html: b._html };
    }
    keepFocus(wrap, () => {
      wrap.innerHTML = html;
      wrap._html = html;
      for (const id in keep){
        const b = document.getElementById("trk-"+id);
        if (!b) continue;
        b.append(...keep[id].nodes);
        b._html = keep[id].html;
        limitList(b);
        // The new box has no sort listeners: without this attach nothing could be dragged after a
        // rebuild with withTracks=false (play/pause, poll).
        if (id !== FAV_ID) attachTrackSort(b, id);
      }
    });
  }
  attachPlaylistSort(wrap);
  // Refresh open song lists only when a reload is wanted (poll, push, opening), not for purely local
  // redraws (play/pause marker); saves requests.
  if (withTracks !== false) for (const id of openTracks) renderTracks(id);
}

/* Playlist cards and track rows share the same sortable() logic. "Local ambient" has no active
   handle and stays at the top. */
function attachPlaylistSort(wrap){
  sortable.attach(wrap, {
    itemSel: '.list[data-pl]:not([data-pl="local"]):not([data-pl="favorites"])',
    handleSel: '.list__grip',
    idOf: el => el.dataset.pl,
    commit: async order => (await api.mutate(T.what.reorder, "POST", "/api/v1/playlists/reorder", {order})).ok,
    reload: () => loadPlaylists(),
  });
}

/* Inline rename: the name becomes an input; Enter or a click elsewhere saves, Escape cancels. */
export function startRename(id){
  closeMenus();
  const card = [...document.querySelectorAll('.list[data-pl]')].find(c => c.dataset.pl === id);
  if (!card) return;
  const nameEl = card.querySelector('.list__name');
  if (!nameEl || card.querySelector('.list__rename')) return;
  const cur = (state.playlists.find(p => p.id === id) || {}).name || nameEl.textContent;
  const input = document.createElement('input');
  input.type = 'text'; input.className = 'list__rename'; input.value = cur;
  input.setAttribute('aria-label', T.renameAria);
  nameEl.replaceWith(input);
  input.focus(); input.select();
  let done = false;
  const commit = async (save) => {
    if (done) return; done = true;
    const val = input.value.trim();
    // Put the name back in place: without a change the HTML equals the last state and nothing would
    // rebuild the card.
    input.replaceWith(nameEl);
    if (save && val && val !== cur){
      // Optimistic: new name at once in cache and UI, reverted with a notice on error.
      const p = state.playlists.find(x => x.id === id);
      if (p) p.name = val;
      nameEl.textContent = val;
      const r = await api.mutate(T.what.rename, 'POST', '/api/v1/playlists/' + encodeURIComponent(id) + '/rename', {name: val});
      if (!r.ok){ if (p) p.name = cur; nameEl.textContent = cur; renderPlaylists(false); }
    }
    loadPlaylists();
  };
  input.addEventListener('keydown', e => {
    if (e.key === 'Enter'){ e.preventDefault(); commit(true); }
    else if (e.key === 'Escape'){ e.preventDefault(); commit(false); }
  });
  input.addEventListener('blur', () => commit(true));
  input.addEventListener('click', e => e.stopPropagation());
}

/* Delete confirmation (instead of the browser's confirm). */
export function openDeleteModal(id){
  const name = (state.playlists.find(p => p.id === id) || {}).name || T.thisPlaylist;
  openModal({
    title: T.deleteTitle,
    text: T.deleteText(name),
    okLabel: T.del, danger: true,
    onOk: async () => {
      try { await api.del('/api/v1/playlists/' + encodeURIComponent(id)); }
      catch(e){ return e.message; }   // show the error in the dialog, which stays open
      openTracks.delete(id);
      // The deleted list may have been the current source -> reload everything affected.
      await loadAmbient(); syncToggles();
      lists.reload(); loadNowPlaying();
      return null;
    }
  });
}

/* Create a playlist (+ in the section heading). */
function openCreateModal(){
  openModal({
    title: T.createTitle,
    field: { label: T.nameLabel, placeholder: T.namePlaceholder },
    okLabel: T.create,
    onOk: async (name) => {
      try { await api.post('/api/v1/playlists', {name, url:''}); }
      catch(e){ return T.errPrefix(e.message); }
      loadPlaylists(); return null;
    }
  });
}

/** Wires up the "+" button (create a playlist). */
export function initPlaylists(){
  if ($("pl_add")) $("pl_add").addEventListener("click", openCreateModal);
}
