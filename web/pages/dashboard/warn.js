/* warn.js – the warning banner #warn. */
import { $, setText } from "./dom.js";
import { T, said } from "../../settings/js/i18n.js";
import { localTime, piNow } from "./clock.js";
import { getJson, singleFlight } from "../net.js";

/* The wall only shows what concerns the call to prayer or the clock: an unsynced clock or times
   that cannot be loaded (setWarn), and these messages from the server (/api/v1/problems),
   without instructions. And a missing network, because no phone can open the app then.
   Everything else, and what to do, is in the app. Only the server knows the effect
   of an unsynced clock: if it reports one itself (id "clock"), its text applies. */
const HERE=/^(clock|adhan-file(-fajr)?|adhan-missed|audio-output|snapserver|speaker|settings-recovered|network)$/;
/* The Friday recitation only on Friday; the server stops naming it after its time. */
const here=id=>HERE.test(id)||(id==="adhan-file-friday"&&localTime(piNow()).getUTCDay()===5);
/* From this length on the text no longer fits on one line: small, on two (dashboard.css). */
const LONG=75;
let outage=null, base=null, notice="", problems=[], items=[], turn=0;
export function setWarn(msg,show){ base=show?{text:msg,error:true}:null; draw(); }
/** No contact with the device (`text`, null = back): only this line counts then, all else is old. */
export function setOutage(text){
  outage=text&&{text,error:false};
  if(!text) base=null;   // dates from before the outage; the next request says it again
  draw();
}

/** Something to copy from the wall (`text`, null = over): a large line of its own that stays while the
    others take turns below it. */
export function setNotice(text){ notice=text||""; draw(); }

const shown=()=>items.length>0||(!!notice&&!outage);
function draw(){
  const clock=problems.some(p=>p.id.startsWith("clock"));
  const all=[...(base&&!(clock&&base.text===T.wall.clockWarn)?[base]:[]),...problems];
  items=outage?[outage]:[...all.filter(i=>i.error),...all.filter(i=>!i.error)];   // errors first
  setText($("warn-all"),items.map(i=>"⚠ "+i.text).join("  ·  "));
  setText($("warn-notice"),outage?"":notice);
  $("warn").classList.toggle("show",shown());
  $("warn").classList.toggle("error",items.some(i=>i.error));
  drawOne();
}
/* Large screens show one notice after the other, never taller than the screen margin, so the
   banner never covers the TV picture. */
function drawOne(){
  const i=items[turn%items.length];
  setText($("warn-one"),i?"⚠ "+i.text:"");
  $("warn").classList.toggle("calm",shown()&&!i?.error);
  $("warn").classList.toggle("long",!!i&&i.text.length>LONG);
}
export function rotateWarn(){ if(items.length>1){ turn=(turn+1)%items.length; drawOne(); } }

export const loadWarnings=singleFlight(async ()=>{
  let list;
  try{ list=await getJson("/api/v1/problems",{mustBeOk:true}); }
  catch(e){ if(e.message!=="HTTP 404") return; }   // error or timeout: keep the old state
  problems=(Array.isArray(list)?list:[]).filter(p=>p&&p.text&&here(p.id)).map(p=>({id:p.id,text:said(p,"text"),error:p.level==="error"}));
  draw();
});
