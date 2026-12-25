/* dom.js – small stateless DOM helpers shared by all modules. All pages build HTML as strings;
   `esc` is the one place that escapes values for both text and attribute context. */

export const $ = id => document.getElementById(id);

/** Escapes for text and attribute context (including quotes). */
export const esc = s => { const d=document.createElement("div"); d.textContent=s==null?"":s;
  return d.innerHTML.replace(/"/g,"&quot;").replace(/'/g,"&#39;"); };

// Fills the slider track up to the thumb (CSS variable --fill = percent 0..100).
export function fillRange(el){ if(!el) return; const lo=+el.min||0, hi=+el.max||100;
  el.style.setProperty("--fill", ((el.value-lo)/((hi-lo)||1)*100)+"%"); }

// Set only on change (no complete rerender every few seconds; scroll position, text selection
// and focus stay).
export function setBoxHtml(box, html){
  if (box._html === html) return;
  box._html = html;
  box.innerHTML = html;
}

/* Controls in the lists that are found again after a rebuild. */
const FOCUSABLE = ["[data-tog]", ".pl-play", ".pl-mode", ".list__grip", ".list-more", ".trk__grip", ".trk__title",
  ".trk__yt", ".trk__fav", ".trk__retry", ".trk__x", "[data-menu]"];

/** Runs `rebuild` and then returns the focus to the same control of the same card or row
 *  (keyboard users would otherwise lose it on every poll). */
export function keepFocus(box, rebuild){
  const a = document.activeElement;
  if (a && a.id && a !== box && box.contains(a)){   // switches and sliders have a fixed id
    rebuild();
    const el = a.isConnected ? null : $(a.id);
    if (el) el.focus({ preventScroll: true });
    return;
  }
  const sel = a && a !== box && box.contains(a) ? FOCUSABLE.find(s => a.matches(s)) : null;
  if (!sel){ rebuild(); return; }
  const inBox = s => { const el = a.closest(s); return el && el !== box && box.contains(el) ? el : null; };
  const card = inBox(".list[data-pl]"), list = inBox("[data-list]"), row = inBox(".trk");
  const rows = root => [...root.querySelectorAll(".trk")];
  const key = r => r.getAttribute("data-yt") || r.getAttribute("data-row"), yt = row && key(row), at = row ? rows(list || card || box).indexOf(row) : -1;
  rebuild();
  let el = a;
  if (!a.isConnected){
    let root = card ? box.querySelector('.list[data-pl="' + ytSel(card.dataset.pl) + '"]') : box;
    if (root && list) root = root.querySelector('[data-list="' + ytSel(list.dataset.list) + '"]');
    if (root && row){
      const all = rows(root), same = r => r && key(r) === yt;   // history: one song several times
      root = same(all[at]) ? all[at] : all.find(same);
    }
    // Row gone (e.g. star removed): focus the head, never the button of another row.
    el = root ? root.querySelector(sel) : row && row.hasAttribute("data-row") ? box.querySelector("[data-tog]") : null;
  }
  if (el && document.activeElement !== el) el.focus({ preventScroll: true });
}

/** Gray notice in a box (loading and error state of the system lists). */
export function mutedBox(text){ return '<div class="st-note">' + esc(text) + '</div>'; }

/** Value safe for use in attribute selectors (`[data-yt="…"]`). */
export function ytSel(yt){
  const css = globalThis.CSS;
  return (css && css.escape) ? css.escape(yt) : String(yt).replace(/["\\]/g,"\\$&");
}
/** A <details> that floats over the page: closes on a click elsewhere and on Escape. */
export function closing(box){
  document.addEventListener("click", e => { if (box.open && !box.contains(e.target)) box.open = false; });
  box.addEventListener("keydown", e => { if (e.key === "Escape" && box.open){ box.open = false; box.querySelector("summary").focus(); } });
}
