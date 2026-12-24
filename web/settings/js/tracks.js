/* tracks.js – song rows of a playlist: rendering without flicker, playing on click, favorite star,
   pointer sorting and playing marker (equalizer). */
import { T, said } from "./i18n.js";
import { esc, ytSel } from "./dom.js";
import { fmtDur, ytThumb } from "./format.js";
import { api } from "./api.js";
import { sortable } from "./sortable.js";
import { state, FAV_ID } from "./state.js";
import { GRIP_SVG, OPEN_NEW_SVG, STAR_SVG, STAR_OUTLINE_SVG, DEL_SVG, EQ_HTML } from "./icons.js";
import { DUR_CACHE, PENDING_T, PENDING_D, wantsTitle, displayTitle, fetchTitle, fetchDuration, ytPage } from "./titles.js";
import { lists } from "./lists.js";
import { playTrack } from "./player.js";
import { loadView, retryButton } from "./downloads.js";
import { songMenuHtml, menuItemHtml } from "./queue.js";
import { expandList, setListHtml } from "./limit.js";
import { showLoadError } from "./load-error.js";
import { isOff } from "./plugins.js";

/* On the phone, star, YouTube link and Remove are in the menu of the row instead of beside it; on
   the large screen they are icons. */
function favItemHtml(yt, fav){
  return menuItemHtml(fav ? STAR_SVG : STAR_OUTLINE_SVG, fav ? T.favRemove : T.favAdd, 'data-favitem="'+esc(yt)+'"', "only-phone");
}
function phoneItemsHtml(yt, pl, fav){
  const page = ytPage(yt);
  return favItemHtml(yt, fav)+
    (page ? '<a class="pl-menu__item only-phone" role="menuitem" href="'+esc(page)+'" target="_blank" rel="noopener noreferrer"><span class="pl-menu__ic">'+OPEN_NEW_SVG+'</span>'+esc(T.openYoutube)+'</a>' : "")+
    menuItemHtml(DEL_SVG, T.removeFromPlaylist, 'data-trkdel="'+esc(yt)+'" data-pl="'+esc(pl)+'"', "pl-danger only-phone");
}

export async function renderTracks(plId){
  const box = document.getElementById("trk-"+plId);
  if (!box) return;
  if (plId === FAV_ID) return renderFavorites(box);
  let tracks;
  try {
    tracks = await api.getLatest("tracks:"+plId, "/api/v1/playlists/"+encodeURIComponent(plId)+"/tracks");
  } catch(e){
    if (e.aborted) return;
    if (!box.isConnected || sortable.busy()) return;
    // A load or network error is not the same as "no songs" -> its own state; rows already loaded
    // stay.
    if (!box.querySelector(".trk")) showLoadError(box, "trk-"+plId, T.load.songs, () => renderTracks(plId));
    return;
  }
  // While waiting, the card may have been rebuilt or a drag may have started.
  if (!box.isConnected || sortable.busy()) return;
  if (!Array.isArray(tracks) || !tracks.length){
    setListHtml(box, '<div class="tracks__empty">'+esc(isOff("youtube") ? T.songsEmptyPlain : T.songsEmpty)+'</div>');
    return;
  }
  // Render in returned order — new (extension) tracks are appended at the bottom.
  const html = tracks.map(t => {
    const yt = t.yt_id || "", page = ytPage(yt);
    const title = displayTitle(yt, t.title);
    const fav = t.favorite === true;
    const secs = DUR_CACHE.has(yt) ? DUR_CACHE.get(yt) : ((t.duration != null && t.duration !== "") ? t.duration : null);
    const dur = secs != null ? fmtDur(secs) : "";
    const durBadge = dur ? '<span class="dur">'+esc(dur)+'</span>' : "";
    const turl = ytThumb(t);
    const thumbImg = turl ? '<img src="'+esc(turl)+'" alt="" loading="lazy" referrerpolicy="no-referrer" draggable="false" onerror="this.remove()">' : "";
    const caching = !t.file;                        // no file yet: waiting, downloading, converting or failed
    const dlErr = said(t, "dl_error");
    const view = caching ? loadView(yt, dlErr) : null;
    // The grip is the pointer handle: focusable for the arrow keys, touch-action:none so that the
    // browser does not scroll on the touchscreen instead of dragging.
    // The row plays on click (document handler); the role "button" is only on the title, because
    // nested interactive elements under role=button would be invalid. Grip, star, YouTube link and ×
    // keep their own action. The title is deliberately not a link.
    return '<div class="trk'+(caching?' '+view.cls:'')+'" data-yt="'+esc(yt)+'" data-pl="'+esc(plId)+'"'+(dlErr?' data-dlerr="'+esc(dlErr)+'"':'')+'>'+
      '<span class="trk__grip" role="button" tabindex="0" title="'+esc(T.dragTrack)+'" aria-label="'+esc(T.dragTrack)+'">'+GRIP_SVG+'</span>'+
      '<div class="trk__thumb">'+thumbImg+durBadge+'</div>'+
      '<div class="trk__body">'+
        '<div class="trk__line"><span class="trk__title" role="button" tabindex="0" aria-label="'+esc(T.playTrack(title))+'">'+esc(title)+'</span></div>'+
        // Downloaded is the normal case and is not mentioned; only downloading and errors.
        (caching ? '<span class="trk__meta">'+esc(view.meta)+'</span>'+view.bar : '')+
      '</div>'+
      (page ? '<a class="trk__yt" href="'+esc(page)+'" target="_blank" rel="noopener noreferrer" aria-label="'+esc(T.openYoutube)+'" title="'+esc(T.openYoutube)+'" draggable="false">'+OPEN_NEW_SVG+'</a>' : "")+
      '<button class="trk__fav" type="button" data-trkfav="'+esc(yt)+'" aria-pressed="'+(fav?'true':'false')+'" title="'+esc(fav?T.favRemove:T.favAdd)+'" aria-label="'+esc(fav?T.favRemove:T.favAdd)+'">'+(fav?STAR_SVG:STAR_OUTLINE_SVG)+'</button>'+
      songMenuHtml(yt, title, { queue: !caching, phone: phoneItemsHtml(yt, plId, fav) })+
      (caching && view.retry ? retryButton(yt, plId) : '')+
      '<button class="trk__x" type="button" data-trkdel="'+esc(yt)+'" data-pl="'+esc(plId)+'" title="'+esc(T.removeSong)+'" aria-label="'+esc(T.removeSong)+'">×</button>'+
    '</div>';
  }).join("");
  setListHtml(box, html);
  markPlayingTracks();
  attachTrackSort(box, plId);
  // Fill in real titles + durations asynchronously, then patch the exact rows.
  for (const t of tracks){
    const yt = t.yt_id || "";
    if (!yt) continue;
    if (wantsTitle(yt, t.title)){
      PENDING_T.add(yt);
      fetchTitle(yt).then(title => {
        if (title){ const el = box.querySelector('.trk[data-yt="'+ytSel(yt)+'"] .trk__title'); if (el) el.textContent = title; }
        else { box._html = null; renderTracks(plId); }   // failure: show the ID instead of "Loading…"
      }).finally(() => PENDING_T.delete(yt));
    }
    if (!DUR_CACHE.has(yt) && (t.duration == null || t.duration === "") && t.file && !PENDING_D.has(yt)){
      PENDING_D.add(yt);
      fetchDuration(plId, t.file, yt).then(d => {
        if (d){ const txt = fmtDur(d);
          const row = box.querySelector('.trk[data-yt="'+ytSel(yt)+'"]');
          const thumb = row && row.querySelector('.trk__thumb');
          if (thumb && !thumb.querySelector('.dur')){ const b = document.createElement('span'); b.className = 'dur'; b.textContent = txt; thumb.appendChild(b); }
        }
      }).finally(() => PENDING_D.delete(yt));
    }
  }
}

/* Sets trk--playing (and the equalizer) by class change only, without a rebuild: scroll position and
   a drag in progress stay untouched. Playing = the player's yt_id matches and the current source is
   exactly this playlist. */
function playingTrackKey(){
  const id = state.np && typeof state.np.yt_id === "string" ? state.np.yt_id.trim() : "";
  // state.np.source is current at the SSE event; state.amb lags behind until the next loadAmbient.
  const src = (state.np && state.np.source) || (state.amb && state.amb.source);
  return (id && src) ? { pl: String(src), yt: id } : null;
}
export function markPlayingTracks(){
  const key = playingTrackKey();
  for (const row of document.querySelectorAll(".tracks .trk[data-yt]")){
    const on = !!key && row.getAttribute("data-pl") === key.pl && row.getAttribute("data-yt") === key.yt;
    row.classList.toggle("trk--playing", on);
    const line = row.querySelector(".trk__line");
    if (!line) continue;
    const eq = line.querySelector(".pl-eq");
    const wantEq = on && !(state.np && state.np.paused);
    if (wantEq && !eq) line.insertAdjacentHTML("beforeend", EQ_HTML);
    else if (!wantEq && eq) eq.remove();
  }
}
/* Star: toggle optimistically, revert on error (toast from api.mutate). */
function paintFav(btn, fav){
  btn.setAttribute("aria-pressed", fav ? "true" : "false");
  const label = fav ? T.favRemove : T.favAdd;
  btn.title = label; btn.setAttribute("aria-label", label);
  btn.innerHTML = fav ? STAR_SVG : STAR_OUTLINE_SVG;
  const item = btn.closest(".trk").querySelector("[data-favitem]");
  if (item) item.outerHTML = favItemHtml(item.getAttribute("data-favitem"), fav);
}
export async function toggleFavorite(btn){
  if (btn._busy) return;
  const row = btn.closest(".trk[data-yt]");
  if (!row) return;
  // Favorites list: the star belongs to the playlist of origin (data-favpl).
  const pl = row.getAttribute("data-favpl") || row.getAttribute("data-pl"), yt = row.getAttribute("data-yt");
  const prev = btn.getAttribute("aria-pressed") === "true", want = !prev;
  btn._busy = true; paintFav(btn, want);
  const r = await api.mutate(T.what.favorite, "POST",
    "/api/v1/playlists/"+encodeURIComponent(pl)+"/tracks/"+encodeURIComponent(yt)+"/favorite", {favorite: want});
  btn._busy = false;
  if (!r.ok){ paintFav(btn, prev); return; }
  if (row.getAttribute("data-favpl")) lists.reload();   // removed from the favorites list
  // box._html stays: the next render delivers the server value; if it changes, the HTML comparison
  // rebuilds. This way the star keeps the focus.
}

/** Keyboard: Enter or Space on the focused title plays the song. */
export function initTracks(){
  // Only on the title, not on grip, star, link or ×.
  document.addEventListener("keydown", e => {
    if (e.key !== "Enter" && e.key !== " ") return;
    const t = e.target;
    if (!t || !t.classList || !t.classList.contains("trk__title")) return;
    const row = t.closest(".tracks .trk[data-yt]");
    if (!row) return;
    e.preventDefault();
    playTrack(row);
  });
}

export function attachTrackSort(box, plId){
  sortable.attach(box, {
    itemSel: '.trk[data-yt]',
    handleSel: '.trk__grip',
    idOf: el => el.getAttribute('data-yt'),
    commit: async order => (await api.mutate(T.what.reorderTracks, 'POST',
      '/api/v1/playlists/'+encodeURIComponent(plId)+'/order', {order})).ok,
    // Moving beyond the tenth row: show the whole list first.
    reveal: next => { if (!next || next.classList.contains("is-over")) expandList(box); },
    reload: () => { box._html = null; return renderTracks(plId); },
  });
}

/* Favorites list (source "favorites"): the same rows, without sorting or deleting.
   Data: GET /api/v1/favorites (each video once, downloaded ones only). */
async function renderFavorites(box){
  let list;
  try { list = await api.getLatest("favorites-list", "/api/v1/favorites"); }
  catch(e){
    if (!e.aborted && box.isConnected && !box.querySelector(".trk")) showLoadError(box, "trk-"+FAV_ID, T.load.favorites, () => renderFavorites(box));
    return;
  }
  if (!box.isConnected) return;
  if (!Array.isArray(list) || !list.length){
    setListHtml(box, '<div class="tracks__empty">'+esc(T.favoritesEmpty)+'</div>');
    return;
  }
  const html = list.map(t => {
    const yt = t.yt_id || "";
    const title = displayTitle(yt, t.title);
    const secs = DUR_CACHE.has(yt) ? DUR_CACHE.get(yt) : (t.duration != null ? t.duration : null);
    const dur = secs != null ? fmtDur(secs) : "";
    const turl = ytThumb(t);
    const pname = ((state.playlists || []).find(p => p.id === t.playlist_id) || {}).name || t.playlist_id;
    return '<div class="trk" data-yt="'+esc(yt)+'" data-pl="'+FAV_ID+'" data-favpl="'+esc(t.playlist_id)+'">'+
      '<div class="trk__thumb">'+(turl?'<img src="'+esc(turl)+'" alt="" loading="lazy" referrerpolicy="no-referrer" draggable="false" onerror="this.remove()">':'')+(dur?'<span class="dur">'+esc(dur)+'</span>':'')+'</div>'+
      '<div class="trk__body">'+
        '<div class="trk__line"><span class="trk__title" role="button" tabindex="0" aria-label="'+esc(T.playTrack(title))+'">'+esc(title)+'</span></div>'+
        '<span class="trk__meta">'+esc(pname)+'</span>'+
      '</div>'+
      songMenuHtml(yt, title, { phone: favItemHtml(yt, true) })+
      '<button class="trk__fav" type="button" data-trkfav="'+esc(yt)+'" aria-pressed="true" title="'+esc(T.favRemove)+'" aria-label="'+esc(T.favRemove)+'">'+STAR_SVG+'</button>'+
    '</div>';
  }).join("");
  setListHtml(box, html);
  markPlayingTracks();
}
