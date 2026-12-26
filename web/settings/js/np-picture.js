/* np-picture.js – the live picture in the player. While Live TV plays (a station or a link to
   YouTube), the player shows the same muted picture as the wall displays, in step with the sound of
   the speakers; the player of the wall (/livetv.js) does that. Without a picture, during a call to
   prayer and where nobody sees the player there is none, so that nothing is loaded in vain.
   player.js loads this module only once there is a picture to show.

   Sunrise TV has no picture here: each screen plays it in its own browser with its own login, and
   the device never has the stream. */
import { T } from "./i18n.js";
import { $ } from "./dom.js";
import { every } from "./tick.js";
import { serverNowMs, syncClock } from "./server-clock.js";

const PLAYER_SRC = "/livetv.js";
/** A script that has not arrived by then will not: the next state asks again. */
const LOAD_TIMEOUT_MS = 25000;
/** How often the clock of the device is measured again while a picture is on, as on the wall. */
const CLOCK_MS = 30000;

/** What the player should show for the state `np`: `null` = no picture. `blocked`: something else
 *  is in front (Sunrise TV) or nobody can see the player. */
function wanted(np, blocked){
  const tv = np && np.livetv;
  if (blocked || !tv || !tv.hls_url || np.event) return null;
  return {
    url: tv.hls_url,
    delayMs: tv.sync ? tv.sync.delay_ms : null,
    id: tv.id,
    paused: !!np.paused && !tv.is_live,   // a live picture runs on during a pause
  };
}

let loading = null;
/** Loads the player of the wall, a classic script that sets `PidashLiveTv`, once. A load that
 *  failed is tried again at the next call. */
function loadPlayer(){
  if (globalThis.PidashLiveTv) return Promise.resolve();
  if (loading) return loading;
  loading = new Promise((resolve, reject) => {
    const s = document.createElement("script");
    const done = ok => {
      clearTimeout(timer);
      s.onload = s.onerror = null;
      loading = null;
      if (ok) resolve();
      else { s.remove(); reject(new Error("livetv.js not loaded")); }
    };
    const timer = setTimeout(() => done(false), LOAD_TIMEOUT_MS);
    s.onload = () => done(!!globalThis.PidashLiveTv);
    s.onerror = () => done(false);
    s.src = PLAYER_SRC;
    document.head.appendChild(s);
  });
  return loading;
}

let player = null, want = null, asked = false;
function apply(){
  if (!want) return;
  player = player || new globalThis.PidashLiveTv.LiveTvPlayer({ host: $("np-live"), serverNowMs, id: "np-video", label: T.liveTv });
  player.show(want.url, want.delayMs, want.id);
  player.setPaused(want.paused);
}

/** Shows, changes or removes the picture for the state `np`; `blocked` as in [wanted]. The first
 *  picture waits for the player of the wall and the clock of the device; a state that arrives
 *  meanwhile replaces the one that waits. A picture that returns has the clock measured again,
 *  which may have drifted while nobody looked. */
export function showPicture(np, blocked){
  want = wanted(np, blocked);
  if (!want){ if (player) player.hide(); return; }
  if (player){
    if (!player.video) syncClock();
    return apply();
  }
  if (asked) return;
  asked = true;
  Promise.all([loadPlayer(), syncClock()]).then(apply).catch(() => {}).finally(() => { asked = false; });
}

every(CLOCK_MS, syncClock, () => !!(player && player.video));
