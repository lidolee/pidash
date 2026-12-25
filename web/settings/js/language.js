/* language.js – language of the app and of the screens (#appearance-language). Takes effect at
   once: the app reloads, the screens are notified (pages/dashboard/media.js). */
import { T } from "./i18n.js";
import { $, esc, keepFocus, setBoxHtml } from "./dom.js";
import { api } from "./api.js";
import { failedLoad } from "./load-error.js";
import { LANGUAGES, languageOptions, rememberLanguage, saveLanguage } from "./lang.js";

const SETTINGS = "/api/settings";

let shown = null;   // what the device said last
function draw(s){
  shown = s;
  const field = (id, label, first) => '<div class="st-field"><label class="gh-field-label" for="'+id+'">'+esc(label)+'</label><select class="gh-input" id="'+id+'">'+first+
    languageOptions(s[id], l => LANGUAGES[l])+'</select></div>';
  const box = $("appearance-language");
  keepFocus(box, () => setBoxHtml(box, '<h2 class="st-section__title">'+esc(T.lang.title)+'</h2><div class="st-fields">'+
    field("language", T.lang.app, '<option value="">'+esc(T.lang.auto)+'</option>')+field("screen_language", T.lang.screens, "")+
    '</div><p class="st-hint">'+esc(T.lang.hint)+'</p>'));
}

export async function loadLanguage(){
  try { draw(await api.getLatest("language", SETTINGS)); }
  catch(e){ return failedLoad(e, !!shown, $("appearance-language"), "language", T.load.language, loadLanguage); }
}
async function save({ id, value }){
  api.cancel("language");
  const ok = await saveLanguage(id, value);
  if (ok && id === "language"){ rememberLanguage(value); location.reload(); return; }
  // The page still shows the choice: for the comparison in setBoxHtml nothing would have changed.
  if (!ok){ $("appearance-language")._html = null; draw(shown); }
  loadLanguage();
}
export function init(){ $("appearance-language").addEventListener("change", e => save(e.target)); }
