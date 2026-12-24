/* devices-state.js – which optional devices this household has (GET /api/v1/devices, src/setup.rs).
   What is missing is invisible: CSS shows `data-need="desk"` only once `<html data-has>` names the
   device. app.html sets the last known state before the first paint. */
import { api } from "./api.js";
import { every } from "./tick.js";
import { lists } from "./lists.js";
import { ADDABLE, isOff } from "./plugins.js";

const root = document.documentElement, off = root.dataset.off;
/* One entry per set of plugins that are off: right after switching, the last state would show their devices. */
const KEY = "pd-devices" + (off ? " " + off : "");
/* A state remembered by an older page may still name a device whose plugin is off now. */
if ((root.dataset.has || "").split(" ").some(id => id && isOff(id))) root.removeAttribute("data-has");

/** `ikea`, `hue`, `lights` (one of the two), `desk`, `displays`, `sunrise`; `devices` = there is
 *  something for the "Devices" page, `any` = anything is set up. */
export const has = what => (root.dataset.has || "").split(" ").includes(what);

function names(d){
  const lights = d.ikea || d.hue, devices = lights || d.desk || d.displays;
  return [...Object.keys(d).filter(k => d[k] === true), lights && "lights", devices && "devices", (devices || d.sunrise) && "any"]
    .filter(Boolean).sort().join(" ");
}

/** Nothing is set up and nothing can be added: the way to "Devices" would lead to an empty page. */
function showWay(){
  for (const a of document.querySelectorAll('a[href="/settings/devices"]')) a.style.display = ADDABLE.length || has("any") ? "" : "none";
}

/** Fetch the state again; without a response the last one stays. */
export async function loadDevices(){
  let d = null;
  try { d = await api.getLatest("devices-setup", "/api/v1/devices"); }
  catch(e){ if (e.aborted) return; }
  const now = d && typeof d === "object" ? names(d)
    : root.dataset.has || "";
  const changed = root.dataset.has !== now;
  root.dataset.has = now;
  try { if (d) localStorage.setItem(KEY, now); } catch(_e){ /* only applies to this session */ }
  showWay();
  if (changed) lists.devices();
}

export function initDevices(){
  showWay();
  loadDevices();
  every(60000, loadDevices);   // a desk reports by itself
}
