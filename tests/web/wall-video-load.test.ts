// The background video on narrow and wide screens and after a broken transfer. One test: the device
// is asked only once whether it has a video, and the second part needs the answer.
import { eq } from "./fakes.ts";
import { calls, clock, dom, T0, wallTest, wide } from "./wall.ts";
const video = await import("../../web/pages/dashboard/video.js");

wallTest("background video: only loaded on wide screens, and again after a network error", async () => {
  // deno-lint-ignore no-explicit-any
  const v = dom.get("bgvid") as any;
  Object.assign(v, { src: "", paused: true, plays: 0, pause() { v.paused = true; }, play() { v.plays++; v.paused = false; return Promise.resolve(); } });
  v.dataset.src = "/media/bg.mp4";
  video.initVideo();
  video.syncVideo();
  eq([v.src, v.plays], ["", 0], "narrow");
  eq(calls.filter((c) => c.url.includes("video")).length, 0, "a narrow screen does not even ask");
  wide.matches = true;
  wide.fn(); // window widened beyond 768px
  // The device has such a video; the wall asks before it loads the file.
  await calls.find((c) => c.url === "/api/time?video=true")!.reply({ t: T0, video: true });
  eq([v.src, v.plays], ["/media/bg.mp4", 1], "wide");
  wide.matches = false;
  wide.fn();
  eq(v.paused, true, "narrow again: paused");

  // After a network error it reloads every 30 s until it plays.
  let loads = 0;
  v.load = () => loads++;
  wide.matches = true;
  v.error = { code: 4 };
  video.syncVideo();
  eq(loads, 1, "even if it never played");
  const id = clock.setInterval(video.syncVideo, 2000);
  await clock.advance(3600_000);
  if (loads < 100 || loads > 121) throw new Error(loads + " load attempts in 1 h");
  v.error = null;
  const n = loads;
  await clock.advance(60_000);
  eq(loads, n, "plays again");
  clock.clear(id);
});
