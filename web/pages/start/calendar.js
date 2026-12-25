/* calendar.js – setup wizard, "Your calendar". Connecting, list and switches come from
   settings/js/connections.js; this only defines how it looks in the wizard. The way back from
   Google leads here again through `?calendar=…` (src/plugins/calendar/consent.rs). */
import { $, esc } from "../../settings/js/dom.js";
import { T } from "../../settings/js/i18n.js";
import { initConnections, loadConnections } from "../../settings/js/connections.js";
import { setDone } from "./flow.js";

const S = T.start.calendar;
/* Without the sign-in at Google, its button opens the steps for a link, like the others. */
const OTHERS = [["google", "Google"], ["outlook", "Outlook"], ["apple", "Apple"], ["other", T.con.other]];
const FRESH_MS = 4000;
let loaded = null, news = "", how = "";   // news: what just succeeded; how: the steps at Google

const GOOGLE = '<button type="button" class="google" id="con-add-google" data-add="google">'+
  '<img src="/icons/google-g.png" alt="" width="24" height="24"><span>'+esc(S.google)+'</span></button>';
const others = (title, google) => '<div class="wz-others" role="group" aria-label="'+esc(title || S.more)+'">'+(title ? '<h2 class="start__sub">'+esc(title)+'</h2>' : "")+'<div class="wz-others__row">'+
  OTHERS.filter(([id]) => id !== "google" || !google).map(([id, name]) => '<button type="button" class="btn" id="con-add-'+id+'" data-add="'+id+'">'+esc(name)+'</button>').join("")+'</div></div>';
const CHECK = '<svg class="wz-check" viewBox="0 0 52 52" aria-hidden="true"><circle cx="26" cy="26" r="24"/><path d="M15 27l8 8 15-17"/></svg>';
const COMING = '<div class="wz-coming" role="status"><span>'+esc(S.coming)+'</span><i></i><i></i><i></i></div>';

function html({ result, flow, boxes, flowing, google, connections }){
  const any = connections.length > 0;
  $("google-demo").hidden = !google || any || flowing;
  setDone("calendar", any);
  if (flowing) return result + flow;
  if (!any) return result + (google ? GOOGLE + how : "") + flow + others(google ? S.others : T.con.add, google);
  const coming = connections.some(c => !c.last_sync && !c.problem);
  return (news ? '<div class="wz-ok" role="status">'+CHECK+'<span>'+esc(news)+'</span></div>' : "") + result + flow +
    (coming ? COMING : "") + '<h2 class="sr-only">'+esc(T.con.title)+'</h2>' + boxes + '<details class="wz-more"><summary>'+esc(S.more)+'</summary><div class="wz-cal">'+(google ? GOOGLE : "") + others("", google)+'</div></details>';
}

/** Shortly after connecting, check mark and calendars appear one by one (settings.css, .is-fresh). */
function say(text){
  news = text;
  $("profile-connections").classList.add("is-fresh");
}

/** Loads once; a failed attempt is forgotten, so that the next opening tries again. */
export const enter = () => loaded ??= loadConnections().catch(e => { loaded = null; throw e; });
export function init(){
  const box = $("profile-connections");
  loaded = null; news = "";
  how = $("google-steps").innerHTML;
  initConnections(async () => {
    await loadConnections();
    if (!box.querySelector(".wz-coming")) setTimeout(() => box.classList.remove("is-fresh"), FRESH_MS);
  }, { visible: () => !$("step-calendar").hidden, html, say });
  // The way to Google takes a moment: the button says so until the page changes.
  const label = b => b.querySelector("span");
  box.addEventListener("click", e => {
    const b = e.target.closest(".google");
    if (b){ b.setAttribute("aria-busy", "true"); label(b).textContent = S.opening; }
  });
  globalThis.addEventListener("pageshow", () => {
    const b = box.querySelector(".google[aria-busy]");
    if (b){ b.removeAttribute("aria-busy"); label(b).textContent = S.google; }
  });
  $("demo-pause").addEventListener("click", () => {
    const off = $("step-calendar").toggleAttribute("data-paused");
    $("demo-pause").setAttribute("aria-label", off ? S.play : S.pause);
  });
}
