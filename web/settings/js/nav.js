/* nav.js – theme switch, menu on the phone, and page changes without a reload. Every subpage has
   its own address and links stay real links (new tab, bookmark). `showPage` in app.html decides
   what is visible; the first paint uses the same function. */
import { $ } from "./dom.js";

/** Theme switch (localStorage `gh-theme`): in the header, on the phone in the menu. */
export function initTheme(){
  const dark = () => document.documentElement.getAttribute("data-theme") === "dark";
  const show = () => $("theme-switch").setAttribute("aria-checked", String(dark()));
  for (const id of ["theme-toggle", "theme-switch"]) $(id).addEventListener("click", ()=>{
    const next = dark() ? "light" : "dark";
    document.documentElement.setAttribute("data-theme", next);
    show();
    try { localStorage.setItem("gh-theme", next); } catch(_e){ /* storage blocked: applies to this session only */ }
  });
  show();
}

/** Menu on the phone: closes after a choice, on Escape and on a tap outside. */
export function initMenu(){
  const button = $("menu-toggle"), menu = $("menu");
  const isOpen = () => button.getAttribute("aria-expanded") === "true";
  const set = open => { button.setAttribute("aria-expanded", String(open)); menu.classList.toggle("is-open", open); };
  button.addEventListener("click", () => set(!isOpen()));
  document.addEventListener("click", e => {
    if (!isOpen() || button.contains(e.target)) return;
    if (!menu.contains(e.target) || e.target.closest("a")) set(false);
  });
  document.addEventListener("keydown", e => {
    if (e.key !== "Escape" || !isOpen()) return;
    set(false);
    button.focus();
  });
}

/** Address of the visible subpage. */
export function currentPage(){
  const p = [...document.querySelectorAll(".st-page")].find(x => !x.hidden);
  return p ? p.dataset.path : "";
}
/** Is the subpage visible? (Requests only for what is on screen.) */
export const pageVisible = path => currentPage() === path;

const scrolled = new Map();   // address -> scroll position, for Back/Forward

const known = path => [...document.querySelectorAll(".st-page")].some(p => p.dataset.path === path);
function toAnchor(hash){
  const el = hash.length > 1 && $(hash.slice(1));
  if (el) el.scrollIntoView({ block: "start" });
}

/** Wires up links and Back/Forward; `onShow(address)` runs on every change and right now. */
export function initNav(onShow){
  const box = $("scroll");
  let shown = currentPage();
  const go = (path, top) => {
    scrolled.set(shown, box.scrollTop);
    shown = globalThis.showPage(path);
    onShow(shown);
    box.scrollTop = top;
    // Screen readers and the keyboard start at the new content; the title is not a tab stop.
    $("page-title").focus({ preventScroll: true });
  };
  document.addEventListener("click", e => {
    if (e.defaultPrevented || e.button || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
    const a = e.target.closest("a[href]");
    if (!a || a.target) return;
    const [path, hash = ""] = a.getAttribute("href").split("#");
    if (!known(path)) return;
    e.preventDefault();
    const url = path + (hash && "#" + hash);
    if (url !== location.pathname + location.hash) globalThis.history.pushState(null, "", url);
    go(path, 0);
    toAnchor("#" + hash);
  });
  globalThis.addEventListener("popstate", () => {
    if (location.pathname !== shown) go(location.pathname, scrolled.get(location.pathname) || 0);
  });
  onShow(shown);
  toAnchor(location.hash);
}

/** Old addresses name a section (/listen/tv → /listen#tv). Go there as soon as everything above it
 *  has loaded; only on opening, not if someone has already scrolled. */
let arrived = false;
export function toHash(loaded){
  if (arrived) return;
  arrived = true;
  loaded.then(() => toAnchor(location.hash), () => {});
}

/** Section `id` is loading its first list; until then settings.css hides everything below it
 *  ([data-loading]), which would otherwise visibly slide down. After 1 s it appears anyway: a list
 *  that hangs must not keep the rest of the page away. So that a list which is merely late does
 *  not push the rest down then, the section keeps the height it had on the last visit until the
 *  list is there (keepSpace); `more` names further sections the same load fills. Where no height
 *  is known (first visit, other window) there is no space to keep, and the rest waits for the
 *  answer as long as the slowest one may take. Only the newest load of a section counts: a newer
 *  one aborts the one before (api.js, getLatest), which ends at once and with nothing on the page. */
const REVEAL_MS = 1000;
/* The slowest answer: a lamp hub that does not react has failed after 4 s (1 s to connect, 3 s to
   answer: src/lights.rs, src/linesock.rs). */
const LATE_MS = 5000;
/* No request is open for longer (api.js, ANSWER_MS): what has not arrived by then does not come. */
const GONE_MS = 30000;
const newest = new Map();       // id -> the load that reveals it
const spaces = new WeakMap();   // section -> the space kept for its first load
export function revealAfter(id, loaded, ...more){
  const el = $(id);
  if (el.hasAttribute("data-loading") && !spaces.has(el)) spaces.set(el, keepSpace(id, [el, ...more.map($).filter(Boolean)]));
  const space = spaces.get(el);
  const reveal = () => { if (newest.get(id) === loaded) el.removeAttribute("data-loading"); };
  const done = () => { reveal(); if (space && newest.get(id) === loaded) space.loaded(); };
  newest.set(id, loaded);
  setTimeout(reveal, space && !space.known ? LATE_MS : REVEAL_MS);
  Promise.resolve(loaded).then(done, done);
}

/* The heights of the sections on the last visit, per first section of a load:
   { id: [what they applied to, height, …] } in localStorage. */
const HEIGHTS = "pd-heights";
function heights(){
  try { return JSON.parse(localStorage.getItem(HEIGHTS)) || {}; } catch(_e){ return {}; }
}
/** Gives `parts` the heights of the last visit ([data-held]: settings.css keeps an empty one in the
 *  page) until the load has ended and the first of them, the list, has its content; then the
 *  heights are remembered for the next visit. A load can end without content: a poll has aborted
 *  the request of a hub that hangs and asks again, or the load failed and says so nowhere. The
 *  space then waits for the next answer and is given up without one. */
function keepSpace(id, parts){
  const root = document.documentElement, list = parts[0];
  const fits = [root.clientWidth, root.lang, root.dataset.off].join(" ");   // what a height depends on
  const last = heights()[id];
  const known = Array.isArray(last) && last[0] === fits;
  const empty = parts.map(p => !p.childNodes.length);
  parts.forEach((p, i) => {
    p.setAttribute("data-held", p === list ? "list" : "");
    if (known && last[i + 1] > 0) p.style.minHeight = last[i + 1] + "px";
  });
  let loaded = false, filled = !list.offsetWidth;   // a list this household does not have is never filled
  let over = false;   // once: later loads find lists that someone has opened or expanded
  const end = () => {
    over = true;
    watch.disconnect();
    for (const p of parts){ p.removeAttribute("data-held"); p.style.minHeight = ""; }
  };
  const remember = () => {
    if (over || !loaded || !filled) return;
    end();
    const now = parts.map((p, i) => space(p, empty[i]));
    if (!now.some(h => h > 0)) return;   // someone has gone to another page meanwhile
    try { localStorage.setItem(HEIGHTS, JSON.stringify({ ...heights(), [id]: [fits, ...now] })); }
    catch(_e){ /* storage blocked: every visit is a first one */ }
  };
  const watch = new globalThis.MutationObserver(() => { filled = true; remember(); });
  watch.observe(list, { childList: true, subtree: true, characterData: true });
  return {
    known,
    loaded(){
      if (loaded) return;
      loaded = true;
      remember();
      if (!over) setTimeout(() => { if (!over) end(); }, GONE_MS);
    },
  };
}
/** The height `p` has to hold while it loads so that whatever follows stands where it stands now.
 *  A section that was empty lets no margin through while it is held (settings.css); filled, the
 *  margin above its title lies outside its box and counts too. */
function space(p, wasEmpty){
  const box = p.getBoundingClientRect();
  if (!wasEmpty || !box.height) return box.height;
  p.style.display = "flow-root";
  const top = p.getBoundingClientRect().top;
  p.style.display = "";
  return box.bottom - top;
}
