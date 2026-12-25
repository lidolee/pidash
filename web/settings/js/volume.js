/* volume.js – the volume in the header: always the level, expanded the slider and mute.
   While dragging, the finger decides: only the latest value is ever sent, one after another (at
   most every GAP_MS). Messages from the server (SSE) during this time are echoes of older values and
   are only remembered. The server counts again once the last own command is HOLD_MS old, so the
   slider never jumps back.
   As long as Sunrise TV is open, the slider belongs to the TV (sound of the screens). */
import { T } from "./i18n.js";
import { $, closing, fillRange } from "./dom.js";
import { api } from "./api.js";
import { toast } from "./toast.js";
import { state } from "./state.js";
import { connectLists } from "./lists.js";
import { sr, sunriseOpen } from "./sunrise-state.js";
import { VOL_ON_PATH, VOL_OFF_PATH } from "./icons.js";

const GAP_MS = 200, HOLD_MS = 1000, RETRY_MS = 4000, RETRY_MAX_MS = 60000;

let dragging = false, want = null, busy = false, last = null, timer = null, retry = null, retryMs = RETRY_MS;

function paint(v){
  state.vol = v;
  const el = $("vol");
  el.disabled = !v.ok;
  if (v.ok) el.value = v.muted ? 0 : v.percent;
  fillRange(el);
  $("vol-val").textContent = !v.ok ? "–" : v.muted ? T.muted : T.percent(v.percent);
  const b = $("vol-mute");
  b.disabled = !v.ok;
  b.title = !v.ok ? T.speakersOffline : v.muted ? T.unmute : T.mute;
  b.setAttribute("aria-label", b.title);
  b.setAttribute("aria-pressed", String(v.ok && v.muted));
  for (const i of [b, $("vol-icon")]) i.querySelector("path").setAttribute("d", v.ok && !v.muted ? VOL_ON_PATH : VOL_OFF_PATH);
  el.setAttribute("aria-label", sunriseOpen() ? T.tvVolume : T.volume);
}

function fromServer(v){
  last = v;
  if (v.ok){ clearTimeout(retry); retryMs = RETRY_MS; }
  if (!dragging && !want && !busy && !timer) paint(v);
}
let speakers = null, tv = false, tvBefore = 50;   // level before muting
function fromSpeakers(v){ speakers = v; if (!sunriseOpen()) fromServer(v); }
function onSunrise(){
  const now = sunriseOpen();
  if (now) fromServer({ percent: sr.volume, muted: !sr.volume, ok: true });
  else if (tv && speakers) fromServer(speakers);
  tv = now;
}
/** SSE state (unnamed 'message' event). */
export function applyVolumeSnapshot(s){
  fromSpeakers({ percent: Number(s.bt_percent) || 0, muted: !!s.bt_muted, ok: s.bt_ok !== false });
}
/** Fetch the state. Retries by itself after an error: SSE only reports changes, and a short dropout
    does not change the level, so the slider would otherwise stay "offline". */
export async function loadVolume(){
  try { const v = await api.getLatest("volume", "/api/v1/volume"); fromSpeakers({ percent: v.percent, muted: v.muted, ok: true }); }
  catch(e){
    if (e.aborted) return;
    fromSpeakers({ percent: 0, muted: false, ok: false });
    clearTimeout(retry);
    retry = setTimeout(loadVolume, retryMs);
    retryMs = Math.min(retryMs * 2, RETRY_MAX_MS);
  }
}

function set(v){
  want = { ...v, tv: sunriseOpen() }; paint({ ...v, ok: true });
  // A pause after the last send (timer) ends in next(); otherwise send at once.
  if (!busy && !timer) send();
  else if (!busy && timer.hold) next();
}
async function send(){
  const v = want;
  want = null; busy = true; last = null;
  api.cancel(v.tv ? "sunrise" : "volume");   // an earlier request would bring back the old level
  let failed = null;
  // Not via api.mutate: that would hold back the player's messages while dragging.
  try {
    if (v.tv){ sr.volume = v.percent; await api.post("/api/v1/sunrise/control", { volume: v.percent }); }
    else await api.post("/api/v1/volume?actor=manual", { percent: v.percent, muted: v.muted });
  }
  catch(e){ failed = e; }
  busy = false;
  if (failed && !want){
    toast.show(T.failed({ what: T.what.volume, msg: failed.message }), "err");
    dragging = false; loadVolume();
    return;
  }
  wait(GAP_MS, false);
}
function wait(ms, hold){ timer = { hold, id: setTimeout(next, ms) }; }
function next(){
  const held = timer && timer.hold;
  if (timer) clearTimeout(timer.id);
  timer = null;
  if (want) send();
  else if (dragging || !held) wait(HOLD_MS, true);
  else if (last) paint(last);
}

export function initVolume(){
  const el = $("vol");
  const value = () => ({ percent: Math.round(Number(el.value) || 0), muted: false });
  el.addEventListener("input", () => { dragging = true; set(value()); });
  // The thumb belongs to the finger as soon as it is held, even before it moves; on release the
  // value is already on its way with the last `input`.
  el.addEventListener("pointerdown", () => { dragging = true; });
  for (const end of ["change", "pointerup", "pointercancel", "blur"]) el.addEventListener(end, () => {
    dragging = false;
    if (last && !want && !busy && !timer) paint(last);
  });
  connectLists({ sunrise: onSunrise });
  closing($("volume"));
  $("vol-mute").addEventListener("click", () => {
    if (!sunriseOpen()){ set({ percent: state.vol.percent, muted: !state.vol.muted }); return; }
    const p = state.vol.percent;   // Sunrise TV has no mute, only 0
    if (p) tvBefore = p;
    set({ percent: p ? 0 : tvBefore, muted: !!p });
  });
}
