/* place.js – setup wizard, "Where do you live?": enter a place (name, coordinates or location),
   show its times, save. Nothing is suggested; without a place there are no times. Without the
   prayer times only the place and its time zone are left. */
import { api } from "../../settings/js/api.js";
import { $, esc } from "../../settings/js/dom.js";
import { browserZone, findPlace, placeName, placeSearch } from "../../settings/js/place.js";
import { methodLabel, methodName } from "../../settings/js/calculation.js";
import { isOff } from "../../settings/js/plugins.js";
import { T } from "../../settings/js/i18n.js";
import { fail, flow, run, save, START } from "./flow.js";
import { arrived, ask, locator } from "./locate.js";

const times = !isOff("prayer");
const NAMES = ["Fajr", "Dhuhr", "Asr", "Maghrib", "Isha"];
let place, touched;
let shown;     // the times on the page; null until those for `place` have loaded
let wanted;    // calculation and madhab asked for last; empty = as configured
let listed;    // the calculation methods have loaded
let saved;     // place and calculation are already in the settings like this
let gps;       // back from the location request (locate.js)
let relay;     // the page that gets it

const hasPlace = s => !!s && !!(s.latitude || s.longitude);

export async function enter(){
  await loadMethods();
  if (place && times && !shown) await loadTimes(...wanted);   // came back, and they failed before
  if (place || touched) return;   // came back: everything is still there
  // The button appears once it is certain that the page behind it can do it.
  locator().then(url => { relay = url; paintLocate(); });
  const s = await api.get("/api/settings").catch(() => null);
  if (s && times) $("high").checked = !!s.high_latitude;
  const back = gps;
  gps = null;
  if (back){
    const [hit] = back.place ? await findPlace(back.place).catch(() => []) : [];
    if (hit) return choose(hit);
    $("town-hint").textContent = T.start.town.lost;
  }
  else if (hasPlace(s)){
    const at = s.latitude + ", " + s.longitude;
    saved = true;
    await use({ latitude: s.latitude, longitude: s.longitude, timezone: s.timezone, label: s.place || at, town: (s.place || "").split(",")[0] });
  }
}

/** The list behind "Change". If it fails, it is loaded again on the next opening or for the next place. */
async function loadMethods(){
  if (!times || listed) return;
  let list;
  try { list = await api.get(START + "/methods"); }
  catch(e){ fail(e); return; }
  $("method").innerHTML = list.map(m => '<option value="'+esc(m.key)+'">'+esc(methodLabel(m))+'</option>').join("");
  listed = true;
  if (shown) paintTimes();   // selects the method of the times already there
}

const choose = hit => { saved = false; return use({ ...hit, label: placeName(hit), town: hit.region ? hit.name : "" }); };
function use(p){
  place = p;
  $("town").value = p.label;
  $("town-hint").textContent = T.start.town.zone(p.timezone);
  paintLocate();
  if (times){
    $("without").hidden = true;
    return loadTimes("", "");
  }
  $("place-ok").textContent = T.start.next;
  $("place-ok").hidden = false;
}
const paintLocate = () => { $("locate").hidden = !relay || !!place; };

/** Times for the chosen place; empty values = as configured. Leaves #err alone: it may hold the
    message of another request. */
async function loadTimes(calculation, madhab){
  wanted = [calculation, madhab];
  shown = null;
  $("place-ok").disabled = true;
  const q = new URLSearchParams({ latitude: place.latitude, longitude: place.longitude, timezone: place.timezone,
    calculation, madhab, high_latitude: $("high").checked });
  try { shown = await api.getLatest("start-times", START + "/times?" + q); }
  catch(e){ fail(e); return; }
  paintTimes();
  $("place-ok").disabled = false;
}
function paintTimes(){
  const { key, settings, times, high, missing } = shown;
  $("today-title").textContent = place.town ? T.start.today.title(place.town) : T.start.today.here;
  $("no-sun").hidden = !missing;
  if (missing) $("no-sun").textContent = T.start.today[missing](place.town || place.label) + (times ? " " + T.start.today.at45 : "");
  $("today-list").innerHTML = times
    ? NAMES.map((n, i) => '<div class="start__row"><span class="start__what">'+n+'</span><strong class="start__val">'+times[i]+'</strong></div>').join("")
    : '<div class="start__row">'+esc(T.start.today.none)+'</div>';
  // Angles and coordinates only appear behind "Change".
  $("calc-name").textContent = key ? methodName({ key }) : T.start.calc.own;
  $("place-at").textContent = T.start.town.at(place.latitude + ", " + place.longitude);
  if (!key && !$("method").querySelector('[value=""]')) $("method").insertAdjacentHTML("afterbegin", '<option value="">'+esc(T.start.calc.own)+'</option>');
  $("method").value = key; $("asr").value = settings.madhab;
  $("high-row").hidden = !high;
  $("high-text").textContent = high ? T.start.calc[high] : "";
  $("compare").textContent = T.start.today.compare + (key === "karachi" ? " " + T.start.today.hanafi : "");
  $("place-ok").textContent = times ? T.start.town.ok : T.start.town.okNone;
  $("today").hidden = $("place-ok").hidden = false;
}

function initCalculation(){
  $("calc-change").addEventListener("click", () => {
    const open = $("calc-form").hidden;
    $("calc-form").hidden = !open;
    $("calc-change").setAttribute("aria-expanded", String(open));
  });
  const change = (id, madhab) => $(id).addEventListener("change", () => {
    saved = false; $("err").textContent = "";
    loadTimes($("method").value, madhab());
  });
  change("method", () => "");
  for (const id of ["asr", "high"]) change(id, () => $("asr").value);
}

export function init(){
  place = shown = null; saved = touched = listed = false; relay = "";
  gps = arrived();
  placeSearch($("town"), $("town-hits"), hit => { $("err").textContent = ""; loadMethods(); choose(hit); });
  $("town").addEventListener("focus", () => $("town").select());
  $("town").addEventListener("input", () => {   // the times below belong to the old place
    touched = true; place = shown = null; saved = false;
    api.cancel("start-times");
    $("town-hint").textContent = T.start.town.hint;
    $("place-ok").hidden = true;
    if (times){ $("today").hidden = true; $("without").hidden = false; }
    paintLocate();
  });
  run($("locate"), () => ask(relay));
  if (times) initCalculation();
  run($("place-ok"), async () => {
    if (!saved) await save({ latitude: place.latitude, longitude: place.longitude, timezone: place.timezone, place: place.label,
      ...times && { ...shown.settings, high_latitude: $("high").checked } });
    await flow.next();
  });
  run($("place-skip"), async () => {   // without a place at least the clock is right
    const s = await api.get("/api/settings"), timezone = browserZone();
    if (timezone && !hasPlace(s)) await save({ timezone });
    await flow.next();
  });
}
