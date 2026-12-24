/* sunrise.js – the wall as a frame around Sunrise TV (/?sunrise=1, loaded only then).

   The Sunrise page plays the picture itself, in the same window underneath this wall
   (extensions/sunrise-tv/frame.js). This only creates the empty picture area in the place of
   Live TV; the extension learns its position via postMessage and lets the picture show
   through there. */
import { $, setText } from "./dom.js";
import { T } from "../../settings/js/i18n.js";
import { getJson, singleFlight } from "../net.js";
import { showSunrise } from "./media.js";

const HOST="https://www.sunrisetv.ch";

export function startSunrise(){
  const host=$("prayers"), box=document.createElement("div"), text=document.createElement("span");
  box.className="ltv-box sr-box"; box.append(text);
  host.classList.add("ltv"); $("app").classList.add("tv");
  host.prepend(box);
  setText(text,T.wall.srLoading);

  let last="";
  const place=()=>{
    const r=box.getBoundingClientRect();
    const m={ pidash:"frame", x:r.left, y:r.top, w:r.width, h:r.height, radius:parseFloat(window.getComputedStyle(box).borderTopLeftRadius)||0 };
    last=JSON.stringify(m);
    window.parent.postMessage(m,HOST);
  };
  const moved=()=>{ const r=box.getBoundingClientRect(); return !last.includes('"x":'+r.left+',"y":'+r.top+',"w":'+r.width+',"h":'+r.height+','); };
  new window.ResizeObserver(place).observe(box);
  window.addEventListener("resize",place);
  setInterval(()=>{ if(moved()) place(); },1000);   // rows above can move it
  setInterval(place,5000);                          // in case the extension joins later
  place();

  // Only this screen has no picture (not logged in): the extension knows.
  let broken=false;
  window.addEventListener("message",e=>{
    if(e.source!==window.parent||e.origin!==HOST||!e.data||e.data.pidash!=="screen") return;
    broken=!!e.data.failed;
  });

  const load=singleFlight(async()=>{
    let d; try{ d=await getJson("/api/v1/sunrise",{timeoutMs:4000,mustBeOk:true}); }catch(e){ return; }
    const p=d.playing||{};
    const failed=broken||(d.failed&&d.pos===null);
    setText(text,!d.path?T.wall.srChoose:failed?T.wall.srFailed:T.wall.srLoading);
    showSunrise({
      label:(d.paused?T.wall.paused+" \u00b7 ":"")+(p.name||"Sunrise TV"),
      name:p.title||p.name||"–", idle:!d.path||d.paused||failed, volume:d.volume
    });
  });
  load(); setInterval(load,1000);
}
