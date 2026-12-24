/* pages/home.js – home page: next prayer, player, favorites, appointments, desk, lights, rooms. */
import { connectLists } from "../lists.js";
import { every } from "../tick.js";
import { pageVisible, revealAfter } from "../nav.js";
import { has } from "../devices-state.js";
import { isOff } from "../plugins.js";
import { initDesk, loadDesk } from "../desk.js";
import { initLamps, loadLamps } from "../lamps.js";
import { loadRooms } from "../rooms.js";
import { loadFavs, renderFavs, loadPrayer, paintPrayer, loadEvents } from "../home.js";

const here = () => pageVisible("/home");

function loadHouse(){
  if (has("desk")) loadDesk();
  if (has("lights")) loadLamps();
  if (has("ikea")) loadRooms();
}
export function init(){
  connectLists({
    paint: () => { if (here()) renderFavs(); },
    reload: () => { if (here()) loadFavs(); },
    sunrise: () => { if (here()) renderFavs(); },
    devices: () => { if (here()){ renderFavs(); loadHouse(); } },
  });
  if (!isOff("desk")) initDesk();
  initLamps();
  every(10000, loadLamps, () => here() && has("lights"));
  every(20000, paintPrayer, here);
  every(30000, loadRooms, () => here() && has("ikea"));
  every(60000, loadEvents, here);
}
export function show(){
  revealAfter("home-main", Promise.all([loadFavs(), loadEvents()])); loadPrayer(); loadHouse();
}
