// Wall display: prayer times, clock and progress, and the measured time of the server.
import { eq, setGlobals } from "./fakes.ts";
import { calls, clock, clockJs, dom, open, prayers, T0, TODAY, wallTest } from "./wall.ts";

wallTest("loadToday: a refresh at prayer time is not lost while a poll is running", async () => {
  calls.length = 0;
  prayers.loadToday();
  await clock.advance(0);
  prayers.loadToday.fresh();
  await open("/api/today")[0].reply(TODAY);
  await clock.advance(0);
  eq(open("/api/today").length, 2, "follow-up run");
  await open("/api/today")[1].reply(TODAY);
});

wallTest("prayer times: without the Pi the next prayer still moves on", async () => {
  const at = (min: number) => { // time of day in `min` minutes, in the test's time zone
    const d = new Date(clockJs.piNow() * 1000 + min * 60_000);
    return String(d.getHours()).padStart(2, "0") + ":" + String(d.getMinutes()).padStart(2, "0");
  };
  calls.length = 0;
  prayers.loadToday();
  await clock.advance(0);
  await open("/api/today")[0].reply({
    times: { fajr: at(-60), sunrise: at(-50), dhuhr: at(-40), asr: at(5), maghrib: at(20), isha: at(30) },
    next: { label: "Asr", epoch: Math.floor(clockJs.piNow() / 60) * 60 + 300 },
    synced: true,
  });
  const active = () => Object.keys(dom.rows).filter((k) => dom.rows[k].classes.has("active"));
  eq(active(), ["asr"], "as the server says");
  await clock.advance(6 * 60_000);
  prayers.tick();
  eq(active(), ["maghrib"], "Asr is over");
  const bar = (k: string) => parseFloat(dom.rows[k].querySelector(".p-prog").style.width);
  eq([bar("asr"), bar("maghrib") > 0], [0, true], "the bar follows");
  await clock.advance(26 * 60_000);
  prayers.tick();
  eq(active(), ["fajr"], "after Isha, tomorrow's Fajr");
});

wallTest("prayer times: Isha after midnight, in summer in the west of a time zone", async () => {
  const show = async (iso: string, epoch: number) => {
    calls.length = 0;
    clockJs.syncClock.fresh(1);
    prayers.loadToday.fresh();
    await clock.advance(0);
    await open("/api/time")[0].reply({ t: Date.parse(iso) });
    await open("/api/today")[0].reply({ times: { fajr: "04:37", sunrise: "06:54", dhuhr: "14:39", asr: "18:44", maghrib: "22:20", isha: "00:20" }, next: { label: "Isha", time: "00:20", epoch }, synced: true, timezone: "Europe/Madrid" });
    prayers.tick();
    const [row] = Object.keys(dom.rows).filter((k) => dom.rows[k].classes.has("active"));
    return [row, Math.round(parseFloat(dom.rows[row].querySelector(".p-prog").style.width))];
  };
  const isha = Date.parse("2027-06-20T22:20:00Z") / 1000;
  eq(await show("2027-06-20T21:20:00Z", isha), ["isha", 50], "23:20, halfway from Maghrib");
  eq(await show("2027-06-20T22:08:00Z", isha), ["isha", 90], "00:08");
  eq(await show("2027-06-20T21:20:00Z", 0), ["isha", 50], "without contact too");
  await show(new Date(T0 + clock.now).toISOString(), 9e9);
});

wallTest("clock, date and bar follow the configured place, not the browser", async () => {
  // At 18:30 UTC it is already the next day in Jakarta; New York changes its clocks on 1 November 2026.
  const show = async (iso: string, timezone: string | undefined, times: Record<string, string>) => {
    calls.length = 0;
    clockJs.syncClock.fresh(1);
    prayers.loadToday.fresh();
    await clock.advance(0);
    await open("/api/time")[0].reply({ t: Date.parse(iso) });
    await open("/api/today")[0].reply({ times: { ...TODAY.times, ...times }, next: { label: "Fajr", epoch: 9e9 }, synced: true, timezone });
    prayers.tick();
    return [dom.get("clock").textContent, dom.get("date").innerHTML.replace(/<[^>]+>/g, " ").trim().replace(/ +/g, " "),
      Math.round(parseFloat(dom.rows.fajr.querySelector(".p-prog").style.width))];
  };
  eq(await show("2026-12-23T18:30:00Z", "Asia/Jakarta", { fajr: "04:30", isha: "19:30" }), ["01:30", "Thursday 24 December 2026", 67]);
  eq(await show("2026-11-01T06:30:00Z", "America/New_York", { fajr: "04:30", isha: "19:30" }), ["01:30", "Sunday 1 November 2026", 67]);
  eq(await show("2026-12-24T12:05:00Z", "Europe/Zurich", { dhuhr: "12:30", asr: "14:30" }), ["13:05", "Thursday 24 December 2026", 29]);
  const local = new Date("2026-12-24T12:05:00Z");
  const hhmm = String(local.getHours()).padStart(2, "0") + ":" + String(local.getMinutes()).padStart(2, "0");
  for (const zone of [undefined, "Mars/Base"]) eq((await show("2026-12-24T12:05:00Z", zone, {}))[0], hhmm, "unknown zone: like the browser");
  // Polar day: no times, but the clock keeps running.
  eq((await show("2026-12-24T12:05:00Z", "Europe/Oslo", { fajr: "--:--", isha: "--:--" }))[0], "13:05");
  await show(new Date(T0 + clock.now).toISOString(), undefined, {});
});

wallTest("prayer times: the row of the next prayer shows the minute its call plays, also across midnight", async () => {
  // Zurich, 24 December 2026: Fajr at 06:30, on the 25th at 06:31 (the server's numbers, pinned in schedule.rs).
  const next = { label: "Fajr", time: "06:31", epoch: Date.parse("2026-12-25T05:31:00Z") / 1000 };
  const show = async (iso: string, fajr: string) => {
    calls.length = 0;
    clockJs.syncClock.fresh(1);
    prayers.loadToday.fresh();
    await clock.advance(0);
    await open("/api/time")[0].reply({ t: Date.parse(iso) });
    await open("/api/today")[0].reply({ times: { ...TODAY.times, fajr }, next, synced: true, timezone: "Europe/Zurich" });
    prayers.tick();
    return ["fajr", "dhuhr", "isha"].map((k) => dom.rows[k].querySelector(".time").textContent).join(" ") +
      " next " + Object.keys(dom.rows).filter((k) => dom.rows[k].classes.has("active"));
  };
  eq(await show("2026-12-24T22:42:00Z", "06:30"), "06:31 12:30 18:20 next fajr", "23:42: tomorrow's Fajr, the rest is today's");
  // The Pi stays silent past the call: the row is the known list again, the next one follows from it.
  await clock.advance(8 * 3600_000);
  prayers.tick();
  eq(["fajr", "dhuhr"].map((k) => dom.rows[k].querySelector(".time").textContent + dom.rows[k].classes.has("active")), ["06:30false", "12:30true"]);
  eq(await show("2026-12-24T23:05:00Z", "06:31"), "06:31 12:30 18:20 next fajr", "00:05: the new day agrees");
});

wallTest("prayer times: the marked row and its time come from one look at the clock", async () => {
  // Half a second before tomorrow's Fajr plays, with yesterday's list still on the wall: by the
  // server the next one is Fajr at 06:31, by the list Fajr (06:30) is over and Dhuhr is next.
  const epoch = Date.parse("2026-12-26T05:31:00Z") / 1000;
  calls.length = 0;
  clockJs.syncClock.fresh(1);
  prayers.loadToday.fresh();
  await clock.advance(0);
  await open("/api/time")[0].reply({ t: epoch * 1000 - 500 });
  const list = { times: { ...TODAY.times, fajr: "06:30" }, next: { label: "Fajr", time: "06:31", epoch }, synced: true, timezone: "Europe/Zurich" };
  await open("/api/today")[0].reply(list);
  const real = globalThis.performance;
  const drawn = () => [dom.rows.fajr.classes.has("active"), dom.rows.fajr.querySelector(".time").textContent, dom.rows.dhuhr.classes.has("active")].join();
  try {
    const seen = new Set<string>();
    // The second begins between two looks at the clock, wherever they are in the drawing.
    for (let at = 1; at <= 12; at++) {
      let looks = 0;
      setGlobals({ performance: { now: () => clock.now + (++looks >= at ? 1000 : 0), timeOrigin: T0 } });
      prayers.tick();
      seen.add(drawn());
      eq(["true,06:31,false", "false,06:30,true"].includes(drawn()), true, `look ${at}: ${drawn()}`);
    }
    eq([...seen].sort(), ["false,06:30,true", "true,06:31,false"], "both sides were drawn");
  } finally {
    setGlobals({ performance: real });
  }
  // The passed call asks for the new list once, not again every second.
  eq(open("/api/today").length, 1);
  await clock.advance(3000);
  eq(open("/api/today").length, 2);
  await open("/api/today")[1].reply(list); // the server is not further yet
  for (let i = 0; i < 5; i++) {
    prayers.tick();
    await clock.advance(1000);
  }
  eq(open("/api/today").length, 2, "one reload per prayer");
});

wallTest("syncClock: the quickest answers count, with half their round trip; small changes are followed gently", async () => {
  const offset = () => Math.round(clockJs.piNow() * 1000 - T0 - clock.now);
  /** Measures against a server that is `ahead` ms ahead and answers after these round trips. The
   *  slow answers lie: the way there and the way back differ. */
  const measure = async (ahead: number, trips: number[]) => {
    calls.length = 0;
    clockJs.syncClock.fresh(trips.length);
    await clock.advance(0);
    for (const [i, rtt] of trips.entries()) {
      await clock.advance(rtt / 2);
      const t = T0 + clock.now + ahead + (rtt > 100 ? 1000 : 0);
      await clock.advance(rtt / 2);
      await open("/api/time")[i].reply({ t });
    }
    return offset();
  };
  eq(await measure(5000, [400, 20, 40]), 5000, "a large difference: at once");
  eq(await measure(5030, [40, 400, 20]), 5009, "30 ms: takes over 30 %");
  eq(await measure(5089, [20, 40, 400]), 5089, "80 ms: at once");
  await measure(0, [20]);
});

wallTest("syncClock: error JSON without t does not turn the clock into NaN", async () => {
  calls.length = 0;
  clockJs.syncClock(1);
  await clock.advance(0);
  await calls[0].reply({ error: { message: "x" } }, 503);
  eq(Number.isFinite(clockJs.piNow()), true, "piNow");
  clockJs.syncClock(1);
  await clock.advance(0);
  await calls[1].reply({ t: T0 + clock.now + 5000 });
  eq(Math.round(clockJs.piNow() * 1000) - T0 - clock.now, 5000, "offset applied");
});

wallTest("progress and clock: changes still arrive", async () => {
  const bar = Object.values(dom.rows).find((r) => r.classes.has("active"))!.querySelector(".p-prog");
  const width = bar.style.width, text = dom.get("clock").textContent;
  await clock.advance(10 * 60_000);
  prayers.tick();
  if (bar.style.width === width) throw new Error("the bar stands still");
  if (dom.get("clock").textContent === text) throw new Error("the clock stands still");
});
