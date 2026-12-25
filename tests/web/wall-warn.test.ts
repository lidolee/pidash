// Wall display: the banner, and what is left on the wall without contact to the device.
import { eq } from "./fakes.ts";
import { calls, clock, clockJs, dom, media, open, prayers, push, sse, T, T0, TODAY, told, wallTest, warn } from "./wall.ts";

wallTest("warning banner: only the call to prayer and the clock, without instructions; errors first, 404 means none", async () => {
  const box = () => [dom.get("warn-one").textContent, dom.get("warn").classes.has("show"), dom.get("warn").classes.has("calm")];
  const answer = async (problems: unknown, status = 200) => {
    calls.length = 0;
    warn.loadWarnings();
    await clock.advance(0);
    await open("/api/v1/problems")[0].reply(problems, status);
  };
  const problem = (id: string, level = "error") => ({ id, level, text: "Text " + id + ".", hint: "Copy adhan.mp3." });
  warn.setWarn("", false);
  await answer({ error: {} }, 404);
  eq(box(), ["", false, false], "server without /problems");
  await answer([problem("disk"), problem("backup", "warn"), problem("calendar", "warn"), problem("adhan-file-friday"), problem("db-recovered"), problem("wifi", "warn")]);
  eq(box(), ["", false, false], "only shown in the app");
  eq(calls.map((c) => c.url), ["/api/v1/problems"], "displays too");
  const here = ["clock", "adhan-file", "adhan-file-fajr", "adhan-missed", "audio-output", "snapserver", "speaker", "settings-recovered", "network"];
  await answer(here.map((id) => problem(id)));
  eq(dom.get("warn-all").textContent, here.map((id) => "⚠ Text " + id + ".").join("  ·  "), "everything that affects the call, and what no phone can say");
  const w = problem("speaker", "warn"), e = problem("adhan-file");
  await answer([w]);
  eq(box(), ["⚠ Text speaker.", true, true], "warn: calm");
  await answer([w, e]);
  eq(box(), ["⚠ Text adhan-file.", true, false], "errors first");
  warn.rotateWarn();
  eq(box()[0], "⚠ Text speaker.", "the next one");
  await answer({ error: {} }, 503);
  eq(dom.get("warn").classes.has("show"), true, "dropout: the last state stays");
  // Clock: only the server names the consequences; if it reports the clock itself, only that counts.
  await answer([]);
  warn.setWarn(T.wall.clockWarn, true);
  if (/nothing|played/i.test(box()[0] as string)) throw new Error("claim about the audio: " + box()[0]);
  await answer([problem("clock")]);
  eq(dom.get("warn-all").textContent, "⚠ Text clock.", "not twice");
  warn.setWarn("", false);
  await answer([]);
  eq(box(), ["", false, false], "all good");
});

wallTest("warning banner: the wall display reports the Friday recitation only on Fridays", async () => {
  const at = async (iso: string) => {
    calls.length = 0;
    clockJs.syncClock.fresh(1);
    warn.loadWarnings();
    await clock.advance(0);
    await open("/api/time")[0].reply({ t: Date.parse(iso) });
    // After the event the server no longer lists it (src/problems.rs).
    await open("/api/v1/problems")[0].reply([{ id: "adhan-file-friday", level: "error", text: "No recitation.", hint: null }]);
    return dom.get("warn-one").textContent;
  };
  const zone = clockJs.setZone;
  zone("Europe/Zurich");
  eq(await at("2026-12-24T22:59:00Z"), "", "Thursday 23:59");
  eq(await at("2026-12-24T23:01:00Z"), "⚠ No recitation.", "Friday 00:01 at the configured place");
  eq(await at("2026-12-26T09:00:00Z"), "", "Saturday");
  zone(undefined);
  await at(new Date(T0 + clock.now).toISOString());
  calls.length = 0;
  warn.loadWarnings();
  await clock.advance(0);
  await open("/api/v1/problems")[0].reply([]);
});

wallTest("hours without a network: every poll keeps asking, then the display recovers", async () => {
  calls.length = 0;
  const id = clock.setInterval(prayers.loadToday, 30_000), watch = clock.setInterval(media.watchContact, 2000);
  await clock.advance(3 * 3600_000); // everything hangs until the timeout
  const n = open("/api/today").length;
  if (n < 300) throw new Error("only " + n + " attempts in 3 h");
  eq(dom.get("warn").classes.has("show"), true, "banner during the outage");
  // The network is back: the next poll gets an answer.
  await clock.advance(5000);
  const last = open("/api/today").at(-1)!;
  await last.reply({ ...TODAY, next: { label: "Asr", epoch: 9e9 } });
  if (last.aborted) {
    await clock.advance(25_000);
    await open("/api/today").at(-1)!.reply({ ...TODAY, next: { label: "Asr", epoch: 9e9 } });
  }
  await clock.advance(2000);
  eq(dom.get("warn").classes.has("show"), false, "banner gone again");
  eq(dom.rows.asr.classes.has("active"), true, "new state");
  clock.clear(id);
  clock.clear(watch);
});

wallTest("outage: one calm line with the last contact; music and TV picture end, times stay", async () => {
  const music = () => [dom.get("np-src-name").textContent, dom.get("np").classes.has("idle"), dom.get("vol-val").textContent];
  const banner = () => [dom.get("warn-all").textContent, dom.get("warn").classes.has("error"), dom.get("warn").classes.has("calm")];
  const today = async (n: number, status = 200) => {
    calls.length = 0;
    for (let i = 0; i < n; i++) {
      prayers.loadToday();
      await clock.advance(0);
      const c = open("/api/today").at(-1)!;
      await (status ? c.reply({ ...TODAY, next: { label: "Asr", epoch: 9e9 }, timezone: "Asia/Jakarta" }, status) : c.fail());
    }
  };
  const every = clock.setInterval(media.watchContact, 2000);
  calls.length = 0;
  warn.loadWarnings();
  await clock.advance(0);
  await open("/api/v1/problems")[0].reply([{ id: "clock", level: "error", text: "Old message.", hint: null }]);
  await today(1);
  sse().send("message", { bt_ok: true, bt_percent: 40, bt_muted: false });
  push({ source: "livetv:a", livetv: { id: "a", hls_url: "/tv", station: true, title: "Station" } });
  const at = new Date(clockJs.piNow() * 1000 + 7 * 3600_000).toISOString().slice(11, 16);

  await today(1, 0);
  await clock.advance(15_000);
  eq([banner()[0], music()], ["⚠ Old message.", ["Station", false, "40%"]], "one dropout, such as a restart of the service");
  await today(1, 0);
  await clock.advance(15_000);
  eq(banner(), ["⚠ No contact with PiDash since " + at + ". The call to prayer may not sound.", false, true], "only this line");
  eq(music(), ["–", true, "–"], "no longer playing");
  eq(dom.get("prayers").classes.has("ltv"), false, "prayer times instead of a frozen picture");
  eq(dom.rows.asr.querySelector(".time").textContent, TODAY.times.asr, "times stay");
  await today(3, 0);
  await clock.advance(26 * 3600_000);
  if (!/since \d+ \w+, \d\d:\d\d\. /.test(banner()[0] as string)) throw new Error("without the day: " + banner()[0]);

  // A single answer is enough, then the music comes back too.
  await today(1);
  await clock.advance(2000);
  eq(banner()[0], "⚠ Old message.", "back again");
  await open("/api/v1/audio/nowplaying").at(-1)!.reply({ title: "Song", source: "favorites" });
  await open("/api/v1/volume").at(-1)!.reply({ percent: 30 });
  eq(music(), ["Song", false, "30%"]);

  // Long silence alone (the device was asleep) is not an outage.
  await clock.advance(3600_000);
  eq(banner()[0], "⚠ Old message.", "nobody asked");
  // The device answers, only the times are missing.
  await today(2, 503);
  eq(banner()[0], "⚠ Prayer times could not be refreshed – showing the last known times.  ·  ⚠ Old message.");
  await today(1);
  calls.length = 0;
  warn.loadWarnings();
  await clock.advance(0);
  await open("/api/v1/problems")[0].reply([]);
  clock.clear(every);
});
