/* push.js – live push from the server (SSE, contract in src/live.rs).

   The server reports source, title, Live TV and volume within ~100 ms and sends both once right
   after connecting. While the connection is up, the wall polls only as a safety net (main.js).

   A connection can be dead without the browser noticing (network gone, device asleep). So all
   that counts is whether something arrives: the server sends at least a "ping" every 15 s, and
   after QUIET_MS of silence the connection is rebuilt. Measured with Date.now(), because
   performance.now() stands still while the device sleeps. */
import { heardDevice } from "../net.js";

const QUIET_MS=40000;
/* Rebuild if nothing arrives for this long after connecting or after an error (the browser
   gives up completely after a 502, for example). */
const RETRY_MS=10000;
/* `wall` registers this display; /?room=… sets its room (src/plugins/ikea/climate.rs). */
const room=new URLSearchParams(location.search).get("room");
const URL_EVENTS="/api/v1/audio/events?wall=1"+(room===null?"":"&room="+encodeURIComponent(room));
let es=null, live=false, mark=0, lost=false, on={};

export const pushAlive=()=>live;

/** `handlers`: { nowplaying(data), volume(data), playlists(), climate(data), appointments(),
 *  weather(), sunrise(id|null), youtube(id|null), appearance({screens}), back() }; back() runs after every
 *  interruption. */
export function startPush(handlers){ on=handlers; connect(); }

/** Every 2 s (main.js): replace a dead connection. Math.abs: the clock may jump. */
export function watchPush(){
  if(Math.abs(Date.now()-mark)<=(live?QUIET_MS:RETRY_MS)) return;
  down(); connect();
}

function down(){ lost=true; live=false; mark=Date.now(); }
function heard(){
  live=true; mark=Date.now();
  heardDevice();
  if(lost){ lost=false; on.back(); }
}
function connect(){
  if(typeof EventSource!=="function") return;
  if(es) es.close();
  mark=Date.now();
  const s=es=new EventSource(URL_EVENTS);
  const listen=(name,fn)=>s.addEventListener(name,e=>{
    if(s!==es) return;               // late message from a replaced connection
    heard();
    if(!fn) return;
    let d; try{ d=JSON.parse(e.data); }catch(_){ return; }
    fn(d);
  });
  listen("ping");
  listen("message",on.volume);       // unnamed: volume
  listen("nowplaying",on.nowplaying);
  listen("playlists",on.playlists);
  listen("climate",on.climate);
  listen("appointments",on.appointments);
  listen("weather",on.weather);
  listen("sunrise",on.sunrise);
  listen("youtube",on.youtube);
  listen("appearance",on.appearance);
  s.onerror=()=>{ if(s===es) down(); };
}
