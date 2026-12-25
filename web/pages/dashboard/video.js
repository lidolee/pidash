/* video.js – background video, tied to the server clock. */
import { $ } from "./dom.js";
import { piNow } from "./clock.js";
import { getJson } from "../net.js";

/* ---------- Background video: tied to the server clock on all devices ----------
   Position = server time mod video length. So every browser shows the same frame, no matter
   when it started. Drift is corrected regularly. */
const bgvid=$("bgvid");
const embedded=new URLSearchParams(location.search).has("sunrise");
/* Up to 768px dashboard.css hides the video. The large file (hundreds of MB) is not even loaded
   there, so the HTML has the address in data-src instead of `src`. */
const wide=window.matchMedia("(min-width:769px)");

/* A jump needs a new range request and decoding from the last key frame, on weak Wi-Fi for seconds.
   So only a deviation above JUMP_S causes one; anything smaller is corrected through playbackRate. */
const JUMP_S=1, RATE_MIN=0.94, RATE_MAX=1.06, GAIN=0.6;
/* While the element seeks, the server clock runs on: the next jump aims ahead by the time the last
   one took. No upper limit: with a shorter lead, slower jumps would always land too late and never
   end; a lead that was too long for once is replaced after the next jump. */
let lead=0, jumpedAt=null;
function jumpEnded(){
  if(jumpedAt===null) return;      // the browser's own jump at the end of the loop
  lead=(performance.now()-jumpedAt)/1000;
  jumpedAt=null;
}
function followClock(){
  const dur=bgvid.duration;
  if(!dur||!isFinite(dur)||bgvid.seeking) return;   // a new jump would discard the one under way
  const target=piNow()%dur;
  let ahead=bgvid.currentTime-target;
  if(ahead>dur/2) ahead-=dur; else if(ahead<-dur/2) ahead+=dur;   // the short way across the loop end
  if(Math.abs(ahead)<=JUMP_S){ bgvid.playbackRate=Math.max(RATE_MIN,Math.min(RATE_MAX,1-ahead*GAIN)); return; }
  bgvid.playbackRate=1;
  jumpedAt=performance.now();
  bgvid.currentTime=(target+lead)%dur;
}
/* If the transfer breaks (network gone, restart), the element stays in its error state and
   play() no longer helps: reload every 30 s. */
const RELOAD_MS=30000;
let reloadAt=0;
/* Whether this device has a background video. It is asked before the first load: a device
   without one would answer the file with an error, again on every reload. While it has none it is
   asked again once a minute, so that a video added later shows without a reload of the page. */
const ASK_MS=60000;
let there=false, asking=false, askAt=0;
async function ask(){
  if(asking) return;
  asking=true;
  try{ there=(await getJson("/api/time?video=true",{mustBeOk:true})).video===true; askAt=performance.now()+ASK_MS; }catch(e){ /* next tick */ }
  asking=false;
  if(there) syncVideo();
}
export function syncVideo(){
  if(!bgvid) return;
  // Sunrise TV covers this in its own window and shows the wall once more itself.
  if(document.documentElement.dataset.sunrise&&!embedded){ if(!bgvid.paused) bgvid.pause(); return; }
  if(!wide.matches){ if(!bgvid.paused) bgvid.pause(); return; }
  if(!there){ if(performance.now()>=askAt) ask(); return; }
  if(!bgvid.src) bgvid.src=bgvid.dataset.src;
  if(bgvid.error&&performance.now()>=reloadAt){ reloadAt=performance.now()+RELOAD_MS; jumpedAt=null; bgvid.load(); }
  followClock();
  if(bgvid.paused){ bgvid.play().catch(()=>{}); }
}
export function initVideo(){
  if(!bgvid) return;
  bgvid.addEventListener("loadedmetadata",syncVideo);
  bgvid.addEventListener("seeked",jumpEnded);
  // Rotated or resized across the limit: at once instead of on the next 2 s tick.
  wide.addEventListener("change",syncVideo);
}
