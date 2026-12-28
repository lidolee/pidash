// Settings → Features: the switches of the plugins, and the restart of the service in between.
import { Doc, loadApp } from "./dom.ts";
import { eq, FakeClock, flush, setGlobals } from "./fakes.ts";
import { catalogue } from "./texts.ts";

const doc = new Doc(), clock = new FakeClock();
const store: Record<string, string> = {};
let reloads = 0, sent: [string, unknown][] = [];
type Plugin = { id: string; on: boolean; needs: string | null; missing: boolean };
const plugin = (id: string, x: Partial<Plugin> = {}): Plugin => ({ id, on: true, needs: null, missing: false, ...x });

/** The service: `down` = nobody answers. */
let plugins: Plugin[] = [], restarting = false, down = false, refuse = "";
Date.now = () => clock.now;
setGlobals({
  document: doc,
  location: { pathname: "/settings/features", hash: "", reload: () => reloads++ },
  addEventListener() {},
  sessionStorage: { getItem: (k: string) => store[k] ?? null, setItem: (k: string, v: string) => store[k] = v, removeItem: (k: string) => delete store[k] },
  localStorage: { getItem: () => null, setItem() {} },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  fetch: (url: string, init: { method: string; body?: string }) => {
    if (down) return Promise.reject(new TypeError("offline"));
    const json = (v: unknown, status = 200) => Promise.resolve(new Response(JSON.stringify(v), { status }));
    if (url === "/api/v1/devices") return json({ ikea: true, hue: false, sunrise: true });
    if (init.method === "GET") return json({ plugins, restarting });
    const id = url.split("/").at(-1)!, { on } = JSON.parse(init.body!);
    sent.push([id, on]);
    if (refuse) return json({ error: { code: "conflict", message: refuse } }, 409);
    plugins = plugins.map((p) => p.id === id ? { ...p, on } : p);
    restarting = true;
    return json({ restarting });
  },
});
const JS = "../../web/settings/js/";
const page = await import(JS + "features.js");

const $ = (s: string) => doc.querySelector(s)!;
const names = () => doc.querySelectorAll("#features .trk__title").map((e) => e.textContent);
const line = (id: string) => $(`#feature-${id}-line`).textContent;
const count = () => $("#features-count").textContent;
const flip = async (id: string, on: boolean) => {
  const el = $("#feature-" + id);
  el.checked = on;
  el.fire("change");
  await flush();
};
const back = () => (down = restarting = false);

async function open(list: Plugin[]) {
  back();
  [plugins, sent, refuse, reloads] = [list, [], "", 0];
  loadApp(doc, "/settings/features");
  page.init();
  await page.show();
  await flush();
}

Deno.test("features: the order of the page, only what the server lists, nothing unknown", async () => {
  await open([plugin("weather"), plugin("from-later"), plugin("prayer", { on: false })]);
  eq(names(), ["Prayer Times", "Weather"]);
  eq([count(), $("#feature-weather").checked, $("#feature-prayer").checked], ["1 of 2 on", true, false]);
});

Deno.test("features: every switch has a name and a description", async () => {
  const ids = Object.keys((catalogue("en").features as { list: object }).list);
  eq(ids, ["prayer", "snapcast", "youtube", "livetv", "mecca", "sunrise", "ikea", "hue", "weather", "calendar", "displays", "desk"]);
  await open(ids.toReversed().map((id) => plugin(id)));
  eq(doc.querySelectorAll("#features input").map((i) => i.dataset.feature), ids, "an icon for each");
  for (const i of doc.querySelectorAll("#features input")) {
    eq(i.getAttribute("role"), "switch");
    for (const a of ["aria-labelledby", "aria-describedby"]) eq($("#" + i.getAttribute(a)).textContent !== "", true, a);
  }
});

Deno.test("features: why something is off, and what is not set up", async () => {
  await open([plugin("mecca", { needs: "prayer" }), plugin("snapcast", { missing: true }), plugin("ikea"), plugin("hue"), plugin("sunrise", { on: false })]);
  eq(line("mecca"), "Turn on “Prayer Times” first");
  eq(line("snapcast"), "Not installed on this device");
  eq([line("ikea"), line("hue")], ["Lamps, sensors, air quality", "Not set up yet"]);
  eq(line("sunrise"), "Swiss TV with your subscription", "off: nobody knows whether it is set up");
  eq(["mecca", "snapcast", "ikea"].map((id) => [$("#feature-" + id).checked, $("#feature-" + id).disabled]), [[false, true], [false, true], [true, false]]);
  eq(count(), "2 of 5 on");
});

Deno.test("features: switch, wait for the restart, reload", async () => {
  await open([plugin("weather"), plugin("ikea")]);
  $("#feature-weather").focus();
  $("#scroll").scrollTop = 300;
  await flip("weather", false);
  eq([sent, count(), $("#msg").textContent], [[["weather", false]], "1 of 2 on", "PiDash is restarting …"]);
  down = true;
  await clock.advance(5000);
  eq([reloads, $("#msg").textContent], [0, "PiDash is restarting …"], "nobody answers: quiet");
  await clock.advance(90000);
  eq([reloads, $("#msg").textContent.includes("longer than usual")], [0, true]);
  back();
  await clock.advance(1000);
  eq([reloads, $("#msg").textContent], [1, ""]);
  loadApp(doc, "/settings/features");
  await page.show();
  eq([doc.activeElement?.id, $("#scroll").scrollTop], ["feature-weather", 300], "back at the same switch");
});

Deno.test("features: a switch that got lost in the restart is sent again", async () => {
  await open([plugin("weather"), plugin("ikea")]);
  await flip("weather", false);
  down = true;
  await flip("ikea", false);
  await clock.advance(3000);
  eq([sent.length, count(), $("#feature-ikea").checked], [1, "0 of 2 on", false], "stays as chosen");
  back();
  await clock.advance(1000);
  eq([sent.at(-1), reloads], [["ikea", false], 0], "another restart follows");
  back();
  await clock.advance(1000);
  eq([sent.length, reloads], [2, 1]);
});

Deno.test("features: refused: the switch goes back and the reason stays", async () => {
  await open([plugin("weather")]);
  refuse = "Too close to a prayer";
  await flip("weather", false);
  await clock.advance(5000);
  eq([$("#feature-weather").checked, $("#msg").textContent, $("#msg").className, reloads], [true, "Too close to a prayer", "err", 0]);
});

Deno.test("features: switched back in time or gone elsewhere: no reload", async () => {
  await open([plugin("weather")]);
  await flip("weather", false);
  await flip("weather", true);
  await clock.advance(1000);
  back();
  await clock.advance(1000);
  eq([plugins[0].on, reloads, $("#msg").textContent], [true, 0, ""]);

  await flip("weather", false);
  (globalThis as unknown as { showPage(p: string): void }).showPage("/settings/prayer");
  back();
  await clock.advance(1000);
  eq(reloads, 0, "someone may be typing there");
});

Deno.test("features: not loaded: reason and a retry button", async () => {
  await open([plugin("weather")]);
  down = true;
  await page.show();
  eq(doc.querySelectorAll("#features [data-retry]").length, 1);
});

Deno.test("features: a switch not sent yet holds the reload after an update, also from another page", async () => {
  const { initNewVersion, reloadWhenFree } = await import(JS + "new-version.js");
  await open([plugin("weather")]);
  initNewVersion(() => {});
  down = true;
  await flip("weather", false);
  (globalThis as unknown as { showPage(p: string): void }).showPage("/settings/prayer");
  reloadWhenFree(); // as after an update
  await clock.advance(5000);
  eq([sent.length, reloads], [0, 0], "still to send");
  back();
  await clock.advance(1000);
  eq([sent, reloads], [[["weather", false]], 0], "sent, the service restarts");
  back();
  await clock.advance(2000);
  eq(reloads, 1, "switched: the page from before is reloaded");
});
