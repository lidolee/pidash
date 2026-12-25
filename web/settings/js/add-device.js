/* add-device.js – the "Add device" dialog, step by step: choose, search, press the button on the
   device, done. The lights service does the pairing; this only polls it
   (GET /api/v1/devices/pairing) and cancels it on close. */
import { T } from "./i18n.js";
import { esc } from "./dom.js";
import { api } from "./api.js";
import { LI } from "./icons.js";
import { openSteps, row, text, wait } from "./step-dialog.js";
import { displayEntry, has, loadDevices } from "./devices-state.js";
import { ADDABLE, isOff } from "./plugins.js";

const URL = "/api/v1/devices", PAIRING = URL + "/pairing", DISPLAYS = "/api/v1/displays";
const POLL_MS = 1000;
/** The key in the texts is for one display, the plugin and its state are for all of them. */
export const deviceOf = id => id === "display" ? "displays" : id;
export const CHOICES = [["ikea", LI.home], ["hue", LI.home], ["display", LI.tv], ["sunrise", LI.tv]].filter(([id]) => ADDABLE.includes(deviceOf(id)));

/** `only`: start with this device right away and close afterwards (setup wizard). */
export function addDevice(only){
  const t = T.add;
  let pairing = false;
  const stop = () => {
    if (pairing) api.del(PAIRING).catch(() => {});   // otherwise it ends by itself after 60 s
    pairing = false;
  };
  const { box, $, close, show, current, later, fail, run } = openSteps(stop);
  const cancel = [T.cancel, () => close()];
  const back = [t.back, () => { if (only) return close(); stop(); choose(); }];

  function choose(){
    show(t.open, '<div class="list add__list">'+CHOICES.map(([id, icon]) =>
      row('data-pick="'+id+'"'+(has(id) ? " disabled" : ""), icon, t.names[id], has(id) ? t.connected : t.about[id])).join("")+'</div>'+(isOff("desk") ? "" : text(t.deskNote)), [cancel]);
    for (const b of box.querySelectorAll("[data-pick]")) b.addEventListener("click", () => open(b.dataset.pick));
  }
  function open(id){ if (id === "sunrise") sunrise(); else if (id === "display") display(); else hub(id); }

  /* ---- Light hubs ---- */
  async function hub(id, address){
    const now = show(t.names[id], wait(address ? t.connecting(address) : t.searching[id]), [cancel]);
    try { await api.post(URL + "/" + id + "?actor=manual", { address }); }
    catch(e){ if (now()) hubFailed(id, "", address, e.message); return; }
    if (!now()){ if (!box.isConnected) api.del(PAIRING).catch(() => {}); return; }
    pairing = true;
    watch(id, "searching", address);
  }
  async function watch(id, shown, typed){
    const now = current();
    let p = null;
    try { p = await api.get(PAIRING); } catch(_e){ /* next attempt */ }
    if (!now()) return;
    if (p && p.state === "press"){
      if (shown !== "press"){
        show(t.press[id], '<ol class="steps"><li>'+t.pressSteps[id].map(esc).join("</li><li>")+'</li></ol>'+wait(t.waiting)+
          '<p class="st-hint" id="add-left"></p>', [cancel]);
        shown = "press";
      }
      if (p.left != null) $("#add-left").textContent = t.left(p.left);
    } else if (p && p.state !== "searching"){
      pairing = false;
      if (p.state === "done") done(t.doneTitle(t.names[id]), t.doneText[id], p.address && t.doneAddress(p.address));
      else hubFailed(id, p.error, typed);
      return;
    }
    later(() => watch(id, shown, typed), POLL_MS);
  }
  /** `typed`: the address entered by hand; it stays in its field to be corrected or used again. */
  function hubFailed(id, error, typed, message){
    const byHand = typed || error === "not_found" || error === "unreachable";
    show(t.failTitle, text(message || t.errors[error] || t.errors[id][error] || t.errors[id].refused)+(byHand ? addressField(t.addressHint[id], typed) : ""),
      [back, [t.again, () => { const a = $("#add-address")?.value.trim(); hub(id, a || undefined); }, "btn--primary"]]);
  }
  const addressField = (hint, typed = "") => '<label class="gh-field-label" for="add-address">'+esc(t.address)+'</label>'+
    '<input class="gh-input pl-modal__input" id="add-address" autocomplete="off" spellcheck="false" placeholder="192.168.1.20" value="'+esc(typed)+'" aria-describedby="add-address-hint">'+
    '<p class="st-hint" id="add-address-hint">'+esc(hint)+'</p>';

  /* ---- Sunrise TV ---- */
  function sunrise(){
    show(t.names.sunrise, text(t.sunriseText)+'<ol class="steps"><li>'+t.sunriseSteps.map(esc).join("</li><li>")+'</li></ol>', [back, [t.turnOn, async () => {
      if (await run(() => api.post(URL + "/sunrise?actor=manual", {}))) done(t.sunriseOn, t.doneText.sunrise);
    }, "btn--primary"]]);
  }

  /* ---- Samsung displays ---- */
  async function display(host){
    const now = show(t.names.display, wait(host ? t.connecting(host) : t.searching.display), [cancel]);
    let found, known;
    try { [found, known] = await Promise.all([api.post(DISPLAYS + "/search", host ? { host } : {}), api.get(DISPLAYS)]); }
    catch(e){ if (now()) displayFailed(e.message, false, host); return; }
    if (!now()) return;
    const taken = new Set(known.map(d => d.host)), one = host && found[0];
    if (one && !one.problem && !taken.has(one.host)) return nameIt(one, known);
    if (!found.length || one) return displayFailed(one && taken.has(one.host) ? t.already : one ? t.problems[one.problem] : t.noDisplay, true, host);
    show(t.found(found.length), '<div class="list add__list">'+found.map((d, i) =>
      row('data-host="'+i+'"'+(d.problem || taken.has(d.host) ? " disabled" : ""), LI.tv, d.model || t.names.display, d.host + " · " + (taken.has(d.host) ? t.connected : t.short[d.problem] || t.ready))).join("")+'</div>'+
      (found.some(d => d.problem) ? menuHint() : ""), [back, [t.byAddress, () => displayFailed("", true)]]);
    for (const b of box.querySelectorAll("[data-host]")) b.addEventListener("click", () => nameIt(found[b.dataset.host], known));
  }
  // Menu names: Samsung user manual QBC/QHC/QMC (BN81-24537A-12), chapter "Menu", page 113.
  const menuHint = () => '<p class="disp-hint">'+esc(t.menuHint)+'</p><ol class="steps"><li>'+t.menuSteps.map(esc).join("</li><li>")+'</li></ol>';
  function displayFailed(message, hint, typed){
    show(message ? t.failTitle : t.names.display, (message ? text(message) : "")+addressField(t.addressHint.display, typed)+(hint && message ? menuHint() : ""),
      [back, [message ? t.again : t.connect, () => display($("#add-address").value.trim() || undefined), "btn--primary"]]);
  }
  function nameIt(d, known){
    const rooms = [...new Set(known.map(k => k.room).filter(Boolean))];
    show(t.nameTitle, text(t.connectedTo({ model: d.model || t.names.display, host: d.host }))+
      '<label class="gh-field-label" for="add-name">'+esc(t.name)+'</label><input class="gh-input pl-modal__input" id="add-name" maxlength="80" autocomplete="off" value="'+esc(d.model || "")+'">'+
      '<label class="gh-field-label" for="add-room">'+esc(t.room)+'</label><input class="gh-input pl-modal__input" id="add-room" maxlength="80" autocomplete="off" list="add-rooms" placeholder="'+esc(t.roomExample)+'">'+
      '<datalist id="add-rooms">'+rooms.map(r => '<option value="'+esc(r)+'">').join("")+'</datalist>', [back, [t.addIt, async () => {
      const name = $("#add-name").value.trim(), room = $("#add-room").value.trim();
      if (!name){ $("#add-name").focus(); return fail({ message: T.nameRequired }); }
      let id = "d1";
      for (let i = 1; known.some(k => k.id === id); i++) id = "d" + (i + 1);
      const list = [...known.map(displayEntry), { id, name, room, host: d.host }];
      if (await run(() => api.put(DISPLAYS + "?actor=manual", list))) done(t.doneTitle(name), t.doneText.display);
    }, "btn--primary"]]);
  }

  function done(title, message, address){
    show(title, text(message)+(address ? '<p class="st-hint">'+esc(address)+'</p>' : ""), [...(only ? [] : [[t.more, choose]]), [t.finish, () => close(), "btn--primary"]]);
    loadDevices();
  }
  if (only) open(only); else choose();
}
