/* debug.js – sync debug overlay (?debug=1). */
import { clockOffsetMs, lastRtt, piNow } from "./clock.js";

let ltvDbg="";   // Live TV control in the overlay (see applyLiveTv)
export const setLtvDbg=t=>{ ltvDbg=t; };
export const debugOn=()=>document.documentElement.classList.contains("debug");
/* The overlay makes the sync measurable. */
export function initDebug(){
  if(!new URLSearchParams(location.search).has("debug")) return;   // not shown, so no timer
  document.documentElement.classList.add("debug");
  setInterval(updDbg,200);
}
function updDbg(){
  const el=document.getElementById("dbg"); if(!el) return;
  const sn=piNow()*1000, iso=new Date(sn).toISOString().substr(11,12);
  el.textContent="serverNow "+iso+"\noffset "+clockOffsetMs.toFixed(0)+"ms  rtt "+lastRtt.toFixed(0)+"ms"+(ltvDbg?"\n"+ltvDbg:"");
}
