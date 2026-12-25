/* lamps.js – lights and sensors (Devices), and one switch per room on Home. */
import { T } from "./i18n.js";
import { LI, CHEVRON_SVG, listIcon } from "./icons.js";
import { $, esc, fillRange, ytSel } from "./dom.js";
import { api } from "./api.js";
import { onClick } from "./clicks.js";
import { pageVisible } from "./nav.js";
import { setListHtml } from "./limit.js";
import { showThenSend } from "./optimistic.js";

/* ---- All devices of the hub ---------------------------------------------------
   GET /api/v1/lights/devices: lights, plugs, sensors, remotes with room, capabilities and state.
   One kind at a time (a tab of the page), grouped by room. Control per device (hub id; names are not unique on the hub):
   POST /api/v1/light-devices/{id}. Sliders send on release (change) and show the value while
   dragging. */
const KINDS = [
  { id: "lights",  kind: "light",  title: () => T.dev.lights },
  { id: "plugs",   kind: "outlet", title: () => T.dev.plugs },
  { id: "sensors", kind: "sensor", title: () => T.dev.sensors },
  { id: "remotes", kind: "remote", title: () => T.dev.remotes },
];
const PLUG = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M16,7V3H14V7H10V3H8V7H8C7,7 6,8 6,9V14.5L9.5,18V21H14.5V18L18,14.5V9C18,8 17,7 16,7Z"/></svg>';
const MOTION = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M13.5,5.5C14.59,5.5 15.5,4.58 15.5,3.5C15.5,2.38 14.59,1.5 13.5,1.5C12.39,1.5 11.5,2.38 11.5,3.5C11.5,4.58 12.39,5.5 13.5,5.5M9.89,19.38L10.89,15L13,17V23H15V15.5L12.89,13.5L13.5,10.5C14.79,12 16.79,13 19,13V11C17.09,11 15.5,10 14.69,8.58L13.69,7C13.29,6.38 12.69,6 12,6C11.69,6 11.5,6.08 11.19,6.08L6,8.28V13H8V9.58L9.79,8.88L8.19,17L3.29,16L2.89,18L9.89,19.38Z"/></svg>';
const DOOR = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M8,3C6.89,3 6,3.89 6,5V21H18V5C18,3.89 17.11,3 16,3H8M8,5H16V19H8V5M13,11V13H15V11H13Z"/></svg>';
const REMOTE = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12,0C8.96,0 6.21,1.23 4.22,3.22L5.63,4.63C7.24,3.02 9.5,2 12,2C14.5,2 16.76,3.02 18.37,4.63L19.78,3.22C17.79,1.23 15.04,0 12,0M7.05,6.05L8.46,7.46C9.37,6.56 10.62,6 12,6C13.38,6 14.63,6.56 15.54,7.46L16.95,6.05C15.68,4.78 13.93,4 12,4C10.07,4 8.32,4.78 7.05,6.05M12,15A2,2 0 0,1 10,13A2,2 0 0,1 12,11A2,2 0 0,1 14,13A2,2 0 0,1 12,15M15,9H9A1,1 0 0,0 8,10V22A1,1 0 0,0 9,23H15A1,1 0 0,0 16,22V10A1,1 0 0,0 15,9Z"/></svg>';

let devs = [];
let shown = null;   // id of the kind on the page; none chosen or none there: the first there is
/* Pending changes per device: the hub reports the new state only after seconds (measured on the
   Pi). Until it confirms it (at most PENDING_MS), the value remembered here wins on loading, so
   the display does not jump back. */
const PENDING_MS = 15000;
const pending = new Map();   // id -> { at, fields }

/** The pending fields of a device, for a new change. */
function pendingOf(id){
  const p = { at: Date.now(), fields: (pending.get(id) || {}).fields || {} };
  pending.set(id, p);
  return p.fields;
}

function bodyFields(d, body){
  const f = {};
  if (body.action) f.on = body.action === "on";
  else f.on = true;   // adjusting switches it on
  if (body.level != null) f.level = body.level;
  if (body.temp != null){ f.temp = body.temp; f.mode = "temperature"; }
  if (body.hue != null){ f.hue = body.hue; f.sat = body.sat; f.mode = "color"; }
  return f;
}
/** How far a number may be off and still be the one that was set: the hub rounds (saturation to 1/254).
 *  Always less than one step of the slider: 0.01 for saturation, at least 1 for everything else. */
const CLOSE = { sat: 0.006 };
const same = (k, a, b) => a === b || (typeof a === "number" && typeof b === "number" && Math.abs(a - b) < (CLOSE[k] || 1));
/** Overlay a freshly loaded list with pending values; confirmed or expired entries are dropped. */
function mergePending(list){
  const now = Date.now();
  for (const d of list){
    const p = pending.get(d.id);
    if (!p) continue;
    const confirmed = Object.keys(p.fields).every(k => k === "mode" || same(k, d[k], p.fields[k]));
    if (confirmed || now - p.at > PENDING_MS) pending.delete(d.id);
    else Object.assign(d, p.fields);
  }
  return list;
}
/** Puts a loaded list into the objects of the devices already known: a command still running takes
 *  back there what it changed. */
function keepObjects(list){
  const known = new Map(devs.map(d => [d.id, d]));
  return list.map(d => {
    const old = known.get(d.id);
    if (!old) return d;
    for (const k in old) delete old[k];
    return Object.assign(old, d);
  });
}

function iconFor(d){
  if (d.kind === "light") return LI.lamp;
  if (d.kind === "outlet") return PLUG;
  if (d.kind === "sensor") return d.sensor === "door" ? DOOR : MOTION;
  return REMOTE;
}
function rgbCss(d){
  // Display color of a light (swatch only): from hue and saturation.
  if (d.can_color && d.mode === "color" && Number.isFinite(d.hue) && Number.isFinite(d.sat))
    return "hsl(" + Math.round(d.hue) + " " + Math.round(d.sat * 100) + "% 50%)";
  return "";
}
function metaFor(d){
  const p = [];
  if (d.offline) p.push(T.dev.offline);
  else if (d.kind === "light"){
    p.push(d.on ? T.on : T.off);
    if (d.model && d.model !== d.name) p.push(d.model);
  } else if (d.kind === "outlet"){
    p.push(d.on ? T.on : T.off);
    if (Number.isFinite(d.power_w)) p.push(d.power_w.toFixed(1) + " W");
  } else if (d.kind === "sensor"){
    if (d.sensor === "motion"){ p.push(d.detected ? T.dev.motion : T.dev.noMotion); if (Number.isFinite(d.lux)) p.push(d.lux + " lx"); }
    else if (d.sensor === "door") p.push(d.open ? T.dev.open : T.dev.closed);
    else if (d.sensor === "water") p.push(d.leak ? T.dev.leak : T.dev.dry);
    else if (d.sensor === "climate"){ if (Number.isFinite(d.temp_c)) p.push(d.temp_c + " °C"); if (Number.isFinite(d.humidity)) p.push(T.percent(d.humidity)); }
  }
  if (Number.isFinite(d.battery)) p.push(T.dev.battery(d.battery));
  p.push(d.source === "hue" ? "Philips Hue" : "IKEA");
  return p.join(" · ");
}
function slider(d, label, cls, attr, min, max, step, val, extraStyle){
  const id = d.id;
  const v = Number.isFinite(val) ? val : min;
  const style = extraStyle || "--fill:" + (v - min) / (max - min) * 100 + "%";
  return '<label class="dev-sl">'+
    '<span class="dev-sl__lbl">'+esc(label)+'</span>'+
    '<input type="range" id="'+esc(cls+"-"+id)+'" class="st-range dev-range '+cls+'" min="'+min+'" max="'+max+'" step="'+step+'" value="'+v+'" '+attr+'="'+esc(id)+'" style="'+style+'" aria-label="'+esc(label+", "+(d.name || d.model || id))+'" aria-valuetext="'+esc(fmtVal(cls, v))+'">'+
    '<span class="dev-sl__val" data-val-for="'+esc(id)+':'+cls+'">'+esc(fmtVal(cls, v))+'</span>'+
  '</label>';
}
function fmtVal(cls, v){
  if (cls === "dev-range--hue") return Math.round(v) + "°";
  if (cls === "dev-range--temp") return Math.round(v) + " K";
  return T.percent(Math.round(cls === "dev-range--sat" ? v * 100 : v));
}
/* Group (hub set or daemon group) as one controllable row: on if any member is on; sliders only if
   all members support them; values from the first member that is on (otherwise the first). */
function groupDevice(g, members){
  const ref = members.find(m => m.on) || members[0];
  const all = k => members.every(m => m[k]);
  const ranges = members.map(m => m.temp_range).filter(Array.isArray);
  return {
    id: g.id, name: g.name, kind: members[0].kind, isGroup: true,
    offline: members.every(m => m.offline), on: members.some(m => m.on), level: ref.level, mode: ref.mode, temp: ref.temp, hue: ref.hue, sat: ref.sat,
    can_level: all("can_level"), can_temp: all("can_temp") && ranges.length === members.length,
    can_color: all("can_color"),
    temp_range: ranges.length ? [Math.max(...ranges.map(r => r[0])), Math.min(...ranges.map(r => r[1]))] : null,
    model: T.dev.groupOf(members.length), source: members[0].source,
  };
}
/** Devices a command applies to: the members of a group, or the device. */
function targetsOf(id){
  const m = devs.filter(d => d.group && d.group.id === id && !d.offline).map(d => d.id);
  return m.length ? m : [id];
}

/** Groups whose lights are shown. */
const openGroups = new Set();
function rowHtml(d, extraCls){
  const ctl = (d.kind === "light" || d.kind === "outlet") && !d.offline;
  const on = !!d.on;
  const sw = rgbCss(d);
  let controls = "";
  if (d.kind === "light" && on && !d.offline){
    if (d.can_level) controls += slider(d, T.dev.brightness, "dev-range--level", "data-dev-level", 1, 100, 1, d.level);
    if (d.can_temp && Array.isArray(d.temp_range))
      controls += slider(d, T.dev.temp, "dev-range--temp", "data-dev-temp", d.temp_range[0], d.temp_range[1], 50, d.temp);
    if (d.can_color){
      const h = Number.isFinite(d.hue) ? d.hue : 0;
      controls += slider(d, T.dev.color, "dev-range--hue", "data-dev-hue", 0, 359, 1, h);
      controls += slider(d, T.dev.saturation, "dev-range--sat", "data-dev-sat", 0, 1, 0.01, Number.isFinite(d.sat) ? d.sat : 1, "--h:" + Math.round(h));
    }
  }
  return '<div class="trk dev-row'+(d.isGroup ? ' dev-row--group' : '')+(extraCls ? ' '+extraCls : '')+'" data-dev="'+esc(d.id)+'">'+
    '<div class="dev-thumb'+(on && ctl ? ' dev-thumb--on' : '')+'"'+(sw && on ? ' style="--swatch:'+sw+'"' : '')+'>'+iconFor(d)+'</div>'+
    '<div class="trk__body">'+
      '<span class="trk__title">'+esc(d.name || d.model || d.id)+'</span>'+
      '<span class="trk__meta">'+esc(metaFor(d))+'</span>'+
    '</div>'+
    (d.isGroup
      ? '<button type="button" class="btn btn--icon disp-expand" id="dev-expand-'+esc(d.id)+'" data-dev-expand="'+esc(d.id)+'" aria-expanded="'+openGroups.has(d.id)+'" title="'+esc(T.dev.members)+'" aria-label="'+esc(T.dev.membersOf(d.name))+'">'+CHEVRON_SVG+'</button>'
      : '')+
    (ctl
      ? '<label class="ptog" title="'+esc(on ? T.switchOff : T.switchOn)+'"><input type="checkbox" id="dev-power-'+esc(d.id)+'" data-dev-power="'+esc(d.id)+'"'+(on?' checked':'')+' aria-label="'+esc(T.onOff+" "+(d.name||""))+'"><span class="ptog__sl"></span></label>'
      : '')+
    (controls ? '<div class="dev-sls">'+controls+'</div>' : '')+
  '</div>';
}

/** Rows of a room: groups first, their lights expandable. */
function roomRows(inRoom){
  const groups = new Map();
  for (const d of inRoom) if (d.group){ if (!groups.has(d.group.id)) groups.set(d.group.id, { g: d.group, m: [] }); groups.get(d.group.id).m.push(d); }
  let html = "";
  for (const { g, m } of groups.values()){
    if (m.length < 2){ html += m.map(d => rowHtml(d)).join(""); continue; }
    html += rowHtml(groupDevice(g, m)) + (openGroups.has(g.id) ? m.map(d => rowHtml(d, "dev-row--member")).join("") : "");
  }
  return html + inRoom.filter(d => !d.group || (groups.get(d.group.id) || { m: [] }).m.length === 0).map(d => rowHtml(d)).join("");
}

const roomsOf = list => [...new Set(list.map(d => d.room || T.dev.noRoom))].sort((x, y) => x.localeCompare(y));

const homeCard = body => '<div class="list home-card"><div class="list__head">'+listIcon(LI.lamp)+'<h2 class="list__name">'+esc(T.dev.homeTitle)+'</h2></div>'+body+'</div>';
/** Home: one row per room, one switch for all its lights. */
function renderRooms(){
  const lights = devs.filter(d => d.kind === "light");
  setListHtml($("home-lights"), !lights.length ? "" :
    homeCard('<div class="tracks">'+roomsOf(lights).map(r => {
      const inRoom = lights.filter(d => (d.room || T.dev.noRoom) === r), on = inRoom.filter(d => d.on).length, off = inRoom.every(d => d.offline);
      return '<label class="trk home-room" data-row="'+esc(r)+'"><span class="trk__body"><span class="trk__title">'+esc(r)+'</span>'+
        '<span class="trk__meta">'+esc(off ? T.dev.offline : (on ? T.dev.onOf({ on, all: inRoom.length }) : T.dev.noneOn))+'</span></span>'+
        '<span class="ptog"><input type="checkbox" id="room-'+esc(r)+'" data-home-room="'+esc(r)+'"'+(on ? ' checked' : '')+(off ? ' disabled' : '')+' aria-label="'+esc(T.dev.roomLights(r))+'"><span class="ptog__sl"></span></span></label>';
    }).join("")+'</div>'));
}

/** The kinds of devices there are: `[{ id, label, count }]`. */
export const lampKinds = () => KINDS
  .map(k => ({ id: k.id, label: k.title(), count: devs.filter(d => d.kind === k.kind).length })).filter(k => k.count);
/** Chooses the kind the page shows (`id` from lampKinds). */
export function showLamps(id){
  shown = id;
  if (devs.length) render();
}

/** The devices of one kind, a card per room. */
function kindHtml(k){
  const list = devs.filter(d => d.kind === k.kind), ctl = k.kind === "light" || k.kind === "outlet";
  return roomsOf(list).map(r => {
    const inRoom = list.filter(d => (d.room || T.dev.noRoom) === r).sort((x, y) => (x.name||"").localeCompare(y.name||""));
    const onCount = inRoom.filter(d => d.on).length;
    return '<div class="list">'+
        '<div class="list__head">'+listIcon(LI.home)+'<h2 class="list__name">'+esc(r)+'</h2><span class="list__badge">'+inRoom.length+'</span>'+
          (ctl ? '<span class="list__state pending">'+esc(T.dev.onCount(onCount))+'</span>'+
            '<label class="ptog" title="'+esc(onCount ? T.dev.allOff : T.dev.allOn)+'"><input type="checkbox" id="room-'+k.kind+'-'+esc(r)+'" data-room-power="'+esc(r)+'" data-kind="'+k.kind+'"'+(onCount ? ' checked' : '')+(inRoom.every(d => d.offline) ? ' disabled' : '')+' aria-label="'+esc(T.dev.roomAll({ kind: k.title(), room: r }))+'"><span class="ptog__sl"></span></label>' : '')+
        '</div>'+
        '<div class="tracks">'+roomRows(inRoom)+'</div>'+
      '</div>';
  }).join("");
}

function render(){
  if (pageVisible("/home")){ renderRooms(); return; }
  const there = lampKinds().map(k => k.id), id = there.includes(shown) ? shown : there[0];
  setListHtml($("lamps"), id ? kindHtml(KINDS.find(k => k.id === id)) : "");
}

export async function loadLamps(){
  let data = null;
  try { data = await api.getLatest("devices", "/api/v1/lights/devices"); }
  catch(e){
    if (e.aborted) return;
    if (devs.length && !e.lasting){ render(); return false; }   // a dropout: the last state stays
  }
  if (!Array.isArray(data)){
    if (pageVisible("/home")) setListHtml($("home-lights"), homeCard('<div class="st-note">'+esc(T.lampsUnavailable)+'</div>'));
    else setListHtml($("lamps"),
      '<div class="pd-empty"><div class="pd-empty__title">'+esc(T.lampsUnavailable)+'</div>'+
      '<div class="pd-empty__text">'+esc(T.lampsUnavailableText)+'</div></div>');
    return false;
  }
  devs = keepObjects(mergePending(data));
  for (const d of devs) if (d.offline) d.on = false;   // the hub only names the last state
  render();
}

/* The hub reports a new state only after a few seconds (measured on the Pi: brightness was still
   old after 2 s and new after 8 s). So the value set here applies locally at once and stays
   pending until the hub confirms it, otherwise the slider would jump back. */
async function setDevice(id, body){
  // A group: to all members, each with an answer of its own.
  const sent = await Promise.all(targetsOf(id).map(i => {
    const d = devs.find(x => x.id === i), change = d && bodyFields(d, body);
    return showThenSend(d ? [[d, change], [pendingOf(i), change]] : [], { paint: render, send: async () =>
      (await api.mutate(T.what.light, "POST", "/api/v1/light-devices/"+encodeURIComponent(i)+"?actor=manual", body)).ok });
  }));
  return sent.every(Boolean);
}

const switchRoom = (kind, room, action) => Promise.all(
  devs.filter(d => d.kind === kind && !d.offline && (d.room || T.dev.noRoom) === room).map(d => setDevice(d.id, { action })));

let started = false;
/** Wire up switches, sliders and room buttons. */
export function initLamps(){
  if (started) return;
  started = true;
  // Devices: switches, sliders (value live while dragging, sent on release).
  document.addEventListener("change", async (e)=>{
    const t = e.target;
    if (t.hasAttribute("data-room-power")){ switchRoom(t.dataset.kind, t.dataset.roomPower, t.checked ? "on" : "off"); return; }
    if (t.hasAttribute("data-home-room")){ switchRoom("light", t.getAttribute("data-home-room"), t.checked ? "on" : "off"); return; }
    if (!t.closest("#lamps")) return;
    const id = t.getAttribute("data-dev-power") || t.getAttribute("data-dev-level") || t.getAttribute("data-dev-temp")
      || t.getAttribute("data-dev-hue") || t.getAttribute("data-dev-sat");
    if (!id) return;
    let body;
    if (t.hasAttribute("data-dev-power")) body = { action: t.checked ? "on" : "off" };
    else if (t.hasAttribute("data-dev-level")) body = { level: Math.round(+t.value) };
    else if (t.hasAttribute("data-dev-temp")) body = { temp: Math.round(+t.value) };
    else {
      const row = t.closest("[data-dev]");
      const hue = +(row.querySelector("[data-dev-hue]") || {}).value || 0;
      const sat = +((row.querySelector("[data-dev-sat]") || {}).value ?? 1);
      body = { hue, sat };
    }
    // Adjusting switches the light on in the daemon itself (IKEA and Hue); on an error setDevice
    // reverts the display.
    await setDevice(id, body);
  });
  document.addEventListener("input", (e)=>{
    const t = e.target;
    if (!t || !t.classList || !t.classList.contains("dev-range")) return;
    const id = t.getAttribute("data-dev-level") || t.getAttribute("data-dev-temp") || t.getAttribute("data-dev-hue") || t.getAttribute("data-dev-sat");
    const cls = [...t.classList].find(c => c.indexOf("dev-range--") === 0);
    const lbl = document.querySelector('[data-val-for="'+ytSel(id+":"+cls)+'"]');
    const text = fmtVal(cls, +t.value);
    if (lbl) lbl.textContent = text;
    t.setAttribute("aria-valuetext", text);
    if (cls === "dev-range--level" || cls === "dev-range--temp") fillRange(t);
    if (cls === "dev-range--hue"){ const sat = t.closest("[data-dev]").querySelector("[data-dev-sat]"); if (sat) sat.style.setProperty("--h", String(Math.round(+t.value))); }
  });
  onClick(e => {
    const b = e.target.closest("[data-dev-expand]");
    if (!b) return false;
    const id = b.dataset.devExpand;
    if (!openGroups.delete(id)) openGroups.add(id);
    render();
    return true;
  });
}
