/* player-clicks.js – clicks around the player: three-dot menus, queue, sleep timer, playback
   buttons and song rows, the same on every page. */
import { closeMenus, positionMenu } from "./menu.js";
import { playTrack, playSource, setPaused } from "./player.js";
import { handleMoreClick } from "./limit.js";
import { handleRetryClick } from "./load-error.js";
import { handleTvClick } from "./tv.js";
import { handleSunriseToggle } from "./sunrise-state.js";
import { addToQueue, removeFromQueue, setSleep } from "./queue.js";

/** Menus, "Show all", Retry, queue, sleep timer; `true` if the click belonged here. */
export function handlePlayerClick(e){
  // Three-dot menu: the button toggles its menu; a click outside closes open ones.
  const menuBtn = e.target.closest("[data-menu]");
  if (menuBtn){
    const menu = menuBtn.closest(".pl-menu");
    const willOpen = !menu.classList.contains("open");
    closeMenus();
    if (willOpen){ menu.classList.add("open"); menuBtn.setAttribute("aria-expanded","true"); positionMenu(menu, menuBtn); }
    return true;
  }
  if (!e.target.closest(".pl-menu__pop")) closeMenus();
  if (handleMoreClick(e) || handleRetryClick(e)) return true;
  const qadd = e.target.closest("[data-qadd]");
  if (qadd){ closeMenus(); addToQueue(qadd.getAttribute("data-qadd"), qadd.getAttribute("data-next") === "1", qadd.getAttribute("data-title")); return true; }
  const qdel = e.target.closest("[data-qdel]");
  if (qdel){ e.stopPropagation(); removeFromQueue(qdel.getAttribute("data-qdel"), qdel.getAttribute("data-yt")); return true; }
  const sl = e.target.closest("[data-sleep]");
  if (sl){ closeMenus(); setSleep(sl.getAttribute("data-sleep")); return true; }
  // Play/pause on a card or tile: playing now -> pause; the source but paused -> resume; otherwise
  // switch the source.
  if (e.target.closest("[data-pl-pause]")){ setPaused(true); return true; }
  if (e.target.closest("[data-pl-resume]")){ setPaused(false); return true; }
  if (handleTvClick(e) || handleSunriseToggle(e)) return true;
  const play = e.target.closest("[data-play-src]");
  if (play){ playSource(play.getAttribute("data-play-src")); return true; }
  return false;
}

/** Enter or Space on the title of a song row plays it, like a click on the row. */
export function handleRowKey(e){
  if (e.key !== "Enter" && e.key !== " ") return;
  const row = e.target.closest(".trk__title[role=button]")?.closest(".tracks .trk[data-yt]");
  if (!row) return;
  e.preventDefault();
  playTrack(row);
}

/** A click on a row (not on its grip) plays the song or station; `true` if it was one. */
export function handleRowClick(e){
  // Station row (radio, Live TV, Sunrise): like the play button; what is playing keeps playing.
  const station = e.target.closest(".radio-row,.ltv-row");
  if (station && !e.target.closest("button,.pl-menu")){
    const play = station.querySelector("[data-play-src],[data-pl-resume],[data-ltv-play],[data-sr-channel],[data-sr-event]");
    if (play) play.click();
    return true;
  }
  const row = e.target.closest(".tracks .trk[data-yt]");
  if (!row || e.target.closest(".trk__grip,.pl-menu__pop")) return false;
  playTrack(row);
  return true;
}
