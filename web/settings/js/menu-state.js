/* menu-state.js – Settings: the state of each row in the list ("Zurich · 5 calls on"). What cannot
   be loaded stays as it was; the way to the subpage works anyway. */
import { T } from "./i18n.js";
import { $ } from "./dom.js";
import { api } from "./api.js";
import { fmtDay, version } from "./format.js";
import { isOff, works } from "./plugins.js";
import { ENABLE_KEY } from "./prayers.js";
import { fetchSpeakers } from "./speakers.js";

const t = T.menu;
const NAMES = { google: "Google", outlook: "Outlook", apple: "Apple" };

function prayer(s){
  const placed = s.latitude !== 0 || s.longitude !== 0;
  const on = Object.values(ENABLE_KEY).filter(k => s[k]).length;
  return [placed ? (s.place || "").split(",")[0] : T.start.town.unset, isOff("prayer") ? "" : t.callsOn(on)];
}
function calendars({ connections }){
  const shown = connections.flatMap(c => c.calendars).filter(c => c.selected).length;
  const from = [...new Set(connections.map(c => NAMES[c.provider] || T.con.calendar))];
  return [from.join(", ") || t.noCalendar, shown ? t.shown(shown) : ""];
}
const speakers = ({ clients }) => [clients.length ? t.connected(clients.length) : T.noSpeakers];
/* Without Snapcast there is one speaker, the one of the device: its level, if it answers. */
const speaker = v => [v ? T.percent(v.percent) : T.speakersOffline];
function login({ clients }){
  $("menu-screens").textContent = clients.filter(c => c.kind === "screen").map(c => c.name).join(", ") || t.noScreen;
  return clients.some(c => c.undecided) ? T.acc.old : "";
}
const update = u => u.check && u.check.result === "available" ? t.update(version(u.check.available)) : t.version(version(u.installed));
const backup = b => b.daily_latest ? t.saved(fmtDay(b.daily_latest, {})) : "";

async function put(id, parts){
  try { $("menu-" + id).textContent = (await parts()).filter(Boolean).join(" · "); }
  catch(_e){ /* keep the last state */ }
}
const get = (key, url) => api.getLatest("menu-" + key, url);
const maybe = p => p.catch(() => "");

export const loadMenu = () => Promise.all([
  put("prayer", async () => prayer(await get("prayer", "/api/settings"))),
  !isOff("calendar") && put("calendars", async () => calendars(await get("calendars", "/api/v1/profile/connections"))),
  put("speakers", async () => isOff("snapcast") ? speaker(await maybe(get("speakers", "/api/v1/volume"))) : speakers(await fetchSpeakers("menu-speakers"))),
  put("features", async () => { const { plugins } = await get("features", "/api/v1/plugins"); return [T.features.count({ n: plugins.filter(works).length, all: plugins.length })]; }),
  put("account", () => Promise.all([get("account", "/api/v1/profile").then(p => p.username), maybe(get("clients", "/api/v1/login/clients").then(login))])),
  put("system", () => Promise.all([maybe(get("update", "/api/v1/update").then(update)), maybe(get("backup", "/api/v1/backup").then(backup))])),
]);
