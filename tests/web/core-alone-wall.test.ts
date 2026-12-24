// The wall with every plugin off: it starts, shows the time of the place, and asks the server for
// nothing that a plugin would have to answer.
import { ALL_OFF, answered, gone } from "./core.ts";
import { pageHtml } from "./texts.ts";
import { eq, FakeClock, fakeDocument, setGlobals } from "./fakes.ts";

const clock = new FakeClock();
const dom = fakeDocument();
const asked: [string, string][] = [];
const T0 = Date.UTC(2026, 11, 24, 12, 5, 0);
dom.doc.documentElement.dataset.off = ALL_OFF;
/** As in the page: the address of the background video waits in `data-src`. */
const video = dom.get("bgvid") as unknown as { src?: string; dataset: Record<string, string>; paused: boolean; play(): Promise<void>; pause(): void; load(): void };
Object.assign(video, { paused: true, play: () => Promise.resolve(), pause() {}, load() {} });
video.dataset.src = "/media/bg.mp4";
Date.now = () => T0 + clock.now;
setGlobals({
  document: dom.doc,
  window: globalThis,
  location: { search: "", protocol: "http:", hostname: "pi" },
  performance: { now: () => clock.now, timeOrigin: T0 },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  setInterval: clock.setInterval,
  clearInterval: clock.clear,
  matchMedia: () => ({ matches: true, addEventListener() {} }),
  EventSource: class {
    constructor(url: string) {
      asked.push(["GET", url]);
    }
    addEventListener() {}
    close() {}
  },
  fetch: (url: string, init: { method?: string } = {}) => {
    asked.push([init.method ?? "GET", url]);
    const path = url.split("?")[0];
    const body = path === "/api/time" ? { t: T0 + clock.now, timezone: "Asia/Jakarta" } : path.endsWith("/playlists") || path.endsWith("/radio") ? [] : {};
    return Promise.resolve(new Response(JSON.stringify(body)));
  },
});

Deno.test("the routes helper tells a core route from one of a plugin", () => {
  eq([answered("GET", "/api/time?zone=true"), answered("GET", "/api/v1/radio"), answered("GET", "/media/bg.mp4")], [true, true, true]);
  eq([answered("GET", "/api/today"), answered("GET", "/api/weather"), answered("GET", "/api/v1/livetv"), answered("GET", "/api/v1/nothing")], [false, false, false, false]);
  eq([answered("POST", "/api/v1/devices/hub"), answered("DELETE", "/api/v1/devices/desk")], [true, false], "an address that a plugin spells out is the plugin's");
});

Deno.test("wall: the page has no part of a plugin left", () => {
  const html = pageHtml("index.html", "en", ALL_OFF);
  eq([/<!--(plugin|without|\/plugin)/.test(html), html.includes('id="clock"')], [false, true]);
  for (const part of ["p-table", "wx-temp", "appts", "mecca-tv", "livetv"]) eq(html.includes(`id="${part}"`), false, part);
});

Deno.test("wall: starts, shows the time of the place and asks only the core", async () => {
  await import("../../web/pages/dashboard/main.js");
  await clock.advance(3 * 60 * 1000);
  eq((globalThis as unknown as { pidashStarted: boolean }).pidashStarted, true);
  eq(dom.get("clock").textContent, "19:08", "the zone of the place, three minutes later");
  eq(gone(asked), []);
  const paths = new Set(asked.map(([, url]) => url.split("?")[0]));
  for (const path of ["/api/time", "/api/v1/audio/nowplaying", "/api/v1/audio/events"]) eq(paths.has(path), true, path);
});

Deno.test("wall: a device without a background video is asked once a minute whether it has one, never for the file", () => {
  eq(video.src ?? "", "");
  const about = asked.filter(([, url]) => url.includes("video"));
  eq([about.length, new Set(about.map((a) => a.join(" "))).size, about[0]], [4, 1, ["GET", "/api/time?video=true"]]);
  eq(asked.filter(([, url]) => url.startsWith("/media/")), []);
});
