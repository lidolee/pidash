/* ready.js – setup wizard, "Ready": the next call to prayer and what is set up. Every row leads to
   its step, to catch up or change it. */
import { api } from "../../settings/js/api.js";
import { $, esc } from "../../settings/js/dom.js";
import { inTime } from "../../settings/js/format.js";
import { T } from "../../settings/js/i18n.js";
import { isOff, STEPS } from "../../settings/js/plugins.js";
import { CHEVRON } from "./devices.js";
import { fail, flow, run, START } from "./flow.js";

const S = T.start.ready;
const times = !isOff("prayer");
const ROWS = STEPS;
const name = id => id === "place" && !times ? S.town : S[id];
const DONE = '<svg class="start__done" viewBox="0 0 24 24" aria-hidden="true"><path d="M21,7L9,19L3.5,13.5L4.91,12.09L9,16.17L19.59,5.59L21,7Z"/></svg>';

function drawNext(d){
  const min = d.next ? Math.max(0, Math.round((d.next.epoch - d.server_epoch) / 60)) : 0;
  const head = '<small>'+esc(S.next)+'</small>';
  $("next").innerHTML = d.next
    ? head+'<strong>'+esc(d.next.time)+'</strong><span>'+esc(d.next.label+" · "+inTime(min))+'</span>'
    : head+'<span>'+esc(S.none)+'</span>';
}
const row = have => id => '<button type="button" class="start__row" data-go="'+id+'"><span class="start__what">'+esc(name(id))+
  '<small>'+esc(have[id] ? S.done : S.later)+'</small></span>'+(have[id] ? DONE : CHEVRON)+'</button>';

export async function enter(){
  try {
    const [day, start] = await Promise.all([times && api.get("/api/today"), api.get(START)]);
    if (times) drawNext(day);
    $("ready-list").innerHTML = ROWS.map(row(start.have)).join("");
  } catch(e){ fail(e); }
}
export function init(){
  $("ready-list").addEventListener("click", e => {
    const b = e.target.closest("[data-go]");
    if (b) flow.go(b.dataset.go).catch(fail);
  });
  run($("finish"), () => flow.leave({ step: "done" }));
}
