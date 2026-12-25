/* features.js – Settings → Features: one switch per plugin (GET/POST /api/v1/plugins). PiDash
   restarts to apply a switch. Meanwhile this page waits, repeats what got lost on the way and then
   loads again: the HTML contains only the parts of plugins that are on. */
import { T } from "./i18n.js";
import { $, esc, keepFocus, setBoxHtml } from "./dom.js";
import { api, draft } from "./api.js";
import { has, loadDevices } from "./devices-state.js";
import { LI, listIcon, rowIcon } from "./icons.js";
import { showLoadError } from "./load-error.js";
import { pageVisible } from "./nav.js";
import { isOff, works } from "./plugins.js";
import { setMsg } from "./settings-form.js";

const URL = "/api/v1/plugins", PAGE = "/settings/features", PLACE = "pd-features";
const POLL_MS = 1000, SLOW_MS = 90000;

const svg = d => '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="' + d + '"/></svg>';
const SPEAKER = svg("M12,12A3,3 0 0,0 9,15A3,3 0 0,0 12,18A3,3 0 0,0 15,15A3,3 0 0,0 12,12M12,20A5,5 0 0,1 7,15A5,5 0 0,1 12,10A5,5 0 0,1 17,15A5,5 0 0,1 12,20M12,4A2,2 0 0,1 14,6A2,2 0 0,1 12,8C10.89,8 10,7.1 10,6C10,4.89 10.89,4 12,4M17,2H7C5.89,2 5,2.89 5,4V20A2,2 0 0,0 7,22H17A2,2 0 0,0 19,20V4C19,2.89 18.1,2 17,2Z");
const YOUTUBE = svg("M10,15L15.19,12L10,9V15M21.56,7.17C21.69,7.64 21.78,8.27 21.84,9.07C21.91,9.87 21.94,10.56 21.94,11.16L22,12C22,14.19 21.84,15.8 21.56,16.83C21.31,17.73 20.73,18.31 19.83,18.56C18.88,18.82 15.6,19 12,19C8.4,19 5.12,18.82 4.17,18.56C3.27,18.31 2.69,17.73 2.44,16.83C2.16,15.8 2,14.19 2,12C2,9.81 2.16,8.2 2.44,7.17C2.69,6.27 3.27,5.69 4.17,5.44C5.12,5.18 8.4,5 12,5C15.6,5 18.88,5.18 19.83,5.44C20.73,5.69 21.31,6.27 21.56,7.17Z");
const LAMP = svg("M12,2A7,7 0 0,0 5,9C5,11.38 6.19,13.47 8,14.74V17A1,1 0 0,0 9,18H15A1,1 0 0,0 16,17V14.74C17.81,13.47 19,11.38 19,9A7,7 0 0,0 12,2M9,21A1,1 0 0,0 10,22H14A1,1 0 0,0 15,21V20H9V21Z");
const CLOUD = svg("M6,19A5,5 0 0,1 1,14A5,5 0 0,1 6,9C7,6.65 9.3,5 12,5C15.43,5 18.24,7.66 18.5,11.03L19,11A4,4 0 0,1 23,15A4,4 0 0,1 19,19H6M19,13H17V12A5,5 0 0,0 12,7C9.5,7 7.45,8.82 7.06,11.19C6.73,11.07 6.37,11 6,11A3,3 0 0,0 3,14A3,3 0 0,0 6,17H19A2,2 0 0,0 21,15A2,2 0 0,0 19,13Z");
const CALENDAR = svg("M19,19H5V8H19M16,1V3H8V1H6V3H5C3.89,3 3,3.89 3,5V19A2,2 0 0,0 5,21H19A2,2 0 0,0 21,19V5C21,3.89 20.1,3 19,3H18V1");
const TABLE = svg("M3,6H21V8H19V18H17V8H7V18H5V8H3V6Z");
const GRID = svg("M3,11H11V3H3M3,21H11V13H3M13,21H21V13H13M13,3V11H21V3");

/** Icon per plugin, in the order of the page. */
const ICONS = { prayer: LI.prayer, snapcast: SPEAKER, youtube: YOUTUBE, livetv: LI.tv, mecca: LI.tv, sunrise: LI.tv,
  ikea: LAMP, hue: LAMP, weather: CLOUD, calendar: CALENDAR, displays: LI.tv, desk: TABLE };
/** Plugins that need a device or an account of their own; devices-state.js knows whether it is there. */
const SET_UP = ["sunrise", "ikea", "hue", "displays", "desk"];

let list = null;            // last answer, in the order of the page
const wanted = new Map();   // id -> on: switched here, not confirmed yet
let applying = false, refused = "";

const text = id => T.features.list[id];
/** Why it is off although nobody switched it off, otherwise what it does. */
function line(p){
  if (p.missing) return T.features.missing;
  if (p.needs) return T.features.needs(text(p.needs)?.name || p.needs);
  return p.on && SET_UP.includes(p.id) && !has(p.id) ? T.features.unset : text(p.id).about;
}
const row = p => '<div class="trk prayer-row">' + rowIcon(ICONS[p.id]) +
  '<div class="trk__body"><span class="trk__title" id="feature-' + p.id + '-name">' + esc(text(p.id).name) + '</span>' +
  '<span class="trk__meta" id="feature-' + p.id + '-line">' + esc(line(p)) + '</span></div>' +
  '<label class="ptog"><input type="checkbox" role="switch" id="feature-' + p.id + '" data-feature="' + p.id + '"' +
  ' aria-labelledby="feature-' + p.id + '-name" aria-describedby="feature-' + p.id + '-line"><span class="ptog__sl"></span></label></div>';

function render(){
  const box = $("features"), t = T.features;
  const now = list.map(p => wanted.has(p.id) ? { ...p, on: wanted.get(p.id) } : p);
  keepFocus(box, () => setBoxHtml(box, '<div class="list"><div class="list__head">' + listIcon(GRID) + '<h2 class="list__name">' + esc(t.title) + '</h2>' +
    '<span class="list__badge" id="features-count"></span></div><div class="tracks">' + now.map(row).join("") + '</div></div>' +
    '<p class="st-hint">' + esc(t.hint) + '</p>'));
  $("features-count").textContent = t.count({ n: now.filter(works).length, all: now.length });
  for (const p of now){
    const el = $("feature-" + p.id);
    el.checked = works(p);
    el.disabled = !!p.needs || p.missing;
  }
}

/** Reads the state; `true` while a restart is still to come. */
async function read(){
  const d = await api.get(URL);
  list = Object.keys(ICONS).flatMap(id => d.plugins.filter(p => p.id === id));
  return d.restarting;
}

/** Sends what is wanted. Without an answer it stays wanted: the service is just restarting. */
async function send(){
  for (const [id, on] of [...wanted]){
    try { await api.post(URL + "/" + id, { on }); }
    catch(e){
      if ([0, 408].includes(e.status)) return;
      refused = e.message;
    }
    if (wanted.get(id) === on) wanted.delete(id);   // otherwise switched again meanwhile
  }
}

/** Until everything is switched and the service is back. */
async function apply(){
  if (applying) return;
  applying = true;
  const began = Date.now();
  refused = "";
  for (;;){
    await send();
    const restarting = await read().catch(() => true);
    render();
    if (!restarting && !wanted.size) break;
    setMsg(Date.now() - began < SLOW_MS ? T.features.restarting : T.features.slow);
    await new Promise(done => setTimeout(done, POLL_MS));
  }
  applying = false;
  setMsg(refused, refused && "err");
  // Not if nothing has changed. Elsewhere someone may be typing: there the notice of an update
  // offers to reload.
  if (!list.some(p => p.on === isOff(p.id)) || !pageVisible(PAGE)) return;
  draft(PLACE, { focus: document.activeElement?.id, top: $("scroll").scrollTop });
  location.reload();
}

export async function show(){
  if (applying) return;
  let restarting;
  try { [restarting] = await Promise.all([read(), loadDevices()]); }
  catch(_e){ showLoadError($("features"), "features", T.load.features, show); return false; }
  render();
  const place = draft(PLACE);   // back to the same switch after the reload
  if (place){
    $("scroll").scrollTop = place.top;
    $(place.focus)?.focus({ preventScroll: true });
  }
  if (restarting) apply();
}

export function init(){
  $("features").addEventListener("change", e => {
    const id = e.target.dataset.feature;
    if (!id) return;
    wanted.set(id, e.target.checked);
    render();
    apply();
  });
  // No notice to reload (pages/app.js): this page does so by itself once everything is switched.
  addEventListener("pidash:updated", () => { if (applying && pageVisible(PAGE)) $("page-hint")?.remove(); });
}
