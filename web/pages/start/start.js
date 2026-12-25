/* start.js – the setup wizard (/start): leads from the account to "Ready". The server says which
   steps exist and which one is next (src/start.rs); after a reload or on another phone it
   continues there. Every step has its own file, loaded when it is first opened: init() once, enter()
   on every opening. `?again` starts over (from the settings), `?check=sound` shows only the sound
   check. */
import { api } from "../../settings/js/api.js";
import { $ } from "../../settings/js/dom.js";
import { T } from "../../settings/js/i18n.js";
import { openModal } from "../../settings/js/modal.js";
import { STEPS } from "../../settings/js/plugins.js";
import { initBack, record } from "../../settings/js/back.js";
import { fail, flow, LINKS, run, START } from "./flow.js";
import { initLang, saveLanguage } from "../../settings/js/lang.js";

const S = T.start;
initLang(lang => saveLanguage("language", lang));
/** Without the steps of plugins that are off; the page and the server leave them out too. */
const PAGES = Object.fromEntries(Object.entries({
  keys: () => import("./keys.js"), place: () => import("./place.js"), sound: () => import("./sound.js"),
  calendar: () => import("./calendar.js"), screens: () => import("./screens.js"),
  devices: () => import("./devices.js"), ready: () => import("./ready.js"),
}).filter(([id]) => id === "keys" || id === "ready" || STEPS.includes(id)));
const query = new URLSearchParams(location.search);
const only = query.get("check") === "sound";
/** How long a step waits for its data before it appears, so that nothing jumps. */
const ENTER_MS = 1500;

const loaded = {};
/** The file of a step, wired up once. */
async function page(step){
  if (!loaded[step]){
    const m = await PAGES[step]().catch(() => { throw new Error(T.pageFailed); });
    if (!loaded[step]) m.init({ only });
    loaded[step] = m;
  }
  return loaded[step];
}
/** Nothing plays on when the sound step is left. */
const hush = () => loaded.sound && loaded.sound.stop();

let entering = null;   // enter() of the step opened last
let steps = [], current = "", detour = false;   // detour: opened from the overview, returns there afterwards
const apart = step => detour || !steps.includes(step);
const before = step => apart(step) ? "ready" : steps[steps.indexOf(step) - 1];
const after = step => apart(step) ? "ready" : steps[steps.indexOf(step) + 1];

/** Change with a soft transition (settings.css, ::view-transition); at once with reduced motion. */
function swap(paint, back){
  if (!document.startViewTransition || globalThis.matchMedia("(prefers-reduced-motion: reduce)").matches) return paint();
  document.documentElement.dataset.dir = back ? "back" : "next";
  const change = document.startViewTransition(paint);
  change.ready.catch(() => {});   // skipped: the new step is there anyway
  return change.updateCallbackDone;
}
async function show(step, { focus, back } = {}){
  if (!(step in PAGES)){ location.replace(LINKS.home); return; }
  $("err").textContent = "";   // before enter(): what it reports stays
  const m = await page(step);   // however long the file takes: a step appears wired up
  const entered = entering = m.enter();
  await Promise.race([entered, new Promise(done => setTimeout(done, ENTER_MS))]);
  await swap(() => {
    current = step;
    if (step === "ready") detour = false;
    for (const s of Object.keys(PAGES)) $("step-" + s).hidden = s !== step;
    const n = steps.indexOf(step) + 2, of = steps.length + 1;   // step 1 was the account
    $("nav").hidden = only;
    $("back").hidden = !before(step);
    $("close").hidden = step === "ready";
    $("step-now").textContent = apart(step) ? "" : S.step({ n, of });
    $("steps").hidden = apart(step);
    $("steps").innerHTML = Array.from({ length: of }, (_, i) => '<i'+(i < n ? ' class="on"' : "")+'></i>').join("");
    if (!focus) return;
    $("step-" + step).querySelector("h1").focus({ preventScroll: true });
    globalThis.scrollTo(0, 0);
  }, back);
  entered.catch(e => { if (entering === entered) fail(e); });   // failed after the step had appeared
}
/** To a step; the server remembers it. `more`: what else to remember. */
async function go(step, { back, more, push = true } = {}){
  await hush();
  await api.post(START, { step, ...more });
  await show(step, { focus: true, back });
  if (push) record({ step }, location.pathname);
}
flow.next = async more => {
  if (only){ await hush(); location.assign(LINKS.prayer); return; }
  await go(after(current), { more });
};
flow.go = step => { detour = true; return go(step); };
/** Out of the wizard. */
flow.leave = async more => { await hush(); await api.post(START, more); location.assign(LINKS.home); };

for (const b of document.querySelectorAll("[data-next]")) run(b, () => flow.next());
run($("back"), () => go(before(current), { back: true }));
$("close").addEventListener("click", () => openModal({
  title: S.closeTitle, text: S.closeText, okLabel: T.con.close,
  onOk: async () => { try { await flow.leave({ step: current, paused: true }); } catch(e){ return e.message; } return null; },
}));
// The browser's back and forward stay inside the wizard.
initBack(({ state }) => {
  const step = state?.step;
  if (!step || step === current) return false;
  go(step, { push: false, back: steps.indexOf(step) < steps.indexOf(current) }).catch(fail);
  return true;
});

async function begin(){
  let s = await api.get(START);
  if (query.has("again") && s.step === "done") s = await api.post(START + "/again", {});
  else if (s.paused) s = await api.post(START, { step: s.step });   // closed and opened again
  steps = s.steps;
  await show(s.step);
  globalThis.history.replaceState({ step: s.step }, "", location.pathname);
}
if (only) show("sound").catch(fail); else begin().catch(fail);
