/* pages/settings.js – Settings: the list (menu-state.js) and its subpages. What a subpage needs is
   loaded when it is first opened; app.html preloads it for the page of the address. */
import { $ } from "../dom.js";
import { every } from "../tick.js";
import { connectLists } from "../lists.js";
import { pageVisible, revealAfter } from "../nav.js";
import { has } from "../devices-state.js";
import { isOff, STEPS } from "../plugins.js";
import { problemsLoaded } from "../problems.js";
import { T } from "../i18n.js";

/** A module of the subpages: load it and run its init(), if it has one, once. */
const parts = {}, inits = {};
function part(name, load){
  if (!parts[name]){
    parts[name] = load().then(async m => { inits[name] = m.init && await m.init(); return m; });
    parts[name].catch(() => { delete parts[name]; dispatchEvent(new Event("pidash:stale")); });
  }
  return parts[name];
}
/** How the first load of a part ended, for revealAfter: `false` if it failed or the part did not arrive. */
const first = (name, load) => part(name, load).then(() => inits[name], () => false);
const no = () => false;   // the part did not arrive

const loadMenu = () => part("menu", () => import("../menu-state.js")).then(m => m.loadMenu(), no);
const loadPrayerTimes = () => part("prayers", () => import("../prayers.js")).then(m => m.loadPrayerTimes(), no);
const loadSettings = () => part("form", () => import("../settings-form.js")).then(m => m.loadSettings(), no);
const loadSpeaker = () => part("speaker", () => import("../speaker-box.js")).then(m => m.loadSpeaker(), no);
const loadSync = () => part("sync", () => import("../sync.js")).then(m => m.loadSync(), no);
const climate = () => part("climate", () => import("../climate.js")).then(m => m.loadClimate(), no);
const loadSystem = () => part("system", () => import("../sysinfo.js")).then(m => m.loadSystem(), no);
const loadHistory = () => part("history", () => import("../history.js")).then(m => m.loadHistory(), no);
const profile = (path, also) => part("profile", () => import("../profile.js")).then(m => m.show(path, also), no);

/** Help describes the setup with the steps it has; with all of them the page already says it. */
function nameSteps(){
  if (STEPS.length === 5) return;
  const names = STEPS.map(id => T.start.againSteps[id]);
  const steps = names.length > 1 ? T.start.againAnd({ first: names.slice(0, -1).join(", "), last: names.at(-1) }) : names[0];
  $("again-hint").textContent = T.start.againOf(steps);
}

const PAGES = {
  "/settings": loadMenu,
  "/settings/prayer": () => {
    // The form fills the switches in the list, so the list is drawn first.
    part("prayers", () => import("../prayers.js")).then(loadSettings, no);
    loadPrayerTimes();
  },
  "/settings/calendars": profile,
  "/settings/speakers": () => {
    revealAfter("bt-box", loadSpeaker());
    if (!isOff("snapcast")) revealAfter("sync-box", loadSync());
    part("sync", () => import("../sync.js")).then(m => m.loadNormalize(), no);
  },
  "/settings/screens": path => profile(path, has("ikea") ? climate() : null),
  "/settings/devices": () => part("devices", () => import("../devices.js")).then(m => m.show(), no),
  "/settings/features": () => revealAfter("features", part("features", () => import("../features.js")).then(m => m.show(), no)),
  "/settings/appearance": () => {
    revealAfter("appearance-language", part("language", () => import("../language.js")).then(m => m.loadLanguage(), no));
    revealAfter("appearance-fonts", part("appearance", () => import("../appearance.js")).then(m => m.loadAppearance(), no));
  },
  "/settings/account": path => profile(path, first("login", () => import("../login.js"))),
  "/settings/system": () => {
    revealAfter("sys-update", first("update", () => import("../update.js")));
    part("backup", () => import("../backup.js")).catch(no);
  },
  "/settings/help": () => {
    if ($("problems-box").hasAttribute("data-loading")) revealAfter("problems-box", problemsLoaded());
    loadSystem(); loadHistory(); nameSteps();
    part("playlist-file", () => import("../playlist-file.js")).catch(no);
  },
};

export function init(){
  const on = p => () => pageVisible("/settings" + p);
  every(60000, loadMenu, on(""));
  every(60000, loadPrayerTimes, on("/prayer"));
  if (!isOff("snapcast")) every(5000, loadSync, on("/speakers"));
  every(5000, loadSpeaker, on("/speakers"));
  const walls = () => on("/screens")() && has("ikea");
  every(10000, climate, walls);
  connectLists({ devices: () => { if (walls()) climate(); } });   // first visit: the devices are known only now
  every(5000, loadSystem, on("/help"));
  every(10000, loadHistory, on("/help"));
}
export function show(path){ PAGES[path](path); }
