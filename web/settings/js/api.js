/* api.js – one fetch wrapper for all requests: r.ok check with the error text from the
   {"error":{"message":…}} envelope, and superseded GETs are aborted. */
import { T, tell } from "./i18n.js";
import { toast } from "./toast.js";

// Extract the error text from a failed response. The API wraps errors in
// {"error":{"message":"…"}}; if the body is plain text or unreadable, exactly that text is used.
async function readError(r){
  let raw = "";
  try { raw = await r.text(); } catch(_){ return { message: "" }; }
  try { const j = JSON.parse(raw); if (j && j.error && typeof j.error.message === "string") return j.error; } catch(_){ /* not JSON: raw text below */ }
  return { message: raw };
}

const AGAIN = "pd-again";
/** Without a login this leads to the login page; if the login is too old for this step, that page
 *  asks for the password again. Afterwards it returns to this page, where `url` names the section
 *  (confirmedFor). */
export function signInFor(code, url){
  // The login page itself would reload forever.
  if (!["login_required", "reauth_required"].includes(code) || location.pathname === "/login") return;
  if (code === "login_required"){ location.assign("/login?next=" + location.pathname); return; }
  try { sessionStorage.setItem(AGAIN, url); } catch(_){ /* storage blocked: just without the notice */ }
  location.assign("/login?again&next=" + location.pathname);
}
/** Is someone just coming back from there to do something under `base`? Valid once. */
export function confirmedFor(base){
  try {
    if (!(sessionStorage.getItem(AGAIN) || "").startsWith(base)) return false;
    sessionStorage.removeItem(AGAIN);
    toast.show(T.confirmed, "ok");
    return true;
  } catch(_){ return false; }
}

/** Remembers an input while the way leads through the login page; without `value` it returns the
 *  input and forgets it. */
export function draft(key, value){
  try {
    if (value) sessionStorage.setItem(key, JSON.stringify(value));
    else { const d = JSON.parse(sessionStorage.getItem(key)); sessionStorage.removeItem(key); return d; }
  } catch(_){ /* storage blocked: it has to be typed again */ }
  return null;
}

export class ApiError extends Error {
  /** status 0 = network or abort; aborted = dropped on purpose (superseded), not an error. */
  constructor(message, status, aborted, code){
    super(message);
    this.status = status || 0;
    this.aborted = !!aborted;
    this.code = code || "";
  }
}

/* Timeouts. The server answers every request after 20 s at the latest (408, `TimeoutLayer` in
   router.rs), including the slow ones: YouTube search and Live TV link (yt-dlp), display commands
   (MDC up to 12 s), library import, lights. So the limit here only applies when the connection
   itself hangs:
   - ANSWER_MS until the response: 20 s server + 10 s reserve (connecting, uploading).
   - The browser opens at most six connections per host and queues the rest (e.g. "All on" with
     many lights). The waiting time counts towards the fetch, so every QUEUE_SIZE requests
     already running add one server limit (QUEUE_MS).
   - BODY_MS from the response on for reading the body. */
const ANSWER_MS = 30000, QUEUE_MS = 20000, QUEUE_SIZE = 4, BODY_MS = 30000;

/* One wrapper for all requests: throws ApiError on network errors and on !r.ok. An expired timeout
   is a network error (not `aborted`).
   - get/post/put/patch/del: throw (for callers that show the error themselves, e.g. a modal)
   - mutate:       catches, shows a toast and returns {ok, data}
   - getLatest:    only the newest request per key runs; an older one is aborted or its response
                   dropped (aborted), so an outdated poll cannot overwrite fresher UI state.
                   `e.lasting`: failed LASTING times in a row; only then the last state should
                   no longer be shown.
   - failing:      keys whose last request failed; `api.onFailing(key)` reports every change,
                   `recheck` requests them again (true: one works again).
   Responses: JSON, otherwise plain text, otherwise null (empty body). */
const LASTING = 3;
export const api = (() => {
  const inflight = new Map(), misses = new Map();
  async function parse(r){
    let raw = "";
    try { raw = await r.text(); } catch(_){ return null; }
    if (!raw) return null;
    try { return JSON.parse(raw); } catch(_){ return raw; }
  }
  let running = 0, sending = 0;   // all requests; those that change something (not GET)
  async function request(method, url, body, ctl = new AbortController()){
    const init = { method, cache: "no-store", signal: ctl.signal };
    if (body !== undefined){
      const file = body instanceof Blob;   // a file goes out unchanged
      init.headers = { "Content-Type": file ? "text/plain" : "application/json" };
      init.body = file ? body : JSON.stringify(body);
    }
    let timedOut = false, timer = null;
    const limit = ms => {
      clearTimeout(timer);
      timer = setTimeout(() => { timedOut = true; ctl.abort(); }, ms);
    };
    limit(ANSWER_MS + QUEUE_MS * Math.floor(running / QUEUE_SIZE));
    const writes = method !== "GET";
    running++;
    if (writes) sending++;
    try {
      let r;
      try { r = await fetch(url, init); }
      catch(e){
        if (!timedOut && e && e.name === "AbortError") throw new ApiError("aborted", 0, true);
        throw new ApiError(T.errNetwork, 0);
      }
      limit(BODY_MS);
      if (!r.ok){
        const err = await readError(r);
        signInFor(err.code, url);
        throw new ApiError(tell(err) || err.message || ("HTTP " + r.status), r.status, false, err.code);
      }
      const data = await parse(r);
      // parse() swallows read errors (null), but an expired timeout is not an empty response.
      if (timedOut) throw new ApiError(T.errNetwork, 0);
      return data;
    } finally {
      running--;
      if (writes) sending--;
      clearTimeout(timer);
    }
  }
  function clearMiss(key){ if (misses.delete(key)) self.onFailing(key); }
  async function recheck(keys){
    const ok = await Promise.all(keys.map(k => request("GET", misses.get(k).url).then(() => { clearMiss(k); return true; }, () => false)));
    return ok.includes(true);
  }
  async function getLatest(key, url){
    const prev = inflight.get(key);
    if (prev) prev.abort();
    const ctl = new AbortController();
    inflight.set(key, ctl);
    try {
      const data = await request("GET", url, undefined, ctl);
      if (inflight.get(key) !== ctl) throw new ApiError("superseded", 0, true);
      clearMiss(key);
      return data;
    } catch(e){
      if (!e.aborted){
        const n = (misses.get(key)?.n || 0) + 1;
        misses.set(key, { n, url });
        e.lasting = n >= LASTING;
        if (n === 1) self.onFailing(key);
      }
      throw e;
    } finally {
      if (inflight.get(key) === ctl) inflight.delete(key);
    }
  }
  /** Drops the running request of this key (before an optimistic change). */
  function cancel(key){
    const c = inflight.get(key);
    if (c){ c.abort(); inflight.delete(key); }
  }
  let pendingMut = 0;
  async function mutate(what, method, url, body){
    pendingMut++;
    try { return { ok: true, data: await request(method, url, body) }; }
    catch(e){
      const err = (e instanceof ApiError) ? e : new ApiError(String(e), 0);
      toast.show(T.failed({ what, msg: err.message }), "err");
      return { ok: false, error: err };
    } finally { pendingMut--; }
  }
  const self = {
    get: url => request("GET", url),
    post: (url, body) => request("POST", url, body),
    put: (url, body) => request("PUT", url, body),
    patch: (url, body) => request("PATCH", url, body),
    del: url => request("DELETE", url),
    getLatest, cancel, mutate,
    failing: () => [...misses.keys()], recheck, onFailing(){},
    /** Number of running mutate() calls; while it is >0, polls and pushes must not overwrite the
     *  optimistic display with the old server state. */
    pending: () => pendingMut,
    /** Number of running requests that change something, whoever sent them (post, put, patch, del,
     *  mutate): a reload now would cut them off (new-version.js). */
    sending: () => sending,
  };
  return self;
})();
