/* livetv.js – Live TV on the dashboard: muted hls.js playback in place of the prayer times,
   in sync with the Snapcast audio.

   Sync contract (GET /api/v1/audio/nowplaying → livetv.sync):
     The browser should show the frame with PDT = server time − delay_ms. The dashboard
     estimates the server time by round trip against /api/time (piNow()). hls.js provides the
     PDT of the current frame as `playingDate`.

   `syncStep` is a pure function (tested in tests/web/livetv-sync.test.ts); `LiveTvPlayer`
   connects it to the <video> element. Classic script: sets globalThis.PidashLiveTv. */
(function (root) {
  "use strict";

  /** Control parameters: deviation > SEEK_MS → seek; otherwise playbackRate within
   *  [RATE_MIN, RATE_MAX], proportional (compensate the deviation in GAIN_MS ms);
   *  normal speed within DEADBAND_MS. */
  const SYNC = { SEEK_MS: 1000, DEADBAND_MS: 40, RATE_MIN: 0.95, RATE_MAX: 1.05, GAIN_MS: 2000, EDGE_S: 0.3 };

  /**
   * One control step.
   * @param {{playingDateMs:number|null, targetMs:number|null, currentTime:number,
   *          seekable?:{start:number,end:number}|null}} o
   * @returns {{action:"wait"}|{action:"seek",to:number,diffMs:number}|{action:"rate",rate:number,diffMs:number}}
   *   diffMs > 0: the video is ahead of the target (too early) → slow down or seek back.
   */
  function syncStep(o) {
    const p = o && o.playingDateMs, t = o && o.targetMs, ct = o && o.currentTime;
    if (!Number.isFinite(p) || !Number.isFinite(t) || !Number.isFinite(ct)) return { action: "wait" };
    const diffMs = p - t;
    if (Math.abs(diffMs) > SYNC.SEEK_MS) {
      let to = ct - diffMs / 1000;
      const s = o.seekable;
      if (s && Number.isFinite(s.start) && Number.isFinite(s.end) && s.end > s.start) {
        // Seek only within the available window (keep a distance from the live edge).
        to = Math.min(Math.max(to, s.start), Math.max(s.start, s.end - SYNC.EDGE_S));
      }
      if (Math.abs(to - ct) < 0.05) return { action: "rate", rate: 1, diffMs };
      return { action: "seek", to, diffMs };
    }
    if (Math.abs(diffMs) <= SYNC.DEADBAND_MS) return { action: "rate", rate: 1, diffMs };
    const rate = Math.min(SYNC.RATE_MAX, Math.max(SYNC.RATE_MIN, 1 - diffMs / SYNC.GAIN_MS));
    return { action: "rate", rate, diffMs };
  }

  /** Target PDT: server time minus delay (both ms). */
  function targetMs(serverNowMs, delayMs) {
    if (!Number.isFinite(serverNowMs) || !Number.isFinite(delayMs)) return null;
    return serverNowMs - delayMs;
  }

  /** Restart after fatal hls.js errors: after 1, 2, 4 … s, at most MAX_MS, with no limit on the
   *  number of attempts (the kiosk must recover by itself even after hours without a network).
   *  From the GENTLE-th failure in a row the player is rebuilt instead of resumed; after
   *  HEALTHY_MS of running picture the count starts over. Never immediately: hls.js has already
   *  retried before a fatal error, for a 404 on a segment during a seek without any pause
   *  (on the Pi: ~60 requests for the same segment in 200 ms). */
  const RETRY = { BASE_MS: 1000, MAX_MS: 10000, GENTLE: 5, HEALTHY_MS: 10000 };
  const TICK_MS = 500;
  /** A picture frozen for this long without a fatal hls.js error counts as one (buffer empty,
   *  stuck seek). */
  const STALL_MS = 20000;

  /** Wait before the restart after `n` failed attempts. */
  function retryDelayMs(n) {
    return Math.min(RETRY.MAX_MS, RETRY.BASE_MS * Math.pow(2, Math.max(0, n)));
  }

  /** Loading rules for hls.js (server on the LAN, segments ready on disk):
   *  - Segments: at most 2 retries. A 404 means the segment is gone (pipeline restarted or it
   *    fell out of the window); hls.js retries that without a pause during a seek, so more
   *    attempts would only add load.
   *  - Playlist: a 404 shortly after the start (the pipeline is just writing it) is retried with
   *    a short backoff instead of being fatal at once.
   *  Tight timeouts: on the LAN the first response arrives within milliseconds. */
  function loadPolicy(maxRetry, delayMs) {
    return {
      default: {
        maxTimeToFirstByteMs: 8000,
        maxLoadTimeMs: 20000,
        timeoutRetry: { maxNumRetry: 2, retryDelayMs: 0, maxRetryDelayMs: 0 },
        errorRetry: {
          maxNumRetry: maxRetry, retryDelayMs: delayMs, maxRetryDelayMs: 4000, backoff: "exponential",
          // hls.js never retries a 4xx otherwise; a 404 on the playlist is temporary here.
          shouldRetry: (cfg, n, timeout, resp, retry) => retry || (n < cfg.maxNumRetry && !!resp && resp.code === 404),
        },
      },
    };
  }

  /** hls.js configuration (we control the rate ourselves, hls.js must not change it). */
  function hlsConfig() {
    return {
      enableWorker: true,
      lowLatencyMode: false,
      maxLiveSyncPlaybackRate: 1,
      backBufferLength: 30,
      // Load the first segment while the <video> is still being attached.
      startFragPrefetch: true,
      manifestLoadPolicy: loadPolicy(3, 500),
      playlistLoadPolicy: loadPolicy(3, 500),
      fragLoadPolicy: loadPolicy(2, 500),
    };
  }

  /** Poster of a YouTube id: first the local one from the Pi (no internet latency;
   *  api::livetv::poster_file), then i.ytimg.com. */
  function posterUrl(id) {
    return id ? "/livetv/poster/" + encodeURIComponent(id) + ".jpg" : "";
  }
  function posterFallbackUrl(id) {
    // Our own channel ids ("tv-…") do not exist on YouTube.
    return id && !id.startsWith("tv-") ? "https://i.ytimg.com/vi/" + encodeURIComponent(id) + "/hqdefault.jpg" : "";
  }

  /** Loading indicator: estimated progress until the first frame. The expected duration depends
   *  on whether the start uses stored URLs (on the Pi: first segment ~1.4 s after the click) or
   *  yt-dlp (~4 s). The curve approaches CAP and reaches ~80 % at the expected duration; every
   *  phase raises the floor; it never goes back; 100 % only at the first frame ("playing"). */
  const LOAD = {
    CACHED_MS: 1800, COLD_MS: 4500, CAP: 0.92, TICK_MS: 100,
    FLOOR: { resolving: 0.04, spawning: 0.45, buffering: 0.8 },
    FLOOR_CACHED: { resolving: 0.04, spawning: 0.15, buffering: 0.75 },
  };

  /**
   * One step of the loading indicator (pure).
   * @param {{phase:string, cached?:boolean, elapsedMs:number, prev?:number}} o
   * @returns {number} progress 0..1
   */
  function loadProgress(o) {
    if (o.phase === "playing") return 1;
    const expected = o.cached ? LOAD.CACHED_MS : LOAD.COLD_MS;
    const t = Math.max(0, Number(o.elapsedMs) || 0);
    const curve = LOAD.CAP * (1 - Math.exp(-1.8 * t / expected));
    const floors = o.cached ? LOAD.FLOOR_CACHED : LOAD.FLOOR;
    const floor = floors[o.phase] || 0;
    return Math.min(LOAD.CAP, Math.max(o.prev || 0, curve, floor));
  }

  const HLS_SRC = "/vendor/hls.light.min.js";
  const HLS_TIMEOUT_MS = 25000;
  let hlsLoading = null;

  /** Loads hls.js (~300 KB, embedded in the binary, no CDN) on the first Live TV start. If that
   *  fails, the next call tries again. */
  function loadHls() {
    if (root.Hls) return Promise.resolve();
    if (hlsLoading) return hlsLoading;
    hlsLoading = new Promise((resolve, reject) => {
      const s = document.createElement("script");
      const done = (ok) => {
        clearTimeout(timer);
        s.onload = s.onerror = null;
        hlsLoading = null;
        if (ok) resolve();
        else { s.remove(); reject(new Error("hls.js not loaded")); }
      };
      const timer = setTimeout(() => done(false), HLS_TIMEOUT_MS);
      s.onload = () => done(!!root.Hls);
      s.onerror = () => done(false);
      s.src = HLS_SRC;
      document.head.appendChild(s);
    });
    return hlsLoading;
  }

  /** Load hls.js while the pipeline is still starting (saves loading and parsing ~300 KB at the
   *  first frame). Errors do not matter here: show() tries again. */
  function preload() {
    loadHls().catch(() => {});
  }

  /**
   * Muted live video in `host` (replaces its content through the CSS class `ltv`).
   * opts: { host: Element, serverNowMs: () => number, debug?: (text) => void,
   *         id?: id of the <video>, label?: its name, loadText?: (phase) => text of the loading indicator }
   *
   * Sequence: show(null, …, id) shows the poster at once (pipeline still starting),
   * show(url, …) attaches the stream to the same <video> without rebuilding it. Until the first
   * frame the box carries the class `wait`.
   */
  function LiveTvPlayer(opts) {
    this.host = opts.host;
    this.serverNowMs = opts.serverNowMs;
    this.debug = opts.debug || null;
    this.id = opts.id || "ltv";
    this.label = opts.label || "";
    this.loadText = opts.loadText || function () { return ""; };
    this.url = null;
    this.hls = null;
    this.video = null;
    this.delayMs = null;
    this.seeking = false;
    this.paused = false;
    this.timer = null;
    this.last = null;
    this.fails = 0;       // fatal errors in a row
    this.retry = null;    // timer of the next restart
    this.healthyMs = 0;   // running picture since the last fatal error
    this.lastTime = null;
    this.stillMs = 0;     // how long the picture has been frozen
    this.stillTime = null;
    this.posterId = null;
    this.shownAt = 0;     // performance.now() when the source was attached (debug: time to first frame)
    this.firstFrameMs = null;
    this.box = null;      // .ltv-box: <video>, poster, loading indicator
    this.load = null;     // { phase, cached, error, startedAt, progress }
    this.loadTimer = null;
  }

  const now = () => (root.performance && root.performance.now ? root.performance.now() : Date.now());

  /** Name of the picture for a screen reader, also of the one that is showing. */
  LiveTvPlayer.prototype.setLabel = function (label) {
    this.label = label;
    if (this.video) this.video.setAttribute("aria-label", label);
  };

  /** `url` = HLS playlist or null (pipeline still starting: poster only).
   *  `posterId` = YouTube id for the poster (optional). */
  LiveTvPlayer.prototype.show = function (url, delayMs, posterId) {
    this.delayMs = Number.isFinite(delayMs) ? delayMs : null;
    url = url || null;
    // Different source: never leave the picture or poster of the old one up.
    const same = !posterId || posterId === this.posterId;
    if (this.video && this.url === url && same) return;
    if (this.video && this.url === null && url && same) {
      // The placeholder is already there: attach the stream to the same <video>.
      this.url = url;
      this.start();
      return;
    }
    // New generation during the start: continue the progress instead of starting over.
    const keepLoad = this.load && this.load.phase !== "playing" && posterId && posterId === this.posterId ? this.load : null;
    this.hide();
    this.url = url;
    this.posterId = posterId || null;
    const v = document.createElement("video");
    v.id = this.id;
    v.muted = true;
    v.defaultMuted = true;
    v.autoplay = true;
    v.playsInline = true;
    v.setAttribute("playsinline", "");
    v.setAttribute("aria-label", this.label);
    // First frame: loading indicator to 100 % and hide it, note the time it took.
    v.addEventListener("playing", () => {
      if (this.firstFrameMs == null && this.shownAt) this.firstFrameMs = now() - this.shownAt;
      this.setLoad({ phase: "playing" });
    });
    v.addEventListener("seeking", () => { this.seeking = true; });
    v.addEventListener("seeked", () => { this.seeking = false; });
    // Source swapped (recoverMediaError in the middle of a seek): no more "seeked" then.
    v.addEventListener("emptied", () => { this.seeking = false; });
    this.video = v;
    const box = document.createElement("div");
    box.className = "ltv-box wait";
    box.appendChild(v);
    const id = this.posterId;
    if (id) {
      const img = document.createElement("img");
      img.className = "ltv-poster";
      img.alt = "";
      img.decoding = "async";
      img.onerror = () => { const f = posterFallbackUrl(id); if (f && img.src !== f) img.src = f; else img.remove(); };
      img.src = posterUrl(id);
      box.appendChild(img);
    }
    const ov = document.createElement("div");
    ov.className = "ltv-load";
    ov.setAttribute("role", "status");
    ov.setAttribute("aria-live", "polite");
    const txt = document.createElement("span");
    txt.className = "ltv-load__text";
    const bar = document.createElement("div");
    bar.className = "ltv-load__bar";
    const fill = document.createElement("i");
    bar.appendChild(fill);
    ov.appendChild(txt);
    ov.appendChild(bar);
    box.appendChild(ov);
    this.box = box;
    this.loadEls = { txt, fill };
    this.host.appendChild(box);
    this.host.classList.add("ltv");
    this.load = keepLoad ? Object.assign({}, keepLoad, { error: null }) : null;
    this.setLoad({ phase: url ? "buffering" : "resolving" });
    this.timer = setInterval(() => this.tick(), TICK_MS);
    if (this.url) this.start();
    else preload();
  };

  /** Sets the loading indicator: { phase: resolving|spawning|buffering|playing, cached?,
   *  error?: text }. Has no effect once the picture is playing. */
  LiveTvPlayer.prototype.setLoad = function (o) {
    if (!this.box) return;
    const l = this.load || (this.load = { phase: "resolving", cached: false, error: null, startedAt: now(), progress: 0 });
    if (l.phase === "playing" && o.phase !== "playing") return;   // picture is there: do not go back
    const order = { resolving: 0, spawning: 1, buffering: 2, playing: 3 };
    if (o.phase && (order[o.phase] || 0) >= (order[l.phase] || 0)) l.phase = o.phase;
    if (o.cached != null) l.cached = !!o.cached;
    l.error = o.error || null;
    this.renderLoad();
    const running = l.phase !== "playing" && !l.error;
    if (running && !this.loadTimer) this.loadTimer = setInterval(() => this.renderLoad(), LOAD.TICK_MS);
    if (!running && this.loadTimer) { clearInterval(this.loadTimer); this.loadTimer = null; }
  };

  LiveTvPlayer.prototype.renderLoad = function () {
    const l = this.load, b = this.box, e = this.loadEls;
    if (!l || !b || !e) return;
    l.progress = loadProgress({ phase: l.phase, cached: l.cached, elapsedMs: now() - l.startedAt, prev: l.progress });
    e.fill.style.transform = "scaleX(" + l.progress.toFixed(3) + ")";
    const text = l.error || this.loadText(l.phase) || "";
    if (e.txt.textContent !== text) e.txt.textContent = text;
    b.classList.toggle("err", !!l.error);
    b.classList.toggle("wait", l.phase !== "playing");
  };

  /** Attach the source as soon as hls.js is loaded. */
  LiveTvPlayer.prototype.start = function () {
    const v = this.video;
    this.shownAt = now();
    this.firstFrameMs = null;
    this.setLoad({ phase: "buffering" });
    if (root.Hls) this.attach();
    else {
      loadHls().then(() => { if (this.video === v && this.url && !this.hls) this.attach(); }, () => { if (this.video === v) this.onFatal("load"); });
    }
  };

  /** Attach the stream to the <video> (hls.js is loaded). */
  LiveTvPlayer.prototype.attach = function () {
    const Hls = root.Hls, v = this.video, url = this.url;
    if (Hls && Hls.isSupported()) {
      this.hls = new Hls(hlsConfig());
      this.hls.on(Hls.Events.ERROR, (_e, data) => {
        if (data && data.fatal) this.onFatal(data.type, data);
      });
      this.hls.loadSource(url);
      this.hls.attachMedia(v);
    } else if (v.canPlayType("application/vnd.apple.mpegurl")) {
      v.src = url; // native HLS (Safari): no fine control without playingDate
    }
    const p = v.play();
    if (p && p.catch) p.catch(() => {});
  };

  /** Fatal hls.js error: schedule exactly one restart. */
  LiveTvPlayer.prototype.onFatal = function (type, data) {
    if (this.retry) return;
    const n = this.fails++;
    this.healthyMs = 0;
    // The segment no longer exists (404): resuming would request the same one again, so get a
    // fresh playlist by rebuilding.
    const gone = !!(data && data.response && data.response.code === 404 && /^frag/.test(String(data.details)));
    this.retry = setTimeout(() => { this.retry = null; this.recover(type, n, gone); }, retryDelayMs(n));
  };

  LiveTvPlayer.prototype.recover = function (type, n, gone) {
    const Hls = root.Hls, h = this.hls;
    // startLoad() does not reload a playlist that never arrived: rebuild then.
    const loaded = !!(h && h.levels && h.levels.length) && !gone;
    if (n < RETRY.GENTLE && loaded && type === Hls.ErrorTypes.NETWORK_ERROR) h.startLoad();
    else if (n < RETRY.GENTLE && loaded && type === Hls.ErrorTypes.MEDIA_ERROR) h.recoverMediaError();
    else {
      const u = this.url, id = this.posterId;
      this.hide();
      this.show(u, this.delayMs, id);
      this.fails = n + 1;   // hide() resets it, but the series of failures goes on
    }
  };

  /** Once the picture has run long enough without a break, the next series starts at 0. */
  LiveTvPlayer.prototype.trackHealth = function (v) {
    if (!this.fails) return;
    const runs = !this.retry && !v.paused && v.currentTime !== this.lastTime;
    this.lastTime = v.currentTime;
    this.healthyMs = runs ? this.healthyMs + TICK_MS : 0;
    if (this.healthyMs >= RETRY.HEALTHY_MS) { this.fails = 0; this.healthyMs = 0; }
  };

  LiveTvPlayer.prototype.trackStall = function (v) {
    const still = !this.retry && !document.hidden && v.currentTime === this.stillTime;
    this.stillTime = v.currentTime;
    this.stillMs = still ? this.stillMs + TICK_MS : 0;
    if (this.stillMs >= STALL_MS) { this.stillMs = 0; this.onFatal("stall"); }
  };

  /** Regular video on pause: the picture is frozen. The server then reports a growing delay;
   *  under control the video would jump back every 2 s. */
  LiveTvPlayer.prototype.setPaused = function (on) {
    if (this.paused === on) return;
    this.paused = on;
    this.tick();
  };

  LiveTvPlayer.prototype.tick = function () {
    const v = this.video;
    if (!v || !this.hls) return;
    // Only from the first frame on, otherwise the loading indicator would stay.
    if (this.paused && this.load.phase === "playing") { if (!v.paused) v.pause(); return; }
    this.trackStall(v);
    if (this.seeking) return;
    this.trackHealth(v);
    const pd = this.hls.playingDate;
    const target = this.delayMs == null ? null : targetMs(this.serverNowMs(), this.delayMs);
    let seekable = null;
    if (v.seekable && v.seekable.length) seekable = { start: v.seekable.start(0), end: v.seekable.end(v.seekable.length - 1) };
    const step = syncStep({ playingDateMs: pd ? pd.getTime() : null, targetMs: target, currentTime: v.currentTime, seekable });
    if (step.action === "seek") { try { v.currentTime = step.to; } catch (_e) { /* not seekable yet */ } v.playbackRate = 1; }
    else if (step.action === "rate" && Math.abs(v.playbackRate - step.rate) > 0.001) v.playbackRate = step.rate;
    if (v.paused) { const p = v.play(); if (p && p.catch) p.catch(() => {}); }
    this.last = step;
    if (this.debug) {
      const lv = this.hls.levels && this.hls.currentLevel >= 0 ? this.hls.levels[this.hls.currentLevel] : null;
      this.debug("ltv " + step.action + (step.diffMs != null ? " diff " + step.diffMs.toFixed(0) + "ms" : "") +
        " rate " + v.playbackRate.toFixed(3) + " delay " + (this.delayMs == null ? "–" : this.delayMs + "ms") +
        (lv ? " " + lv.height + "p" : "") +
        (this.firstFrameMs != null ? " first frame after " + this.firstFrameMs.toFixed(0) + "ms" : ""));
    }
  };

  LiveTvPlayer.prototype.hide = function () {
    if (this.timer) { clearInterval(this.timer); this.timer = null; }
    if (this.loadTimer) { clearInterval(this.loadTimer); this.loadTimer = null; }
    if (this.box) { this.box.remove(); this.box = null; }
    this.loadEls = null;
    this.load = null;
    if (this.retry) { clearTimeout(this.retry); this.retry = null; }
    this.fails = 0;
    this.healthyMs = 0;
    this.stillMs = 0;
    this.stillTime = null;
    if (this.hls) { try { this.hls.destroy(); } catch (_e) { /* already gone */ } this.hls = null; }
    if (this.video) { this.video.remove(); this.video = null; }
    this.host.classList.remove("ltv");
    this.url = null;
    this.posterId = null;
    this.seeking = false;
  };

  root.PidashLiveTv = { SYNC, RETRY, LOAD, syncStep, targetMs, retryDelayMs, hlsConfig, posterUrl, loadProgress, preload, LiveTvPlayer };
})(typeof globalThis !== "undefined" ? globalThis : this);
