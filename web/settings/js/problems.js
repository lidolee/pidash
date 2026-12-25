/* problems.js – state of the device in the header: a green dot as long as everything works,
   otherwise the number of open issues, expandable with plain text and a hint: what the device
   itself reports (GET /api/v1/problems) and what the app cannot load right now. The same is shown
   under Settings → Help. */
import { T, said } from "./i18n.js";
import { $, closing, esc, setBoxHtml } from "./dom.js";
import { api } from "./api.js";
import { lists } from "./lists.js";
import { every } from "./tick.js";
import { isOff } from "./plugins.js";
import { fetchSpeakers } from "./speakers.js";

/** What operation depends on (keys of api.getLatest). Searches and devices that may be off report
 *  only on their own page. */
const WATCHED = { playlists: T.load.playlists, favorites: T.load.favorites, radio: T.load.radio, livetv: T.load.liveTv, today: T.load.today };
const notLoaded = () => api.failing().filter(k => WATCHED[k]);

/** Without a speaker nothing is heard, whatever else works. The device itself reports a missing one
 *  only shortly before a call to prayer ("speaker"). */
async function silence(list){
  if (isOff("snapcast") || list.some(p => p.id === "speaker")) return [];
  const got = await fetchSpeakers("status-speakers").catch(() => null);
  return got && !got.clients.length ? [{ level: "warn", text: T.noSpeakers, hint: T.start.causes.no_speaker[1] }] : [];
}

let online = true;
let first = null;
/** The first load: Help waits for it if it is opened before. */
export const problemsLoaded = () => first;

async function loadProblems(){
  let list = [];
  try { list = await api.getLatest("problems", "/api/v1/problems"); if (!Array.isArray(list)) list = []; online = true; }
  catch(e){
    if (e.aborted) return;
    list = [];
    online = e.status > 0;   // the device answered, only without this list (older version)
  }
  if (online) list = [...list, ...await silence(list), ...notLoaded().map(k => ({ level: "warn", text: T.status.notLoaded(WATCHED[k]), hint: T.status.again }))];
  const bad = !online || list.some(p => p.level === "error");
  $("apistatus").className = "gh-apistatus " + (bad ? "is-offline" : list.length ? "is-warn" : "is-online");
  $("status-label").textContent = !online ? T.status.offline : list.length ? T.status.count(list.length) : T.status.ok;
  const html = !online ? esc(T.errNetwork) : !list.length ? esc(T.status.allGood)
    : "<ul>" + list.map(p => '<li class="' + (p.level === "error" ? "err" : "warn") + '"><strong>' + esc(said(p, "text")) + "</strong>" +
      (p.hint ? "<span>" + esc(said(p, "hint")) + "</span>" : "") + "</li>").join("") + "</ul>";
  for (const id of ["status-list", "help-problems"]) setBoxHtml($(id), html);
  $("problems-box").removeAttribute("data-loading");   // what stands below it on Help may show
}

/** Also retry what would otherwise load only on the next page change. */
async function check(){
  await loadProblems();
  const failed = online ? notLoaded() : [];
  if (failed.length && await api.recheck(failed)) lists.reload();
}

export function initProblems(){
  api.onFailing = key => { if (WATCHED[key]) loadProblems(); };
  first = loadProblems();
  every(60000, check);
  every(5000, check, () => !online);
  closing($("status"));
}
