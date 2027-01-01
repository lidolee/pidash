// The conversation with PiDash while a tab plays on the speakers: say which video it is, send its
// sound, say when it is over. Knows nothing about Chrome; `fetch` and the sound come from outside,
// so it runs in the tests as it does in the offscreen document.
"use strict";

const TAB_API = "/api/v1/youtube/tab";
const MAX_BODY = 1024 * 1024; // PiDash takes at most 1 MiB per request
const MAX_FAILS = 3;

/**
 * @param {object} o
 * @param {typeof fetch} o.fetch
 * @param {string} o.base "http://<host>"
 * @param {Record<string, string>} o.headers The API key, if there is one.
 * @param {{size: number, take(limit: number): Uint8Array, clear(): void}} o.backlog Sound that waits.
 * @param {number} o.minBytes Sound is sent once this much waits, so a request carries about 200 ms.
 * @param {(reason: "replaced" | "failed") => void} o.onEnd Called once when the relay gives up by itself.
 * @param {() => AbortSignal} [o.timeout] A request that hangs counts as failed.
 */
function createRelay({ fetch, base, headers, backlog, minBytes, onEnd, timeout }) {
  let session = null;
  let over = false;
  let fails = 0;
  let sending = false;
  let placing = false;
  // Every request waits for the one before: PiDash gets the sound in order, and a new session
  // number is known before the next sound goes out.
  let chain = Promise.resolve();
  const inOrder = (fn) => {
    const p = chain.then(fn);
    chain = p.catch(() => {});
    return p;
  };
  const post = (path, type, body) =>
    fetch(base + path, {
      method: "POST",
      headers: { ...headers, "Content-Type": type },
      body,
      cache: "no-store",
      signal: timeout ? timeout() : AbortSignal.timeout(5000),
    });

  function end(reason) {
    if (over) return;
    over = true;
    backlog.clear();
    onEnd(reason);
  }

  async function sendSound() {
    if (over || session === null) return;
    const body = backlog.take(MAX_BODY);
    if (!body.length) return;
    let status = 0;
    try {
      const r = await post(`${TAB_API}/audio?session=${session}`, "application/octet-stream", body);
      status = r.status;
      await r.body?.cancel();
    } catch {
      /* counts as a failure below */
    }
    if (over) return;
    // Somebody chose something else in PiDash, or stopped it there.
    if (status === 409) return end("replaced");
    if (status >= 200 && status < 300) {
      fails = 0;
      return;
    }
    // The sound of a failed request is not sent again: it would play late.
    fails += 1;
    if (fails >= MAX_FAILS) end("failed");
  }

  return {
    get session() { return session; },
    get over() { return over; },
    /**
     * Tells PiDash which video plays. The first call starts the relay, a later one (the tab moved
     * on to another video) continues it under a new session number.
     * @returns {Promise<{ok: true, session: number} | {ok: false, status: number, message: string}>}
     *   `status` 0 means PiDash did not answer.
     */
    announce(id, title) {
      return inOrder(async () => {
        if (over) return { ok: false, status: 0, message: "" };
        let r;
        try {
          r = await post(TAB_API, "application/json", JSON.stringify({ id, title }));
        } catch {
          return { ok: false, status: 0, message: "" };
        }
        const text = await r.text().catch(() => "");
        let json = null;
        try {
          json = JSON.parse(text);
        } catch {
          /* not JSON */
        }
        if (r.ok && json && Number.isInteger(json.session)) {
          session = json.session;
          fails = 0;
          return { ok: true, session };
        }
        const m = json && json.error && (json.error.message || json.error);
        return { ok: false, status: r.status, message: typeof m === "string" ? m : "" };
      });
    },
    /** Call whenever new sound waits. Sends it unless a request is still under way. */
    pump() {
      if (over || sending || session === null || backlog.size < minBytes) return;
      sending = true;
      inOrder(sendSound).finally(() => {
        sending = false;
      });
    },
    /**
     * Tells PiDash where the video is, so screens can show the picture in step with the sound.
     * Goes out in order with the sound, under the session number that counts then. It is only a
     * hint: a request that fails is not tried again and does not count towards giving up.
     * @param {number} pos Seconds into the video.
     * @param {boolean} paused
     */
    place(pos, paused) {
      if (over || placing || session === null || !Number.isFinite(pos) || pos < 0) return chain;
      placing = true;
      return inOrder(async () => {
        if (over || session === null) return;
        let status = 0;
        try {
          const r = await post(`${TAB_API}/position`, "application/json", JSON.stringify({ session, pos, paused: Boolean(paused) }));
          status = r.status;
          await r.body?.cancel();
        } catch {
          /* the next one comes in two seconds */
        }
        if (status === 409) end("replaced");
      }).finally(() => {
        placing = false;
      });
    },
    /**
     * Ends the relay from this side. `onEnd` is not called.
     * @param {boolean} tell Whether PiDash is told. Not needed when it ended the session itself.
     */
    stop(tell) {
      const was = over;
      over = true;
      backlog.clear();
      if (was || !tell || session === null) return chain;
      return inOrder(async () => {
        try {
          const r = await post(`${TAB_API}/stop`, "application/json", "{}");
          await r.body?.cancel();
        } catch {
          /* PiDash ends a silent session by itself after ten seconds */
        }
      });
    },
  };
}

/**
 * What to tell PiDash about the video's position, from what the tab shows right now.
 * @param {null | {pos: number, paused: boolean, ad: boolean}} seen Read from the tab's player;
 *   null when nothing could be read.
 * @param {null | number} last The last position of the video itself that was seen, if any.
 * @returns {null | {pos: number, paused: boolean}} null: say nothing.
 */
function placeFor(seen, last) {
  if (!seen) return null;
  // During an ad the player's clock is the ad's. The screens wait where the video stopped
  // instead of chasing the ad.
  if (seen.ad) return last === null ? null : { pos: last, paused: true };
  if (!Number.isFinite(seen.pos) || seen.pos < 0) return null;
  return { pos: seen.pos, paused: Boolean(seen.paused) };
}

globalThis.PidashRelay = { createRelay, placeFor };
