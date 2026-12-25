/* appearance.js – Settings → Appearance: color of the app, font of the app and of the screens. Each
   card shows its font with a small preview file (/fonts/preview.css, loaded only here; allowed
   characters: PREVIEW in scripts/build-fonts.py). The choice applies to all devices: the server
   reports it to every open page (live.js, main.js of the wall), look.js applies it there. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { failedLoad } from "./load-error.js";
import { useAccent } from "../../pages/look.js";

const URL = "/api/v1/appearance";
const FONTS = { alexandria: "Alexandria", estedad: "Estedad", "google-sans": "Google Sans", rubik: "Rubik",
  "ibm-plex-sans-arabic": "IBM Plex Sans Arabic", almarai: "Almarai", fustat: "Fustat", onest: "Onest", geist: "Geist", figtree: "Figtree" };
const CHOICES = { app: { system: "pui", ...FONTS }, screens: { rleud: "Rleud", system: "pui", ...FONTS } };

/** Colors to choose from, "" = the anthracite of settings.css, which makes every one readable. */
const COLORS = { "": "#24262a", blue: "#0b63ce", petrol: "#0f7285", green: "#2b7a3d", orange: "#c2540a", red: "#c62839", pink: "#c02672", purple: "#6e46c9" };
const accentOf = id => id ? COLORS[id] : "";

const swatch = id => '<label class="color" data-color="' + accentOf(id) + '" style="--c:' + COLORS[id] + '"><input type="radio" name="accent" value="' + accentOf(id) + '"><i></i>' +
  esc(id ? T.look.colors[id] : T.look.colors.standard) + "</label>";
function markColor(accent){
  const own = !Object.keys(COLORS).some(id => accentOf(id) === accent);
  for (const el of document.querySelectorAll(".color")){
    const on = el.dataset.color === (own ? "own" : accent), input = el.querySelector("input");
    el.classList.toggle("on", on);
    if (input.type === "radio") input.checked = on;
    else if (own) input.value = accent;
  }
}

const card = (where, id, name) =>
  '<label class="font-card" style="font-family:\'' + name + ' Preview\',var(--font-sans)">' +
  '<input type="radio" name="font-' + where + '" value="' + id + '">' +
  '<span class="font-card__name">' + esc(id === "system" ? T.look.system : name) + "</span>" +
  "<span>" + esc(T.look.evening) + '</span><span lang="ar" dir="rtl">مساء الخير</span>' +
  '<span class="font-card__time">17:48</span></label>';

/** Rleud is a commercial font and not on every device: without it there is no card either. */
function render(rleud){
  $("appearance-fonts").innerHTML = '<h2 class="st-section__title" id="accent">' + esc(T.look.color) + '</h2><div class="colors" role="radiogroup" aria-labelledby="accent">' +
    Object.keys(COLORS).map(swatch).join("") + '<label class="color color--own" data-color="own"><input type="color" name="accent"><i></i>' + esc(T.look.colors.own) + "</label></div>" +
    Object.entries(CHOICES).map(([where, fonts]) =>
    '<h2 class="st-section__title" id="font-' + where + '">' + esc(T.look[where]) + "</h2>" +
    '<div class="font-cards" role="radiogroup" aria-labelledby="font-' + where + '">' +
    Object.entries(fonts).filter(([id]) => id !== "rleud" || rleud).map(([id, name]) => card(where, id, name)).join("") + "</div>").join("") +
    '<p class="st-hint">' + esc(T.look.hint) + "</p>";
}
let applied = null;   // the state that applies on the device
/** State from the server, chosen here or on another device: the page itself follows it too. */
function mark(d){
  applied = d;
  useAccent(d.accent);
  for (const where in CHOICES){
    const el = document.querySelector('input[name="font-' + where + '"][value="' + d[where] + '"]');
    if (el) el.checked = true;
  }
  markColor(d.accent);
}

export async function loadAppearance(){
  if (!document.querySelector('link[href="/fonts/preview.css"]'))
    document.head.insertAdjacentHTML("beforeend", '<link rel="stylesheet" href="/fonts/preview.css">');
  try {
    const d = await api.getLatest("appearance", URL);
    render(d.rleud);
    mark(d);
  } catch(e){
    const box = $("appearance-fonts");
    return failedLoad(e, !!box.querySelector(".colors"), box, "appearance", T.load.fonts, loadAppearance);
  }
}

export function init(){
  addEventListener("pidash:appearance", e => mark(e.detail));
  $("appearance-fonts").addEventListener("change", async e => {
    const { name, value } = e.target;
    if (name === "accent"){ useAccent(value); markColor(value); }   // at once
    api.cancel("appearance");
    const r = await api.mutate(T.what.font, "POST", URL + "?actor=manual", { [name.replace("font-", "")]: value });
    if (r.ok){ if (applied) applied = { ...applied, [name.replace("font-", "")]: value }; return; }
    if (applied) mark(applied);   // back to what applies, even if the device does not answer now
    loadAppearance();
  });
}
