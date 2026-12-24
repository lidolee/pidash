// The background video of the wall: a device that has one says so, and only then is the file
// loaded and tied to the clock.
import { eq, fakeDocument, flush, setGlobals } from "./fakes.ts";
import "./texts.ts";

const dom = fakeDocument();
const asked: string[] = [];
let plays = 0;
const video = dom.get("bgvid") as unknown as { src?: string; dataset: Record<string, string>; paused: boolean; play(): Promise<void>; pause(): void; load(): void };
Object.assign(video, { paused: true, play: () => (plays++, Promise.resolve()), pause() {}, load() {} });
video.dataset.src = "/media/bg.mp4";
setGlobals({
  document: dom.doc,
  window: globalThis,
  location: { search: "", protocol: "http:", hostname: "pi" },
  matchMedia: () => ({ matches: true, addEventListener() {} }),
  fetch: (url: string) => {
    asked.push(url);
    return Promise.resolve(new Response(JSON.stringify({ t: Date.now(), video: true })));
  },
});

Deno.test("a device with a background video: asked once, then the file is loaded and played", async () => {
  const { syncVideo } = await import("../../web/pages/dashboard/video.js");
  syncVideo();
  eq([video.src ?? "", plays], ["", 0], "not before the device has answered");
  for (let i = 0; i < 8; i++) await flush();
  eq([video.src, plays], ["/media/bg.mp4", 1]);
  syncVideo();
  syncVideo();
  eq(asked, ["/api/time?video=true"]);
});
