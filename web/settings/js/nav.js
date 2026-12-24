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
 *  ([data-loading]), which would otherwise visibly slide down. After 1 s at the latest it appears
 *  anyway. Only the newest load of a section counts: a newer one aborts the one before (api.js,
 *  getLatest), which ends at once and with nothing on the page. */
const newest = new Map();   // id -> the load that reveals it
export function revealAfter(id, loaded){
  const el = $(id);
  const done = () => { if (newest.get(id) === loaded) el.removeAttribute("data-loading"); };
  newest.set(id, loaded);
  setTimeout(done, 1000);
  Promise.resolve(loaded).then(done, done);
}
