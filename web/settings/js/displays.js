/* displays.js – Devices, Displays: Samsung MDC monitors as a remote control.
   GET /api/v1/displays returns configuration and live status per display (or an error text);
   POST /api/v1/displays/{id} {action, value} sends exactly one command. Optimistic like
   lamps.js: show at once, revert on error. Sliders send on release (change) and show the value
   while dragging.

   Measured on a real QMC:
   - Energy saving ≠ off locks the backlight and the brightness; the server switches it off
     first for brightness and backlight (override).
   - After "On", port 1515 is unreachable for ~15–17 s, so "Starting…" is shown instead of an
     error for up to 30 s, then it reloads.
   - Without Network Standby a display that is off cannot be switched on again over the network,
     so switching off comes with a warning. */
import { T, said } from "./i18n.js";
import { $, esc, fillRange, ytSel } from "./dom.js";
import { api } from "./api.js";
import { loadDevices } from "./devices-state.js";
import { openModal } from "./modal.js";
import { listIcon } from "./icons.js";
import { setListHtml } from "./limit.js";

const MONITOR = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M21,16H3V4H21M21,2H3C1.89,2 1,2.89 1,4V16A2,2 0 0,0 3,18H10V20H8V22H16V20H14V18H21A2,2 0 0,0 23,16V4C23,2.89 22.1,2 21,2Z"/></svg>';
const CHEVRON = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7.41,8.58L12,13.17L16.59,8.58L18,10L12,16L6,10L7.41,8.58Z"/></svg>';
/** Allowed sources (same allowlist as the server). */
const SOURCES = { hdmi1: "HDMI 1", hdmi2: "HDMI 2", dp1: "DisplayPort" };
/** Poll the live status at most every 15 s (TCP to every monitor). */
const POLL_MS = 15000;
/** Show "Starting…" instead of an error for this long after "On". */
const BOOT_MS = 30000;
/** Reloads after "On" (ms): port 1515 comes back after ~15–17 s. */
const BOOT_RELOADS = [17000, 23000, BOOT_MS + 500];
/** Reloads after a source change (ms): show the recovery and its result. */
const SIGNAL_RELOADS = [1500, 9000, 22000];

let list = [];
let lastLoad = 0;
const open = new Set();       // expanded display ids
const starting = new Map();   // id -> end of the "Starting…" window (ms)

function esOn(s){ return !!(s && s.energy_saving && s.energy_saving !== "off"); }
function isBooting(d){
  const until = starting.get(d.id);
  return !!until && Date.now() < until && !(d.status && d.status.power);
}
function sourceLabel(s){
  if (!s) return "";
  if (s.source) return SOURCES[s.source] || s.source;
  return T.disp.otherSource("0x" + Number(s.source_code).toString(16).toUpperCase().padStart(2, "0"));
}
function metaFor(d){
  const s = d.status;
  if (!s) return "";
  const p = [];
  if (d.room) p.push(d.room);
  if (s.model) p.push(s.model);
  if (s.power){
    p.push(sourceLabel(s));
    p.push(T.on);
    if (s.panel === false) p.push(T.disp.screenOff);
    if (s.mute) p.push(T.disp.muted);
    if (esOn(s)) p.push(T.disp.esShort);
  } else p.push(T.off);
  return p.join(" · ");
}
function domId(d, part){ return "disp-" + part + "-" + d.id; }

function slider(d, action, label, val){
  const v = Number.isFinite(val) ? val : 0;
  const id = domId(d, action);
  return '<div class="dev-sl">'+
    '<label class="dev-sl__lbl" for="'+esc(id)+'">'+esc(label)+'</label>'+
    '<input type="range" class="st-range disp-range" id="'+esc(id)+'" min="0" max="100" step="1" value="'+v+'" style="--fill:'+v+'%"'+
      ' data-disp-id="'+esc(d.id)+'" data-disp-action="'+action+'"'+(Number.isFinite(val) ? '' : ' disabled')+'>'+
    '<span class="dev-sl__val" data-disp-val="'+esc(id)+'">'+(Number.isFinite(val) ? v + "%" : "–")+'</span>'+
  '</div>';
}
function toggle(d, action, label, on, disabled){
  const id = domId(d, action);
  return '<div class="dev-sl dev-sl--inline">'+
    '<label class="dev-sl__lbl" for="'+esc(id)+'">'+esc(label)+'</label>'+
    '<label class="ptog disp-tog"><input type="checkbox" id="'+esc(id)+'" data-disp-id="'+esc(d.id)+'" data-disp-action="'+action+'"'+
      (on ? ' checked' : '')+(disabled ? ' disabled' : '')+'><span class="ptog__sl"></span></label>'+
  '</div>';
}
function sourceSelect(d){
  const s = d.status, id = domId(d, "source");
  let opts = Object.keys(SOURCES).map(k => '<option value="'+k+'"'+(s.source === k ? ' selected' : '')+'>'+SOURCES[k]+'</option>').join("");
  if (!s.source) opts = '<option value="" selected disabled>'+esc(sourceLabel(s))+'</option>' + opts;
  return '<div class="dev-sl dev-sl--inline">'+
    '<label class="dev-sl__lbl" for="'+esc(id)+'">'+esc(T.disp.source)+'</label>'+
    '<select class="gh-input disp-select" id="'+esc(id)+'" data-disp-id="'+esc(d.id)+'" data-disp-action="source">'+opts+'</select>'+
  '</div>';
}
/** Read-only row (Network Standby). */
function info(label, value){
  return '<div class="dev-sl dev-sl--inline">'+
    '<span class="dev-sl__lbl">'+esc(label)+'</span>'+
    '<span class="disp-info">'+esc(value)+'</span>'+
  '</div>';
}

/** A labeled group in the expanded display (picture, sound, input). */
function group(title, rows){
  return '<div class="dev-group" role="group" aria-label="'+esc(title)+'">'+
    '<div class="dev-group__title" aria-hidden="true">'+esc(title)+'</div>'+rows+'</div>';
}

const removeBtn = d => '<button type="button" class="btn btn--sm" data-disp-remove="'+esc(d.id)+'" aria-label="'+esc(T.removeName(d.name))+'">'+esc(T.remove)+'</button>';
function controlsHtml(d, expanded){
  const s = d.status;
  const ns = s.network_standby;
  return '<div class="disp-body" id="'+esc(domId(d, "body"))+'"'+(expanded ? '' : ' hidden')+'>'+
    '<div class="dev-groups">'+
      group(T.disp.picture,
        slider(d, "brightness", T.disp.brightness, s.brightness)+
        slider(d, "backlight", T.disp.backlight, s.backlight)+
        toggle(d, "panel", T.disp.screen, s.panel !== false, s.panel == null))+
      group(T.disp.sound,
        slider(d, "volume", T.disp.volume, s.volume)+
        toggle(d, "mute", T.disp.mute, s.mute, false))+
      group(T.disp.inputPower,
        sourceSelect(d)+
        toggle(d, "energy_saving", T.disp.energySaving, esOn(s), s.energy_saving == null)+
        info(T.disp.networkStandby, ns == null ? "–" : ns ? T.on : T.off))+
    '</div>'+
    (esOn(s) ? '<p class="disp-hint">'+esc(T.disp.esHint)+'</p>' : '')+
    (ns === false ? '<p class="disp-hint disp-hint--warn">'+esc(T.disp.nsHint)+'</p>' : '')+
    '<div class="disp-remove">'+removeBtn(d)+'</div>'+
  '</div>';
}

function rowHtml(d){
  const s = d.status;
  const booting = isBooting(d);
  // Signal recovery (server, after a source change): never show it as an error, because the
  // display is unreachable for ~17 s during the power cycle.
  const recovering = !!(d.recovering || (s && s.recovering));
  const on = booting || (recovering && !s) || !!(s && s.power);
  const usable = !!s && !booting;
  const expanded = usable && open.has(d.id);
  let meta;
  // Notice from the server (e.g. not switched on again after the recovery): comes first and stays
  // until the display reads as "on" again or Power succeeds.
  if (d.alert) meta = '<span class="trk__meta"><span class="disp-err" role="alert">'+
    esc(T.disp.alerts[d.alert] || d.alert)+'</span>'+(s ? ' · '+esc(metaFor(d)) : '')+'</span>';
  else if (booting) meta = '<span class="trk__meta" role="status">'+esc(T.disp.starting)+'</span>';
  else if (recovering) meta = '<span class="trk__meta" role="status">'+(s ? esc(metaFor(d))+' · ' : '')+
    '<span class="disp-warn">'+esc(T.disp.restoringSignal)+'</span></span>';
  else if (s) meta = '<span class="trk__meta">'+esc(metaFor(d))+
    (s.power && s.signal === false ? ' · <span class="disp-err">'+esc(T.disp.noSignal)+'</span>' : '')+'</span>';
  else meta = '<span class="trk__meta disp-err" role="status">'+esc([T.disp.unreachable, said(d, "error")].filter(Boolean).join(" – "))+'</span>';
  return '<div class="trk dev-row'+(on ? ' dev-row--on' : '')+'" data-disp="'+esc(d.id)+'">'+
    '<div class="dev-thumb'+(on ? ' disp-thumb--on' : '')+'">'+MONITOR+'</div>'+
    '<div class="trk__body">'+
      '<span class="trk__title">'+esc(d.name)+'</span>'+
      meta+
    '</div>'+
    (usable ? '<button type="button" class="btn btn--icon disp-expand" id="'+esc(domId(d, "expand"))+'" data-disp-expand="'+esc(d.id)+'" aria-expanded="'+expanded+'"'+
           ' aria-controls="'+esc(domId(d, "body"))+'" title="'+esc(T.disp.controls)+'" aria-label="'+esc(T.disp.controlsFor(d.name))+'">'+CHEVRON+'</button>'
       : s || booting || recovering ? '' : removeBtn(d))+
    '<label class="ptog" title="'+esc(on ? T.switchOff : T.switchOn)+'"><input type="checkbox" id="'+esc(domId(d, "power"))+'" data-disp-id="'+esc(d.id)+'" data-disp-action="power"'+
      (on ? ' checked' : '')+(usable ? '' : ' disabled')+' aria-label="'+esc(T.onOff+" "+d.name)+'"><span class="ptog__sl"></span></label>'+
    (usable ? controlsHtml(d, expanded) : '')+
  '</div>';
}

const box = () => $("displays");

/** Group collapsed (survives redraws and reloads, per browser). */
let groupCollapsed = (()=>{ try { return localStorage.getItem("disp-group-collapsed") === "1"; } catch(_e){ return false; } })();
function toggleGroup(){
  groupCollapsed = !groupCollapsed;
  try { localStorage.setItem("disp-group-collapsed", groupCollapsed ? "1" : "0"); } catch(_e){ /* not important */ }
  render();
}

function render(){
  // Group like the playlists: head with icon, name, count and number switched on, collapsible.
  const onCount = list.filter(d => d.status && d.status.power).length;
  const html = list.length
    ? '<div class="list'+(groupCollapsed ? ' collapsed' : '')+'" id="disp-group">'+
        '<div class="list__head list__head--clickable" id="disp-group-head" data-disp-group role="button" tabindex="0"'+
          ' aria-expanded="'+(!groupCollapsed)+'" aria-controls="disp-group-body" title="'+esc(T.disp.toggleGroup)+'">'+
          listIcon(MONITOR)+'<span class="list__name">'+esc(T.disp.group)+'</span>'+
          '<span class="list__badge">'+list.length+'</span>'+
          '<span class="list__state pending">'+esc(T.dev.onCount(onCount))+'</span>'+
        '</div>'+
        '<div class="tracks" id="disp-group-body"'+(groupCollapsed ? ' hidden' : '')+'>'+list.map(rowHtml).join("")+'</div>'+
      '</div>'
    : "";
  setListHtml(box(), html);
}

/** Loads the list. `fromTick`: only if the last load was ≥ POLL_MS ago. */
export async function loadDisplays(fromTick){
  if (fromTick === true && Date.now() - lastLoad < POLL_MS) return;
  lastLoad = Date.now();
  let data = null;
  try { data = await api.getLatest("displays", "/api/v1/displays"); }
  catch(e){
    if (e.aborted) return;
    if (list.length && !e.lasting){ render(); return false; }   // a dropout: the last state stays
  }
  if (!Array.isArray(data)){
    setListHtml(box(), '<div class="pd-empty"><div class="pd-empty__title">'+esc(T.disp.loadFailed)+'</div>'+
      '<div class="pd-empty__text">'+esc(T.disp.loadFailedText)+'</div></div>');
    return false;
  }
  if (api.pending() > 0) return;   // do not overwrite the optimistic display
  for (const d of data){
    const until = starting.get(d.id);
    if (until && ((d.status && d.status.power) || Date.now() >= until)) starting.delete(d.id);
  }
  list = data;
  render();
}

/** "On" was sent: open the starting window and reload in stages. */
function startBoot(id){
  starting.set(id, Date.now() + BOOT_MS);
  for (const ms of BOOT_RELOADS) setTimeout(() => { box()._html = null; loadDisplays(); }, ms);
}

/** Optimistic change of the local status. */
function applyLocal(s, action, value){
  if (action === "energy_saving"){
    s.energy_saving = value ? (esOn(s) ? s.energy_saving : "medium") : "off";
    return;
  }
  // Brightness and backlight override energy saving (the server switches it off).
  if ((action === "brightness" || action === "backlight") && esOn(s)) s.energy_saving = "off";
  s[action] = value;
}

async function send(id, action, value){
  const d = list.find(x => x.id === id);
  if (!d || !d.status) return;
  const s = d.status;
  const before = { ...s };
  applyLocal(s, action, value);
  render();
  const r = await api.mutate(T.what.display, "POST", "/api/v1/displays/"+encodeURIComponent(id)+"?actor=manual", { action, value });
  api.cancel("displays");   // a request from before would bring back the old state
  if (!r.ok){
    for (const k of Object.keys(s)) delete s[k];
    Object.assign(s, before);   // revert on error
  } else {
    if (r.data && typeof r.data.energy_saving === "string") s.energy_saving = r.data.energy_saving;
    if (action === "power") d.alert = null;   // the server clears the notice too
    if (action === "power" && value === true) startBoot(id);
    // A source change starts the signal recovery on the server: show it soon, then again after the
    // signal window (20 s).
    if (action === "source") for (const ms of SIGNAL_RELOADS) setTimeout(() => { box()._html = null; loadDisplays(); }, ms);
  }
  box()._html = null;
  render();
}

/** Switching off without Network Standby: warn first (it cannot be switched on again over the network). */
function confirmPowerOff(d){
  openModal({
    title: T.disp.offTitle,
    text: T.disp.offText(d.name),
    okLabel: T.switchOff, danger: true,
    onOk: async () => { send(d.id, "power", false); return null; },
  });
}

/** Remove it from the list; nothing changes on the display itself. */
function askRemove(d){
  openModal({
    title: T.removeAsk(d.name), text: T.add.removeText.display, okLabel: T.remove, danger: true,
    onOk: async () => {
      try {
        const now = await api.get("/api/v1/displays");
        await api.put("/api/v1/displays?actor=manual", now.filter(x => x.id !== d.id)
          .map(({ id, name, host, port, display_id, room }) => ({ id, name, host, port, display_id, room })));
      } catch(e){ return e.message; }
      await Promise.all([loadDevices(), loadDisplays()]);
      return null;
    },
  });
}

export function initDisplays(){
  document.addEventListener("change", (e)=>{
    const t = e.target;
    if (!t || !t.closest || !t.closest("#displays")) return;
    const id = t.getAttribute("data-disp-id"), action = t.getAttribute("data-disp-action");
    if (!id || !action) return;
    let value;
    if (t.type === "checkbox") value = t.checked;
    else if (t.type === "range") value = Math.round(+t.value);
    else value = t.value;
    if (t.type === "select-one") t.blur();   // allow redrawing again
    const d = list.find(x => x.id === id);
    if (action === "power" && value === false && d && d.status && d.status.network_standby === false){
      t.checked = true;   // switch off only after confirmation
      confirmPowerOff(d);
      return;
    }
    send(id, action, value);
  });
  document.addEventListener("input", (e)=>{
    const t = e.target;
    if (!t || !t.classList || !t.classList.contains("disp-range")) return;
    const lbl = document.querySelector('[data-disp-val="'+ytSel(t.id)+'"]');
    if (lbl) lbl.textContent = Math.round(+t.value) + "%";
    fillRange(t);
  });
  document.addEventListener("keydown", (e)=>{
    if ((e.key === "Enter" || e.key === " ") && e.target.matches && e.target.matches("[data-disp-group]")){
      e.preventDefault(); toggleGroup();
    }
  });
  document.addEventListener("click", (e)=>{
    if (e.target.closest && e.target.closest("[data-disp-group]")){ toggleGroup(); return; }
    const gone = e.target.closest && e.target.closest("[data-disp-remove]");
    if (gone){ askRemove(list.find(x => x.id === gone.dataset.dispRemove)); return; }
    const b = e.target.closest && e.target.closest("[data-disp-expand]");
    if (!b) return;
    const id = b.getAttribute("data-disp-expand");
    if (open.has(id)) open.delete(id); else open.add(id);
    const body = document.getElementById(b.getAttribute("aria-controls"));
    const isOpen = open.has(id);
    if (body) body.hidden = !isOpen;
    b.setAttribute("aria-expanded", String(isOpen));
    box()._html = null;   // the next render() picks up the new state
  });
}
