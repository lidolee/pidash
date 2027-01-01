/* media.js – media row (source, title, volume) and Live TV. */
import { $, setText } from "./dom.js";
import { T, useTexts } from "../../settings/js/i18n.js";
import { getJson, silentFor, singleFlight } from "../net.js";
import { localClock, piNow } from "./clock.js";
import { debugOn, setLtvDbg } from "./debug.js";
import { applyMecca, initMecca, nameMecca } from "./mecca.js";
import { startPush } from "./push.js";
import { setOutage } from "./warn.js";
import { showRoom } from "./room.js";

/* ---------- Media row: current source and title, volume ---------- */
const srcNames={};            // id -> name (playlists and radio stations); "Music"/"Radio" until it is known
export const loadSrcNames=singleFlight(async ()=>{
  try{
    const [pl,rd]=await Promise.all([
      getJson("/api/v1/playlists"), getJson("/api/v1/radio")]);
    for(const x of [].concat(Array.isArray(pl)?pl:[],Array.isArray(rd)?rd:[])) if(x&&x.id) srcNames[x.id]=x.name;
    render();
  }catch(e){ /* keep the last known names */ }
});
function srcLabel(id){
  if(!id||id==="local") return T.localAmbient;
  if(id==="favorites") return T.favorites;
  if(id.indexOf("tab:")===0) return "YouTube";   // the sound of a tab of the browser (src/plugins/youtube/tab.rs)
  return srcNames[id]||(id.indexOf("radio:")===0?"Radio":T.wall.music);
}
/* Label and name for the prayer audio that is playing (labels from src/plugins/prayer/schedule.rs
   and src/announce.rs; "Freitag früh" is what a server before 0.13 calls the Friday morning). */
const EVENT_NAMES={Fajr:"Al Fajr",Dhuhr:"Al Dhuhr",Asr:"Al Asr",Maghrib:"Al Maghrib",Isha:"Al Isha"};
function eventView(label,test){
  if(test) return {label:"Test", name:"Adhan"};
  if(EVENT_NAMES[label]) return {label:"Adhan", name:EVENT_NAMES[label]};
  if(label==="Salawat") return {label:"Salawat", name:"Salawat"};
  if(label==="Friday morning"||label==="Freitag früh") return {label:"Barakat", name:T.wall.fridayBarakat};
  return {label:T.wall.prayer, name:label};
}
/* ---------- Live TV: video instead of the prayer times ----------
   While Live TV plays without prayer audio, #prayers shows a muted video; the sound comes via
   Snapcast like music. While the pipeline is starting (state "starting"), the poster is
   already there, and it stays as long as the server plans another attempt (state "error" with
   retry_in_ms). If the server gives up (state "error" without retry_in_ms), the prayer times
   return without extra text. The adhan has priority: then, and after Stop, the prayer times
   return. ?debug=1 shows the control values. */
let ltvPlayer=null;
/* The page names the plugins that are off (src/pages.rs): without Live TV and without Mecca
   there is no player, without Mecca nobody takes its place. */
const isOff=id=>(document.documentElement.dataset.off||"").split(" ").includes(id);
const meccaOn=!isOff("mecca");
export function initLiveTv(){
  if(isOff("livetv")&&!meccaOn) return;
  ltvPlayer=(window.PidashLiveTv&&$("prayers"))?new PidashLiveTv.LiveTvPlayer({
    host:$("prayers"), serverNowMs:()=>piNow()*1000,
    debug:debugOn()?setLtvDbg:null,
    label:T.liveTv,
    loadText:phase=>({resolving:T.wall.connecting,spawning:T.wall.starting,buffering:T.wall.buffering})[phase]
  }):null;
  if(ltvPlayer&&meccaOn) initMecca(()=>{ if(np) applyLiveTv(np); });
}
function applyLiveTv(np){
  const l=np&&np.livetv;
  // Failed for good = error without a planned attempt (waits for a click).
  const failed=!!(l&&!l.hls_url&&l.state==="error"&&!Number.isFinite(l.retry_in_ms));
  // Deliberately without np.paused: after Stop the engine still reports "paused" until it has
  // processed the play command, but the picture should appear at once.
  const starting=!!(l&&!l.hls_url&&!failed);
  if(!ltvPlayer){ frame(false); return; }
  const mecca=meccaOn&&applyMecca(np&&np.mecca);
  // Right after the click (push within ~100 ms) and between attempts: poster with loading
  // indicator.
  if(l&&!np.event&&!mecca&&(l.hls_url||starting)){
    ltvPlayer.show(l.hls_url||null, l.sync?l.sync.delay_ms:null, l.id);
    ltvPlayer.setPaused(!!np.paused&&!l.is_live);   // live keeps running during a pause
    if(ltvPlayer.setLoad) ltvPlayer.setLoad({
      phase:l.hls_url?"buffering":(l.step==="spawning"?"spawning":"resolving"),
      cached:!!l.cached
    });
  }else if(ltvPlayer.video){ ltvPlayer.hide(); setLtvDbg(""); }
  frame(mecca);
}
/* The picture takes the place of the prayer times while Live TV, Mecca or a video from YouTube shows. */
function frame(mecca){
  const tv=!!mecca||!!(ltvPlayer&&ltvPlayer.video)||!!youtube;
  $("prayers").classList.toggle("ltv",tv);
  $("app").classList.toggle("tv",tv);   // wider picture, see dashboard.css
}
/* Update on the Pi: the wall runs for weeks without a reload and would keep showing the old
   page. A new file revision (`ui_rev`) triggers a reload, but never during the adhan (the
   sound comes from this page's Snapweb iframe) and never if the sound would be lost: outside
   the kiosk only a tap allows sound, and that permission does not survive a reload. The new
   revision must hold for UI_STABLE_MS (the service starts twice during an update). */
const UI_STABLE_MS=30000;
let uiRev=null, newRev=null, newSince=0;
function reloadKeepsSound(){
  if(document.documentElement.classList.contains("kiosk")) return true;
  const f=document.getElementById("snapaudio");
  if(!f||!f.src) return true;                       // native sound or none
  const a=navigator.userActivation;
  return !!a&&!a.hasBeenActive;                     // never tapped: nothing to lose
}
function checkUpdate(np){
  if(!np||!np.ui_rev) return;
  if(uiRev===null){ uiRev=np.ui_rev; return; }
  if(np.ui_rev===uiRev){ newRev=null; return; }
  if(np.ui_rev!==newRev){ newRev=np.ui_rev; newSince=performance.now(); return; }
  if(performance.now()-newSince>=UI_STABLE_MS&&!np.event&&reloadKeepsSound()) location.reload();
}
const volText=v=>v&&v.muted?T.muted:(v&&typeof v.percent==="number"?v.percent+"%":"–");
/* ---------- Applying the state: push (push.js) or polling ----------
   The push carries the full state. A request that started before the last push is outdated: it
   may still carry the old source and is dropped. */
let np=null, npPushes=0, volPushes=0;
/* Frame around Sunrise TV (sunrise.js): its channel and program. The volume stays that of the speaker. */
let sunrise=null;
export function showSunrise(s){ sunrise=s; render(); }
/* A video from YouTube (youtube.js): its title. `null` = closed. */
let youtube=null;
export function showYoutube(s){ youtube=s; applyLiveTv(np||{}); render(); }
/* Another language was chosen: load the texts and rewrite everything without reloading the page
   (that would lose the sound). */
let wanted="", refresh=()=>{};
function takeLanguage(lang){
  if(!lang||lang===(wanted||document.documentElement.lang)) return;
  wanted=lang;
  const s=document.createElement("script");
  s.src=new URL("../../settings/js/i18n/"+lang+".js",import.meta.url).href;
  s.onload=()=>{
    s.remove();
    if(lang!==wanted) return;
    useTexts();
    document.documentElement.lang=lang;
    const text=key=>key.split(".").reduce((o,k)=>o[k],T);
    for(const el of document.querySelectorAll("[data-t]")) setText(el,text(el.dataset.t));
    for(const el of document.querySelectorAll("[data-t-title]")) el.title=text(el.dataset.tTitle);
    for(const el of document.querySelectorAll("[data-t-label]")) el.setAttribute("aria-label",text(el.dataset.tLabel));
    if(ltvPlayer) ltvPlayer.setLabel(T.liveTv);
    nameMecca();
    render(); refresh();
  };
  s.onerror=()=>{ s.remove(); if(lang===wanted) wanted=""; };   // the next state tries again
  document.head.appendChild(s);
}
function takeNowPlaying(d){ np=d; checkUpdate(d); takeLanguage(d.lang); applyLiveTv(d); render(); }
function takeVolume(v){ setText($("vol-val"),volText(v)); }

export function startMediaPush(more){
  refresh=more.back;
  startPush({
    nowplaying:d=>{ npPushes++; takeNowPlaying(d); },
    volume:s=>{ volPushes++; takeVolume(s.bt_ok?{percent:s.bt_percent,muted:s.bt_muted}:null); },
    playlists:loadSrcNames.fresh,     // renamed, new, deleted
    climate:showRoom,
    ...more
  });
}

/* Both responses come from memory or after ~3 s at most (snapctl limits); after 8 s the
   connection is dead and the next tick should try again. */
const MEDIA_TIMEOUT_MS=8000;
const loadNowPlaying=singleFlight(async ()=>{
  const seen=npPushes;
  try{
    const d=await getJson("/api/v1/audio/nowplaying",{timeoutMs:MEDIA_TIMEOUT_MS,mustBeOk:true});
    if(seen===npPushes) takeNowPlaying(d);
  }catch(e){ /* the last state stays visible */ }
});
const loadVolume=singleFlight(async ()=>{
  const seen=volPushes;
  try{
    const v=await getJson("/api/v1/volume",{timeoutMs:MEDIA_TIMEOUT_MS});
    if(seen===volPushes) takeVolume(v);
  }catch(e){ /* the last state stays visible */ }
});
export function loadMedia(){ loadNowPlaying(); loadVolume(); }

/* ---------- No contact with the device ----------
   Nobody knows what is playing then: title, volume and TV picture disappear, the prayer times
   return. Sunrise TV is played by the wall itself, so it stays. */
let lastContact=0;   // s, while contact is lost
/** Every 2 s (main.js). */
export function watchContact(){
  const ms=silentFor(), before=lastContact;
  if(!ms){
    lastContact=0;
    if(before){ setOutage(null); loadMedia(); }
    return;
  }
  if(!before) lastContact=piNow()-ms/1000;
  // Every time: after midnight the text includes the day.
  setOutage(($("p-table")?T.wall.noContact:T.wall.plain.noContact)(localClock(lastContact)));
  if(before) return;
  setText($("vol-val"),"–");
  if(sunrise||youtube) return;
  np=null;
  applyLiveTv({});
  show(T.wall.music,"–",true);
}

function show(label,name,idle){
  setText($("np-title"),label);
  setText($("np-src-name"),name);
  $("np").classList.toggle("idle",idle);
}
function render(){
  if(!np) return;
  // Prayer audio (adhan, Salawat, Friday, test) has priority: music is paused (songs) or
  // muted (radio, Live TV) meanwhile.
  if(np.event){
    const ev=eventView(np.event,np.event_test);
    show(ev.label,ev.name,false);
    return;
  }
  if(sunrise){ show(sunrise.label,sunrise.name,sunrise.idle); return; }
  if(youtube){ show(youtube.label,youtube.name,youtube.idle); return; }
  const paused=np.paused?T.wall.paused+" \u00b7 ":"";
  // Live TV: "Live TV" in small type on top, "channel · program" (without the time) in large
  // type next to the equalizer. For YouTube the video title stays hidden.
  if(np.livetv){
    show(paused+T.liveTv,np.livetv.station&&np.livetv.title||"YouTube",!!np.paused||!np.livetv.hls_url);   // no picture means no sound either
    return;
  }
  // As with Live TV: small on top where it comes from, large next to the equalizer what plays.
  const title=np.title, src=np.source?srcLabel(np.source):"–";
  if(!title||np.source==="") show(T.wall.music,T.wall.nothing,true);   // empty source: nothing is playing, e.g. without a music file
  else if(np.source&&np.source.indexOf("radio:")===0){   // the title is often just the station name, so the song comes from ICY
    show(paused+"Radio",np.stream_title?src+" \u00b7 "+np.stream_title:src,!!np.paused);
  }else{
    // "Friday Nasheed": started by "Friday after Dhuhr" (until something else is chosen), which
    // belongs to the prayer times. The mark outlives switching them off.
    const friday=np.friday_playlist&&!isOff("prayer");
    const label=friday&&!np.paused?T.wall.fridayNasheed:(!np.source||title===src?T.wall.music:src);
    show(paused+label,title,!!np.paused);
  }
}
