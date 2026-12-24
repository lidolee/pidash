/* start.js – the setup wizard (/start): leads from the account to "Ready". The server says which
   steps exist and which one is next (src/start.rs); after a reload or on another phone it
   continues there. Every step has its own file: init() once, enter() on every opening. `?again`
   starts over (from the settings), `?check=sound` shows only the sound check. */
import { api } from "../../settings/js/api.js";
import { $ } from "../../settings/js/dom.js";
import { T } from "../../settings/js/i18n.js";
import { openModal } from "../../settings/js/modal.js";
import { isOff, STEPS } from "../../settings/js/plugins.js";
import { fail, flow, LINKS, run, START } from "./flow.js";
import { initLang, saveLanguage } from "../../settings/js/lang.js";
import * as calendar from "./calendar.js";
import * as devices from "./devices.js";
import * as keys from "./keys.js";
import * as place from "./place.js";
import * as ready from "./ready.js";
import * as screens from "./screens.js";
import * as sound from "./sound.js";

const S = T.start;
initLang(lang => saveLanguage("language", lang));
/** Without the steps of plugins that are off; the page and the server leave them out too. */
const PAGES = Object.fromEntries(Object.entries({ keys, place, sound, calendar, screens, devices, ready })
  .filter(([id]) => id === "keys" || id === "ready" || STEPS.includes(id)));
const query = new URLSearchParams(location.search);
const only = query.get("check") === "sound";
/** How long a step waits for its data before it appears, so that nothing jumps. */
const ENTER_MS = 1500;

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
  await Promise.race([PAGES[step].enter(), new Promise(done => setTimeout(done, ENTER_MS))]);
  await swap(() => {
    current = step;
    if (step === "ready") detour = false;
    $("err").textContent = "";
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
}
/** To a step; the server remembers it. `more`: what else to remember. */
async function go(step, { back, more, push = true } = {}){
  await sound.stop();
  await api.post(START, { step, ...more });
  await show(step, { focus: true, back });
  if (push) globalThis.history.pushState({ step }, "", location.pathname);
}
flow.next = async more => {
  if (only){ await sound.stop(); location.assign(LINKS.prayer); return; }
  await go(after(current), { more });
};
flow.go = step => { detour = true; return go(step); };
/** Out of the wizard. */
flow.leave = async more => { await sound.stop(); await api.post(START, more); location.assign(LINKS.home); };

for (const p of Object.values(PAGES)) p.init({ only });
for (const b of document.querySelectorAll("[data-next]")) run(b, () => flow.next());
run($("back"), () => go(before(current), { back: true }));
$("close").addEventListener("click", () => openModal({
  title: S.closeTitle, text: S.closeText, okLabel: T.con.close,
  onOk: async () => { try { await flow.leave({ step: current, paused: true }); } catch(e){ return e.message; } return null; },
}));
// The browser's back and forward stay inside the wizard.
globalThis.addEventListener("popstate", e => {
  const step = e.state?.step;
  if (step && step !== current) go(step, { push: false, back: steps.indexOf(step) < steps.indexOf(current) }).catch(fail);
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
