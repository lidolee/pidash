/* appts.js – the next appointments. */
import { $ } from "./dom.js";
import { T } from "../../settings/js/i18n.js";
import { getJson, singleFlight } from "../net.js";

/* Rebuild the list only when its content changes. */
let shown=null, fails=0;
function changed(key){ if(key===shown) return false; shown=key; return true; }

/* Puts a day (arrives as YYYY-MM-DD) into a text: "Fri 30 Oct" or "until 2 Nov". */
function dayText(text,date){
  const d=new Date(date);
  return text({weekday:T.wall.weekdaysShort[d.getUTCDay()],day:d.getUTCDate(),month:T.wall.monthsShort[d.getUTCMonth()]});
}

/* Appointments from the calendar (fetched by the server), at most 6 rows. Missing slots become
   invisible filler rows, so the layout stays the same. */
export const loadAppts=singleFlight(async ()=>{
  try{
    const list=await getJson("/api/appointments",{mustBeOk:true});
    fails=0;
    const body=$("appts-body"); if(!body) return;
    const n=Math.min(Array.isArray(list)?list.length:0,6);
    if(n===0){ apptsHint(T.wall.noAppointments); return; }   // visible empty state
    if(!changed(T.locale+JSON.stringify(list))) return;
    body.textContent="";
    for(let i=0;i<6;i++){
      const row=document.createElement("div"); row.className="a-row";
      if(i>=n){ row.classList.add("a-fill"); body.appendChild(row); continue; }
      const e=list[i];
      const name=document.createElement("span"); name.className="a-name";
      const rl=document.createElement("span"); rl.className="rl"; rl.textContent=dayText(T.wall.apptDay,e.day);
      const rn=document.createElement("span"); rn.className="rn"; rn.dir="auto"; rn.textContent=e.summary==="Busy"?T.wall.busy:e.summary;
      name.append(rl,rn);
      const t=document.createElement("span"); t.className="a-time tnum"; t.textContent=e.until?dayText(T.wall.until,e.until):e.all_day?T.wall.allDay:e.time_label;
      row.append(name,t); body.appendChild(row);
    }
  }catch(e){
    // On errors, say so instead of showing outdated appointments. A single dropout does not change
    // the display (same as the weather).
    if(++fails>=2||shown===null) apptsHint(T.wall.appointmentsFailed);
  }
});
/* Notice in the first slot of the list (empty or error state); the other slots stay invisible
   filler rows, so the layout keeps its height. */
function apptsHint(text){
  const body=$("appts-body"); if(!body||!changed("hint:"+text)) return;
  body.textContent="";
  for(let i=0;i<6;i++){
    const row=document.createElement("div"); row.className="a-row";
    if(i>0){ row.classList.add("a-fill"); body.appendChild(row); continue; }
    const name=document.createElement("span"); name.className="a-name";
    const rn=document.createElement("span"); rn.className="rn"; rn.textContent=text;
    name.appendChild(rn); row.appendChild(name); body.appendChild(row);
  }
}
