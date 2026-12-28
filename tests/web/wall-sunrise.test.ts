// The wall as a frame around Sunrise TV (/?sunrise=1): what it tells the extension
// (extensions/sunrise-tv/frame.js), which answers it accepts, and what it says in the picture area.
import { eq, FakeElement, setGlobals } from "./fakes.ts";
import { clock, dom, open, wallTest } from "./wall.ts";

const HOST = "https://www.sunrisetv.ch";
const box = { left: 10, top: 20, width: 800, height: 450 };
const area = Object.assign(new FakeElement(), { getBoundingClientRect: () => box });
const told: [Record<string, unknown>, string][] = [];
const parent = { postMessage: (message: Record<string, unknown>, target: string) => told.push([message, target]) };
let hear: (e: unknown) => void = () => {};
const host = dom.get("prayers") as FakeElement & { prepend(e: FakeElement): void };
host.prepend = (e) => host.append(e);

wallTest("Sunrise TV: reports its picture area, listens only to the page around it, and says what is wrong", async (t) => {
  const create = dom.doc.createElement;
  dom.doc.createElement = ((tag: string) => tag === "div" ? area : new FakeElement()) as typeof create;
  setGlobals({
    parent,
    addEventListener: (type: string, fn: (e: unknown) => void) => type === "message" && (hear = fn),
    getComputedStyle: () => ({ borderTopLeftRadius: "12px" }),
    ResizeObserver: class {
      observe() {}
    },
  });
  const { startSunrise } = await import("../../web/pages/dashboard/sunrise.js");
  startSunrise();
  dom.get("vol-val").textContent = "35%";
  dom.doc.createElement = create;
  const place = { pidash: "frame", x: 10, y: 20, w: 800, h: 450, radius: 12 };
  /** The next request, answered with this state; returns the text in the picture area. */
  const state = async (more: Record<string, unknown>) => {
    await clock.advance(1000);
    await open("/api/v1/sunrise").at(-1)!.reply({ path: "/de/home/x", paused: false, pos: 1, failed: false, volume: 70, playing: { name: "SRF 1", title: "Tagesschau" }, ...more });
    return area.children[0].textContent;
  };

  await t.step("position, only for Sunrise's page", async () => {
    eq(told, [[place, HOST]]);
    told.length = 0;
    await clock.advance(1000);
    eq(told, [], "nothing new");
    box.top = 60;
    await clock.advance(1000);
    eq(told, [[{ ...place, y: 60 }, HOST]], "moved");
  });

  await t.step("texts and media row", async () => {
    eq([dom.get("prayers").classes.has("ltv"), dom.get("app").classes.has("tv")], [true, true]);
    eq(await state({}), "Loading …");
    eq([dom.get("np-title").textContent, dom.get("np-src-name").textContent, dom.get("vol-val").textContent], ["SRF 1", "Tagesschau", "35%"], "the volume is that of the speaker, not of the picture");
    const { loadMedia, watchContact } = await import("../../web/pages/dashboard/media.js");
    loadMedia();
    await clock.advance(0);
    await open("/api/v1/volume").at(-1)!.reply({ percent: 30, muted: false });
    eq(dom.get("vol-val").textContent, "30%", "and follows it while Sunrise TV is open");
    await clock.advance(1000);
    await open("/api/v1/sunrise").at(-1)!.fail();
    await clock.advance(25_000);
    watchContact();
    eq([dom.get("np-src-name").textContent, dom.get("vol-val").textContent], ["Tagesschau", "–"], "no contact: the picture goes on, the level is unknown");
    await state({});
    watchContact();
    eq(await state({ path: null }), "Choose a channel in PiDash");
    eq((await state({ failed: true, pos: null })).startsWith("This channel does not play."), true, "on every screen");
    eq(await state({ failed: true }), "Loading …", "it plays on another screen");
  });

  await t.step("a failure here is only believed from the page around it", async () => {
    const data = { pidash: "screen", failed: true };
    for (const e of [{ source: parent, origin: "https://evil.example", data }, { source: {}, origin: HOST, data }, { source: parent, origin: HOST, data: { failed: true } }]) {
      hear(e);
      eq(await state({}), "Loading …");
    }
    hear({ source: parent, origin: HOST, data });
    eq((await state({})).startsWith("This channel does not play."), true);
    hear({ source: parent, origin: HOST, data: { ...data, failed: false } });
    eq(await state({}), "Loading …", "it plays again");
  });
});
