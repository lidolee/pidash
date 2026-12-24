/* weather.js – current conditions and temperature (plugin). */
import { $, setText } from "./dom.js";
import { T } from "../../settings/js/i18n.js";
import { getJson, singleFlight } from "../net.js";

/* ---------- Weather (from the server via /api/weather) ---------- */
/* Outage: the request fails, or the server reports ok:false (no weather yet, or the last one is
   more than an hour old, see src/plugins/weather.rs). A single dropout does not change the display: it
   is retried after RETRY_MS, and only the second failure in a row replaces the old value with
   "–". After that it keeps trying every RETRY_MS, so the next good response appears at once. */
const RETRY_MS=30000, FAILS_TO_BLANK=2;
let fails=0, retry=null;

function show(cond,temp){ setText($("wx-cond"),cond); setText($("wx-temp"),temp); }

export const loadWeather=singleFlight(async ()=>{
  clearTimeout(retry);
  try{
    const w=await getJson("/api/weather");
    if(!w.ok) throw new Error("no weather yet");
    fails=0;
    show(T.wall.wmo[w.code]||"–", Number.isFinite(w.temp)?Math.round(w.temp)+"°":"–");   // conditions as a label (CSS makes it uppercase)
  }catch(_e){
    if(++fails>=FAILS_TO_BLANK) show("–","–");
    retry=setTimeout(loadWeather,RETRY_MS);
  }
});
