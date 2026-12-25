// The programme list of Sunrise TV (sunrise.js) asks for a whole local day.
import { Doc, loadApp } from "./dom.ts";
import { eq, FakeClock, flush, setGlobals } from "./fakes.ts";

const clock = new FakeClock();
const doc = new Doc();
const asked: URL[] = [];
const PLAYING = { open: 1, screens: 1, volume: 100, playing: { channel: "SV1", name: "SRF 1" } };
setGlobals({
  document: doc,
  location: { pathname: "/livetv", hash: "" },
  history: { replaceState() {}, pushState() {} },
  addEventListener() {},
  dispatchEvent() {},
  localStorage: { getItem: () => null, setItem() {} },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  setInterval: clock.setInterval,
  clearInterval: clock.clear,
  fetch: (url: string) => {
    asked.push(new URL(url, "http://h"));
    const out = url === "/api/v1/sunrise" ? PLAYING : url === "/api/v1/devices" ? { sunrise: true } : [];
    return Promise.resolve(new Response(JSON.stringify(out)));
  },
});
loadApp(doc, "/livetv");
const JS = "../../web/settings/js/";
const { loadDevices } = await import(JS + "devices-state.js");
const { loadSunrise } = await import(JS + "sunrise-state.js");
const { handleSunriseClick } = await import(JS + "sunrise.js");

Deno.test("the programme list covers the day from midnight to midnight", async () => {
  await loadDevices();
  await loadSunrise();
  handleSunriseClick({ target: { closest: (s: string) => s === "[data-sr-guide]" ? {} : null } });
  await flush();
  const day = asked.find((u) => u.pathname === "/api/v1/sunrise/programme")!.searchParams;
  const [from, to] = ["from", "to"].map((k) => new Date(Number(day.get(k)) * 1000));
  eq([from, to].map((d) => [d.getHours(), d.getMinutes()]), [[0, 0], [0, 0]]);
  from.setDate(from.getDate() + 1);
  eq(from.getTime(), to.getTime(), "the next midnight, not 24 hours later");
});
