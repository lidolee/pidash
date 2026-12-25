// Service worker: only active in a secure context (HTTPS/localhost). Over http:// on the LAN the
// browser does not register it at all, and the dashboard simply runs without an offline copy.
//
// It does exactly one thing: if the server is unreachable while the dashboard (/) is loading, it
// delivers the last complete copy.
//
// No general file cache: as long as the server answers, everything (HTML, CSS, JS, manifest, icons)
// comes from there or from the HTTP cache, so nothing outdated can get in the way after an update.
// The copy is a single cache entry from one pass, and its files have their own addresses
// (/offline/…): old and new files never mix. The page recognizes the copy by `data-offline-copy` and
// reloads as soon as the server answers again (boot guard in index.html).
//
// Fonts and background are not included (HTTP cache, one week); other pages (/home, /settings/…) need
// the server anyway.
const CACHE = "gebet-v5";
const COPY = "/offline/copy.json";
const PAGE = "/";
// Everything index.html loads directly or through imports (test: sw.test.ts).
const FILES = [
  "/livetv.js",
  "/pages/net.js",
  "/settings/js/i18n.js",
  "/settings/js/own-screen.js",
  "/pages/dashboard/appts.js",
  "/pages/dashboard/clock.js",
  "/pages/dashboard/dashboard.css",
  "/pages/dashboard/debug.js",
  "/pages/dashboard/dom.js",
  "/pages/dashboard/main.js",
  "/pages/dashboard/mecca.js",
  "/pages/dashboard/media.js",
  "/pages/dashboard/passcode.js",
  "/pages/dashboard/prayers.js",
  "/pages/dashboard/push.js",
  "/pages/dashboard/snapaudio.js",
  "/pages/dashboard/video.js",
  "/pages/dashboard/warn.js",
  "/pages/dashboard/room.js",
  "/pages/dashboard/weather.js",
];
const TIMEOUT_MS = 25000; // same as web/pages/net.js

self.addEventListener("install", () => self.skipWaiting());

self.addEventListener("activate", (e) => {
  e.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(saveCopy)
  );
  self.clients.claim();
});

self.addEventListener("fetch", (e) => {
  const req = e.request;
  const url = new URL(req.url);
  if (req.method !== "GET" || url.origin !== self.location.origin) return;
  if (url.pathname.startsWith("/offline/")) {
    e.respondWith(fromCopy(url.pathname.slice("/offline".length)));
  } else if (req.mode === "navigate" && url.pathname === PAGE) {
    e.respondWith(
      online(req).then((resp) => {
        if (resp.ok) e.waitUntil(saveCopy());
        return resp;
      }, () => fromCopy(PAGE))
    );
  }
  // Everything else: no respondWith -> the browser loads as without a service worker.
});

// Navigation requests cannot take a `signal` of their own, hence a race.
function online(req) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("timeout")), TIMEOUT_MS);
    fetch(req).then(resolve, reject).finally(() => clearTimeout(timer));
  });
}

// First the page, then its files at the revision it names (/r/<rev>/…, usually already in the HTTP
// cache). Store only a complete copy; if anything is missing (restart or update in the middle), the
// previous copy stays.
async function saveCopy() {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), TIMEOUT_MS);
  try {
    const get = async (path) => {
      const r = await fetch(path, { signal: ctl.signal });
      if (!r.ok || r.redirected) throw new Error(path + ": " + r.status);
      return r.text();
    };
    const html = await get(PAGE);
    const rev = html.match(/"(\/r\/\w+)\/pages\//)?.[1] ?? "";
    const files = {};
    const texts = html.match(/\/settings\/js\/i18n\/\w+\.js/)[0];   // the language of this page
    await Promise.all([...FILES, texts].map(async (path) => { files[path] = await get(rev + path); }));
    files[PAGE] = html
      .replace("<html", "<html data-offline-copy")
      .replace(/(src|href)="(?:\/r\/\w+)?(\/livetv\.js|\/pages\/|\/settings\/js\/)/g, '$1="/offline$2');
    const cache = await caches.open(CACHE);
    await cache.put(COPY, new Response(JSON.stringify(files)));
  } catch (_e) { /* the next page load tries again */ }
  finally { clearTimeout(timer); }
}

async function fromCopy(path) {
  const hit = await caches.match(COPY);
  const body = hit ? (await hit.json())[path] : undefined;
  if (body === undefined) return Response.error(); // as without a service worker
  const type = path.endsWith(".js") ? "text/javascript" : path.endsWith(".css") ? "text/css" : "text/html";
  return new Response(body, { headers: { "content-type": type + "; charset=utf-8" } });
}
