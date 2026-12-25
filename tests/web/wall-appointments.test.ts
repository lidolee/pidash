// Wall display: the appointments, from the first answer on. One test, because the first step needs a
// page that has never loaded any.
import { eq } from "./fakes.ts";
import { calls, clock, dom, open, wallTest } from "./wall.ts";
const { loadAppts } = await import("../../web/pages/dashboard/appts.js");

/** As GET /api/appointments answers (tests/snapshots/api_shapes.txt). */
const DENTIST = { day: "2026-12-24", all_day: false, until: null, summary: "Dentist", time_label: "10:00", date_label: "Thu 24 Dec" };
/** Loads the list once; returns the visible rows as [day, title, time]. */
async function rows(body: unknown, status = 200) {
  calls.length = 0;
  loadAppts();
  await clock.advance(0);
  await open("/api/appointments")[0].reply(body, status);
  const all = dom.get("appts-body").children, visible = all.filter((r) => !r.classes.has("a-fill"));
  eq(all.length, 6, "always six rows, so that nothing moves");
  return visible.map(({ children: [name, time] }) => [...name.children.map((e) => e.textContent), ...time ? [time.textContent] : []]);
}
const failed = [["Appointments unavailable"]], dentist = [["Thu 24 Dec", "Dentist", "10:00"]];

wallTest("appointments: a dropout, then every kind of appointment", async () => {
  eq(await rows({}, 503), failed, "never loaded: say so at once");
  eq(await rows([DENTIST]), dentist, "there");
  eq(await rows({}, 503), dentist, "one dropout");
  eq(await rows([DENTIST]), dentist, "the counter starts over");
  eq(await rows({}, 503), dentist, "just one again");
  eq(await rows({}, 503), failed, "second in a row");
  eq(await rows([
    DENTIST,
    { ...DENTIST, day: "2026-12-25", all_day: true, summary: "Trip", time_label: "" },
    { ...DENTIST, day: "2026-12-31", all_day: true, until: "2027-01-02", summary: "Ski", time_label: "" },
    { ...DENTIST, day: "2027-01-03", summary: "Busy", time_label: "09:30" },
  ]), [...dentist, ["Fri 25 Dec", "Trip", "all day"], ["Thu 31 Dec", "Ski", "until 2 Jan"], ["Sun 3 Jan", "Busy", "09:30"]]);
  eq((await rows(Array(9).fill(DENTIST))).length, 6, "at most six");
  eq(await rows([]), [["No upcoming appointments"]]);
});
