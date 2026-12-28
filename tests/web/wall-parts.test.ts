// Wall display: weather, air quality, sound through Snapweb, and nothing written while idle.
import { eq, setGlobals } from "./fakes.ts";
import { calls, clock, D, dom, FakeSse, media, open, prayers, push, sse, TODAY, told, wallTest } from "./wall.ts";
const appts = await import("../../web/pages/dashboard/appts.js");
const debug = await import("../../web/pages/dashboard/debug.js");
const room = await import("../../web/pages/dashboard/room.js");
const snapaudio = await import("../../web/pages/dashboard/snapaudio.js");
const weather = await import("../../web/pages/dashboard/weather.js");

wallTest("audio: the Snapweb iframe is only loaded once the snapserver answers", async () => {
  const f = dom.get("snapaudio") as unknown as { src?: string };
  f.src = "";
  calls.length = 0;
  snapaudio.startSnapAudio();
  await clock.advance(0);
  await open("/api/audio")[0].reply({ native_audio: false });
  const probe = () => open("http://pi:1780/");
  await probe()[0].fail();
  eq(f.src, "", "no error page in the iframe");
  await clock.advance(10_000);
  await probe()[1].reply("");
  eq(f.src, "http://pi:1780/", "loaded");
  await clock.advance(60_000);
  eq(probe().length, 2, "quiet afterwards");
  f.src = "";
});

wallTest("audio: with a native client the browser stays silent while the device does not answer yet", async () => {
  const f = dom.get("snapaudio") as unknown as { src?: string };
  const asked = () => open("/api/audio"), probes = () => open("http://pi:1780/").length;
  f.src = "";
  calls.length = 0;
  snapaudio.startSnapAudio();
  await clock.advance(0);
  await asked()[0].fail(); // power cut: the server is still starting
  await clock.advance(2000);
  eq([f.src, probes(), asked().length], ["", 0, 2], "no Snapweb, asks again");
  await asked()[1].reply({ error: { message: "starting" } }, 503);
  await clock.advance(2000);
  eq([f.src, probes(), asked().length], ["", 0, 3], "an error is no answer");
  await asked()[2].reply({ native_audio: true });
  await clock.advance(60_000);
  eq([f.src, probes(), asked().length], ["", 0, 3], "the native client plays: silent for good");
});

wallTest("audio: without a native client Snapweb starts once the device has answered", async () => {
  const f = dom.get("snapaudio") as unknown as { src?: string };
  f.src = "";
  calls.length = 0;
  snapaudio.startSnapAudio();
  await clock.advance(0);
  await open("/api/audio")[0].fail();
  await clock.advance(30_000); // the second try gets no answer at all
  eq(open("/api/audio").map((c) => c.aborted), [false, true, false], "given up, asked a third time");
  await open("/api/audio")[2].reply({ native_audio: false });
  await open("http://pi:1780/")[0].reply("");
  eq(f.src, "http://pi:1780/");
  f.src = "";
});

wallTest("audio: the browser on the device itself stays silent, since the device already plays", async () => {
  const f = dom.get("snapaudio") as unknown as { src?: string };
  const loc = (globalThis as unknown as { location: { hostname: string } }).location, host = loc.hostname;
  for (const [name, loads] of [["localhost", 0], ["127.0.0.1", 0], ["[::1]", 0], ["pidash.local", 1]] as const) {
    loc.hostname = name;
    f.src = "";
    calls.length = 0;
    snapaudio.startSnapAudio();
    await clock.advance(0);
    for (const c of open("/api/audio")) await c.reply({ native_audio: false });
    for (const c of open(`http://${name}:1780/`)) await c.reply("");
    eq(f.src, loads ? `http://${name}:1780/` : "", name);
  }
  loc.hostname = host;
  f.src = "";
});

wallTest("weather: one dropout stays invisible, the second one shows –, then it recovers", async () => {
  const shown = () => [dom.get("wx-cond").textContent, dom.get("wx-temp").textContent];
  const last = () => open("/api/weather").at(-1)!;
  calls.length = 0;
  weather.loadWeather();
  await clock.advance(0);
  await last().reply({ ok: true, temp: 3.4, code: 71 });
  eq(shown(), ["Light snow", "3°"], "weather there");

  weather.loadWeather();
  await clock.advance(0);
  await last().fail();
  eq(shown(), ["Light snow", "3°"], "one dropout: the display stays");
  await clock.advance(30_000);
  eq(open("/api/weather").length, 3, "asks again after 30 s");
  await last().reply({ ok: true, temp: 4, code: 0 });
  eq(shown(), ["Clear", "4°"], "recovers without –");

  weather.loadWeather();
  await clock.advance(0);
  await last().reply({ error: { message: "x" } }, 503);
  eq(shown(), ["Clear", "4°"], "the counter started over");
  await clock.advance(30_000);
  await last().reply({ ok: false });
  eq(shown(), ["–", "–"], "second failure in a row");
  await clock.advance(30_000);
  await last().reply({ ok: true, temp: -0.6, code: 3 });
  eq(shown(), ["Cloudy", "-1°"], "next success");
  await clock.advance(120_000);
  eq(open("/api/weather").length, 6, "no extra requests afterwards");

  weather.loadWeather();
  await clock.advance(0);
  await last().reply({ ok: true, temp: null, code: null });
  eq(shown(), ["–", "–"], "missing readings are not 0°");
});

wallTest("idle: the same data writes nothing to the DOM", async () => {
  const answer = async () => {
    calls.length = 0;
    prayers.loadToday();
    media.loadMedia();
    appts.loadAppts();
    await clock.advance(0);
    await open("/api/today")[0].reply(TODAY);
    await open("/api/v1/audio/nowplaying")[0].reply({ title: "Song", source: "local" });
    await open("/api/v1/volume")[0].reply({ percent: 40 });
    await open("/api/appointments")[0].reply([{ day: "2026-12-24", all_day: false, until: null, summary: "Dentist", time_label: "10:00", date_label: "Thu 24 Dec" }]);
  };
  await answer();
  prayers.tick();
  const before = dom.writes();
  await answer();
  for (let i = 0; i < 5; i++) prayers.tick(); // same second, same display
  eq(dom.writes() - before, 0, "writes");
});

wallTest("push: new appointments and new weather are loaded at once", () => {
  told.refreshed.length = 0;
  sse().send("appointments", 1);
  sse().send("weather", 1);
  eq(told.refreshed, ["appointments", "weather"]);
});

wallTest("Sunrise TV: open and close arrive as an ID and null", () => {
  sse().send("sunrise", 1797990000000);
  sse().send("sunrise", null);
  eq(told.sunrise, [1797990000000, null]);
});

wallTest("room climate: shows the push for this wall display, null hides it quietly", () => {
  const seen = () => [dom.get("in").hidden, dom.get("in-now").textContent];
  sse().send("climate", { room: "Office", temp_c: 21.46, humidity: 45.4 });
  eq(seen(), [false, "21.5°\u200245\u00a0%"]);
  sse().send("climate", { room: "R", temp_c: -10, humidity: 100 });
  eq(seen(), [false, "-10.0°\u2002100\u00a0%"]);
  sse().send("climate", { room: "R", temp_c: -0.04, humidity: null });
  eq(seen(), [false, "0.0°"], "temperature only, no -0.0");
  sse().send("climate", { room: "R", temp_c: null, humidity: 50 });
  eq(seen(), [false, "50\u00a0%"], "humidity only");
  sse().send("climate", null);
  eq(dom.get("in").hidden, true);
});

wallTest("room climate: stays without weather, disappears with the server", async () => {
  // Only the weather is missing, the push is alive.
  sse().send("climate", { room: "R", temp_c: 20, humidity: 50 });
  const failTwice = async () => {
    for (let i = 0; i < 2; i++) {
      calls.length = 0;
      weather.loadWeather();
      await clock.advance(0);
      await open("/api/weather")[0].reply({ ok: false });
    }
  };
  await failTwice();
  eq([dom.get("wx-temp").textContent, dom.get("in").hidden], ["–", false]);
  room.watchRoom();
  await clock.advance(60000);
  eq(dom.get("in").hidden, false, "the push is alive");
  sse().onerror();
  await clock.advance(60000);
  eq(dom.get("in").hidden, true, "server gone");
  // Back for a moment between two checks, then gone again: the old value must not stay.
  room.showRoom({ room: "R", temp_c: 20, humidity: 50 });
  await clock.advance(60000);
  eq(dom.get("in").hidden, true, "gone again");
});

wallTest("room climate: the wall display registers itself, /?room= sets the room", async () => {
  eq(FakeSse.all[0].url, "/api/v1/audio/events?wall=1");
  setGlobals({ location: { search: "?room=Living%20room%20%26%20Kitchen" } });
  const other = await import(D + "push.js?with-room");
  other.startPush({});
  eq(sse().url, "/api/v1/audio/events?wall=1&room=Living%20room%20%26%20Kitchen");
});

wallTest("the debug timer only runs with ?debug", () => {
  const n = clock.pending;
  debug.initDebug();
  eq(clock.pending, n, "without ?debug");
  setGlobals({ location: { search: "?debug=1" } });
  debug.initDebug();
  eq(clock.pending, n + 1, "with ?debug");
});
