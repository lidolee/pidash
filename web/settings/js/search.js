/* search.js – one search above the "Player" page: own songs, radio, TV channels and YouTube,
   grouped by kind. Everything local filters at once in the browser. For YouTube the server asks
   yt-dlp, and every request counts towards YouTube's bot detection: so only from three characters
   and after a typing pause, or at once with Enter or the button.
   While there are hits, the page below steps back. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { named, songThumb } from "./format.js";
import { api } from "./api.js";
import { toast } from "./toast.js";
import { state } from "./state.js";
import { closeMenus } from "./menu.js";
import { PLUS_SVG, SVG_PLAY, LI, listIcon } from "./icons.js";
import { songMenuHtml } from "./queue.js";
import { setListHtml } from "./limit.js";
import { markPlayingTracks } from "./tracks.js";
import { matchRadio, radioRow } from "./radio.js";
import { loadStations, matchStations, stationRow, stationsFailed } from "./stations.js";
import { playTv } from "./tv.js";
import { loadChannels, matchSunrise, sunriseRow } from "./sunrise.js";
import { currentPage } from "./nav.js";
import { match, hay } from "./text.js";
import { isOff } from "./plugins.js";

const TYPE_MS = 150, YT_MS = 600, YT_MIN = 3, LIB_MS = 30000;
/** Without YouTube the search is what the device has: no group, no request, no count. */
const YT = !isOff("youtube");
/** At most this many hits per group are put in the page ("tv" would have over a thousand). */
const MAX_HITS = 100;
/** Without Live TV there are no channels to find and no picture for a video. */
const tvOn = !isOff("livetv");
/** Channels come from Live TV and from Sunrise TV; without both the search does not speak of TV. */
const TV = tvOn || !isOff("sunrise");

let lib = null, libAt = 0, libFailed = false;   // [{pl, plName, yt, title, duration, hay}]
const NOTHING = { q: "", busy: false, hits: null, error: "" };
let yt = NOTHING;                           // the YouTube search for `q`
let ytSeq = 0;                              // only the answer to the latest search counts
/** Other words: the search for the ones before is over, whatever it still brings. */
function dropYoutube(){ ytSeq++; yt = NOTHING; }
const added = new Set();                    // "yt|pl": already added (the button shows ✓)

async function loadLibrary(){
  if (lib && Date.now() - libAt < LIB_MS) return;
  try {
    const d = await api.getLatest("library", "/api/v1/library");
    lib = ((d && d.playlists) || []).flatMap(p => (p.tracks || []).map(t => {
      const title = t.title || t.yt_id;
      return { pl: p.id, plName: p.name, yt: t.yt_id, title, duration: t.duration, hay: hay(title + " " + p.name) };
    }));
    libAt = Date.now();
    libFailed = false;
  } catch(e){ if (!e.aborted) libFailed = !lib; }
}

/** Search term; outside "Player" it no longer applies (late answers, typing pause). */
const query = () => currentPage() === "/listen" ? $("lib-search").value.trim() : "";
export const searching = () => !!query();

function songRow(t){
  return '<div class="trk" data-yt="'+esc(t.yt)+'" data-pl="'+esc(t.pl)+'">'+songThumb(t.yt, t.duration)+
    '<div class="trk__body">'+
      '<div class="trk__line"><span class="trk__title" role="button" tabindex="0" aria-label="'+esc(T.playTrack(t.title))+'">'+esc(t.title)+'</span></div>'+
      '<span class="trk__meta">'+esc(t.plName)+'</span>'+
    '</div>'+songMenuHtml(t.yt, t.title)+'</div>';
}

function addMenuHtml(hit){
  const items = state.playlists.map(p => {
    const done = added.has(hit.yt_id + "|" + p.id);
    return '<button type="button" class="pl-menu__item" role="menuitem" data-ytadd="'+esc(hit.yt_id)+'" data-pl="'+esc(p.id)+'" data-title="'+esc(hit.title)+'"'+(done?' disabled':'')+'>'+esc(p.name)+(done?' ✓':'')+'</button>';
  }).join("");
  return '<div class="pl-menu">'+
    '<button type="button" class="btn btn--sm" data-menu="add:'+esc(hit.yt_id)+'" aria-haspopup="true" aria-expanded="false" title="'+esc(T.addTo)+'" aria-label="'+esc(named(T.addTo, hit.title))+'">'+PLUS_SVG+'<span class="only-wide">'+esc(T.addTo)+'</span></button>'+
    '<div class="pl-menu__pop" role="menu">'+(items || '<div class="tracks__empty">'+esc(T.noPlaylists)+'</div>')+'</div>'+
  '</div>';
}
function ytRow(h){
  const meta = [h.channel, h.views != null ? T.views(new Intl.NumberFormat(T.locale, { notation: "compact" }).format(h.views)) : ""].filter(Boolean).join(" · ");
  return '<div class="trk trk--static" data-row="'+esc(h.yt_id)+'">'+songThumb(h.yt_id, h.duration)+
    '<div class="trk__body">'+
      '<div class="trk__line"><span class="trk__title">'+esc(h.title)+'</span></div>'+
      '<span class="trk__meta">'+esc(meta)+'</span>'+
    '</div>'+
    (tvOn ? '<button type="button" class="btn btn--icon pl-play" data-ytplay="'+esc(h.yt_id)+'" title="'+esc(T.playOnTv)+'" aria-label="'+esc(T.playOnTv + ": " + h.title)+'">'+SVG_PLAY+'</button>' : '')+
    addMenuHtml(h)+'</div>';
}

/** One group; without hits it is missing entirely. */
function group(key, icon, title, hits, row, note = ""){
  if (!hits.length && !note) return "";
  return '<div class="list">'+
    '<div class="list__head">'+listIcon(icon)+'<h2 class="list__name">'+esc(title)+'</h2>'+(hits.length ? '<span class="list__badge">'+hits.length+'</span>' : '')+'</div>'+
    '<div class="tracks" data-list="search-'+key+'">'+hits.slice(0, MAX_HITS).map(row).join("")+note+
      (hits.length > MAX_HITS ? '<div class="tracks__empty">'+esc(T.moreHits(MAX_HITS))+'</div>' : '')+'</div>'+
  '</div>';
}
const empty = (text, cls = "") => '<div class="tracks__empty'+cls+'">'+esc(text)+'</div>';

/** The result for screen readers. A list that could not be loaded is said as such, not as "0". */
function spoken(songs, radio, tv, youtube){
  const noTv = stationsFailed() && !tv;
  const failed = [libFailed && T.load.songs, noTv && T.load.stations].filter(Boolean).map(what => T.loadFailed(what));
  const counts = [!libFailed && T.found.songs(songs), T.found.radio(radio), TV && !noTv && T.found.tv(tv), YT && T.found.youtube(youtube)];
  return [...failed, counts.filter(Boolean).join(", ")].join(" ");
}

export function renderSearch(){
  const q = query(), box = $("search-results");
  const opens = !!q && box.hidden;
  $("layout").hidden = !!q;
  box.hidden = !q;
  $("search-clear").hidden = !q;
  if (!q){ setListHtml(box, ""); $("search-status").textContent = ""; return; }
  const songs = match(lib || [], q), radio = matchRadio(q), tv = matchStations(q);
  const hits = yt.q === q && yt.hits || [];
  const note = yt.q === q && yt.busy ? empty(T.searching)
    : yt.q === q && yt.error ? empty(T.searchFailed(yt.error), " err")
    : yt.q === q && yt.hits ? (hits.length ? "" : empty(T.searchNone))
    : '<div class="tracks__empty"><button type="button" class="btn btn--sm" data-ytsearch>'+esc(T.searchYoutube)+'</button></div>';
  const sunrise = matchSunrise(q);
  setListHtml(box, group("songs", LI.playlist, T.searchLibrary, songs, songRow, libFailed ? empty(T.loadFailed(T.load.songs), " err") : "") +
    group("radio", LI.radio, T.stationsName, radio, radioRow) +
    group("sunrise", LI.tv, T.sunrise.channels, sunrise, sunriseRow) +
    group("tv", LI.tv, T.searchTv, tv, stationRow, stationsFailed() ? empty(T.loadFailed(T.load.stations), " err") : "") +
    (YT ? group("yt", LI.search, T.searchYt, hits, ytRow, note) : ""));
  const say = spoken(songs.length, radio.length, tv.length + sunrise.length, hits.length);
  if ($("search-status").textContent !== say) $("search-status").textContent = say;
  markPlayingTracks();
  // The player above fills the screen: without this the results would start below its edge.
  if (opens) $("search").scrollIntoView({ block: "start" });
}

async function searchYoutube(){
  const q = query();
  if (!YT || !q || (yt.q === q && (yt.busy || yt.hits))) return;
  const seq = ++ytSeq;
  yt = { q, busy: true, hits: null, error: "" }; renderSearch();
  let hits = null, error = "";
  try { const d = await api.get("/api/v1/youtube/search?q=" + encodeURIComponent(q)); hits = Array.isArray(d) ? d : []; }
  catch(e){ error = e.message || String(e); }
  if (seq !== ytSeq) return;   // typed on meanwhile: discard the outdated answer
  yt = { q, busy: false, hits, error }; renderSearch();
}

/** Playing a YouTube hit means: with picture via Live TV. It has to be saved there first; 409 = it
 *  already is. */
async function playHit(btn){
  const id = btn.getAttribute("data-ytplay");
  btn.disabled = true;
  try { await api.post("/api/v1/livetv", { url: "https://www.youtube.com/watch?v=" + id }); }
  catch(e){
    if (e.status !== 409){ toast.show(T.failed({ what: T.what.liveTv, msg: e.message }), "err"); btn.disabled = false; return; }
  }
  await playTv(id);
  btn.disabled = false;
}

async function addYoutubeHit(id, pl, title){
  const name = (state.playlists.find(p => p.id === pl) || {}).name || pl;
  const r = await api.mutate(T.what.addTo, "POST", "/api/v1/playlists/" + encodeURIComponent(pl) + "/add?actor=manual",
    { url: "https://www.youtube.com/watch?v=" + encodeURIComponent(id) });
  if (r.ok){ toast.show(T.addedTo({ title: title || id, playlist: name }), "ok"); libAt = 0; added.add(id + "|" + pl); renderSearch(); loadLibrary().then(renderSearch); }
}

/** Clicks in the hits; `true` if the click belonged here. */
export function handleSearchClick(e){
  if (e.target.closest("[data-ytsearch]")){ searchYoutube(); return true; }
  const p = e.target.closest("[data-ytplay]");
  if (p){ playHit(p); return true; }
  const a = e.target.closest("[data-ytadd]");
  if (a){ closeMenus(); addYoutubeHit(a.getAttribute("data-ytadd"), a.getAttribute("data-pl"), a.getAttribute("data-title")); return true; }
  return false;
}

/** End the search (page change). */
export function clearSearch(){
  if (query()) $("lib-search").value = "";
  dropYoutube();
  renderSearch();
}

export function initSearch(){
  const el = $("lib-search");
  // The page words the field with and without YouTube; TV depends on two more plugins.
  if (!TV){
    el.setAttribute("placeholder", YT ? T.app.searchNoTv : T.app.searchPlainNoTv);
    el.setAttribute("aria-label", YT ? T.app.searchLabelNoTv : T.app.searchLabelPlainNoTv);
  }
  let timer = null, ytTimer = null;
  const load = () => Promise.all([loadLibrary(), tvOn && loadStations(), loadChannels()]);
  el.addEventListener("focus", load);   // ready by the time the first word is typed
  el.addEventListener("input", () => {
    clearTimeout(timer); clearTimeout(ytTimer);
    const q = query();
    if (yt.q !== q) dropYoutube();   // a space behind the words changes nothing
    timer = setTimeout(() => { renderSearch(); load().then(renderSearch); }, TYPE_MS);
    if (q.length >= YT_MIN) ytTimer = setTimeout(searchYoutube, YT_MS);
  });
  $("search-clear").addEventListener("click", () => { clearTimeout(timer); clearTimeout(ytTimer); clearSearch(); el.focus(); });
  el.addEventListener("keydown", e => {
    if (e.key === "Enter"){ e.preventDefault(); clearTimeout(ytTimer); searchYoutube(); }
    else if (e.key === "Escape" && el.value){ e.preventDefault(); clearTimeout(ytTimer); clearSearch(); }
  });
}
