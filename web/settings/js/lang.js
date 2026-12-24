/* lang.js – German/English selector at the top of every page (.lang). Before sign-in the browser
   remembers the choice (cookie, read in src/i18n.rs), afterwards it is the device setting
   `language`. */
import { T } from "./i18n.js";
import { api } from "./api.js";
import { $ } from "./dom.js";

const SETTINGS = "/api/settings";

export function rememberLanguage(lang){
  document.cookie = "pidash_lang=" + lang + "; path=/; samesite=lax; max-age=" + (lang ? 31536000 : 0);
}
/** Saves the setting; `false` if that failed (the message is already shown). */
export async function saveLanguage(id, value){
  const now = await api.mutate(T.what.language, "GET", SETTINGS);
  return now.ok && (await api.mutate(T.what.language, "POST", SETTINGS + "?actor=manual", { ...now.data, [id]: value })).ok;
}
/** `save(lang)` runs before the reload; `false` cancels. */
export function initLang(save){
  const box = $("lang"), now = document.documentElement.lang;
  if (!box) return;
  box.value = now;   // also after "Back", when the browser restores the old choice
  box.addEventListener("change", async () => {
    const lang = box.value;
    if (await save(lang) === false){ box.value = now; return; }
    rememberLanguage(lang);
    location.reload();
  });
}
