/* lang.js – the languages, and the selector at the top of every page (.lang). Before sign-in the browser
   remembers the choice (cookie, read in src/i18n.rs), afterwards it is the device setting
   `language`. */
import { T } from "./i18n.js";
import { api } from "./api.js";
import { $ } from "./dom.js";

/** Every language with a catalog in i18n/, each in its own words. The server has the same list
 *  (src/i18n.rs); how to add one: docs/i18n.md. */
export const LANGUAGES = { de: "Deutsch", en: "English", it: "Italiano" };

/** The options of a selector, with `text(code)` as the visible part. */
export const languageOptions = (chosen, text) => Object.keys(LANGUAGES).map(l =>
  '<option value="'+l+'" lang="'+l+'"'+(l === chosen ? " selected" : "")+'>'+text(l)+'</option>').join("");

export function rememberLanguage(lang){
  document.cookie = "pidash_lang=" + lang + "; path=/; samesite=lax; max-age=" + (lang ? 31536000 : 0);
}
/** Saves the setting; `false` if that failed (the message is already shown). */
export async function saveLanguage(id, value){
  return (await api.mutate(T.what.language, "PATCH", "/api/settings?actor=manual", { [id]: value })).ok;
}
/** `save(lang)` runs before the reload; `false` cancels. */
export function initLang(save){
  const box = $("lang"), now = document.documentElement.lang;
  if (!box) return;
  box.innerHTML = languageOptions(now, l => l);   // the page only knows its own
  box.value = now;   // also after "Back", when the browser restores the old choice
  box.addEventListener("change", async () => {
    const lang = box.value;
    if (await save(lang) === false){ box.value = now; return; }
    rememberLanguage(lang);
    location.reload();
  });
}
