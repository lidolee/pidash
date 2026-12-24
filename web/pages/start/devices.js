/* devices.js – setup wizard, "Your devices": every row opens the add dialog
   (settings/js/add-device.js) for that device. */
import { addDevice, CHOICES, deviceOf } from "../../settings/js/add-device.js";
import { $, esc } from "../../settings/js/dom.js";
import { has, loadDevices } from "../../settings/js/devices-state.js";
import { T } from "../../settings/js/i18n.js";
import { connectLists } from "../../settings/js/lists.js";
import { setDone } from "./flow.js";

const connected = id => has(deviceOf(id));
export const CHEVRON = '<svg class="start__chev" viewBox="0 0 24 24" aria-hidden="true"><path d="M8.59,16.58L13.17,12L8.59,7.41L10,6L16,12L10,18L8.59,16.58Z"/></svg>';

function draw(){
  $("device-list").innerHTML = CHOICES.map(([id, icon]) => '<button type="button" class="start__row" data-pick="'+id+'"'+(connected(id) && id !== "display" ? " disabled" : "")+'>'+
    '<span class="list__icon">'+icon+'</span><span class="start__what">'+esc(T.add.names[id])+'<small>'+esc(connected(id) ? T.add.connected : T.add.about[id])+'</small></span>'+CHEVRON+'</button>').join("");
  setDone("devices", [...CHOICES.map(([id]) => id), "desk"].some(connected));
}

export async function enter(){ await loadDevices(); draw(); }
export function init(){
  connectLists({ devices: draw });
  $("device-list").addEventListener("click", e => {
    const b = e.target.closest("[data-pick]");
    if (b) addDevice(b.dataset.pick);
  });
}
