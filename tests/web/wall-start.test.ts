// The wall with every plugin on, started like in the browser: main.js really wires the parts, asks at
// the promised pace and passes on what the server pushes. The parts themselves: the other wall-*
// tests; everything off: core-alone-wall.test.ts.
import { eq } from "./fakes.ts";
import { calls, clock, dom, push, sse, T0, TODAY, told, wallTest, wide } from "./wall.ts";

const SONG = { title: "Song", source: "local" };
const ANSWERS: Record<string, unknown> = {
  "/api/today": TODAY,
  "/api/weather": { ok: true, temp: 3, code: 0 },
  "/api/appointments": [],
  "/api/v1/problems": [],
  "/api/v1/playlists": [],
  "/api/v1/radio": [],
  "/api/v1/audio/nowplaying": SONG,
  "/api/v1/volume": { percent: 40 },
  "/api/audio": { native_audio: false },
};
/** The wall for `ms` with a server that answers everything; returns how often each address was asked. */
async function run(ms: number): Promise<Record<string, number>> {
  const asked: Record<string, number> = {};
  for (let t = 0; t < ms; t += 500) {
    await clock.advance(500);
    for (const c of calls.splice(0)) {
      const path = c.url.split("?")[0];
      asked[path] = (asked[path] ?? 0) + 1;
      await c.reply(path === "/api/time" ? { t: T0 + clock.now, video: false } : ANSWERS[path] ?? {});
    }
  }
  return asked;
}
const NP = "/api/v1/audio/nowplaying", RELOADED = ["/api/today", "/api/weather", "/api/appointments", "/api/v1/problems", "/api/v1/playlists", "/api/time"];

wallTest("wall: starts with all its parts and keeps them going", async (t) => {
  const root = dom.doc.documentElement;
  globalThis.location.search = "?kiosk=1";
  wide.matches = true;
  await clock.advance(10_000); // not on a full minute
  await import("../../web/pages/dashboard/main.js");

  await t.step("sound, Live TV, kiosk mode and all lists", async () => {
    const asked = await run(3000);
    eq([(dom.get("snapaudio") as unknown as { src: string }).src, asked["http://pi:1780/"]], ["http://pi:1780/", 1], "sound through Snapweb");
    push({ source: "livetv:a", livetv: { id: "a", hls_url: "/tv", station: true, title: "Station" } });
    eq([told.players, told.ltv], [2, ["show /tv"]], "a player for Live TV and one for Mecca");
    push(SONG);
    eq(root.classes.has("kiosk"), true);
    eq(RELOADED.filter((path) => !asked[path]), [], "asked for");
    eq((globalThis as unknown as { pidashStarted: boolean }).pidashStarted, true);
  });

  await t.step("polls as a safety net while the server pushes, otherwise every two seconds", async () => {
    const minute = async (ping: boolean) => {
      let n = 0;
      for (let i = 0; i < 6; i++) {
        if (ping) sse().send("ping", 1);
        n += (await run(10_000))[NP] ?? 0;
      }
      return n;
    };
    eq(await minute(true), 2, "with push");
    sse().onerror();
    const without = await minute(false);
    eq(without >= 28, true, without + " in a minute without push");
  });

  await t.step("fetches everything once after an interruption", async () => {
    sse().send("ping", 1);
    const asked = await run(500);
    eq(RELOADED.filter((path) => !asked[path]), []);
  });

  await t.step("new weather and new appointments are fetched at once", async () => {
    await run(1000);
    for (const [event, path] of [["weather", "/api/weather"], ["appointments", "/api/appointments"]]) {
      sse().send(event, 1);
      eq((await run(500))[path], 1, event);
    }
  });

  await t.step("the clock moves within a second of the minute", async () => {
    const shown = () => dom.get("clock").textContent.slice(3);
    await run(60_000 - clock.now % 60_000 - 500);
    const before = shown();
    await run(1500);
    eq(Number(shown()), (Number(before) + 1) % 60);
  });

  await t.step("asks for warnings twice a minute", async () => {
    sse().send("ping", 1);
    await run(500);
    eq((await run(30_000))["/api/v1/problems"], 1);
  });
});
