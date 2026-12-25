/* playlist-file.js – add to playlists from a text file with YouTube links. The counterpart is a
   plain download link in app.html (src/api/library.rs). */
import { T } from "./i18n.js";
import { $ } from "./dom.js";
import { api } from "./api.js";

function say(text, cls = ""){ const m = $("plf-msg"); m.className = "st-hint " + cls; m.textContent = text; }

const result = r => T.imported({ existing: r.existing, invalid: r.invalid,
  added: T.importAdded(r.added) + (r.playlists_created ? " (" + T.importLists(r.playlists_created) + ")" : "") })
  + (r.skipped ? " " + T.importSkipped(r.skipped) : "");

export function init(){
  const btn = $("plf-import"), input = $("plf-file");
  btn.addEventListener("click", () => input.click());
  input.addEventListener("change", async () => {
    const file = input.files && input.files[0];
    if (!file) return;
    btn.disabled = true; say(T.importing);
    try { say(result(await api.post("/api/v1/library/import", file)), "ok"); }
    catch(e){ say(T.importFailed(e.message), "err"); }
    btn.disabled = false;
    input.value = "";   // the same file may be chosen again afterwards
  });
}
