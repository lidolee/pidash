// A background video that is added while the wall is open: the device is asked again at a slow
// pace, and the file is only loaded once the device says that it has one.
import { eq, FakeClock, fakeDocument, flush, setGlobals } from "./fakes.ts";
import "./texts.ts";

const clock = new FakeClock();
const dom = fakeDocument();
const asked: string[] = [];
let has = false;
const video = dom.get("bgvid") as unknown as { src?: string; dataset: Record<string, string>; paused: boolean; play(): Promise<void>; pause(): void; load(): void };
Object.assign(video, { paused: true, play: () => Promise.resolve(), pause() {}, load() {} });
video.dataset.src = "/media/bg.mp4";
setGlobals({
  document: dom.doc,
  window: globalThis,
  location: { search: "", protocol: "http:", hostname: "pi" },
  performance: { now: () => clock.now, timeOrigin: 0 },
  matchMedia: () => ({ matches: true, addEventListener() {} }),
  fetch: (url: string) => {
    asked.push(url);
    return Promise.resolve(new Response(JSON.stringify({ t: Date.now(), video: has })));
  },
});

Deno.test("a background video added later: asked again every minute, loaded once it is there", async () => {
  const { syncVideo } = await import("../../web/pages/dashboard/video.js");
  /** The wall for `ms`, with its tick every two seconds. */
  const wall = async (ms: number) => {
    for (let t = 0; t < ms; t += 2000) {
      syncVideo();
      for (let i = 0; i < 8; i++) await flush();
      clock.now += 2000;
    }
  };
  await wall(58000);
  eq(asked.length, 1, "not within the first minute");
  await wall(4000);
  eq(asked.length, 2, "after a minute");
  await wall(10 * 60000);
  eq(asked.length, 12, "once a minute");
  has = true;
  await wall(62000);
  eq(video.src, "/media/bg.mp4");
  const before = asked.length;
  await wall(5 * 60000);
  eq(asked.length, before, "no more questions once it is there");
  eq(asked.filter((url) => url !== "/api/time?video=true"), [], "never the file itself");
});
