/* place.js – search for a place instead of typing coordinates (GET /api/v1/geocode, the same
   provider as the weather). Used in Settings and in the first setup. */
import { esc } from "./dom.js";
import { api } from "./api.js";
import { T } from "./i18n.js";

const TYPE_MS = 400;

/** Hits for a name or for coordinates ("47.377, 8.542"); the time zone comes from the place. That
 *  of this browser says in which country to look first. */
export const findPlace = q => {
  const zone = browserZone();
  return api.getLatest("geocode", "/api/v1/geocode?q=" + encodeURIComponent(q) + (zone && "&zone=" + encodeURIComponent(zone)));
};
/** Name to store and show, e.g. "Bern, Canton of Bern". */
export const placeName = h => h.region ? h.name + ", " + h.region : h.name;

/** Time zone of this browser: sets the clock as long as no place is chosen. */
export const browserZone = () => { try { return Intl.DateTimeFormat().resolvedOptions().timeZone || ""; } catch(_){ return ""; } };

/** Search field `el` with hit list `box`; `pick(place)` receives the choice. */
export function placeSearch(el, box, pick){
  let hits = [], timer = null;
  const show = html => { box.innerHTML = html; box.hidden = !html; };
  const note = (text, cls = "") => '<div class="tracks__empty'+cls+'">'+esc(text)+'</div>';
  async function search(){
    const q = el.value.trim();
    if (q.length < 2){ api.cancel("geocode"); hits = []; show(""); return; }
    show(note(T.start.town.searching));
    try { hits = await findPlace(q); }
    catch(e){ if (!e.aborted){ hits = []; show(note(e.message, " err")); } return; }
    if (!Array.isArray(hits)) hits = [];
    show(!hits.length ? note(T.start.town.none) : '<div class="list">'+hits.map((h, i) =>
      '<button type="button" class="place" data-place="'+i+'"><strong>'+esc(h.name)+'</strong><span class="muted">'+esc(h.region || h.timezone)+'</span></button>').join("")+'</div>');
  }
  el.addEventListener("input", () => { clearTimeout(timer); timer = setTimeout(search, TYPE_MS); });
  el.addEventListener("keydown", e => {
    if (e.key === "Enter"){ e.preventDefault(); clearTimeout(timer); search(); }
    else if (e.key === "Escape"){ clearTimeout(timer); el.value = ""; search(); }
  });
  box.addEventListener("click", e => {
    const b = e.target.closest("[data-place]");
    if (!b) return;
    const h = hits[+b.dataset.place];
    clearTimeout(timer);
    el.value = ""; hits = []; show("");
    el.focus();
    pick(h);
  });
}
