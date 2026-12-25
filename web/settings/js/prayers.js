/* prayers.js – calls to prayer: today's time, on/off switch and test per entry. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { PLAY_SVG, STOP_SVG, LI, rowIcon } from "./icons.js";
import { onClick } from "./clicks.js";
import { isOff } from "./plugins.js";
import { state } from "./state.js";

const EVENTS = [
  ["fajr","Al Fajr",T.daily],
  ["dhuhr","Al Dhuhr",T.daily],
  ["asr","Al Asr",T.daily],
  ["maghrib","Al Maghrib",T.daily],
  ["isha","Al Isha",T.daily],
  ["friday_morning",T.fridayBarakat,T.fridays],
  // No MP3: switches to the playlist (friday_after_dhuhr_playlist).
  ["friday_after_dhuhr",T.fridayNasheed,T.fridays],
  ["salawat","Salawat",T.afterAdhan],
  ["mecca",T.meccaName,T.mecca],   // only a picture on the screens
].filter(([k]) => k !== "mecca" || !isOff("mecca"));
export const ENABLE_KEY = {
  fajr:"enable_fajr", dhuhr:"enable_dhuhr", asr:"enable_asr", maghrib:"enable_maghrib", isha:"enable_isha",
  friday_morning:"enable_friday_morning", friday_after_dhuhr:"enable_friday_after_dhuhr",
  salawat:"enable_salawat", ...isOff("mecca") ? {} : { mecca:"show_mecca_live" },
};

/** Icon per entry: moon at night (Fajr, Maghrib, Isha), sun by day (Dhuhr, Asr), the prayer icon
 *  for Friday and Salawat. */
const PRAYER_ICON = { fajr: LI.moon, dhuhr: LI.sun, asr: LI.sun, maghrib: LI.moon, isha: LI.moon };

/** No sound of its own, so nothing to test; the empty slot keeps the switches aligned. */
const SILENT = new Set(["friday_after_dhuhr","mecca"]);

/** Entries with a time in /api/today. */
const TIMED = new Set(["fajr","dhuhr","asr","maghrib","isha"]);

/** Writes today's times into the rows. The next prayer shows when its call plays, as on the home
 *  page: after Isha that is tomorrow's Fajr, a minute off today's on many days. */
export async function loadPrayerTimes(){
  if (isOff("prayer")) return;
  let d;
  try { d = await api.getLatest("today", "/api/today"); } catch(_e){ return; }
  const next = d && d.next && d.next.epoch > d.server_epoch ? d.next : null;
  for (const k of TIMED)
    $("time-" + k).textContent = (next && next.label.toLowerCase() === k && next.time) || (d && d.times && d.times[k]) || "";
}

/** Sets a button to "running" (Stop) or "ready" (Test): icon, color and name. */
function setRunning(btn, on){
  const label = EVENTS.find(e => e[0] === btn.dataset.test)[1];
  btn.dataset.run = on ? "1" : "0";
  for (const a of ["title", "aria-label"]) btn.setAttribute(a, on ? T.stopTest(label) : T.testLabel(label));
}
function endTests(){
  for (const b of document.querySelectorAll('.tbtn[data-test][data-run="1"]')) setRunning(b, false);
}
let heard = null;   // the test the engine is playing
const playing = () => state.np.event_test ? state.np.event : null;
/** Once a test is over (or stopped elsewhere), its button is ready again. */
function followTest(){
  const now = playing();
  const btn = heard && heard !== now && document.querySelector('.tbtn[data-test="'+heard+'"][data-run="1"]');
  if (btn) setRunning(btn, false);
  heard = now;
}
async function toggleTest(btn){
  // Is this call playing? -> stop it.
  if (btn.dataset.run === "1"){
    endTests();
    const { ok } = await api.mutate(T.what.stop, "POST", "/api/stop");
    if (!ok && playing() === btn.dataset.test) setRunning(btn, true);   // it still plays
    return;
  }
  endTests();   // only one plays at a time
  setRunning(btn, true);
  const started = btn._s = Date.now();
  const r = await api.mutate(T.what.testEvent, "POST", "/api/test/" + btn.dataset.test);
  if (!r.ok){ setRunning(btn, false); return; }
  // Never heard, e.g. without audio output: ready again at some point.
  setTimeout(() => { if (btn._s === started && heard !== btn.dataset.test) setRunning(btn, false); }, 150000);
}

/** Builds the list (settings-form.js saves the switches) and wires up the test buttons. */
export function init(){
  if (isOff("prayer")) return;
  $("events").innerHTML = EVENTS.map(([k, label, interval]) =>
    '<div class="trk prayer-row" data-k="'+k+'">'+
      rowIcon(PRAYER_ICON[k] || LI.prayer)+
      '<div class="trk__body"><span class="trk__title">'+esc(label)+'</span><span class="trk__meta">'+esc(interval)+'</span></div>'+
      (TIMED.has(k) ? '<span class="prayer-row__time" id="time-'+k+'"></span>' : '')+
      '<label class="ptog" title="'+esc(T.toggleOnOff(label))+'"><input type="checkbox" id="'+ENABLE_KEY[k]+'" aria-label="'+esc(T.toggleOnOff(label))+'"><span class="ptog__sl"></span></label>'+
      (SILENT.has(k) ? '<span class="tbtn-gap"></span>' :
      '<button type="button" class="tbtn" data-test="'+k+'" data-run="0" title="'+esc(T.testLabel(label))+'" aria-label="'+esc(T.testLabel(label))+'">'+PLAY_SVG+STOP_SVG+'</button>')+
    '</div>').join("");
  $("prayer-list-icon").innerHTML = LI.prayer;
  $("prayer-count").textContent = T.entries(EVENTS.length);
  addEventListener("pidash:nowplaying", followTest);
  onClick(e => {
    const b = e.target.closest(".tbtn[data-test]");
    if (b) toggleTest(b);
    return !!b;
  });
}
