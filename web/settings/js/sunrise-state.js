/* sunrise-state.js – state of Sunrise TV and commands to it (src/plugins/sunrise.rs), on every page: as
   long as it is open, the player card, the bar and the volume show and control Sunrise TV instead
   of the music. Card, program guide and channel list: sunrise.js. */
import { T } from "./i18n.js";
import { api } from "./api.js";
import { every } from "./tick.js";
import { lists } from "./lists.js";
import { isOff } from "./plugins.js";

export const URL = "/api/v1/sunrise";
/** How long a window takes to report after opening. */
const START_MS = 15000;

/** Same shape as GET /api/v1/sunrise. */
export const sr = { open: null, screens: 0, volume: 0, playing: {} };
let since = 0, busy = 0, known = false;

/** First answer received (even a failed one)? Before that the card draws nothing, otherwise it would grow afterwards. */
export const sunriseKnown = () => known;
export const sunriseOpen = () => sr.open != null;
export const clock = t => new Date(t * 1000).toLocaleTimeString(T.locale, { hour: "2-digit", minute: "2-digit" });

/** "Sunrise TV · SRF 1" and the program. */
export const sunriseName = () => ["Sunrise TV", sr.playing.name].filter(Boolean).join(" · ");
export const sunriseTitle = () => sr.playing.title || sr.playing.name || "Sunrise TV";
export function sunriseStatus(){
  const p = sr.playing;
  if (!sunriseOpen()) return T.sunrise.closed;
  if (!sr.screens) return Date.now() - since < START_MS ? T.sunrise.opening : T.sunrise.none;
  if (!p.channel) return T.sunrise.choose;
  if (sr.failed && sr.pos == null) return T.sunrise.failed;
  if (sr.pos == null) return T.sunrise.loading;
  return [p.start ? clock(p.start) + "–" + clock(p.end) : "", sr.paused ? T.sunrise.paused : p.live ? T.sunrise.live : p.time ? T.sunrise.at(clock(p.time)) : ""]
    .filter(Boolean).join(" · ");
}

function take(d){
  known = true;
  if (d.open != null && !sunriseOpen()) since = Date.now();
  Object.assign(sr, d, { playing: d.playing || {} });
  lists.sunrise();
}
export async function loadSunrise(){
  if (isOff("sunrise")){ if (!known) take(sr); return; }   // the card is drawn (and hidden), nothing is asked
  if (busy) return;
  let d;
  try { d = await api.getLatest("sunrise", URL); }
  catch(e){ if (!known && !e.aborted) take(sr); return; }   // the last state stays
  if (!busy && d && typeof d === "object") take(d);
}
/** Send a command; `now` is shown at once and dropped on an error. */
export async function sendSunrise(path, body, now){
  const before = { ...sr };
  busy++; api.cancel("sunrise");
  if (now) take({ ...sr, ...now });
  const r = await api.mutate(T.what.sunrise, "POST", URL + path, body);
  busy--;
  if (!r.ok && now) take(before);
  await loadSunrise();
}
export const pauseSunrise = paused => sendSunrise("/control", paused ? "pause" : "play", { paused });
export const closeSunrise = () => sendSunrise("/close", undefined, { open: null });

/** "Sunrise TV" button (card, tile on Home): last channel watched on, or off. */
export function handleSunriseToggle(e){
  if (!e.target.closest("[data-sunrise]")) return false;
  if (sunriseOpen()) closeSunrise();
  else sendSunrise("/open", undefined, { open: 1, screens: 0 });
  return true;
}

export function initSunriseState(){
  loadSunrise();
  every(1500, loadSunrise, sunriseOpen);   // the server does not report program and position by itself
}
