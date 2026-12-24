/* limit.js – long lists: the first ten rows, then "Show all N" / "Show less". One mechanism for
   playlists, favorites, radio, Live TV, "Up next", "Recently played", search and history. Every
   limited box carries `data-list`, the key that remembers whether it is expanded, so this
   survives every rebuild by poll or SSE. All rows stay in the DOM and are only hidden by CSS:
   order, counters and live updates always work on the whole list. The row that is playing stays
   visible even beyond the tenth. */
import { T } from "./i18n.js";
import { keepFocus } from "./dom.js";
import { lists } from "./lists.js";

const LIMIT = 10;
const expanded = new Set();

const rowsOf = box => {
  const table = box.querySelector("tbody");
  return table ? [...table.children] : [...box.children].filter(el => el.classList.contains("trk"));
};

/** Adjusts limit and button to the current rows of a box (after every render). */
export function limitList(box){
  if (!box || !box.dataset.list) return;
  const rows = rowsOf(box), n = rows.length, all = expanded.has(box.dataset.list);
  box.classList.toggle("is-limited", n > LIMIT && !all);
  rows.forEach((r, i) => r.classList.toggle("is-over", i >= LIMIT));
  let btn = [...box.children].find(el => el.classList.contains("list-more"));
  if (n <= LIMIT){ if (btn) btn.remove(); return; }
  if (!btn){
    btn = document.createElement("button");
    btn.type = "button"; btn.className = "list-more";
    box.appendChild(btn);
  }
  // Whatever needs attention in the hidden rows is shown in the button.
  const count = cls => rows.slice(LIMIT).filter(r => r.classList.contains(cls)).length;
  const loading = count("trk--loading"), failed = count("trk--failed");
  const html = all ? T.showLess
    : T.showAll(n) + (loading ? " · " + T.moreLoading(loading) : "") + (failed ? '<span class="is-bad">' + " · " + T.moreFailed(failed) + '</span>' : "");
  if (btn._html !== html){ btn._html = html; btn.innerHTML = html; }
  btn.setAttribute("aria-expanded", String(all));
}

/** Show the whole list (button, or when dragging beyond the limit). */
export function expandList(box){
  if (!box || expanded.has(box.dataset.list)) return;
  expanded.add(box.dataset.list);
  limitList(box);
}

/* The slider under the finger. Focus and :active do not work for this: on a touchscreen it gets
   neither while dragging. `change` only fires after `pointerup`; until then the slider must stay
   in place, otherwise the value is lost. */
let held = null;
document.addEventListener("pointerdown", e => { held = e.target.closest("input[type=range]"); });
document.addEventListener("change", () => { held = null; }, true);
for (const end of ["pointerup", "pointercancel"]) document.addEventListener(end, () => setTimeout(() => { held = null; }, 0));

/** A menu or select is open, or a slider is being dragged. */
function inUse(box){
  const a = document.activeElement;
  return box.contains(held) || !!box.querySelector(".pl-menu.open") || (!!a && box.contains(a) && a.matches("select"));
}
/** Load what was skipped once the box is free again (the current state would be old by then). */
function loadLater(box){
  clearTimeout(box._later);
  box._later = setTimeout(() => inUse(box) ? loadLater(box) : lists.reload(), 1000);
}

/** Sets the content of a box that is a list or contains lists. Unchanged HTML stays (no flicker),
 *  the focus stays on the same control of the same row. Whatever is in use stays untouched and is
 *  reloaded afterwards. */
export function setListHtml(box, html){
  if (box._html === html) return;
  if (inUse(box)){ loadLater(box); return; }
  keepFocus(box, () => {
    box.innerHTML = html;
    box._html = html;
    if (box.dataset.list) limitList(box);
    else box.querySelectorAll("[data-list]").forEach(limitList);
  });
}

/** Click on "Show all"/"Show less"; `true` if it belonged here. */
export function handleMoreClick(e){
  const btn = e.target.closest(".list-more");
  if (!btn) return false;
  const box = btn.closest("[data-list]");
  if (!expanded.delete(box.dataset.list)){ expandList(box); return true; }
  limitList(box);
  // Collapsed: the list head can be far above the window.
  const card = box.closest(".list") || box, scroller = box.closest(".pd-scroll");
  if (scroller && card.getBoundingClientRect().top < scroller.getBoundingClientRect().top) card.scrollIntoView({ block: "start" });
  btn.focus({ preventScroll: true });
  return true;
}
