/* snapaudio.js – hidden Snapweb iframe (sound via Snapcast). */
import { getJson, withTimeout } from "../net.js";

const PROBE_MS=10000;

const GESTURES=["click","keydown","touchstart","pointerdown"];
function unlock(){
  GESTURES.forEach(ev=>window.removeEventListener(ev,unlock));   // only the first gesture counts
  // Outside the kiosk: reload the Snapweb iframe on the first user gesture, so its audio may
  // start. On a kiosk (autoplay flag) it already plays; a reload is at most a short gap.
  const f=document.getElementById("snapaudio"); if(f&&f.src) f.src=f.src;
}
export function initUnlock(){
  GESTURES.forEach(ev=>window.addEventListener(ev,unlock));
}

// Start the Snapcast audio: hidden Snapweb on :1780 (same host as the dashboard). Ambient and
// adhan both use it, in sync with the Bluetooth speaker. Exception: with native_audio=true a
// native snapclient on this device plays the sound, so no iframe is loaded (it would play
// twice). The setting is read when the page loads; a change takes effect after a reload. If it
// cannot be read, the iframe is loaded.
// The screen on the device itself (packaging/screen, http://localhost) always stays silent:
// geb-snapclient already plays there, everything would be heard twice.
const ON_DEVICE=["localhost","127.0.0.1","[::1]"];
export function startSnapAudio(){
  const f=document.getElementById("snapaudio"); if(!f||ON_DEVICE.includes(location.hostname)) return;
  const url=location.protocol+"//"+location.hostname+":1780/";
  /* Load only once the snapserver answers: if it is not running yet (power cut, all devices
     start at the same time), the iframe would show an error page forever. Once loaded, Snapweb
     reconnects by itself. */
  const load=()=>withTimeout(PROBE_MS,signal=>fetch(url,{mode:"no-cors",cache:"no-store",signal}))
    .then(()=>{ f.src=url; },()=>{ setTimeout(load,PROBE_MS); });
  getJson("/api/audio").then(a=>{
    if(a&&a.native_audio) return;        // sound from the native snapclient, no browser audio
    load();
  }).catch(load);
}
