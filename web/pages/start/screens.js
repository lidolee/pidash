/* screens.js – setup wizard, "Your screen": says what to open on the screen, notices when one is
   waiting, and pairs it with its code (settings/js/pair-screen.js). */
import { api } from "../../settings/js/api.js";
import { $, esc } from "../../settings/js/dom.js";
import { T } from "../../settings/js/i18n.js";
import { LI } from "../../settings/js/icons.js";
import { pairScreen, restorePairing } from "../../settings/js/pair-screen.js";
import { every } from "../../settings/js/tick.js";
import { setDone } from "./flow.js";

const S = T.start.screens;
const POLL_MS = 3000;

/** Is a screen waiting right now? The server never names the code, it is only shown there. */
async function look(){
  let n = 0;
  try { n = (await api.getLatest("screens-waiting", "/api/v1/login/screens")).waiting; } catch(_){ return; }
  const row = $("screen-wait"), text = n ? S.found(n) : S.waiting;
  row.classList.toggle("is-found", n > 0);
  if ($("screen-wait-text").textContent !== text) $("screen-wait-text").textContent = text;
}
async function list(){
  const { clients } = await api.get("/api/v1/login/clients");
  const names = clients.filter(c => c.kind === "screen").map(c => c.name);
  $("screens-paired").innerHTML = names.map(n => '<div class="start__row"><span class="list__icon">'+LI.tv+'</span><span class="start__what" dir="auto">'+esc(n)+
    '<small>'+esc(S.paired)+'</small></span></div>').join("");
  $("screens-paired").hidden = !names.length;
  // One is paired already, usually the one on the device itself: this is about another one.
  $("screens-title").textContent = names.length ? S.titleMore : S.title;
  $("screens-lead").hidden = !!names.length;
  $("screens-another").hidden = !names.length;
  // One primary button: first "pair", then "Next".
  $("screen-pair").classList.toggle("btn--primary", !names.length);
  $("screen-pair").textContent = names.length ? S.more : T.prof.pairScreen;
  setDone("screens", names.length > 0);
}

export const enter = () => Promise.all([list(), look()]).then(() => { restorePairing(); });
export function init(){
  // Opened on the device itself: with "localhost" another screen would only find itself.
  $("screen-url").textContent = /^(localhost|127\.|\[::1\])/.test(location.hostname || "") ? "http://pidash.local" : location.origin;
  $("screen-form").addEventListener("submit", e => pairScreen(e, async () => { await list(); await look(); }));
  every(POLL_MS, look, () => !$("step-screens").hidden);
}
