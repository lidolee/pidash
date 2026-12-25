/* appearance.js – Settings → Appearance: font of the app and the screens. Each card shows its font
   with a small preview file (/fonts/preview.css, loaded only here; allowed characters: PREVIEW in
   scripts/build-fonts.py). The choice applies to all devices: the server reports it to every open
   page (live.js, main.js of the wall). */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { showLoadError } from "./load-error.js";

const URL = "/api/v1/appearance";
const FONTS = { alexandria: "Alexandria", estedad: "Estedad", "google-sans": "Google Sans", rubik: "Rubik",
  "ibm-plex-sans-arabic": "IBM Plex Sans Arabic", almarai: "Almarai", fustat: "Fustat" };
const CHOICES = { app: { system: "pui", ...FONTS }, screens: { rleud: "Rleud", ...FONTS } };

const card = (where, id, name) =>
  '<label class="font-card" style="font-family:\'' + name + ' Preview\',var(--font-sans)">' +
  '<input type="radio" name="font-' + where + '" value="' + id + '">' +
  '<span class="font-card__name">' + esc(id === "system" ? T.look.system : name) + "</span>" +
  "<span>" + esc(T.look.evening) + '</span><span lang="ar" dir="rtl">مساء الخير</span>' +
  '<span class="font-card__time">17:48</span></label>';

/** Rleud is a commercial font and not on every device: without it there is no card either. */
function render(rleud){
  $("appearance-fonts").innerHTML = Object.entries(CHOICES).map(([where, fonts]) =>
    '<h2 class="st-section__title" id="font-' + where + '">' + esc(T.look[where]) + "</h2>" +
    '<div class="font-cards" role="radiogroup" aria-labelledby="font-' + where + '">' +
    Object.entries(fonts).filter(([id]) => id !== "rleud" || rleud).map(([id, name]) => card(where, id, name)).join("") + "</div>").join("") +
    '<p class="st-hint">' + esc(T.look.hint) + "</p>";
}
/** State from the server, chosen here or on another device. */
function mark(d){
  for (const where in CHOICES){
    const el = document.querySelector('input[name="font-' + where + '"][value="' + d[where] + '"]');
    if (el) el.checked = true;
  }
}

export async function loadAppearance(){
  if (!document.querySelector('link[href="/fonts/preview.css"]'))
    document.head.insertAdjacentHTML("beforeend", '<link rel="stylesheet" href="/fonts/preview.css">');
  try {
    const d = await api.getLatest("appearance", URL);
    render(d.rleud);
    mark(d);
  } catch(e){
    if (e.aborted) return;
    showLoadError($("appearance-fonts"), "appearance", T.load.fonts, loadAppearance);
    return false;
  }
}

export function initAppearance(){
  addEventListener("pidash:appearance", e => mark(e.detail));
  $("appearance-fonts").addEventListener("change", async e => {
    const { name, value } = e.target;
    api.cancel("appearance");
    const r = await api.mutate(T.what.font, "POST", URL + "?actor=manual", { [name.replace("font-", "")]: value });
    if (!r.ok) loadAppearance();   // back to what applies
  });
}
