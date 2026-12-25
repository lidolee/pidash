/* menu.js – three-dot menus: their entries, close, position, keyboard. What an entry does is up to
   the list it belongs to; clicks open the menu (player-clicks.js). The modal closes open menus too. */
import { esc } from "./dom.js";

/** One entry; `attrs` = finished attributes (escaped). */
export function menuItemHtml(icon, label, attrs, cls){
  return '<button type="button" class="pl-menu__item'+(cls?' '+cls:'')+'" role="menuitem" '+attrs+'><span class="pl-menu__ic">'+icon+'</span>'+esc(label)+'</button>';
}

/* Closes open three-dot menus. */
export function closeMenus(){
  document.querySelectorAll('.pl-menu.open').forEach(m => {
    m.classList.remove('open');
    const b = m.querySelector('[aria-expanded]');
    if (b) b.setAttribute('aria-expanded', 'false');
  });
}

const GAP = 5, EDGE = 8;   // distance to the button and to the window edge

/* The popup is position:fixed (otherwise .list{overflow:clip} cuts it off); on opening it is placed
   right-aligned below the button. Without room below it opens upwards; a menu taller than the
   window scrolls inside (max-height in the CSS). */
export function positionMenu(menu, btn){
  const pop = menu.querySelector('.pl-menu__pop');
  if (!pop) return;
  const r = btn.getBoundingClientRect();
  const w = pop.offsetWidth || 160, h = pop.offsetHeight;
  const left = Math.max(EDGE, Math.min(r.right - w, globalThis.innerWidth - w - EDGE));
  const fits = r.bottom + GAP + h <= globalThis.innerHeight - EDGE;
  pop.style.top = (fits ? r.bottom + GAP : Math.max(EDGE, r.top - GAP - h)) + 'px';
  pop.style.left = left + 'px';
}

// Close open menus on scroll and resize (fixed does not follow the content); scrolling inside the
// menu does not count.
globalThis.addEventListener('scroll', e => {
  if (e.target && e.target.closest && e.target.closest('.pl-menu__pop')) return;
  closeMenus();
}, true);
globalThis.addEventListener('resize', closeMenus);

// Keyboard in the open menu: arrows change the entry, Escape closes it and returns the focus to the
// button.
globalThis.addEventListener('keydown', e => {
  if (e.key !== 'Escape' && e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
  const menu = document.querySelector('.pl-menu.open');
  if (!menu) return;
  e.preventDefault();
  e.stopPropagation();
  if (e.key === 'Escape'){
    closeMenus();
    const b = menu.querySelector('[aria-expanded]');
    if (b) b.focus({ preventScroll: true });   // scrolling the page would close the menu
    return;
  }
  const items = [...menu.querySelectorAll('.pl-menu__item:not(:disabled)')].filter(i => i.offsetHeight > 0);
  if (!items.length) return;
  const i = items.indexOf(document.activeElement), step = e.key === 'ArrowDown' ? 1 : -1;
  items[i < 0 ? (step > 0 ? 0 : items.length - 1) : (i + step + items.length) % items.length].focus({ preventScroll: true });
}, true);
