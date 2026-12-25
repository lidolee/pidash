/* tabs.js – a row of tabs of which one shows its panel. What the tabs are called and what a panel
   contains is up to the page. Follows the WAI-ARIA pattern: Tab reaches the chosen tab, the arrow
   keys, Home and End choose another one. The address keeps the choice (/devices#sensors) for a reload
   or a bookmark; Back leaves the page, not the tab. */
import { esc } from "./dom.js";

const KEYS = {
  ArrowRight: (i, n) => (i + 1) % n, ArrowLeft: (i, n) => (i + n - 1) % n,
  Home: () => 0, End: (_i, n) => n - 1,
};
const tabHtml = t => '<button type="button" class="tabs__tab" role="tab" id="tab-'+esc(t.id)+'" data-tab="'+esc(t.id)+'" aria-controls="'+esc(t.panel)+'">'+
  esc(t.label)+(t.count ? ' <span class="list__badge">'+t.count+'</span>' : "")+'</button>';

/** The tab the address names; sections from before the tabs too (/devices#desk-box). */
export const tabInAddress = () => location.hash.slice(1).replace(/-box$/, "");

/** Tabs in `bar`. `onShow(id)` runs whenever another tab shows, `onPick(id)` if a person chose it. */
export function createTabs(bar, { onShow = () => {}, onPick = () => {} } = {}){
  let tabs = [], current = null, drawn = "";
  const button = id => bar.querySelector('[data-tab="' + id + '"]');

  function mark(){
    for (const t of tabs){
      const on = t.id === current, b = button(t.id);
      b.setAttribute("aria-selected", String(on));
      b.tabIndex = on ? 0 : -1;
    }
    const chosen = tabs.find(t => t.id === current);
    for (const id of new Set(tabs.map(t => t.panel))){
      const panel = document.getElementById(id);
      panel.hidden = !chosen || id !== chosen.panel;
      panel.setAttribute("role", "tabpanel");
      if (!panel.hidden) panel.setAttribute("aria-labelledby", "tab-" + current);
    }
  }
  function show(id){
    const other = id !== current;
    current = id;
    mark();
    if (other) onShow(id);
  }
  function pick(id){
    show(id);
    button(id).focus();
    button(id).scrollIntoView({ block: "nearest", inline: "nearest" });
    globalThis.history.replaceState(null, "", "#" + id);
    onPick(id);
  }

  bar.addEventListener("click", e => {
    const b = e.target.closest("[data-tab]");
    if (b) pick(b.dataset.tab);
  });
  bar.addEventListener("keydown", e => {
    const next = KEYS[e.key], i = tabs.findIndex(t => t.id === current);
    if (!next || i < 0) return;
    e.preventDefault();
    pick(tabs[next(i, tabs.length)].id);
  });

  // The address of the open page changes to another tab (typed in, or a link).
  globalThis.addEventListener("popstate", () => {
    const id = tabInAddress();
    if (bar.offsetWidth && tabs.some(t => t.id === id)) show(id);
  });

  return {
    current: () => current,
    /** The tabs there are now: `[{ id, label, count, panel }]`. `wanted` shows if it is one of them,
     *  otherwise the one that showed before, otherwise the first. One alone needs no row. */
    set(list, wanted){
      const html = list.map(tabHtml).join(""), focused = bar.contains(document.activeElement);
      tabs = list;
      bar.hidden = list.length < 2;
      if (html !== drawn) bar.innerHTML = drawn = html;
      const there = id => list.some(t => t.id === id);
      const id = [wanted, current].find(there) ?? (list[0] ? list[0].id : null);
      show(id);
      if (focused && id && !bar.contains(document.activeElement)) button(id).focus();
    },
  };
}
