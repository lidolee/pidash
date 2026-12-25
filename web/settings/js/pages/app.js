/* pages/app.js – the single entry point of all pages. Only this file starts what applies
   everywhere (navigation, player, volume, live connection, status). Each area loads the rest when it
   is first opened: its module exports init() (once) and show(address). */
import { T } from "../i18n.js";
import { $, esc } from "../dom.js";
import { initLang, saveLanguage } from "../lang.js";
import { initTheme, initMenu, initNav, currentPage } from "../nav.js";
import { onClick } from "../clicks.js";
import { handlePlayerClick, handleRowClick, handleRowKey } from "../player-clicks.js";
import { initPlayer } from "../player.js";
import { initVolume } from "../volume.js";
import { initQueue } from "../queue.js";
import { initProblems } from "../problems.js";
import { ambientReady, nameSource, syncToggles } from "../ambient.js";
import { startLive } from "../live.js";
import { initDevices } from "../devices-state.js";
import { initSunriseState } from "../sunrise-state.js";

const AREAS = {
  home: () => import("./home.js"),
  listen: () => import("./listen.js"),
  devices: () => import("./devices.js"),
  settings: () => import("./settings.js"),
};
const loaded = {};

async function show(path){
  const area = path.split("/")[1];
  try {
    loaded[area] = loaded[area] || AREAS[area]().then(m => { m.init(); return m; });
    const m = await loaded[area];
    if (currentPage() === path) m.show(path);
  } catch(e){
    console.error(e);
    delete loaded[area];
    stale();
  }
}
/** A lazily loaded module is missing: usually the page is from before an update and its files are
 *  gone. */
const stale = () => askReload(T.pageFailed);
/** PiDash was updated: reload at once in the background, otherwise ask. */
function updated(){
  if (document.hidden) location.reload();
  else askReload(T.updated);
}
function askReload(text){
  hint(esc(text) + ' <button type="button" class="btn btn--sm" data-reload>' + esc(T.reloadPage) + "</button>");
}
/** Notice above the page; a new one replaces the old one. */
function hint(html){
  let el = $("page-hint");
  if (!el){
    el = document.createElement("div");
    el.id = "page-hint"; el.className = "pd-hint"; el.setAttribute("role", "alert");
    $("layout").before(el);
  }
  el.innerHTML = html;
}

initTheme();
initLang(lang => saveLanguage("language", lang));
initMenu();
initPlayer();
initVolume();
initQueue();
initProblems();
onClick(handlePlayerClick);
onClick(e => { if (!e.target.closest("[data-reload]")) return false; location.reload(); return true; });
onClick(handleRowClick, true);
document.addEventListener("keydown", handleRowKey);
addEventListener("pidash:stale", stale);
addEventListener("pidash:updated", updated);
initNav(show);
ambientReady().then(() => { syncToggles(); nameSource(); });
startLive();
initSunriseState();
initDevices();
