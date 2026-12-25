/* sunrise.js – connects sync.js to the sunrisetv.ch page. Runs only in the window opened by
   PiDash; anywhere else the timer stops after the first response. */
(() => {
  const TICK_MS = 500, GONE_MS = 3000;
  /** PiDash may take this long to answer, and the background to get a new proof. */
  const WAIT_MS = 10000, DENIED_MS = 3000;
  /** A picture that reloads this soon after an input counts as chosen; this soon after our own
      page change it does not. */
  const CHOSEN_MS = 4000, OWN_MS = 7000;
  const video = () => document.querySelector("video");
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  performance.setResourceTimingBufferSize(3000);   // otherwise channels() misses the channel list
  const RELOADED = "pidash-reloaded";
  let muted = null;   // muted by us because the browser blocked sound without a click

  /** Page change inside the app: under a second, without a reload. */
  function route(path) {
    history.pushState(null, "", path);
    dispatchEvent(new PopStateEvent("popstate", { state: null }));
  }
  let going = 0, ownAt = 0, inputAt = 0;
  async function go(path, reload, rev, tries) {
    // Something posing as PiDash on the home network must not send the window to another site.
    if (new URL(path, location.origin).origin !== location.origin) return;
    const mine = ++going;
    ownAt = Date.now();
    if (reload) { sessionStorage.setItem(RELOADED, JSON.stringify({ rev, tries })); location.assign(path); return; }
    // A running video (player or start page preview) would take the new player down with it when
    // it disappears, and going straight from channel to channel does nothing on that page. So
    // go through the TV guide, the page without a video.
    if (video() || globalThis.PidashSync.contentKey(location.pathname)) {
      const t = Date.now();
      route("/" + path.split("/")[1] + "/epg/initial");
      while (video() && Date.now() - t < GONE_MS) await sleep(50);
      await sleep(100);
      if (mine !== going) return;   // switched again in the meantime
    }
    ownAt = Date.now();
    route(path);
  }
  function play(v) {
    v.play().catch(e => {
      if (e.name !== "NotAllowedError") return;
      v.muted = true; muted = v;
      v.play().catch(() => {});
    });
  }

  let frame = null, rev = -1, volume = 100;
  const sync = globalThis.PidashSync.createSync({
    now: () => Date.now(),
    path: () => location.pathname,
    video, go, play,
    reloaded: JSON.parse(sessionStorage.getItem(RELOADED)),
    failed: (rev, yes) => {
      if (frame) frame.failed(yes);
      chrome.runtime.sendMessage({ type: "failed", rev, yes }).catch(() => {});
    },
    async send(change) {
      const r = await chrome.runtime.sendMessage({ type: "sync", change }).catch(() => null);
      if (!r || r.off) return r;
      since ??= Date.now();
      deniedAt = r.denied ? deniedAt ?? Date.now() : null;
      if (!r.state) return null;
      follow(r);
      return r;
    },
  });
  for (const type of ["pointerdown", "pointerup", "keydown"]) {
    addEventListener(type, e => {
      if (!e.isTrusted) return;
      sync.input(); inputAt = Date.now();
      if (muted) { muted.muted = false; muted = null; }
    }, true);
  }
  for (const type of ["seeked", "pause", "play", "loadedmetadata"])
    document.addEventListener(type, e => {
      if (e.target !== video()) return;
      sync.media(type);
      if (type === "loadedmetadata" && key && Date.now() - inputAt < CHOSEN_MS) chosen();
    }, true);

  /* ---- Frame: from the first response on, so only in PiDash's window ---- */
  function follow({ state, server }) {
    if (!frame) { frame = globalThis.PidashFrame.createFrame(server); channels(); }
    if (state.rev !== rev) { if (rev >= 0) frame.back(); rev = state.rev; }
    volume = state.volume;
  }
  let since = null, deniedAt = null;   // first answer (so this window is PiDash's), refused since
  const notice = globalThis.PidashFrame.createNotice(), t = key => chrome.i18n.getMessage(key);
  function trouble() {
    if (since === null) return null;
    if (deniedAt !== null && Date.now() - deniedAt > DENIED_MS) return t("denied");
    if (!frame) return Date.now() - since < WAIT_MS ? t("wait") : t("down");
    const why = frame.trouble();
    return why && (why === "wait" ? t("wait") : t("silent"));
  }
  let key = null;
  /** Someone picked something here, maybe the same channel: then no new state arrives. */
  function chosen() { if (frame && Date.now() - ownAt > OWN_MS) frame.back(); }
  function show() {
    const now = globalThis.PidashSync.contentKey(location.pathname);
    if (now !== key) { key = now; if (key) chosen(); }
    notice.say(trouble());
    if (!frame) return;
    const v = key ? video() : null;
    if (v && Math.abs(v.volume - volume / 100) > 0.005) v.volume = volume / 100;
    frame.update(v && v.readyState >= 2 ? v : null);
  }

  /** Channel list for PiDash: the same public response the page itself loads. It depends on the
      region, so the address is taken from the page. No cookies. */
  async function channels() {
    for (let i = 0; i < 60; i++, await sleep(5000)) {
      const hit = performance.getEntriesByType("resource").find(e => /\/linear-service\/v\d+\/channels\?/.test(e.name));
      if (!hit) continue;
      try {
        const list = await (await fetch(hit.name, { credentials: "omit" })).json();
        const out = list.filter(c => c.locators && c.locators["Orion-DASH"])
          .map(c => ({ id: c.id, name: c.name, number: c.logicalChannelNumber || 0, pre: c.replayPrePadding || 0 }));
        if (out.length && await chrome.runtime.sendMessage({ type: "channels", list: out })) return;
      } catch (_e) { /* try again later */ }
    }
  }

  const tick = async () => { if (!(await sync.tick())) { clearInterval(timer); clearInterval(paint); } };
  const timer = setInterval(tick, TICK_MS), paint = setInterval(show, 200);
  tick();
})();
