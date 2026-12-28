/* new-version.js – PiDash was updated: the page reloads by itself, but never into something the
   user is in the middle of. Until then `ask` shows the notice with the button. */
import { api } from "./api.js";
import { every } from "./tick.js";

const RETRY_MS = 1000;
/* Fields that hold text. Switches and sliders send at once, a chosen file is on its way as a request
   (`api.sending`), and a search term is never sent: it only filters what is shown. */
const TEXT = "textarea,input" + ["checkbox", "radio", "range", "file", "search"].map(t => ':not([type="' + t + '"])').join("");

/* What a field held before the user typed in it, and whether that text is still to be sent.
   `defaultValue` alone cannot tell: the pages fill their fields with `.value` (settings-form.js,
   `fill`), which leaves it empty, so a saved number would count as typed forever. */
const before = new WeakMap(), edited = new WeakSet();

/** The user goes into a field: what it holds now is not theirs, unless they typed it earlier. */
function entered(el){
  if (el.matches(TEXT) && !edited.has(el)) before.set(el, el.value);
}
/** The user typed. Without a visit before (filled in by the browser), the HTML says what it held. */
function typedIn(el){
  if (!el.matches(TEXT)) return;
  if (!before.has(el)) before.set(el, el.defaultValue);
  edited.add(el);
}
/** The field was left or confirmed. Outside a form the page takes the value right then
 *  (settings-form.js saves on `change`, and that request counts as `api.sending`). In a form the
 *  text waits for the button; the pages empty the fields once it is sent (pair-screen.js,
 *  profile.js). */
function confirmed(el){
  if (!el.closest("form")) edited.delete(el);
}
const unsent = el => edited.has(el) && el.value !== before.get(el);
/** Text that is not sent yet, in any field of the document, shown or not. */
const typing = () => [...document.querySelectorAll(TEXT)].some(unsent);

const holds = [];
/** For parts with something left to send that no request shows yet (a row being dragged in
 *  sortable.js, switches waiting in features.js): while `isBusy()` holds, the page does not reload.
 *  The parts register themselves, so pages that never sort do not load sortable.js. */
export function holdReload(isBusy){
  holds.push(isBusy);
}
/** Would a reload lose something right now? */
const busy = () => api.sending() > 0 || !!document.querySelector(".pl-modal") || typing() || holds.some(h => h());

let due = false;
function reload(){
  due = false;
  location.reload();
}
/** Reload as soon as nothing would be lost, without a notice. */
export function reloadWhenFree(){
  due = true;
}

export function initNewVersion(ask){
  document.addEventListener("focusin", e => entered(e.target));
  document.addEventListener("input", e => typedIn(e.target));
  document.addEventListener("change", e => confirmed(e.target));
  addEventListener("pidash:updated", e => setTimeout(() => {
    if (e.defaultPrevented) return;   // the page that caused the restart reloads by itself
    if (!busy()) return reload();
    due = true;
    ask();
  }));
  every(RETRY_MS, reload, () => due && !busy());
}
