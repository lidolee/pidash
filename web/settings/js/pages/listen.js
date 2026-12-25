/* pages/listen.js – player: the shared search, music, radio, Live TV. */
import { connectLists } from "../lists.js";
import { every } from "../tick.js";
import { pageVisible, revealAfter, toHash } from "../nav.js";
import { initPlaylists, loadPlaylists, renderPlaylists } from "../playlists.js";
import { initTracks, markPlayingTracks } from "../tracks.js";
import { loadRadio, renderRadio } from "../radio.js";
import { loadLiveTv, renderLiveTv } from "../livetv.js";
import { initSunrise, onSunrise, loadChannels, channelsOpen } from "../sunrise.js";
import { loadRecent } from "../recent.js";
import { loadDownloads, applyDownload } from "../downloads.js";
import { initAudioClicks } from "../audio-clicks.js";
import { initSearch, clearSearch, renderSearch, searching } from "../search.js";
import { isOff } from "../plugins.js";

const here = () => pageVisible("/listen");

function load(){
  loadDownloads();
  return Promise.all([loadPlaylists(), loadRadio(), loadLiveTv()]);
}
export function init(){
  connectLists({
    paint: () => {
      if (!here()) return;
      renderPlaylists(false); renderRadio(); renderLiveTv(); markPlayingTracks(); renderSearch();
    },
    // The server writes "Recently played" within 2 s.
    track: () => setTimeout(() => { if (here()) loadRecent(); }, 2500),
    reload: () => { if (here()) load().then(renderSearch); },
    sunrise: () => { if (here()){ onSunrise(); renderSearch(); } },
    // When a video is finished, its file and duration arrive with the next load of the list.
    download: p => { if (applyDownload(p) && here()) loadPlaylists(); },
  });
  // The section is for pictures. Without live TV only a Sunrise TV account brings one, and without
  // that it would be a title with nothing below (CSS hides what needs a missing device).
  if (isOff("livetv")) document.getElementById("tv").dataset.need = "sunrise";
  initSunrise();
  initPlaylists(); initTracks(); initAudioClicks(); initSearch();
  // What is on now. Costs only the Pi: it already has the program guide and downloads nothing for this.
  every(10000, async () => { await loadChannels(); renderSearch(); }, () => here() && (channelsOpen() || searching()));
  every(60000, loadRecent, here);   // "5 min ago"
}
export function show(){
  clearSearch(); onSunrise();
  const loaded = Promise.all([load(), loadRecent()]);
  revealAfter("lists", loaded, "radio", "tv", "recent");
  toHash(loaded);
}
