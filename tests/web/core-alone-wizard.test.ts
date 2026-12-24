// The setup wizard with every plugin off: only the steps of the core are left, and none of them
// is one where nothing can be done.
import { ALL_OFF, gone } from "./core.ts";
import { Doc } from "./dom.ts";
import { pageHtml } from "./texts.ts";
import { eq, flush, setGlobals } from "./fakes.ts";

const doc = new Doc();
const asked: [string, string][] = [], went: string[] = [];
const here = { pathname: "/start", host: "pidash.local", origin: "http://pidash.local", hash: "", search: "", replace: (to: string) => went.push(to) };
/** What `src/start.rs` answers on such a device. */
const start = { step: "ready", steps: ["place", "screens", "ready"], paused: false, have: { place: true, sound: true, calendar: false, screens: false, devices: false } };
setGlobals({
  document: doc,
  location: here,
  window: { addEventListener() {}, dispatchEvent: () => true },
  history: { state: null, pushState() {}, replaceState() {} },
  sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
  localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
  addEventListener() {},
  scrollTo() {},
  setTimeout: () => 0,
  clearTimeout() {},
  setInterval: () => 0,
  fetch: (url: string, init: { method?: string } = {}) => {
    asked.push([init.method ?? "GET", url]);
    const path = url.split("?")[0];
    const body = path === "/api/v1/start" ? start : path === "/api/v1/login/clients" ? { clients: [] } : {};
    return Promise.resolve(new Response(JSON.stringify(body)));
  },
});
doc.documentElement.dataset.off = ALL_OFF;
const html = pageHtml("start.html", "en", ALL_OFF);
doc.body.innerHTML = html.slice(html.indexOf("<main"), html.lastIndexOf("</main>") + 7);
const settle = async () => { for (let i = 0; i < 8; i++) await flush(); };

Deno.test("the overview at the end lists the place and the screens, nothing of a plugin and no devices", async () => {
  await import("../../web/pages/start/start.js");
  await settle();
  eq([doc.getElementById("step-ready")!.hidden, went], [false, []]);
  eq(doc.querySelectorAll("#ready-list [data-go]").map((e) => e.dataset.go), ["place", "screens"]);
  eq(gone(asked), []);
});

Deno.test("the step for devices never appears, even when asked for", async () => {
  const { flow } = await import("../../web/pages/start/flow.js");
  await (flow as unknown as { go(step: string): Promise<void> }).go("devices");
  await settle();
  eq([doc.getElementById("step-devices")!.hidden, went], [true, ["/home"]]);
  eq(doc.querySelectorAll("#device-list [data-pick]").length, 0);
});
