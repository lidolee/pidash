// The code for a new password on the wall: only on the device's own screen, in the banner, and gone
// again by itself.
import "./texts.ts"; // loads the English texts
import { eq, FakeClock, fakeDocument, setGlobals } from "./fakes.ts";

const clock = new FakeClock();
const dom = fakeDocument();
const asked: string[] = [], went: string[] = [];
let reply: () => Response = () => new Response("{}");
const location = { search: "", hostname: "pidash.lan", replace: (u: string) => went.push(u) };
setGlobals({
  document: dom.doc,
  window: globalThis,
  location,
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  setInterval: clock.setInterval,
  clearInterval: clock.clear,
  fetch: (url: string) => {
    asked.push(url);
    return Promise.resolve().then(reply);
  },
});
const { watchPasscode } = await import("../../web/pages/dashboard/passcode.js");
const { rotateWarn, setOutage, setWarn } = await import("../../web/pages/dashboard/warn.js");
const banner = () => [dom.get("warn").classes.has("show"), dom.get("warn-notice").textContent, dom.get("warn-one").textContent];
const code = (c: string | null) => reply = () => new Response(JSON.stringify({ code: c }));

Deno.test("another wall never asks for the code", async () => {
  watchPasscode();
  await clock.advance(60000);
  eq([asked, banner()[0]], [[], false]);
});

Deno.test("the device's own screen shows the code while it counts, next to other notices", async () => {
  location.hostname = "localhost";
  code(null);
  watchPasscode();
  await clock.advance(0);
  eq([asked, banner()[0]], [["/api/v1/login/forgot"], false]);
  code("01234567");
  await clock.advance(5000);
  const line = "Code for a new password: 0123 4567";
  eq([banner(), dom.get("warn").classes.has("calm")], [[true, line, ""], true]);
  setWarn("No times", true);
  for (let i = 0; i < 3; i++) {
    eq([banner(), dom.get("warn").classes.has("calm")], [[true, line, "⚠ No times"], false], "both stay");
    rotateWarn();
  }
  eq(dom.get("warn-all").textContent, "⚠ No times", "a screen reader does not say the code twice");
  reply = () => { throw new TypeError("Failed to fetch"); };
  await clock.advance(5000);
  eq(banner()[1], line, "briefly gone: the code stays");
  setOutage("No contact");
  eq(banner(), [true, "", "⚠ No contact"], "nobody knows whether it still counts");
  setOutage(null);
  eq(banner(), [true, line, ""]);
  code(null);
  await clock.advance(5000);
  eq(banner(), [false, "", ""]);
});

Deno.test("a refusal does not lead the wall to the login page", async () => {
  reply = () => new Response("{}", { status: 401 });
  await clock.advance(5000);
  eq([went, banner()[0]], [[], false]);
});
