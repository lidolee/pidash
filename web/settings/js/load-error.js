/* load-error.js – "could not be loaded" with Retry, the same for all cards. A load error is neither
   "loading …" nor "empty". */
import { T } from "./i18n.js";
import { esc, setBoxHtml } from "./dom.js";

const loaders = new Map();   // data-retry -> loader

/** The error as HTML; `load` runs again on a click on Retry. */
export function loadErrorHtml(name, what, load){
  loaders.set(name, load);
  return '<div class="load-err" role="alert"><span class="err">'+esc(T.loadFailed(what))+'</span>'+
    '<button type="button" class="btn" data-retry="'+esc(name)+'">'+esc(T.retry)+'</button></div>';
}
/** Shows the error in the box, in place of its content. */
export const showLoadError = (box, name, what, load) => setBoxHtml(box, loadErrorHtml(name, what, load));

/** What a load that failed leaves on the page. One that a newer load aborted leaves everything to it;
 *  content that is already there (`filled`) stays, and only without any the error is shown. Returns
 *  what revealAfter (nav.js) wants to know: `false` = failed. */
export function failedLoad(e, filled, box, name, what, load){
  if (e.aborted) return;
  if (!filled) showLoadError(box, name, what, load);
  return false;
}

/** Click on Retry; `true` if it belonged here. */
export function handleRetryClick(e){
  const btn = e.target.closest("[data-retry]");
  if (!btn) return false;
  const load = loaders.get(btn.dataset.retry);
  btn.disabled = true;
  Promise.resolve(load && load()).finally(() => { btn.disabled = false; });   // another error: same box
  return true;
}
