/* settings-form.js – prayer times, place and options (/api/settings). Every confirmed change saves
   at once, and only its own field, so changes made elsewhere (import, second device) survive. */
import { T } from "./i18n.js";
import { $, esc, setBoxHtml } from "./dom.js";
import { api } from "./api.js";
import { isOff } from "./plugins.js";
import { ENABLE_KEY } from "./prayers.js";
import { failedLoad } from "./load-error.js";
import { setMsg } from "./message.js";
import { placeName, placeSearch } from "./place.js";
import { methodKey, methodLabel } from "./calculation.js";

/** Without prayer times only the place and the time zone are left. */
const times = !isOff("prayer");
const NUM = ["latitude","longitude", ...times ? ["fajr_angle","isha_angle",
  "adj_fajr","adj_sunrise","adj_dhuhr","adj_asr","adj_maghrib","adj_isha","friday_after_dhuhr_minutes"] : []];
const TXT = ["timezone", ...times ? ["madhab","friday_morning_time"] : []];
const BOOL = times ? [...Object.values(ENABLE_KEY), "high_latitude"] : [];
const FIELDS = new Set([...NUM, ...TXT, ...BOOL]);

let methods = [];      // calculations to choose from
let typing = "";      // field with input not confirmed yet
const queued = [];    // changes not saved yet
/** Show the server state without overwriting what is being typed or saved. */
function fill(s){
  const show = (k, prop, v) => { if (!(k === typing && $(k) === document.activeElement) && !queued.some(p => k in p)) $(k)[prop] = v; };
  for (const k of [...NUM, ...TXT]) show(k, "value", s[k]);
  for (const k of BOOL) show(k, "checked", !!s[k]);
  if (times){
    show("calculation", "value", methodKey(s, methods));
    $("high-latitude-row").hidden = Math.abs(s.latitude) <= 48;   // same as HIGH in src/plugins/prayer/times.rs
  }
  const placed = s.latitude !== 0 || s.longitude !== 0;
  $("place-now").textContent = !placed ? T.start.town.unset : s.place || s.latitude + ", " + s.longitude;
  $("place-zone").textContent = s.timezone;
}
let known = null;   // last read from the server
/** The fields show, and save, only what the device has said: until then the form is hidden (app.html). */
function reveal(){
  setBoxHtml($("settings-wait"), "");
  $("settings-form").hidden = false;
}
let outdated = false;   // the message says that the last load failed
export async function loadSettings(){
  if (times) loadMethods();
  try {
    fill(known = await api.getLatest("settings", "/api/settings"));
    reveal();
    if (outdated) setMsg("");
    outdated = false;
  } catch(e){
    if (failedLoad(e, !!known, $("settings-wait"), "settings", T.load.settings, loadSettings) !== false || !known) return;
    outdated = true;
    setMsg(T.loadSettingsFailed(e.message), "err");
  }
}

function markInvalid(el, bad){
  if (bad) el.setAttribute("aria-invalid", "true"); else el.removeAttribute("aria-invalid");
}

/* Saves run one after another, so that an older one never overwrites a newer one. */
let chain = Promise.resolve();
function save(patch){
  queued.push(patch);
  chain = chain.then(async () => {
    setMsg(T.saving);
    api.cancel("settings");
    let failed = null;
    try {
      await api.patch("/api/settings?actor=manual", patch);
      setMsg(T.saved, "ok");
    } catch(e){ failed = e; }
    queued.splice(queued.indexOf(patch), 1);
    if (failed && known) fill(known);
    await loadSettings();   // shows what really applies (also after an error)
    if (failed) setMsg(T.notSaved(failed.message), "err");
  });
  return chain;
}

/* ---- Calculation: methods from the server; changing the place never changes them by itself. ---- */
async function loadMethods(){
  if (methods.length) return;
  try { methods = await api.get("/api/v1/start/methods"); } catch(_){ return; }   // otherwise when opened next time
  $("calculation").insertAdjacentHTML("beforeend", methods.map(m => '<option value="'+esc(m.key)+'">'+esc(methodLabel(m))+'</option>').join(""));
  if (known) $("calculation").value = methodKey(known, methods);
}
/** Take over a place from the search. Angles and corrections stay. */
const pickPlace = h => save({ latitude: h.latitude, longitude: h.longitude, timezone: h.timezone, place: placeName(h) });
/** Another calculation: the server says what belongs to it (angles and its minutes). */
async function pickMethod(key){
  if (!key) return save({ calculation: "" });
  try {
    const { latitude, longitude, timezone, madhab } = await api.get("/api/settings");
    const t = await api.getLatest("start-times", "/api/v1/start/times?" + new URLSearchParams({ latitude, longitude, timezone, madhab, calculation: key }));
    await save(t.settings);
  } catch(e){
    if (e.aborted) return;
    setMsg(T.notSaved(e.message), "err");
    if (known) $("calculation").value = methodKey(known, methods);
  }
}

export function init(){
  placeSearch($("place-search"), $("place-results"), pickPlace);
  if (times) $("calculation").addEventListener("change", e => pickMethod(e.target.value));
  document.addEventListener("input", e => { if (FIELDS.has(e.target.id)) typing = e.target.id; });
  document.addEventListener("change", () => { typing = ""; });
  document.addEventListener("input", e => { if (e.target.getAttribute("aria-invalid") === "true") markInvalid(e.target, false); });
  document.addEventListener("change", e => {
    const el = e.target, k = el.id;
    if (!FIELDS.has(k)) return;
    let v = el.type === "checkbox" ? el.checked : String(el.value).trim();
    if (NUM.includes(k)){
      // Number("") would be 0: a cleared field must never be saved as 0.
      v = v === "" ? NaN : Number(v);
      markInvalid(el, !Number.isFinite(v));
      if (!Number.isFinite(v)){ setMsg(T.invalidNumbers(document.querySelector('label[for="' + k + '"]').textContent.trim()), "err"); return; }
    }
    // Coordinates set by hand: the place name is no longer right.
    save(k === "latitude" || k === "longitude" ? { [k]: v, place: "" } : { [k]: v });
  });
}
