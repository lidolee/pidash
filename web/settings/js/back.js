/* back.js – history of the browser: Back closes an open dialog before it leaves the page (in the
   setup wizard: the step). For that a dialog (modal.js) brings an entry of its own. If it closes
   another way, that entry is spare: the next dialog, page or step takes it over. */
let following = false;   // the page has called initBack
let close = null;        // closes the open dialog
let spare = false;       // the newest entry belongs to a dialog, open or closed

/** Another page or step is shown. */
export function record(state, url){
  globalThis.history[spare ? "replaceState" : "pushState"](state, "", url);
  spare = false;
}
export function dialogOpened(shut){
  if (!following) return;
  close = shut;
  if (!spare) globalThis.history.pushState(globalThis.history.state, "");   // the same address, with its query
  spare = true;
}
export function dialogClosed(){ close = null; }

/** `go(event)` runs on Back and Forward and says whether they led to another page or step. */
export function initBack(go){
  following = true; close = null; spare = false;
  globalThis.addEventListener("popstate", e => {
    const open = close, wasSpare = spare;
    spare = false;
    if (open) open();
    if (!go(e) && wasSpare && !open) globalThis.history.back();   // the entry of a closed dialog: one step further
  });
}
