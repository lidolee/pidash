// web/sw.js: offline copy of the wall display that never serves old files next to new ones.
import { pageHtml } from "./texts.ts";
import { createContext, runInContext } from "node:vm";
import { eq, FakeClock } from "./fakes.ts";

const STATIC = new URL("../../web/", import.meta.url);
const SRC = Deno.readTextFileSync(new URL("sw.js", STATIC));
const INDEX = pageHtml("index.html");

/** Service worker with a switchable server: `net` = answer per path, or null (offline). */
function setup() {
  const on: Record<string, (e: unknown) => void> = {};
  const stores = new Map<string, Map<string, Response>>();
  const clock = new FakeClock();
  const s = {
    net: null as null | ((path: string) => Response | Promise<Response>),
    stores,
    clock,
    /** Fires a fetch event; `undefined` = the service worker stays out of it. */
    async request(path: string, mode = "cors") {
      let answer: Promise<Response> | undefined;
      const waits: Promise<unknown>[] = [];
      on.fetch({
        request: { url: "https://pi" + path, method: "GET", mode, headers: new Headers() },
        respondWith: (p: Promise<Response>) => answer = p,
        waitUntil: (p: Promise<unknown>) => waits.push(p),
      });
      const r = await answer;
      await Promise.all(waits);
      return r;
    },
    async activate() {
      let p: Promise<unknown> = Promise.resolve();
      on.activate({ waitUntil: (x: Promise<unknown>) => p = x });
      await p;
    },
  };
  const open = (n: string) => {
    if (!stores.has(n)) stores.set(n, new Map());
    const m = stores.get(n)!;
    return Promise.resolve({ put: (k: string, r: Response) => Promise.resolve(m.set(k, r)) });
  };
  // deno-lint-ignore no-explicit-any
  const ctx: any = {
    addEventListener: (t: string, fn: (e: unknown) => void) => on[t] = fn,
    location: { origin: "https://pi" },
    clients: { claim() {} },
    skipWaiting() {},
    caches: {
      open,
      keys: () => Promise.resolve([...stores.keys()]),
      delete: (k: string) => Promise.resolve(stores.delete(k)),
      match: (k: unknown) => {
        for (const m of stores.values()) if (typeof k === "string" && m.has(k)) return Promise.resolve(m.get(k)!.clone());
        return Promise.resolve(undefined);
      },
    },
    fetch: (r: string | { url: string }) => {
      const path = typeof r === "string" ? r : new URL(r.url).pathname;
      return s.net ? Promise.resolve(s.net(path)) : Promise.reject(new TypeError("offline"));
    },
    setTimeout: clock.setTimeout,
    clearTimeout: clock.clear,
    URL,
    Response,
    AbortController,
  };
  ctx.self = ctx;
  createContext(ctx);
  runInContext(SRC + "\n;self.FILES=FILES;", ctx);
  // Plus the texts in the language the page arrives in.
  return { ...s, set: (f: typeof s.net) => s.net = f, list: ctx.FILES as string[], files: [...ctx.FILES as string[], "/settings/js/i18n/en.js"] };
}
const release = (v: string) => (path: string) => new Response(path === "/" ? INDEX + `<!--${v}-->` : `${v} ${path}`);

Deno.test("sw: the file list is exactly what the wall display loads", () => {
  const want = ["/livetv.js", "/pages/net.js", "/settings/js/i18n.js", "/settings/js/own-screen.js"];
  // sunrise.js is only needed by the frame around Sunrise TV, which needs the Pi; youtube.js by a
  // video from YouTube, which needs the Pi and the internet.
  for (const f of Deno.readDirSync(new URL("pages/dashboard/", STATIC))) if (!["sunrise.js", "youtube.js"].includes(f.name)) want.push("/pages/dashboard/" + f.name);
  eq([...setup().list].sort(), want.sort(), "FILES");
});

Deno.test("sw: nothing comes from the cache while the server answers", async () => {
  const s = setup();
  s.set(release("v1"));
  await s.activate();
  s.set(release("v2")); // deployment
  eq((await (await s.request("/?kiosk=1", "navigate"))!.text()).includes("v2"), true, "fresh HTML");
  for (const p of [...s.files, "/manifest.webmanifest", "/icons/icon-192.png", "/api/today", "/vendor/hls.light.min.js"]) {
    eq(await s.request(p), undefined, p + " is not touched by the service worker");
  }
  eq(await s.request("/listen", "navigate"), undefined, "other pages neither");
});

Deno.test("sw: offline the complete copy arrives, from a single revision", async () => {
  const s = setup();
  s.set(release("v1"));
  await s.activate();
  // v2 is deployed, but the service fails again in the middle of copying.
  s.set((p) => p === "/pages/dashboard/media.js" ? Promise.reject(new TypeError("gone")) : release("v2")(p));
  await s.request("/", "navigate");
  s.set(null);
  const html = await (await s.request("/?kiosk=1", "navigate"))!.text();
  eq([html.includes("<!--v1-->"), html.includes("<html data-offline-copy")], [true, true], "old, marked copy");
  const refs = [...html.matchAll(/(?:src|href)="(\/[^"]+\.(?:js|css))"/g)].map((m) => m[1]);
  // modulepreload lines name modules that main.js loads anyway, so merge duplicate names
  eq([...new Set(refs)].sort(), s.files.map((f) => "/offline" + f).sort(), "links");
  for (const f of s.files) {
    const r = (await s.request("/offline" + f))!;
    eq(await r.text(), "v1 " + f, "same revision");
    eq(r.headers.get("content-type"), (f.endsWith(".css") ? "text/css" : "text/javascript") + "; charset=utf-8", f);
  }
});

Deno.test("sw: files come from the revision the page names; if it is missing, the old copy stays", async () => {
  const s = setup(), seen: string[] = [];
  const server = (rev: string) => (path: string) => {
    seen.push(path);
    if (path === "/") return new Response(INDEX.replace(/"(\/livetv\.js|\/pages\/|\/settings\/js\/)/g, `"/r/${rev}$1`));
    return path.startsWith("/r/a1/") ? new Response(path) : new Response("", { status: 404 });
  };
  s.set(server("a1"));
  await s.activate();
  eq(seen.toSorted(), ["/", ...s.files.map((f) => "/r/a1" + f)].sort(), "only addresses with a revision");
  s.set(server("b2")); // update between the page and its files
  await s.request("/", "navigate");
  s.set(null);
  const html = await (await s.request("/", "navigate"))!.text();
  eq([html.includes("data-offline-copy"), html.includes('"/r/')], [true, false], "the copy only links to itself");
  eq(await (await s.request("/offline/pages/net.js"))!.text(), "/r/a1/pages/net.js", "one revision");
});

Deno.test("sw: a complete load renews the copy; old caches disappear", async () => {
  const s = setup();
  s.stores.set("gebet-v4", new Map([["/", new Response("old")]]));
  s.set(release("v1"));
  await s.activate();
  eq([...s.stores.keys()], ["gebet-v5"], "only the new cache");
  s.set(release("v2"));
  await s.request("/", "navigate");
  s.set(null);
  eq(await (await s.request("/offline/pages/net.js"))!.text(), "v2 /pages/net.js", "new revision");
});

Deno.test("sw: hanging server -> the copy after the timeout; a network error without a copy", async () => {
  const s = setup();
  s.set(release("v1"));
  await s.activate();
  s.set(() => new Promise(() => {}));
  const p = s.request("/", "navigate");
  await s.clock.advance(25_000);
  eq((await (await p)!.text()).includes("<!--v1-->"), true, "copy");
  const empty = setup();
  eq((await empty.request("/", "navigate"))!.type, "error", "as without a service worker");
});
