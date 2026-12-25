/* language.js – language of the app and of the screens (#appearance-language). Takes effect at
   once: the app reloads, the screens are notified (pages/dashboard/media.js). */
import { T } from "./i18n.js";
import { $, esc, keepFocus, setBoxHtml } from "./dom.js";
import { api } from "./api.js";
import { rememberLanguage, saveLanguage } from "./lang.js";

const SETTINGS = "/api/settings";
const NAMES = { de: "Deutsch", en: "English" };   // each in its own language

function draw(s){
  const field = (id, label, first) => '<div class="st-field"><label class="gh-field-label" for="'+id+'">'+esc(label)+'</label><select class="gh-input" id="'+id+'">'+first+
    Object.keys(NAMES).map(l => '<option value="'+l+'" lang="'+l+'"'+(s[id] === l ? " selected" : "")+'>'+NAMES[l]+'</option>').join("")+'</select></div>';
  const box = $("appearance-language");
  keepFocus(box, () => setBoxHtml(box, '<h2 class="st-section__title">'+esc(T.lang.title)+'</h2><div class="st-fields">'+
    field("language", T.lang.app, '<option value="">'+esc(T.lang.auto)+'</option>')+field("screen_language", T.lang.screens, "")+
    '</div><p class="st-hint">'+esc(T.lang.hint)+'</p>'));
}

export async function loadLanguage(){
  try { draw(await api.getLatest("language", SETTINGS)); }
  catch(e){ if (!e.aborted) return false; }   // nothing is drawn: next time it is opened
}
async function save({ id, value }){
  api.cancel("language");
  const ok = await saveLanguage(id, value);
  if (ok && id === "language"){ rememberLanguage(value); location.reload(); }
  else loadLanguage();
}
export function initLanguage(){ $("appearance-language").addEventListener("change", e => save(e.target)); }
