/* youtube.js – the "YouTube" tab of the player: search for a video and play it.
   A hit plays through PiDash itself (Live TV, src/plugins/livetv): sound on the speakers, picture on
   the displays, and the video is kept on the device. A pasted address of a playlist adds all its
   videos there. A pasted address of one video plays in YouTube's own player on the displays
   (src/plugins/youtube/watch.rs), for which this tab is the remote control.
   Every search asks yt-dlp on the device and counts towards YouTube's bot detection: so only with
   Enter or the button, never while typing. A pasted address of a video needs no search at all and
   plays at once, also while YouTube refuses the searches of the device. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { named, songThumb } from "./format.js";
import { setListHtml } from "./limit.js";
import { SVG_PLAY, SVG_PAUSE, STOP_SVG, EQ_HTML, LI, rowIcon } from "./icons.js";

const WATCH = "/api/v1/youtube/watch";
const TV = "/api/v1/livetv";
const SKIP_S = 30;

let view = null;                 // what the device says is open
let found = { q: "", busy: false, hits: null, error: "" };
let seq = 0;                     // only the answer to the latest search counts

export const youtubeOpen = () => !!(view && view.open);

/** Where the video is now, in seconds. */
function position(){
  const run = view.paused ? 0 : Math.max(0, Date.now() + view.skew - view.at);
  return view.pos + run / 1000;
}
function status(){
  const t = T.youtube;
  if (!youtubeOpen()) return t.closed;
  if (view.error) return t.failed;
  if (!view.screens) return t.none;
  return (view.paused ? t.paused + " · " : "") + t.screens(view.screens);
}
const button = (cmd, label, inner, cls = "") =>
  '<button type="button" class="btn btn--sm'+cls+'" data-ytw="'+esc(cmd)+'" title="'+esc(label)+'" aria-label="'+esc(label)+'">'+inner+'</button>';

function card(){
  const on = youtubeOpen(), t = T.youtube;
  return '<div class="list'+(on ? ' list--playing' : '')+'"><div class="trk ltv-row'+(on ? ' on' : '')+'">'+
      rowIcon(LI.tv)+
      '<div class="trk__body"><span class="trk__title">'+esc(on && view.title || "YouTube")+'</span>'+
        '<span class="trk__meta" role="status">'+esc(status())+'</span></div>'+
      (on && view.screens && !view.paused && !view.error ? EQ_HTML : '')+
      (on ? '<button type="button" class="btn btn--icon pl-play" data-ytw="close" title="'+esc(t.close)+'" aria-label="'+esc(t.close)+'">'+STOP_SVG+'</button>' : '')+
    '</div>'+
    (on ? '<div class="sr-remote" role="group" aria-label="'+esc(t.remote)+'">'+
      button("back", t.back(SKIP_S), "−"+SKIP_S+" s")+
      (view.paused ? button("resume", t.play, SVG_PLAY, " btn--icon") : button("pause", t.pause, SVG_PAUSE, " btn--icon"))+
      button("ahead", t.ahead(SKIP_S), "+"+SKIP_S+" s")+
    '</div>' : '')+'</div>';
}

function hitRow(h){
  const on = youtubeOpen() && view.id === h.yt_id;
  const meta = [h.channel, h.views != null ? T.views(new Intl.NumberFormat(T.locale, { notation: "compact" }).format(h.views)) : ""].filter(Boolean).join(" · ");
  return '<div class="trk trk--static'+(on ? ' on' : '')+'" data-row="ytw-'+esc(h.yt_id)+'">'+songThumb(h.yt_id, h.duration)+
    '<div class="trk__body">'+
      '<div class="trk__line"><span class="trk__title">'+esc(h.title)+'</span></div>'+
      '<span class="trk__meta">'+esc(meta)+'</span>'+
    '</div>'+
    '<button type="button" class="btn btn--icon pl-play" data-ytw-play="'+esc(h.yt_id)+'" title="'+esc(T.youtube.watch)+'" aria-label="'+esc(named(T.youtube.watch, h.title))+'">'+SVG_PLAY+'</button></div>';
}
function hits(){
  const note = text => '<div class="tracks__empty">'+esc(text)+'</div>';
  if (found.busy) return note(T.searching);
  if (found.note) return note(found.note);
  if (found.error) return '<div class="tracks__empty err">'+esc(T.searchFailed(found.error))+'</div>'+note(T.youtube.paste);
  if (!found.hits) return note(T.youtube.hint);
  return found.hits.length ? found.hits.map(hitRow).join("") : note(T.searchNone);
}

function renderYoutube(){
  const box = $("yt-watch");
  if (!box) return;
  setListHtml(box, card());
  setListHtml($("yt-hits"), '<div class="list"><div class="tracks" data-list="youtube-hits">'+hits()+'</div></div>');
}

export async function loadYoutube(){
  if (!$("yt-watch")) return;
  try {
    const d = await api.getLatest("youtube-watch", WATCH);
    view = { ...d, skew: d.now - Date.now() };
  } catch(e){ if (e.aborted) return; }
  renderYoutube();
}

/** The video a pasted address names, or "". Only addresses: a word of eleven letters is a search. */
function videoId(text){
  let u;
  try { u = new URL(/^https?:\/\//i.test(text) ? text : "https://" + text); } catch { return ""; }
  const host = u.hostname.replace(/^(www|m|music)\./, ""), parts = u.pathname.split("/");
  const id = host === "youtu.be" ? parts[1]
    : host !== "youtube.com" && host !== "youtube-nocookie.com" ? ""
    : parts[1] === "watch" ? u.searchParams.get("v")
    : ["shorts", "embed", "live", "v"].includes(parts[1]) ? parts[2] : "";
  return /^[A-Za-z0-9_-]{11}$/.test(id || "") ? id : "";
}

/** The address of a playlist (and of no single video), or "". */
function playlistUrl(text){
  let u;
  try { u = new URL(/^https?:\/\//i.test(text) ? text : "https://" + text); } catch { return ""; }
  const host = u.hostname.replace(/^(www|m|music)\./, "");
  return host === "youtube.com" && u.searchParams.get("list") ? "https://www.youtube.com/playlist?list=" + encodeURIComponent(u.searchParams.get("list")) : "";
}
/** Adds every video of a playlist to Live TV; the device fetches them one after the other. */
async function addList(url){
  const mine = ++seq;
  found = { q: "", busy: true, hits: null, error: "" }; renderYoutube();
  const r = await api.mutate(T.what.youtube, "POST", TV + "/list", { url });
  if (mine !== seq) return;
  const n = r.ok && r.data ? r.data.added : 0;
  found = { q: "", busy: false, hits: null, error: "", note: !r.ok ? "" : n ? T.youtube.added(n) : T.youtube.addedNone };
  renderYoutube();
}

async function search(){
  const q = $("yt-search").value.trim();
  const id = videoId(q), all = id ? "" : playlistUrl(q);
  if (id){ $("yt-search").value = ""; return play(id); }
  if (all){ $("yt-search").value = ""; return addList(all); }
  if (!q || (found.q === q && (found.busy || found.hits))) return;
  const mine = ++seq;
  found = { q, busy: true, hits: null, error: "" }; renderYoutube();
  let list = null, error = "";
  try { const d = await api.get("/api/v1/youtube/search?q=" + encodeURIComponent(q)); list = Array.isArray(d) ? d : []; }
  catch(e){ error = e.message || String(e); }
  if (mine !== seq) return;
  found = { q, busy: false, hits: list, error }; renderYoutube();
}

async function send(path, body){
  const r = await api.mutate(T.what.youtube, "POST", WATCH + "/" + path, body);
  await loadYoutube();
  return r.ok;
}
function command(cmd){
  if (cmd === "close") return send("close", {});
  if (cmd === "pause" || cmd === "resume") return send("control", { action: cmd });
  const pos = Math.max(0, position() + (cmd === "back" ? -SKIP_S : SKIP_S));
  return send("control", { action: "seek", pos });
}
function play(id){
  const h = (found.hits || []).find(x => x.yt_id === id);
  // A hit has a name: PiDash plays it itself and keeps it. A bare address plays in YouTube's player.
  if (h) return api.mutate(T.what.youtube, "POST", TV, { url: "https://www.youtube.com/watch?v=" + id, title: h.title, play: true });
  return send("play", { id, title: "", duration: null });
}

export function initYoutube(){
  const box = $("youtube-box");
  if (!box) return;
  box.addEventListener("click", e => {
    const c = e.target.closest("[data-ytw]"), p = e.target.closest("[data-ytw-play]");
    if (c) command(c.dataset.ytw);
    else if (p) play(p.dataset.ytwPlay);
  });
  $("yt-search-form").addEventListener("submit", e => { e.preventDefault(); search(); });
}
