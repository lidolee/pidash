/* rooms.js – Home: temperature and humidity of every room with a sensor (GET /api/v1/climate, 30 s).
   A missing value shows "–", never an invented number. */
import { T } from "./i18n.js";
import { $, esc, setBoxHtml } from "./dom.js";
import { n1 } from "./format.js";
import { api } from "./api.js";

const tile = r => '<div class="kpi"><span class="kpi__head"><span class="kpi__label">' + esc(r.room) + '</span></span>' +
  '<span class="kpi__value">' + (r.temp_c != null ? n1(r.temp_c) + '<span class="kpi__unit">°C</span>' : '<span class="kpi__na">–</span>') + '</span>' +
  '<span class="kpi__room">' + esc(r.humidity != null ? T.humidity(Math.round(r.humidity)) : "–") + '</span></div>';

export async function loadRooms(){
  let rooms = [];
  try { rooms = await api.getLatest("rooms", "/api/v1/climate"); }
  catch(e){ if (!e.lasting) return; }   // a dropout: the last value stays
  setBoxHtml($("home-rooms"), rooms.map(tile).join(""));
}
