/* main.js – entry point of the dashboard: starts all parts in a fixed order and keeps the
   polling intervals in one place.

   Native ES modules without a bundler, like the settings pages. All files under /pages/ are
   embedded and served under an address with the file revision (src/assets.rs): new HTML names
   new addresses, so it never meets old JS. */
import { loadZone, syncClock } from "./clock.js";
import { initDebug } from "./debug.js";
import { initVideo, syncVideo } from "./video.js";
import { initUnlock, startSnapAudio } from "./snapaudio.js";
import { initLiveTv, loadMedia, loadSrcNames, startMediaPush, watchContact } from "./media.js";
import { pushAlive, watchPush } from "./push.js";
import { loadToday, tick } from "./prayers.js";
import { watchRoom } from "./room.js";
import { loadWeather } from "./weather.js";
import { loadAppts } from "./appts.js";
import { loadWarnings, rotateWarn } from "./warn.js";
import { watchPasscode } from "./passcode.js";

/* The page leaves out the plugins that are off and names them here (src/pages.rs). */
const off=(document.documentElement.dataset.off||"").split(" ");
/* Parts of the wall that belong to a plugin: `load` runs at the start, every `every` ms and when
   the server pushes `event`, if there is one. */
const parts=[
  { id:"prayer", load:loadToday, every:30000 },   // times, status and time zone
  { id:"weather", event:"weather", load:loadWeather, every:60000 },
  { id:"calendar", event:"appointments", load:loadAppts, every:60000 },
].filter(p=>!off.includes(p.id));
if(off.includes("prayer")) parts.push({ id:"zone", load:loadZone, every:30000 });

if(off.includes("sunrise")) document.documentElement.dataset.sunrise="";   // the extension closes a window that is still open

initDebug();
document.addEventListener("visibilitychange",()=>{ if(!document.hidden){ syncClock.fresh(4); mediaTick(); } });  // resync when the tab wakes up
// The kiosk on the Pi is recognized by ?kiosk=1: no cursor, no UI.
if(new URLSearchParams(location.search).has("kiosk")) document.documentElement.classList.add("kiosk");

initVideo();
if(!off.includes("snapcast")) initUnlock();

syncClock();                        // set the clock right away …
setInterval(()=>syncClock(3),30000);// … and keep correcting drift
syncVideo();
setInterval(syncVideo,2000);
/* /?sunrise=1: this wall frames Sunrise TV. Sound and Live TV belong to the wall behind it. */
const framing=new URLSearchParams(location.search).has("sunrise");
let youtubeLoaded=false;
if(framing){
  if(!off.includes("sunrise")) import("./sunrise.js").then(m=>m.startSunrise(),window.pidashRecover);
}
else{ if(!off.includes("snapcast")) startSnapAudio(); initLiveTv(); }

/* The server pushes title, Live TV and volume (push.js). Polling runs every 2 s only without
   push, otherwise every 30 s as a safety net. */
const SAFETY_TICKS=15;
let ticks=0;
function mediaTick(){
  watchPush();
  watchContact();
  if(!pushAlive()||++ticks>=SAFETY_TICKS){ ticks=0; loadMedia(); }
}
loadSrcNames();
loadMedia();
// After an interruption, fetch everything the push does not carry once, right away.
startMediaPush({
  ...Object.fromEntries(parts.filter(p=>p.event).map(p=>[p.event,p.load.fresh])),
  sunrise(id){ document.documentElement.dataset.sunrise=id||""; },   // read by extensions/sunrise-tv/wall.js
  // A video from YouTube: this display plays it itself. Not the frame around Sunrise TV.
  youtube(id){ if(!off.includes("youtube")&&!framing&&(id||youtubeLoaded)){ youtubeLoaded=true; import("./youtube.js").then(m=>m.setYoutube(id),window.pidashRecover); } },
  // The default "rleud" is in dashboard.css and has no stylesheet of its own.
  appearance(d){ if(d.screens!=="rleud"||document.querySelector("link[data-font]")) import("../look.js").then(m=>m.useFont(d.screens==="rleud"?null:d.screens),()=>{}); },
  back(){ loadSrcNames.fresh(); parts.forEach(p=>p.load.fresh()); loadWarnings.fresh(); syncClock.fresh(3); }
});
setInterval(mediaTick,2000);
setInterval(loadSrcNames,60000);   // playlist and channel names

// The server pushes changes at once; the interval is the safety net.
for(const p of parts){ p.load(); setInterval(p.load,p.every); }
if(!off.includes("ikea")) watchRoom();
loadWarnings();
tick();                             // clock and date right away, not only after 1 s
setInterval(tick,1000);
setInterval(loadWarnings,30000);  // notices from the server (only reads memory)
setInterval(rotateWarn,10000);    // several notices one after the other
watchPasscode();                  // only on the device's own screen

// For the boot guard in index.html: all modules loaded, all timers running.
window.pidashStarted=true;

// PWA: a service worker needs a secure context (HTTPS or localhost); over http on the LAN it is skipped.
if("serviceWorker" in navigator){ navigator.serviceWorker.register("/sw.js").catch(()=>{}); }
