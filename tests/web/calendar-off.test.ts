// Without the calendar plugin: the server leaves its parts out of the pages, and the scripts
// neither ask for calendars nor stumble over what is missing.
import { Doc } from "./dom.ts";
import { pageHtml } from "./texts.ts";
import { eq, flush, setGlobals } from "./fakes.ts";

const doc = new Doc();
const asked: string[] = [], went: string[] = [];
const steps = ["place", "sound", "screens", "devices", "ready"];
const here = { pathname: "/home", host: "pidash.local", origin: "http://pidash.local", hash: "", search: "", replace: (to: string) => went.push(to) };
setGlobals({
  document: doc,
  location: here,
  window: { addEventListener() {}, dispatchEvent: () => true },
  history: { state: null, pushState() {}, replaceState() {} },
  sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
  addEventListener() {},
  scrollTo() {},
  setTimeout: () => 0,
  clearTimeout() {},
  setInterval: () => 0,
  fetch: (url: string) => {
    asked.push(url);
    const path = url.split("?")[0];
    const body = path === "/api/v1/start" ? { step: "ready", steps, paused: false, have: { place: true } }
      : path === "/api/today" ? { server_epoch: 0, next: { label: "Dhuhr", time: "11:55", epoch: 11160 } }
      : path === "/api/v1/login/clients" ? { clients: [{ id: 7, kind: "screen", name: "Wall", last_used: 1797870000 }] }
      : {};
    return Promise.resolve(new Response(JSON.stringify(body)));
  },
});
doc.documentElement.dataset.off = "calendar";

/** The page as the server delivers it (src/pages.rs, `plugin_parts`). */
function load(file: string){
  const html = pageHtml(file, "en", "calendar");
  doc.body.innerHTML = html.slice(html.indexOf("<main"), html.lastIndexOf("</main>") + 7);
}
const settle = async () => { for (let i = 0; i < 8; i++) await flush(); };
const calendars = () => asked.filter((url) => /appointments|connections|outlook/.test(url));
const JS = "../../web/settings/js/";

Deno.test("settings: no row, no page, no card and no request", async () => {
  load("settings/app.html");
  for (const gone of ["#home-events", "#menu-calendars", "#profile-connections"]) eq(doc.querySelector(gone), null, gone);
  await (await import(JS + "home.js")).loadEvents();
  await (await import(JS + "menu-state.js")).loadMenu();
  eq(doc.querySelector("#menu-screens")!.textContent, "Wall", "the other rows are filled");
  const { init, show } = await import(JS + "profile.js");
  init();
  here.pathname = "/settings/screens";
  show("/settings/screens");
  await settle();
  eq(doc.querySelectorAll("#screen-list .trk__title").map((e) => e.textContent), ["Wall"]);
  eq(calendars(), []);
});

Deno.test("setup wizard: the step is missing, also in the overview at the end", async () => {
  load("start.html");
  here.pathname = "/start";
  await import("../../web/pages/start/start.js");
  await settle();
  eq(doc.getElementById("step-calendar"), null);
  eq([doc.getElementById("step-ready")!.hidden, went], [false, []]);
  eq(doc.querySelectorAll("#ready-list [data-go]").map((e) => e.dataset.go), ["place", "sound", "screens", "devices"]);
  eq(calendars(), []);
});
