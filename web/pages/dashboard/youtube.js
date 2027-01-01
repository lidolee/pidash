/* youtube.js – a video from YouTube in the place of Live TV, in YouTube's own embedded player
   (loaded only when a video opens).

   This display plays picture and sound itself, straight from YouTube. PiDash only says which
   video, whether it is paused and where it is (src/plugins/youtube/watch.rs); every display
   follows that, so they stay together. Nothing of YouTube is loaded while no video is open.

   A video can also be the picture to a sound that PiDash plays on its speakers (`silent`, the
   sound of a tab of the browser, src/plugins/youtube/tab.rs): then this display stays silent. */
import { $, setText } from "./dom.js";
import { T } from "../../settings/js/i18n.js";
import { getJson, singleFlight } from "../net.js";
import { showYoutube } from "./media.js";

const API="https://www.youtube.com/iframe_api";
const WATCH="/api/v1/youtube/watch";
/* Further apart than this, the display jumps to where the others are; above NUDGE_S it plays a
   little faster or slower until it is there. A jump costs a moment of loading, so it is the rare case. */
const DRIFT_S=1.5, NUDGE_S=0.3;
/* A display that may not start sound by itself (no kiosk, never tapped) stays "unstarted": after
   this long it plays without sound, until somebody taps it. */
const SILENT_MS=4000;
const PLAYING=1, PAUSED=2, ENDED=0;
/* Names this display to the device while it plays along. No crypto.randomUUID: over http in the
   home network the page is no secure context. */
const SCREEN=Math.random().toString(36).slice(2)+Date.now().toString(36);

let box=null, text=null, player=null, ready=false, poll=0;
let seen=null;          // the last state from the device
let offset=0;           // device clock minus this clock, ms
let loaded=null;        // id of the video in the player
let wantSince=0, muted=false, failed=null, reported=-1;
let hushed=false;       // silent because the device says so, not because this display had to

const apiReady=()=>new Promise((done,fail)=>{
  if(window.YT&&window.YT.Player){ done(); return; }
  const before=window.onYouTubeIframeAPIReady;
  window.onYouTubeIframeAPIReady=()=>{ if(before) before(); done(); };
  const s=document.createElement("script");
  s.src=API; s.onerror=()=>{ s.remove(); fail(new Error("iframe_api")); };
  document.head.appendChild(s);
});
let api=null;

function report(more){
  if(!seen) return;
  fetch(WATCH+"/report",{ method:"POST", headers:{"Content-Type":"application/json"}, body:JSON.stringify({ rev:seen.rev, ...more }) }).catch(()=>{});
}
function unmute(){ if(muted&&player&&ready&&!(seen&&seen.silent)){ muted=false; player.unMute(); } }

function open(){
  if(box) return;
  const host=$("prayers");
  box=document.createElement("div"); box.className="ltv-box sr-box yt-box";
  text=document.createElement("span");
  const slot=document.createElement("div");
  box.append(text,slot);
  host.prepend(box);
  setText(text,T.wall.srLoading);
  for(const ev of ["click","keydown","touchstart","pointerdown"]) window.addEventListener(ev,unmute);
  api=api||apiReady();
  api.then(()=>{
    if(!box||player) return;
    player=new window.YT.Player(slot,{
      width:"100%", height:"100%",
      playerVars:{ autoplay:0, controls:0, disablekb:1, fs:0, playsinline:1, rel:0, origin:location.origin },
      events:{
        onReady:()=>{ ready=true; player.setVolume(100); follow(); },
        onStateChange:e=>{ if(e.data===ENDED&&seen&&reported!==seen.rev){ reported=seen.rev; report({ ended:true }); } },
        onError:e=>{ failed=e.data; report({ error:e.data }); draw(); }
      }
    });
  },()=>{ api=null; failed=-1; draw(); });
  load(); poll=setInterval(load,1000);
}
function close(){
  if(!box) return;
  clearInterval(poll);
  for(const ev of ["click","keydown","touchstart","pointerdown"]) window.removeEventListener(ev,unmute);
  if(player&&player.destroy) player.destroy();
  box.remove();
  box=text=player=seen=loaded=failed=null; ready=muted=hushed=false; wantSince=0; reported=-1;
  showYoutube(null);
}

/** Where the video should be now, in seconds, and whether it has started. */
function target(d){
  const now=Date.now()+offset, run=d.paused?0:Math.max(0,now-d.at);
  return { pos:d.pos+run/1000, started:now>=d.at };
}
function follow(){
  const d=seen;
  if(!d||!player||!ready||!d.id||failed!==null||d.error) return;
  const t=target(d);
  // The sound comes from the speakers. A silent player may also start by itself everywhere.
  if(!!d.silent!==hushed){ hushed=!!d.silent; muted=hushed; if(hushed) player.mute(); else player.unMute(); }
  if(loaded!==d.id){ loaded=d.id; wantSince=0; player.cueVideoById({ videoId:d.id, startSeconds:t.pos }); return; }
  const state=player.getPlayerState(), plays=!d.paused&&t.started;
  if(!plays){ wantSince=0; if(state===PLAYING) player.pauseVideo(); }
  else if(state!==PLAYING){
    wantSince=wantSince||Date.now();
    if(!muted&&Date.now()-wantSince>SILENT_MS){ muted=true; player.mute(); }
    player.playVideo();
  }else wantSince=0;
  if(state!==PLAYING&&state!==PAUSED) return;
  const ahead=player.getCurrentTime()-t.pos;
  if(Math.abs(ahead)>DRIFT_S){ player.setPlaybackRate(1); player.seekTo(t.pos,true); }
  else if(state===PLAYING&&plays) player.setPlaybackRate(Math.abs(ahead)<=NUDGE_S?1:ahead>0?0.75:1.25);
}
function draw(){
  const d=seen||{}, bad=failed!==null||!!d.error;
  setText(text,bad?T.wall.ytFailed:!d.id?T.wall.ytChoose:ready&&loaded?"":T.wall.srLoading);
  box.classList.toggle("yt-on",!bad&&!!d.id&&ready);
  showYoutube({ label:(d.paused?T.wall.paused+" \u00b7 ":"")+"YouTube", name:d.title||"–", idle:!d.id||!!d.paused||bad });
}

const load=singleFlight(async()=>{
  let d; try{ d=await getJson(WATCH+"?screen="+SCREEN,{timeoutMs:4000,mustBeOk:true}); }catch(e){ return; }
  if(!box) return;
  if(!d.open){ close(); return; }
  if(!seen||d.rev!==seen.rev) failed=null;   // a new command is a new try
  offset=d.now-Date.now();
  seen=d;
  follow(); draw();
});

/** The device says whether a video is open (event `youtube`: id of the opening or null). */
export function setYoutube(id){ if(id) open(); else close(); }
