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
  // First visit, the devices are not known yet: the page stays hidden (settings.css) and show() runs
  // again with the answer. Revealing now would show the sections before their lists push them down.
  if (document.documentElement.dataset.has == null) return;
  // Bookmarked, but no device (yet): go where one is added.
  if (!has("devices")){
    globalThis.history.replaceState(null, "", "/settings/devices");
    dispatchEvent(new Event("popstate"));
    return;
  }
  // A device this household does not have loads nothing; `false` would say that its load failed.
  const loaded = Promise.all([has("lights") ? loadLamps() : null, has("desk") ? loadDesk() : null, has("displays") ? loadDisplays() : null]);
  revealAfter("lamps-box", loaded, "desk-box", "displays-box");
  toHash(loaded);
}
