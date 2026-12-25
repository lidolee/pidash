/* pages/devices.js – Devices: a tab for each kind the household has (lamps, plugs, sensors, remotes,
   desk, displays). Adding and removing: Settings → Devices (devices.js). */
import { T } from "../i18n.js";
import { $ } from "../dom.js";
import { every } from "../tick.js";
import { connectLists } from "../lists.js";
import { pageVisible, revealAfter, toHash } from "../nav.js";
import { has } from "../devices-state.js";
import { isOff } from "../plugins.js";
import { createTabs, tabInAddress } from "../tabs.js";
import { initLamps, lampKinds, loadLamps, showLamps } from "../lamps.js";
import { initDesk, loadDesk } from "../desk.js";
import { initDisplays, loadDisplays } from "../displays.js";

const here = () => pageVisible("/devices");

/* Tabs with a section of their own; all others are kinds of lamps and share #lamps-box. */
const OWN = { desk: "desk-box", displays: "displays-box" };
let tabs;

function deviceTabs(){
  // A hub that has not answered yet, or does not: its message needs a tab as well.
  const kinds = lampKinds(), lamps = kinds.length ? kinds : [{ id: "lights", label: T.dev.lights }];
  return [
    ...(has("lights") ? lamps.map(k => ({ ...k, panel: "lamps-box" })) : []),
    ...Object.keys(OWN).filter(has).map(id => ({ id, label: T.app[id], panel: OWN[id] })),
  ];
}

const load = {
  lamps: () => loadLamps().then(r => { tabs.set(deviceTabs()); return r; }),
  desk: () => loadDesk(),
  displays: () => loadDisplays(),
};
const showing = part => here() && has(part) && (OWN[tabs.current()] ? tabs.current() : "lights") === part;

export function init(){
  tabs = createTabs($("device-tabs"), {
    onShow: id => { if (!OWN[id]) showLamps(id); },
    onPick: id => load[OWN[id] ? id : "lamps"](),
  });
  initLamps();
  if (!isOff("desk")) initDesk();
  if (!isOff("displays")) initDisplays();
  connectLists({ devices: () => { if (here()) show(); } });
  // On/off, motion, door, watts; loadDisplays throttles the monitors (TCP) itself.
  every(5000, load.lamps, () => showing("lights"));
  every(5000, () => loadDisplays(true), () => showing("displays"));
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
  tabs.set(deviceTabs(), tabInAddress());
  const loaded = Promise.all([has("lights") ? load.lamps() : null, has("desk") ? load.desk() : null, has("displays") ? load.displays() : null]);
  // The kinds of lamps are known only now. A tab chosen meanwhile is in the address.
  loaded.then(() => tabs.set(deviceTabs(), tabInAddress()), () => {});
  revealAfter("lamps-box", loaded, "desk-box", "displays-box");
  toHash(loaded);
}
