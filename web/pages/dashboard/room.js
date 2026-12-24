/* room.js – indoor climate of this wall (push event "climate", src/plugins/ikea/climate.rs). */
import { $, setText } from "./dom.js";
import { pushAlive } from "./push.js";

/** `c`: { room, temp_c, humidity } or null (no room chosen, no sensor, too old). */
export function showRoom(c){
  $("in").hidden=!c;
  if(!c) return;
  const now=[];
  if(Number.isFinite(c.temp_c)) now.push((Math.round(c.temp_c*10)/10).toFixed(1)+"°");
  if(Number.isFinite(c.humidity)) now.push(Math.round(c.humidity)+"\u00a0%");
  setText($("in-now"),now.join("\u2002"));
}

/* Without the server the value goes stale: hide it once the push has been gone for a minute. It
   comes back with the first event after the connection is restored. */
const CHECK_MS=30000, GONE=2;
let gone=0;
export function watchRoom(){
  setInterval(()=>{
    gone=pushAlive()?0:gone+1;
    if(gone>=GONE) showRoom(null);
  },CHECK_MS);
}
