/* climate.js – Settings → Screens, "Room climate": which wall is in which room. A wall is identified
   by its network address here, see src/plugins/ikea/climate.rs. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";

const URL_WALLS = "/api/v1/climate/walls";

function meta(w){
  const p = w.name ? [w.address] : [];
  p.push(w.connected ? T.climate.connected : T.climate.away);
  if (w.temp_c != null) p.push(w.temp_c.toFixed(1) + " °C");
  if (w.humidity != null) p.push(T.percent(Math.round(w.humidity)));
  if (w.room && w.temp_c == null && w.humidity == null) p.push(T.climate.noValue);
  return p.join(" · ");
}
function rowHtml(w, rooms){
  const id = "climate-" + w.address, name = w.name || w.address;
  // A chosen room the hub does not name right now stays visible.
  const all = w.room && !rooms.includes(w.room) ? [...rooms, w.room] : rooms;
  return '<div class="trk dev-row"><div class="trk__body">'+
      '<span class="trk__title">'+esc(name)+'</span><span class="trk__meta">'+esc(meta(w))+'</span></div>'+
    '<select class="gh-input disp-select" id="'+esc(id)+'" data-climate="'+esc(w.address)+'" title="'+esc(T.climate.room)+'"'+
      ' aria-label="'+esc(T.climate.roomFor(name))+'"><option value="">'+esc(T.climate.none)+'</option>'+
      all.map(r => '<option value="'+esc(r)+'"'+(r === w.room ? " selected" : "")+'>'+esc(r)+'</option>').join("")+'</select></div>';
}
const note = text => '<p class="st-hint">'+esc(text)+'</p>';

async function html(){
  const d = await api.getLatest("climate", URL_WALLS);
  if (!d.walls.length) return note(T.climate.empty);
  return '<div class="list" style="margin-top:var(--sp-3)">'+d.walls.map(w => rowHtml(w, d.rooms)).join("")+'</div>'+
    (d.rooms.length ? "" : note(T.climate.noRooms));
}

/** `force`: redraw even while a select is open. */
export async function loadClimate(force){
  const el = $("climate");
  let h;
  try { h = await html(); }
  catch(e){
    if (e.aborted || el._html) return;   // the last state stays
    el.innerHTML = note(T.climate.loadFailed);
    return;
  }
  const a = document.activeElement, focus = a && el.contains(a) ? a.id : "";
  if (el._html === h && force !== true) return;
  if (focus && force !== true) return;
  el.innerHTML = el._html = h;
  if (focus && $(focus)) $(focus).focus();
}

export function init(){
  $("climate").addEventListener("change", async e => {
    const wall = e.target.getAttribute("data-climate");
    if (!wall) return;
    api.cancel("climate");   // a running request does not know the choice yet
    await api.mutate(T.what.climate, "PUT", URL_WALLS + "/" + encodeURIComponent(wall), { room: e.target.value || null });
    loadClimate(true);       // after an error too: shows what applies
  });
}
