/* titles.js – client-side enrichment: real titles (noembed) and durations (mp3 metadata). The
   caches are module state because the player and the track list share them. What a song has at
   YouTube (picture, page, title) is asked for here and only while that plugin is on; without it a
   song is what the device holds, and no page reaches outside. */
import { T } from "./i18n.js";
import { isOff } from "./plugins.js";

const YT = !isOff("youtube");
export const ytPicture = id => YT && id ? "https://i.ytimg.com/vi/"+encodeURIComponent(id)+"/hqdefault.jpg" : "";
export const ytPage = id => YT ? "https://www.youtube.com/watch?v="+encodeURIComponent(id) : "";

/* Shows real titles and durations when the server does not have them: the title via noembed
   (CORS-enabled YouTube oEmbed proxy, which therefore sees the video ID), the duration from the
   metadata of the cached mp3 (served under /media). Cached per video ID. noembed is tried exactly
   once per ID; a failure is remembered (TITLE_FAILED) and not repeated on every poll. */
const TITLE_CACHE = new Map();   // yt_id -> real title
const TITLE_FAILED = new Set();  // yt_id for which noembed delivered nothing
export const DUR_CACHE = new Map();     // yt_id -> seconds
export const PENDING_T = new Set();
export const PENDING_D = new Set();
function looksCryptic(title, yt_id){
  const s = (title == null ? "" : String(title)).trim();
  return s === "" || s === yt_id || /^[A-Za-z0-9_-]{11}$/.test(s);
}
export async function fetchTitle(yt_id){
  if (TITLE_CACHE.has(yt_id)) return TITLE_CACHE.get(yt_id);
  if (TITLE_FAILED.has(yt_id)) return null;
  if (YT) try {
    const r = await fetch("https://noembed.com/embed?url="+ytPage(yt_id));
    if (r.ok){
      const j = await r.json();
      if (j && j.title && !j.error){ TITLE_CACHE.set(yt_id, j.title); return j.title; }
    }
  } catch(_e){ /* falls through to TITLE_FAILED below */ }
  TITLE_FAILED.add(yt_id);
  return null;
}
/** Should a title still be fetched for this ID? (never if cached, failed or in progress) */
export function wantsTitle(yt_id, backendTitle){
  return !!yt_id && !TITLE_CACHE.has(yt_id) && !TITLE_FAILED.has(yt_id)
    && !PENDING_T.has(yt_id) && looksCryptic(backendTitle, yt_id);
}
/** Display title: real backend title > cache > "Loading…" (while an attempt is pending) > ID. */
export function displayTitle(yt_id, backendTitle){
  if (TITLE_CACHE.has(yt_id)) return TITLE_CACHE.get(yt_id);
  if (!looksCryptic(backendTitle, yt_id)) return backendTitle;
  if (TITLE_FAILED.has(yt_id)) return backendTitle || yt_id;
  return T.loadingTitle;
}
/** If loading the metadata hangs, the duration counts as unknown (the next poll tries again). */
const DURATION_MS = 60000;
/** Duration of an MP3 from its metadata. The audio element is released afterwards: without a source
 *  it holds neither connection nor buffer (the page runs for days). */
export function fetchDuration(plId, file, yt_id){
  return new Promise(resolve => {
    if (DUR_CACHE.has(yt_id)) return resolve(DUR_CACHE.get(yt_id));
    if (!file) return resolve(null);
    const a = new Audio();
    a.preload = "metadata";
    let done = false;
    const finish = d => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      if (d) DUR_CACHE.set(yt_id, d);
      a.removeAttribute("src"); a.load();
      resolve(d);
    };
    const timer = setTimeout(() => finish(null), DURATION_MS);
    a.addEventListener("loadedmetadata", () => finish(isFinite(a.duration) && a.duration > 0 ? Math.round(a.duration) : null));
    a.addEventListener("error", () => finish(null));
    // All MP3s are in the shared library (media/library).
    a.src = "/media/library/"+encodeURIComponent(file);
  });
}
