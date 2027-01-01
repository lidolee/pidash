/* pages/listen.js – player: the shared search, and a tab each for playlists, radio, Live TV, YouTube
   and what was played last. */
import { T } from "../i18n.js";
import { connectLists } from "../lists.js";
import { every } from "../tick.js";
import { pageVisible, revealAfter, toHash } from "../nav.js";
import { initPlaylists, loadPlaylists, renderPlaylists } from "../playlists.js";
import { markPlayingTracks } from "../tracks.js";
import { loadRadio, renderRadio } from "../radio.js";
import { loadLiveTv, renderLiveTv } from "../livetv.js";
import { initSunrise, onSunrise, loadChannels, channelsOpen } from "../sunrise.js";
import { initYoutube, loadYoutube, youtubeOpen } from "../youtube.js";
import { loadRecent } from "../recent.js";
import { loadDownloads, applyDownload } from "../downloads.js";
import { initAudioClicks } from "../audio-clicks.js";
import { initSearch, clearSearch, renderSearch, searching } from "../search.js";
import { isOff } from "../plugins.js";
import { has } from "../devices-state.js";
import { createTabs, tabInAddress } from "../tabs.js";

const here = () => pageVisible("/listen");
let tabs;

/** Without live TV only a Sunrise TV account brings pictures. */
const listenTabs = () => [
  { id: "playlists", label: T.app.playlists, panel: "lists" },
  { id: "radio", label: T.radio, panel: "radio-box" },
  ...(isOff("livetv") && !has("sunrise") ? [] : [{ id: "tv", label: T.liveTv, panel: "tv" }]),
  ...(isOff("youtube") ? [] : [{ id: "youtube", label: "YouTube", panel: "youtube-box" }]),
  { id: "recent", label: T.recent, panel: "recent-box" },
];

function load(){
  loadDownloads();
  return Promise.all([loadPlaylists(), loadRadio(), loadLiveTv()]);
}
export function init(){
  tabs = createTabs(document.getElementById("listen-tabs"));
  connectLists({
    paint: () => {
      if (!here()) return;
      renderPlaylists(false); renderRadio(); renderLiveTv(); markPlayingTracks(); renderSearch();
    },
    devices: () => { if (here()) tabs.set(listenTabs()); },   // a Sunrise TV account was added
    // The server writes "Recently played" within 2 s.
    track: () => setTimeout(() => { if (here()) loadRecent(); }, 2500),
    reload: () => { if (here()) load().then(renderSearch); },
    sunrise: () => { if (here()){ onSunrise(); renderSearch(); } },
    youtube: () => { if (here()) loadYoutube(); },
    // When a video is finished, its file and duration arrive with the next load of the list.
    download: p => { if (applyDownload(p) && here()) loadPlaylists(); },
  });
  initSunrise(); initYoutube();
  initPlaylists(); initAudioClicks(); initSearch();
  // What is on now. Costs only the Pi: it already has the program guide and downloads nothing for this.
  every(10000, async () => { await loadChannels(); renderSearch(); }, () => here() && (channelsOpen() || searching()));
  every(60000, loadRecent, here);   // "5 min ago"
  // Pause, position and the displays playing along: somebody else may hold the remote too.
  every(2000, loadYoutube, () => here() && youtubeOpen() && tabs.current() === "youtube");
}
export function show(){
  clearSearch(); onSunrise(); loadYoutube();
  tabs.set(listenTabs(), tabInAddress());
  const loaded = Promise.all([load(), loadRecent()]);
  revealAfter("lists", loaded, "radio", "tv", "recent");
  toHash(loaded);
}
