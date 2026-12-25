/* pages/settings.js – Settings: the list (menu-state.js) and its subpages. */
import { every } from "../tick.js";
import { pageVisible, revealAfter } from "../nav.js";
import { has } from "../devices-state.js";
import { loadMenu } from "../menu-state.js";
import { isOff, STEPS } from "../plugins.js";
import { T } from "../i18n.js";
import { initPrayers, loadPrayerTimes } from "../prayers.js";
import { initSettingsForm, loadSettings } from "../settings-form.js";
import { initSync, loadSync, loadNormalize } from "../sync.js";
import { initAppearance, loadAppearance } from "../appearance.js";
import { loadSystem } from "../sysinfo.js";
import { initHistory, loadHistory, historyOpen } from "../history.js";
import { initLanguage, loadLanguage } from "../language.js";
import { initPlaylistFile } from "../playlist-file.js";

/** What only one subpage needs comes with it: load it and run init() once. */
const parts = {}, inits = {};
function part(name, load){
  if (!parts[name]){
    parts[name] = load().then(async m => { inits[name] = await m.init(); return m; });
    parts[name].catch(() => { delete parts[name]; dispatchEvent(new Event("pidash:stale")); });
  }
  return parts[name];
}
/** How the first load of a part ended, for revealAfter: `false` if it failed or the part did not arrive. */
const first = (name, load) => part(name, load).then(() => inits[name], () => false);
const profile = (path, also) => part("profile", () => import("../profile.js")).then(m => m.show(path, also), () => {});

const climate = () => part("climate", () => import("../climate.js")).then(m => m.loadClimate(), () => {});

/** Help describes the setup with the steps it has; with all of them the page already says it. */
function nameSteps(){
  const hint = document.querySelector('a[href="/start?again"]').parentNode.nextElementSibling;
  if (STEPS.length === 5 || !hint) return;
  const names = STEPS.map(id => T.start.againSteps[id]);
  const steps = names.length > 1 ? T.start.againAnd({ first: names.slice(0, -1).join(", "), last: names.at(-1) }) : names[0];
  hint.textContent = T.start.againOf(steps);
}

const PAGES = {
  "/settings": loadMenu,
  "/settings/prayer": () => { loadSettings(); loadPrayerTimes(); },
  "/settings/calendars": profile,
  "/settings/speakers": () => { if (!isOff("snapcast")) revealAfter("sync-box", loadSync()); loadNormalize(); },
  "/settings/screens": path => {
    profile(path);
    if (has("ikea")) climate();
  },
  "/settings/devices": () => part("devices", () => import("../devices.js")).then(m => m.show(), () => {}),
  "/settings/features": () => revealAfter("features", part("features", () => import("../features.js")).then(m => m.show(), () => false)),
  "/settings/appearance": () => { revealAfter("appearance-language", loadLanguage()); revealAfter("appearance-fonts", loadAppearance()); },
  "/settings/account": path => profile(path, first("login", () => import("../login.js"))),
  "/settings/system": () => {
    revealAfter("sys-update", first("update", () => import("../update.js")));
    part("backup", () => import("../backup.js")).catch(() => {});
  },
  "/settings/help": () => { loadSystem(); loadHistory(); nameSteps(); },
};

export function init(){
  if (!isOff("prayer")) initPrayers();
  initSettingsForm(); initSync(); initLanguage(); initAppearance(); initHistory(); initPlaylistFile();
  const on = p => () => pageVisible("/settings" + p);
  every(60000, loadMenu, on(""));
  every(60000, loadPrayerTimes, on("/prayer"));
  if (!isOff("snapcast")) every(5000, loadSync, on("/speakers"));
  every(10000, climate, () => on("/screens")() && has("ikea"));
  every(5000, loadSystem, on("/help"));
  every(10000, loadHistory, () => on("/help")() && historyOpen());
}
export function show(path){ PAGES[path](path); }
