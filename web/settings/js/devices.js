/* devices.js – Settings → Devices: what is set up, adding, removing. The dialog for adding is only
   loaded by the click (add-device.js). */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { onClick } from "./clicks.js";
import { LI } from "./icons.js";
import { setListHtml } from "./limit.js";
import { openModal } from "./modal.js";
import { has, loadDevices } from "./devices-state.js";
import { connectLists } from "./lists.js";
import { ADDABLE, isOff } from "./plugins.js";

const ICONS = { ikea: LI.home, hue: LI.home, sunrise: LI.tv, desk: LI.desk };

function renderDevices(){
  if (document.documentElement.dataset.has == null) return;   // first visit, not known yet
  const rows = Object.keys(ICONS).filter(has).map(id => '<div class="trk trk--static" data-row="'+id+'"><span class="list__icon">'+ICONS[id]+'</span>'+
    '<div class="trk__body"><span class="trk__title">'+esc(T.add.names[id])+'</span><span class="trk__meta">'+esc(T.add.about[id])+'</span></div>'+
    '<button type="button" class="btn btn--sm" data-remove-device="'+id+'" aria-label="'+esc(T.removeName(T.add.names[id]))+'">'+esc(T.remove)+'</button></div>').join("");
  // Displays are removed one by one, where they are controlled.
  const displays = !has("displays") ? "" : '<div class="trk trk--static" data-row="displays"><span class="list__icon">'+LI.tv+'</span>'+
    '<div class="trk__body"><span class="trk__title">'+esc(T.disp.group)+'</span><span class="trk__meta">'+esc(T.add.about.display)+'</span></div>'+
    '<a class="btn btn--sm" href="/devices#displays-box">'+esc(T.app.devices)+'</a></div>';
  // Without a plugin that offers a device the dialog would be empty.
  const add = cls => ADDABLE.length ? '<button type="button" class="btn '+cls+'" data-add-device>'+esc(T.add.open)+'</button>' : "";
  const whenever = !ADDABLE.length ? "" : " "+(isOff("displays") ? T.add.wheneverLamps : T.add.whenever);
  const any = rows + displays;
  setListHtml($("devices"), any
    ? '<h2 class="st-section__title">'+esc(T.add.yours)+'<span class="st-section__action">'+add("btn--sm")+'</span></h2><div class="list">'+any+'</div>'
    : '<div class="list"><div class="pd-empty"><div class="pd-empty__icon">'+LI.home+'</div><h2 class="pd-empty__title">'+esc(T.add.emptyTitle)+'</h2>'+
      '<p class="pd-empty__text">'+esc((isOff("prayer") ? T.add.withoutPlain : T.add.without)+whenever)+'</p>'+add("btn--primary")+'</div></div>');
}

const askRemove = id => openModal({
  title: T.removeAsk(T.add.names[id]), text: T.add.removeText[id], okLabel: T.remove, danger: true,
  onOk: async () => {
    try { await api.del("/api/v1/devices/" + id + "?actor=manual"); } catch(e){ return e.message; }
    await loadDevices();
    return null;
  },
});

export const show = renderDevices;
export function init(){
  connectLists({ devices: renderDevices });
  onClick(e => {
    const b = e.target.closest("[data-remove-device]");
    if (b) askRemove(b.dataset.removeDevice);
    else if (e.target.closest("[data-add-device]"))
      import("./add-device.js").then(m => m.addDevice()).catch(() => dispatchEvent(new Event("pidash:stale")));
    else return false;
    return true;
  });
}
