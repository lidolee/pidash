/* pages/devices.js – Devices: lights and sensors, desk, displays. Adding and removing:
   Settings → Devices (devices.js). */
import { every } from "../tick.js";
import { connectLists } from "../lists.js";
import { pageVisible, revealAfter, toHash } from "../nav.js";
import { has } from "../devices-state.js";
import { isOff } from "../plugins.js";
import { initLamps, loadLamps } from "../lamps.js";
import { initDesk, loadDesk } from "../desk.js";
import { initDisplays, loadDisplays } from "../displays.js";

const here = () => pageVisible("/devices");

export function init(){
  initLamps();
  if (!isOff("desk")) initDesk();
  if (!isOff("displays")) initDisplays();
  connectLists({ devices: () => { if (here()) show(); } });
  // On/off, motion, door, watts; loadDisplays throttles the monitors (TCP) itself.
  every(5000, loadLamps, () => here() && has("lights"));
  every(5000, () => loadDisplays(true), () => here() && has("displays"));
}
export function show(){
  // Bookmarked, but no device (yet): go where one is added.
  const known = document.documentElement.dataset.has != null;   // otherwise show() runs again with the answer
  if (known && !has("devices")){
    globalThis.history.replaceState(null, "", "/settings/devices");
    dispatchEvent(new Event("popstate"));
    return;
  }
  const loaded = Promise.all([has("lights") && loadLamps(), has("desk") && loadDesk(), has("displays") && loadDisplays()]);
  revealAfter("lamps-box", loaded);
  if (known) toHash(loaded);
}
