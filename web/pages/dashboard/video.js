/* video.js – background video, tied to the server clock. */
import { $ } from "./dom.js";
import { piNow } from "./clock.js";
import { getJson } from "../net.js";

/* Fine media sync: a large offset causes a hard jump, a small one is corrected gently through
   playbackRate. */
function syncMedia(el, targetSec, hard){
  if(!el||!el.duration||!isFinite(el.duration)) return;
  const dur=el.duration;
  const target=((targetSec%dur)+dur)%dur;
  let diff=el.currentTime-target;
  if(diff>dur/2) diff-=dur; else if(diff<-dur/2) diff+=dur;
  if(Math.abs(diff)>(hard||0.25)){ try{el.currentTime=target;}catch(e){} el.playbackRate=1; }
  else { el.playbackRate=Math.max(0.94,Math.min(1.06, 1 - diff*0.6)); } // ahead->slower
}

/* ---------- Background video: tied to the server clock on all devices ----------
   Position = server time mod video length. So every browser shows the same frame, no matter
   when it started. Drift is corrected regularly. */
const bgvid=$("bgvid");
const embedded=new URLSearchParams(location.search).has("sunrise");
/* Up to 768px dashboard.css hides the video. The large file (hundreds of MB) is not even loaded
   there, so the HTML has the address in data-src instead of `src`. */
const wide=window.matchMedia("(min-width:769px)");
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
  if(bgvid.error&&performance.now()>=reloadAt){ reloadAt=performance.now()+RELOAD_MS; bgvid.load(); }
  syncMedia(bgvid, piNow(), 0.3);
  if(bgvid.paused){ bgvid.play().catch(()=>{}); }
}
export function initVideo(){
  if(!bgvid) return;
  bgvid.addEventListener("loadedmetadata",syncVideo);
  // Rotated or resized across the limit: at once instead of on the next 2 s tick.
  wide.addEventListener("change",syncVideo);
}
