/* tv.js – play and stop Live TV: the tiles on Home, the card and the directory on "Live TV" and the
   search use the same buttons and states. */
import { T } from "./i18n.js";
import { esc } from "./dom.js";
import { api } from "./api.js";
import { named } from "./format.js";
import { state } from "./state.js";
import { lists } from "./lists.js";
import { loadAmbient, syncToggles, paintSourceName, PLAYER_POLLS } from "./ambient.js";
import { showThenSend } from "./optimistic.js";
import { SVG_PLAY, STOP_SVG } from "./icons.js";

export const SRC = id => "livetv:" + id;

/** State of a source for its row. */
export function rowState(id){
  const np = state.np || {}, lt = np.livetv && np.livetv.id === id ? np.livetv : null;
  const current = state.amb.source === SRC(id);
  // An error with a scheduled retry (retry_in_ms) still belongs to the start.
  const failed = current && !!lt && lt.state === "error" && !Number.isFinite(lt.retry_in_ms);
  return {
    current, failed,
    playing: current && !np.paused,
    starting: current && !!lt && !lt.hls_url && !failed,
    text: !current || !lt ? "" : lt.hls_url ? (np.paused ? T.liveTvPaused : T.liveTvPlaying) + (lt.height ? " · " + lt.height + "p" : "") : failed ? (T.liveTvErrors[lt.error] || T.liveTvFailed) : T.liveTvStarting,
  };
}

/** Play or Stop; after a failure Play is a new attempt. */
export function playButton(id, title, s){
  return s.current && !s.failed
    ? '<button type="button" class="btn btn--icon pl-play" data-ltv-stop title="'+esc(T.liveTvStop)+'" aria-label="'+esc(T.liveTvStop)+'">'+STOP_SVG+'</button>'
    : '<button type="button" class="btn btn--icon pl-play" data-ltv-play="'+esc(id)+'" title="'+esc(T.play)+'" aria-label="'+esc(named(T.play, title))+'">'+SVG_PLAY+'</button>';
}

export async function playTv(id){
  await showThenSend([[state.amb, { source: SRC(id) }], [state.np, { paused: false }]], {
    paint: () => { paintSourceName(); lists.paint(); }, polls: PLAYER_POLLS,
    send: async () => (await api.mutate(T.what.liveTv, "POST", "/api/v1/livetv/"+encodeURIComponent(id)+"/play")).ok,
  });
  await refresh();
}
async function stopTv(){
  const r = await api.mutate(T.what.liveTv, "POST", "/api/v1/livetv/stop");
  if (r.ok) await refresh();
}
/** Reload source and lists (the event brings the title). */
export async function refresh(){
  await loadAmbient(); syncToggles(); paintSourceName();
  lists.reload();
}

/** Clicks on Play/Stop; `true` if the click belonged here. */
export function handleTvClick(e){
  const p = e.target.closest("[data-ltv-play]");
  if (p){ playTv(p.getAttribute("data-ltv-play")); return true; }
  if (e.target.closest("[data-ltv-stop]")){ stopTv(); return true; }
  return false;
}
