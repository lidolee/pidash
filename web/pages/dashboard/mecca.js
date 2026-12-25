/* mecca.js – muted live picture from Mecca in the place of Live TV (src/plugins/mecca.rs).

   The server names the address before the call to prayer (show:false), so the player preloads
   invisibly. Only a running picture is shown; without one everything stays as usual, with no
   loading indicator or error text. */
import { $ } from "./dom.js";
import { T } from "../../settings/js/i18n.js";
import { piNow } from "./clock.js";

const CHECK_MS=500;
let host=null, player=null, wanted=false, shown=false;
const visible=()=>wanted&&!!player.load&&player.load.phase==="playing";

/** `changed`: the picture came or went without a message from the server. */
export function initMecca(changed){
  host=document.createElement("div");
  host.id="mecca";
  $("prayers").appendChild(host);
  player=new PidashLiveTv.LiveTvPlayer({ host, serverNowMs:()=>piNow()*1000, id:"mecca-tv", label:T.wall.mecca });
  setInterval(()=>{ if(visible()!==shown) changed(); },CHECK_MS);
}
/** The texts are in another language now. */
export function nameMecca(){ if(player) player.setLabel(T.wall.mecca); }
/** Applies `mecca` from nowplaying; `true` if the picture is visible now. */
export function applyMecca(m){
  if(m) player.show(m.hls_url,null);
  else if(player.video) player.hide();
  wanted=!!(m&&m.show);
  shown=visible();
  host.classList.toggle("on",shown);
  return shown;
}
