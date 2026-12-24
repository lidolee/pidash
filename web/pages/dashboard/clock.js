/* clock.js – server time in the browser (piNow) for the clock, the background video and Live TV,
   and the time of day at the configured place. */
import { pad } from "./dom.js";
import { T } from "../../settings/js/i18n.js";
import { getJson, singleFlight } from "../net.js";

/* ---------- Precise clock across devices (NTP style) ----------
   serverNow(ms) = Date.now() + clockOffsetMs. The offset is measured by round trips against
   /api/time: several samples, the ones with the shortest round trip count, latency compensated
   symmetrically. */
export let clockOffsetMs=0, clockReady=false, lastRtt=0;
/* A sample above this limit is useless for measuring and counts as a network error. */
const SAMPLE_TIMEOUT_MS=10000;
export const syncClock=singleFlight(async samples=>{
  samples=samples||6; const res=[];
  for(let i=0;i<samples;i++){
    const t0=performance.now();          // monotonic clock for the round trip
    let st; try{ st=(await getJson("/api/time",{timeoutMs:SAMPLE_TIMEOUT_MS})).t; }catch(e){ continue; }
    if(!Number.isFinite(st)) continue;   // error JSON without t: a NaN would stay in the offset forever
    const t1=performance.now(), rtt=t1-t0;
    // Cristian: server time at t1 ≈ st+rtt/2; offset relative to the monotonic wall clock
    res.push({rtt, offset: st + rtt/2 - (performance.timeOrigin + t1)});
  }
  if(!res.length) return;
  res.sort((a,b)=>a.rtt-b.rtt);
  const lo=res.slice(0, Math.max(1, Math.ceil(res.length/2)));   // half with the smallest RTT
  lo.sort((a,b)=>a.offset-b.offset);
  const med=lo[Math.floor(lo.length/2)].offset;                  // median of these offsets
  lastRtt=res[0].rtt;
  if(!clockReady || Math.abs(med-clockOffsetMs)>50) clockOffsetMs=med;   // jump only initially or on a large delta
  else clockOffsetMs = 0.3*med + 0.7*clockOffsetMs;                      // otherwise follow gently (EWMA)
  clockReady=true;
});
export const piNow=()=>(performance.timeOrigin+performance.now()+clockOffsetMs)/1000;  // monotonic, ms precision

/* ---------- Time of day at the configured place ----------
   /api/today names the zone, without prayer times loadZone; until then, or if the browser does
   not know it, its own applies. */
let zone=null, format=null;
export function setZone(name){
  if(format&&name===zone) return;
  const of=timeZone=>new Intl.DateTimeFormat("en-GB",{timeZone,hourCycle:"h23",year:"numeric",month:"numeric",day:"numeric",hour:"numeric",minute:"numeric",second:"numeric"});
  try{ format=of(name); }catch(e){ format=of(undefined); }
  zone=name;
}
setZone(undefined);
export const loadZone=singleFlight(async ()=>{
  try{ setZone((await getJson("/api/time?zone=true",{mustBeOk:true})).timezone); }
  catch(e){ /* the last zone stays */ }
});
/* Offset of local time from UTC (s) at time `sec`. */
function zoneOffset(sec){
  const p={};
  for(const {type,value} of format.formatToParts(sec*1000)) p[type]=+value;
  return Date.UTC(p.year,p.month-1,p.day,p.hour,p.minute,p.second)/1000-Math.floor(sec);
}
/** Local time at `sec`, to be read with the getUTC… methods. */
export const localTime=sec=>new Date((sec+zoneOffset(sec))*1000);
/** "13:05", on another day "23 December, 13:05". */
export function localClock(sec){
  const t=localTime(sec), day=t.getUTCDate(), month=t.getUTCMonth();
  const now=localTime(piNow()), time=pad(t.getUTCHours())+":"+pad(t.getUTCMinutes());
  return day===now.getUTCDate()&&month===now.getUTCMonth()?time:T.wall.dayTime({day,month:T.wall.months[month],time});
}
/** Time (s) at which it is "HH:MM" today at the place; NaN without a time. */
export function epochAt(hhmm){
  const now=piNow(), day=localTime(now), [h,m]=hhmm.split(":");
  const wall=Date.UTC(day.getUTCFullYear(),day.getUTCMonth(),day.getUTCDate(),+h,+m)/1000;
  return Number.isFinite(wall)?wall-zoneOffset(wall-zoneOffset(now)):NaN;   // twice: the clocks may change in between
}
