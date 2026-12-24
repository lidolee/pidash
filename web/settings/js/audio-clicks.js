/* audio-clicks.js – clicks on playlist cards, song rows, radio, Live TV and search. The order of the
   branches is part of the behavior (buttons before the card head). */
import { T } from "./i18n.js";
import { ytSel } from "./dom.js";
import { api } from "./api.js";
import { modeText } from "./format.js";
import { openModal } from "./modal.js";
import { closeMenus } from "./menu.js";
import { state, openTracks } from "./state.js";
import { syncToggles, loadAmbient } from "./ambient.js";
import { onClick } from "./clicks.js";
import { renderRadio, toggleRadioFavorite } from "./radio.js";
import { renderTracks, toggleFavorite } from "./tracks.js";
import { renderPlaylists, loadPlaylists, startRename, openDeleteModal } from "./playlists.js";
import { toggleRecent } from "./recent.js";
import { handleSearchClick } from "./search.js";
import { handleLiveTvClick } from "./livetv.js";
import { handleSunriseClick } from "./sunrise.js";

const modesBusy = new Set();   // mode+playlist with a running command

/* Repeat and shuffle per playlist. For the list that is playing it takes effect in the player at
   once (the backend applies it globally), otherwise it is only stored for the list. Optimistic:
   switch button and cache immediately, revert on error. */
async function toggleMode(modeBtn){
  const id = modeBtn.getAttribute("data-pl");
  const mode = modeBtn.getAttribute("data-pl-mode");   // "loop" | "shuffle"
  if (modesBusy.has(mode+id)) return;
  modesBusy.add(mode+id);
  closeMenus();
  const p = state.playlists.find(x => x.id === id) || {};
  const prev = mode === "loop" ? p.loop !== false : p.shuffle !== false;
  const prevAmb = state.amb[mode];
  const apply = on => {
    p[mode] = on;
    // The button in the head and the entry in the menu (phone) show the same state.
    const text = modeText(mode === "loop", on);
    for (const b of document.querySelectorAll('[data-pl-mode="'+mode+'"][data-pl="'+ytSel(id)+'"]')){
      if (b.hasAttribute("aria-checked")){ b.setAttribute("aria-checked", String(on)); b.lastElementChild.textContent = text; }
      else { b.classList.toggle("on", on); b.setAttribute("aria-pressed", String(on)); b.title = text; }
    }
    if (state.amb.source === id){ state.amb[mode] = on; syncToggles(); }
  };
  api.cancel("ambient"); api.cancel("playlists");
  apply(!prev);
  const r = await api.mutate(T.what.modes, "POST", "/api/v1/playlists/"+encodeURIComponent(id)+"/modes", {[mode]: !prev});
  if (!r.ok){ apply(prev); if (state.amb.source === id) state.amb[mode] = prevAmb; syncToggles(); }
  modesBusy.delete(mode+id);
  if (r.ok && state.amb.source === id){ await loadAmbient(); syncToggles(); }
  loadPlaylists();
}

async function retryDownload(btn){
  const yt = btn.getAttribute("data-trkretry"), pl = btn.getAttribute("data-pl");
  btn.disabled = true;
  await api.mutate(T.what.retry, "POST",
    "/api/v1/playlists/"+encodeURIComponent(pl)+"/tracks/"+encodeURIComponent(yt)+"/retry");
  const box = document.getElementById("trk-"+pl);
  if (box) box._html = null;
  renderTracks(pl);
}

/** Clicks in the lists; `true` if the click belonged here. */
function handleListClick(e){
    // History and search (before the row click).
    if (e.target.closest("[data-recent-toggle]")){ toggleRecent(); return true; }
    if (handleSearchClick(e)) return true;
    const renameBtn = e.target.closest("[data-rename]");
    if (renameBtn){ startRename(renameBtn.getAttribute("data-rename")); return true; }
    const delmodalBtn = e.target.closest("[data-delmodal]");
    if (delmodalBtn){ openDeleteModal(delmodalBtn.getAttribute("data-delmodal")); return true; }
    const modeBtn = e.target.closest("[data-pl-mode]");
    if (modeBtn){ toggleMode(modeBtn); return true; }
    // Live TV card (play, stop, remove, expand and collapse).
    if (handleSunriseClick(e) || handleLiveTvClick(e)) return true;
    const trkdelBtn = e.target.closest("[data-trkdel]");
    if (trkdelBtn){
      const trkdel = trkdelBtn.getAttribute("data-trkdel");
      const pl = trkdelBtn.getAttribute("data-pl");
      // Delete only after confirmation (the × target is small and lies in the scroll zone).
      const row = trkdelBtn.closest(".trk");
      const tEl = row && row.querySelector(".trk__title");
      const name = (tEl && tEl.textContent.trim()) || T.removeTrackFallback;
      openModal({
        title: T.removeTrackTitle, text: T.removeTrackText(name),
        okLabel: T.remove, danger: true,
        onOk: async () => {
          try { await api.del("/api/v1/playlists/"+encodeURIComponent(pl)+"/tracks/"+encodeURIComponent(trkdel)); }
          catch(err){ return err.message; }
          const box = document.getElementById("trk-"+pl);
          if (box) box._html = null;
          renderTracks(pl); loadPlaylists();
          return null;
        }
      });
      return true;
    }
    const retryBtn = e.target.closest("[data-trkretry]");
    if (retryBtn){ retryDownload(retryBtn); return true; }
    const starBtn = e.target.closest("[data-radio-fav]");
    if (starBtn){ toggleRadioFavorite(starBtn.getAttribute("data-radio-fav")); return true; }
    // Menu of the row (phone): the star next to it stays the single source of the state.
    const favItem = e.target.closest("[data-favitem]");
    if (favItem){ closeMenus(); toggleFavorite(favItem.closest(".trk").querySelector("[data-trkfav]")); return true; }
    if (e.target.closest("a.pl-menu__item")){ closeMenus(); return true; }   // YouTube link in the menu
    const favBtn = e.target.closest("[data-trkfav]");
    if (favBtn){ toggleFavorite(favBtn); return true; }
    if (e.target.closest(".tracks .trk__yt")) return true;   // YouTube link: only the link, no playback
    if (e.target.closest(".tracks .trk[data-yt]")) return false;   // plays (player-clicks.js)
    // List head toggle last, so clicks on the action buttons are handled first.
    const togBtn = e.target.closest("[data-tracks]");
    if (togBtn){ const tog = togBtn.getAttribute("data-tracks");
      // Accordion: only one list open at a time. Clicking the open one closes it.
      if (openTracks.has(tog)) openTracks.clear();
      else { openTracks.clear(); openTracks.add(tog); }
      if (state.radioOpen){ state.radioOpen = false; renderRadio(); }
      renderPlaylists(true); return true; }
    // Radio card: same accordion, expanding it closes an open playlist.
    if (e.target.closest("[data-radio-toggle]")){
      state.radioOpen = !state.radioOpen;
      if (state.radioOpen && openTracks.size){ openTracks.clear(); renderPlaylists(false); }
      renderRadio(); return true; }
    return false;
}

/** Clicks and keyboard of the lists; menus, player and song rows work on every page. */
export function initAudioClicks(){
  onClick(handleListClick);
  // Expand and collapse with Enter or Space when the head itself has the focus (on an inner
  // button they trigger that button's own click).
  document.addEventListener("keydown", (e)=>{
    if (e.key !== "Enter" && e.key !== " ") return;
    const t = e.target;
    if (t && t.matches && t.matches("[data-tog]")){
      if (t.closest("[data-recent-toggle]")){ e.preventDefault(); toggleRecent(); return; }
      e.preventDefault();
      t.click();
    }
  });
}
