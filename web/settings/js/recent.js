/* recent.js – "Recently played" (GET /api/v1/audio/recent, newest first) as an expandable card in
   the style of the radio card. A click on a row plays the song again in its source (playlist or
   favorites). */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { ago, fmtDur, ytThumb } from "./format.js";
import { api } from "./api.js";
import { srcName } from "./ambient.js";
import { CHEVRON_SVG, LI, listIcon } from "./icons.js";
import { songMenuHtml } from "./queue.js";
import { setListHtml } from "./limit.js";
import { showLoadError } from "./load-error.js";
import { markPlayingTracks } from "./tracks.js";

let open = false;
let items = [];
let loaded = false;

export async function loadRecent(){
  try { const d = await api.getLatest("recent", "/api/v1/audio/recent?limit=30"); items = Array.isArray(d) ? d : []; }
  catch(e){
    if (e.aborted) return;
    if (!loaded) showLoadError($("recent"), "recent", T.load.recent, loadRecent);
    return false;
  }
  loaded = true;
  renderRecent();
}

function renderRecent(){
  const wrap = $("recent");
  const now = Date.now() / 1000;
  const rows = items.map(h => {
    const yt = h.yt_id || "";
    const title = h.title || yt;
    const dur = h.duration != null ? fmtDur(h.duration) : "";
    const turl = ytThumb(yt);
    const meta = srcName(h.source) + " · " + ago(Math.max(0, Math.round(now - h.played_at)));
    return '<div class="trk" data-yt="'+esc(yt)+'" data-pl="'+esc(h.source)+'">'+
      '<div class="trk__thumb">'+(turl?'<img src="'+esc(turl)+'" alt="" loading="lazy" referrerpolicy="no-referrer" onerror="this.remove()">':'')+(dur?'<span class="dur">'+esc(dur)+'</span>':'')+'</div>'+
      '<div class="trk__body">'+
        '<div class="trk__line"><span class="trk__title" role="button" tabindex="0" aria-label="'+esc(T.playTrack(title))+'">'+esc(title)+'</span></div>'+
        '<span class="trk__meta">'+esc(meta)+'</span>'+
      '</div>'+
      songMenuHtml(yt, title)+
    '</div>';
  }).join("");
  const html =
    '<div class="list'+(open?'':' collapsed')+'">'+
      '<div class="list__head list__head--clickable" data-recent-toggle title="'+esc(open?T.collapseSongs:T.expandSongs)+'">'+
        listIcon(LI.history)+
        '<span class="list__name" role="button" tabindex="0" data-tog aria-expanded="'+open+'">'+esc(T.recent)+'</span>'+
        '<span class="list__badge">'+items.length+'</span>'+CHEVRON_SVG+
      '</div>'+
      '<div class="tracks" data-list="recent"'+(open?'':' hidden')+'>'+(rows || '<div class="tracks__empty">'+esc(T.recentEmpty)+'</div>')+'</div>'+
    '</div>';
  setListHtml(wrap, html);
  markPlayingTracks();
}

export function toggleRecent(){ open = !open; renderRecent(); if (open) loadRecent(); }
