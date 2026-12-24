/* prayers.js – clock and date, prayer times and the progress bar to the next prayer. */
import { $, pad, setText, setWidth } from "./dom.js";
import { T } from "../../settings/js/i18n.js";
import { epochAt, localTime, piNow, setZone } from "./clock.js";
import { getJson, singleFlight } from "../net.js";
import { setWarn } from "./warn.js";

let today=null, fails=0;
let shownDate="";   // last date written

/* ---------- Clock and date ---------- */
function renderClock(){
  const t=localTime(piNow());
  setText($("clock"),pad(t.getUTCHours())+":"+pad(t.getUTCMinutes()));
  const date='<span class="wd">'+T.wall.weekdays[t.getUTCDay()]+'</span><span class="dd">'+T.wall.date({day:t.getUTCDate(),month:T.wall.months[t.getUTCMonth()],year:t.getUTCFullYear()})+'</span>';
  if(date!==shownDate){ $("date").innerHTML=date; shownDate=date; }
}

/* ---------- Prayer times ---------- */
const PRAYERS=["fajr","dhuhr","asr","maghrib","isha"], ROWS=["sunrise",...PRAYERS];
const rowOf=k=>document.querySelector('.p-row[data-k="'+k+'"]');
/* Today's time of `k` as an epoch. */
const epochOf=k=>epochAt(today.times[k]);
/* The server names the next prayer. If that has passed without an answer from the server (Pi
   gone), the next one follows from the known times. */
const fromServer=()=>piNow()<today.next.epoch;
function nextKey(){
  if(!today||!today.next) return "";
  if(fromServer()) return today.next.label.toLowerCase();
  const now=piNow();
  return PRAYERS.find(k=>epochOf(k)>now)||"fajr";
}
function renderPrayers(){
  if(!today)return;
  renderNext();
  setWarn(T.wall.clockWarn,!today.synced);
}
/* tick() calls this every second, and rem stays 0 until `today` is reloaded. So only one delayed
   reload per prayer epoch; the 30 s interval does any further attempts. */
let reloadedForEpoch=null;
function renderCountdown(){
  if(!today||!today.next)return;
  const rem=Math.max(0,Math.round(today.next.epoch-piNow()));
  if(rem===0 && reloadedForEpoch!==today.next.epoch){
    reloadedForEpoch=today.next.epoch;
    setTimeout(loadToday.fresh,2000);      // reload when it is reached (a request still running started before that)
  }
}

/* Progress bar below the next prayer: share of the time elapsed between the previous and the
   next prayer. */
function progressWidth(){
  if(!today||!today.next) return "0%";
  const now=piNow(), cands=PRAYERS.map(epochOf);
  cands.push(epochOf("isha")-86400, epochOf("fajr")+86400);   // cover the change of day
  let start=-Infinity,end=Infinity;
  for(const c of cands){ if(c<=now&&c>start)start=c; if(c>now&&c<end)end=c; }
  if(!isFinite(start)||!isFinite(end)||end<=start) return "0%";
  return (Math.min(1,Math.max(0,(now-start)/(end-start)))*100).toFixed(2)+"%";
}
/* The rows are today's list. The row of the next prayer shows when its call plays: after Isha
   that is tomorrow's Fajr, a minute off today's on many days. */
function renderNext(){
  if(!today) return;
  const next=nextKey(), width=progressWidth(), playsAt=next&&fromServer()&&today.next.time;
  for(const k of ROWS){
    const row=rowOf(k); if(!row) continue;
    setText(row.querySelector(".time"),k===next&&playsAt||today.times[k]);
    row.classList.toggle("active",k===next);
    setWidth(row.querySelector(".p-prog"),k===next?width:"0%");
  }
}

/* ---------- Loading data ---------- */
export const loadToday=singleFlight(async ()=>{
  try{
    today=await getJson("/api/today",{mustBeOk:true});
    fails=0;
    setZone(today.timezone);
    renderPrayers(); renderCountdown();
  }catch(e){
    // The last times stay. A single dropout does not change the display; if the whole device
    // stops answering, media.js says so.
    if(++fails<2&&today) return;
    setWarn(today?T.wall.timesOld:T.wall.timesNone,true);
  }
});

export function tick(){renderClock();renderCountdown();renderNext();}
