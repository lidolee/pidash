/* sync.js – keeps a player in sync with the other screens.
   Uses no browser APIs, so that extensions/sunrise-tv/sync.test.js can simulate two screens.

   State from the Pi (src/sunrise.rs): { open, rev, path, paused, pos, at }. When someone uses
   this screen it reports the new state; otherwise it follows the shared one. */
(() => {
  /** A player event this soon after an input counts as intended. */
  const USER_MS = 4000;
  /** Keep hands off briefly after an input: its effect is still to come. */
  const HANDS_OFF_MS = 700;
  /** How long a page change may take; the first two go without a reload. */
  const NAV_MS = 7000, NAV_RELOAD_MS = 20000, SOFT_TRIES = 2;
  /** Old content in the player: after this long at the latest it counts as new. */
  const FRESH_MS = 5000;
  /** How long the player jumps by itself after loading, e.g. from 0 to the live position. */
  const SETTLE_MS = 1200;
  /** Jump from here on; below that, play imperceptibly faster or slower. */
  const JUMP_S = 0.4, EVEN_S = 0.015, MAX_RATE = 0.08;
  /** A jump takes time itself: aim ahead by at most this much. */
  const MAX_LEAD_S = 1.5;
  /** While paused no speed can compensate: jump at any visible deviation. */
  const STILL_S = 0.05;
  /** Open this many times (the last with a reload), then the channel counts as unavailable. */
  const GIVE_UP = SOFT_TRIES + 1;
  /** After that only rarely: outage over, logged in meanwhile. Never while typing. */
  const RETRY_MS = 60000, RETRY_MAX_MS = 300000;
  /** How long a player may load or seek before it counts as stuck. */
  const STUCK_MS = 15000;
  const SEEK_MS = 2000, SEEK_MAX_MS = 60000;

  /** Which content? The title at the end of the address changes with the program and is ignored. */
  function contentKey(path) {
    const m = /\/(linearplayer)\/([^/]+)/.exec(path || "") || /\/(replay)\/([^/]+\/[^/]+)/.exec(path || "");
    if (!m) return null;
    let id = m[2];
    try { id = decodeURIComponent(id); } catch (_e) { /* compare as is */ }
    return m[1] + "/" + id;
  }

  /** env: now(), path(), video(), go(path, reload, rev, tries), play(video), send(change),
      failed(rev, yes), reloaded: { rev, tries } from the last reload of this page */
  function createSync(env) {
    let st = null, offset = 0, bestRtt = Infinity, busy = false;
    let inputAt = -Infinity, ownAt = -Infinity, dirty = false;
    let key = null, left = -1;                       // left: state at which someone navigated away here
    let navAt = -Infinity, navTries = 0, reloading = false;
    let failed = -1;                                 // state that gives no picture here
    let seekAt = -Infinity, seekTries = 0, lead = 0.1, learn = false;
    let loads = 0, seen = { video: null, loads: 0 }; // player on the previous tick
    let old = null;                                  // player before the last content change
    let readyAt = -Infinity;                         // last time there was a picture
    let loadAt = -Infinity;                          // last content change or reload
    const startAt = env.now();
    let unsent = null;                               // command the Pi has not received yet

    const navigating = now => now - navAt < (reloading ? NAV_RELOAD_MS : NAV_MS);
    const ready = v => !!v && v.readyState >= 2 && !v.seeking;
    const fresh = (v, now) => !old || v !== old.video || loads !== old.loads || now - old.at > FRESH_MS;

    /** Notice page changes; returns whether it came from here (not from go()). */
    function track(now) {
      const next = contentKey(env.path()), before = key;
      if (next === before) return false;
      key = next;
      // The start page also plays a video (preview): it never counts as the new player.
      if (next) { old = { video: seen.video, loads: seen.loads, at: now }; loadAt = now; }
      const shared = st && contentKey(st.path);
      if (navigating(now) && inputAt < navAt) { if (next === shared) navAt = -Infinity; return false; }
      // Without input it was the page itself (session expired, error): go back.
      if (!next && before && before === shared && now - inputAt < 3 * USER_MS) left = st.rev;
      return !!next && next !== shared && (before === shared || now - inputAt < 3 * USER_MS);
    }

    function collect(now) {
      const moved = track(now);
      seen = { video: env.video(), loads };
      if (!st) return null;
      if (moved) { dirty = false; return { path: env.path(), paused: false, pos: null }; }
      const v = env.video();
      if (!key || key !== contentKey(st.path) || !ready(v) || !fresh(v, now)) return null;
      const here = { path: env.path(), paused: v.paused && !v.ended, pos: v.currentTime, at: Math.round(now + offset) };
      if (dirty) { dirty = false; return here; }
      return st.pos == null && !v.paused && v.readyState >= 3 && now - loadAt >= SETTLE_MS ? { ...here, settle: st.rev } : null;
    }

    function seek(v, to, now) {
      if (now - seekAt < Math.min(SEEK_MS * 2 ** Math.max(0, seekTries - 2), SEEK_MAX_MS)) return;
      seekAt = ownAt = now; seekTries++;
      v.playbackRate = 1;
      learn = !v.paused;
      v.currentTime = Math.max(0, to + (v.paused ? 0 : lead));
    }

    function apply(now) {
      const shared = contentKey(st.path);
      // Someone switched here while the request was running: the next tick reports it.
      if (!shared || contentKey(env.path()) !== key) return;
      const v = env.video();
      // Right page but no picture: the app got stuck, open it again.
      if (ready(v)) readyAt = now;
      const black = key === shared && !ready(v) && now - Math.max(loadAt, readyAt, navAt) > (v ? STUCK_MS : NAV_MS);
      if (key !== shared || black) {
        if ((key === null && left === st.rev) || navigating(now)) return;
        if (navTries > 0 && failed !== st.rev) { failed = st.rev; env.failed(st.rev, true); }
        if (navTries >= GIVE_UP) {
          const wait = Math.min(RETRY_MS * 2 ** (navTries - GIVE_UP), RETRY_MAX_MS);
          if (now - Math.max(navAt, startAt, inputAt) < wait) return;
        }
        reloading = ++navTries > SOFT_TRIES;
        navAt = ownAt = now;
        env.go(st.path, reloading, st.rev, navTries);
        return;
      }
      if (!ready(v) || !fresh(v, now)) return;
      if (inputAt > ownAt && now - inputAt < HANDS_OFF_MS) return;
      navTries = 0;
      if (failed === st.rev) { failed = -1; env.failed(st.rev, false); }
      // Recording finished: leave it, play() would start over.
      if (v.ended && (st.pos == null || st.pos + (now + offset - st.at) / 1000 >= v.duration - 1)) return;
      // The player first jumps to its own start position.
      if (now - loadAt < SETTLE_MS) return;
      if (st.paused !== v.paused) {
        ownAt = now;
        if (st.paused) v.pause(); else env.play(v);
      }
      if (st.pos == null) return;
      const want = st.paused ? st.pos : st.pos + (now + offset - st.at) / 1000;
      const d = want - v.currentTime;
      // What is missing after a jump is the time it took: aim ahead next time.
      if (learn) { learn = false; if (Math.abs(d) < 2) lead = Math.max(0, Math.min(MAX_LEAD_S, lead + d)); }
      if (Math.abs(d) > (st.paused ? STILL_S : JUMP_S)) { seek(v, want, now); return; }
      seekTries = 0;
      v.playbackRate = st.paused || Math.abs(d) < EVEN_S ? 1 : 1 + Math.max(-MAX_RATE, Math.min(MAX_RATE, d / 2));
    }

    return {
      input() { inputAt = env.now(); },
      /** Player event: seeked, pause, play, loadedmetadata. */
      media(type) {
        const now = env.now();
        if (type === "loadedmetadata") { loads++; loadAt = now; return; }
        if (now - loadAt < SETTLE_MS) return;
        if (inputAt > ownAt && now - inputAt < USER_MS) dirty = true;
      },
      /** One tick; `false` = this window does not belong to PiDash. */
      async tick() {
        if (busy) return true;
        busy = true;
        try {
          const change = collect(env.now()) || unsent;
          const r = await env.send(change);
          unsent = !r && change && !change.settle ? change : null;
          if (!r) return true;
          if (r.off) return false;
          // The fastest response measures the clock best; forget slowly (drift).
          bestRtt += 0.05;
          if (r.rtt <= bestRtt) { bestRtt = r.rtt; offset = r.offset; }
          if (!st || st.rev !== r.state.rev) {
            // New target during a page change: do not wait for the old one first.
            if (st && contentKey(st.path) !== contentKey(r.state.path)) navAt = -Infinity;
            navTries = env.reloaded && r.state.rev === env.reloaded.rev ? env.reloaded.tries : 0;
            seekTries = 0; seekAt = -Infinity;
          }
          st = r.state;
          if (st.open != null && !dirty) apply(env.now());
          return true;
        } finally { busy = false; }
      },
    };
  }

  globalThis.PidashSync = { contentKey, createSync };
})();
