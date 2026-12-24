/* load-error.js – "could not be loaded" with Retry, the same for all cards. A load error is neither
   "loading …" nor "empty". */
import { T } from "./i18n.js";
import { esc, setBoxHtml } from "./dom.js";

const loaders = new Map();   // data-retry -> loader

/** Shows the error in the box; `load` runs again on a click on Retry. */
export function showLoadError(box, name, what, load){
  loaders.set(name, load);
  setBoxHtml(box, '<div class="load-err" role="alert"><span class="err">'+esc(T.loadFailed(what))+'</span>'+
    '<button type="button" class="btn" data-retry="'+esc(name)+'">'+esc(T.retry)+'</button></div>');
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
