/* sunrise.js – "Sunrise TV" card on the "Live TV" page: show channels and programs on the screens,
   seek, pause (src/plugins/sunrise.rs). The screens play the picture themselves (extensions/sunrise-tv);
   this is only the remote control. */
import { T } from "./i18n.js";
import { $, esc } from "./dom.js";
import { api } from "./api.js";
import { setListHtml } from "./limit.js";
import { has } from "./devices-state.js";
import { hay, match } from "./text.js";
import { showLoadError } from "./load-error.js";
import { sr as s, URL, clock, sunriseOpen, sunriseKnown, sunriseStatus, sendSunrise as send, pauseSunrise } from "./sunrise-state.js";
import { SVG_PLAY, SVG_PAUSE, STOP_SVG, CHEVRON_SVG, EQ_HTML, LI, listIcon, rowIcon } from "./icons.js";

const DAYS = 7;

let had = 0;                                       // screens in the previous state
let all = null, failed = false, open = false;      // channel list
let guide = null, day = 0, guideFor = "";          // program guide of the channel, 0 = today

/* ---- Remote control ---- */
/** The accessible name contains the visible text: people using voice control say exactly that. */
const button = (id, cmd, label, text, icon = "") => {
  const name = label.toLowerCase().includes(text.toLowerCase()) ? label : text+", "+label;
  const cls = icon ? " btn--icon" : id === "live" && s.playing.live ? " is-on" : "";
  return '<button type="button" class="btn btn--sm'+cls+'" id="sr-'+id+'" data-sr="'+esc(cmd)+'" title="'+esc(label)+'" aria-label="'+esc(name)+'">'+(icon || esc(text))+'</button>';
};

function remote(){
  const p = s.playing;
  if (!sunriseOpen() || !p.channel) return "";
  const t = T.sunrise;
  return '<div class="sr-remote" role="group" aria-label="'+esc(t.remote)+'">'+
      button("start", '"start"', t.start, t.startShort)+
      button("back10", '{"seek":-600}', t.backMin(10), "−10 min")+
      button("back", '{"seek":-30}', t.backSec(30), "−30 s")+
      (s.paused ? button("toggle", '"play"', t.play, "", SVG_PLAY) : button("toggle", '"pause"', t.pause, "", SVG_PAUSE))+
      button("ahead", '{"seek":30}', t.aheadSec(30), "+30 s")+
      button("ahead10", '{"seek":600}', t.aheadMin(10), "+10 min")+
      button("live", '"live"', t.goLive, t.live)+
      '<button type="button" class="btn btn--sm" id="sr-guide" data-sr-guide aria-expanded="'+!!guide+'">'+esc(t.programme)+'</button>'+
    '</div>'+
    guideHtml();
}

const dayName = i => i === 0 ? T.sunrise.today : i === 1 ? T.sunrise.yesterday
  : new Date(midnight(i) * 1000).toLocaleDateString(T.locale, { weekday: "long", day: "numeric", month: "short" });

function guideHtml(){
  if (!guide) return "";
  const t = T.sunrise, days = Array.from({ length: DAYS }, (_, i) =>
    '<option value="'+i+'"'+(i === day ? " selected" : "")+'>'+esc(dayName(i))+'</option>').join("");
  const rows = guide === "loading" ? '<div class="tracks__empty">'+esc(t.loading)+'</div>'
    : guide === "failed" ? '<div class="tracks__empty err">'+esc(t.guideFailed)+'</div>'
    : !guide.length ? '<div class="tracks__empty">'+esc(t.guideNone)+'</div>'
    : guide.map(e => '<div class="trk ltv-row'+(e.start === s.playing.start ? " on" : "")+'" data-row="'+esc(e.id)+'"><div class="trk__body"><span class="trk__title">'+esc(e.title || "–")+'</span>'+
        '<span class="trk__meta">'+clock(e.start)+'–'+clock(e.end)+'</span></div>'+
        '<button type="button" class="btn btn--icon pl-play" data-sr-event="'+esc(e.id)+'" title="'+esc(t.start)+'" aria-label="'+esc(t.watch(e.title))+'">'+SVG_PLAY+'</button></div>').join("");
  return '<div class="sr-guide"><label class="sr-day"><span class="sr-only">'+esc(t.dayLabel)+'</span><select class="gh-input" data-sr-day>'+days+'</select></label>'+
    '<div class="tracks" data-list="sunrise-guide">'+rows+'</div></div>';
}

function renderSunrise(){
  const p = s.playing, on = sunriseOpen(), t = T.sunrise;
  setListHtml($("sunrise"),
    '<div class="list'+(on ? ' list--playing' : '')+'"><div class="trk ltv-row'+(on ? ' on' : '')+'">'+
      rowIcon(LI.tv)+
      '<div class="trk__body"><span class="trk__title">'+esc(on && p.channel ? [p.name, p.title].filter(Boolean).join(" · ") || p.channel : "Sunrise TV")+'</span>'+
        '<span class="trk__meta">'+esc(sunriseStatus())+'</span></div>'+
      (on && s.screens && p.channel && !s.paused ? EQ_HTML : '')+
      '<button type="button" class="btn btn--icon pl-play" data-sunrise title="'+esc(on ? t.close : t.open)+'" aria-label="'+esc(on ? t.close : t.open)+'">'+(on ? STOP_SVG : SVG_PLAY)+'</button>'+
    '</div>'+remote()+'</div>');
  renderChannels();
}

/* ---- Channel list ---- */
const channelRow = c => {
  const on = sunriseOpen() && s.playing.channel === c.id;
  return '<div class="trk ltv-row'+(on ? ' on' : '')+'" data-row="sr-'+esc(c.id)+'">'+
    '<div class="trk__body"><span class="trk__title">'+esc(c.name)+'</span>'+(c.now ? '<span class="trk__meta">'+esc(c.now)+'</span>' : '')+'</div>'+
    (on ? EQ_HTML : '')+
    (on ? '<button type="button" class="btn btn--icon pl-play" data-sunrise title="'+esc(T.sunrise.close)+'" aria-label="'+esc(T.sunrise.close)+'">'+STOP_SVG+'</button></div>' :
    '<button type="button" class="btn btn--icon pl-play" data-sr-channel="'+esc(c.id)+'" title="'+esc(T.sunrise.watch(c.name))+'" aria-label="'+esc(T.sunrise.watch(c.name))+'">'+SVG_PLAY+'</button></div>');
};
export const sunriseRow = channelRow;
export const matchSunrise = q => has("sunrise") ? match(all || [], q) : [];

function renderChannels(){
  const box = $("sr-channels");
  if (open && failed){ showLoadError(box, "sunrise", T.load.stations, () => { loadChannels(); renderChannels(); }); return; }
  setListHtml(box,
    '<div class="list'+(open ? '' : ' collapsed')+'">'+
      '<div class="list__head list__head--clickable" data-sr-channels>'+listIcon(LI.tv)+
        '<span class="list__name" role="button" tabindex="0" data-tog aria-expanded="'+open+'">'+esc(T.sunrise.channels)+'</span>'+
        (all && all.length ? '<span class="list__badge" title="'+esc(T.liveTvItems(all.length))+'">'+all.length+'</span>' : '')+CHEVRON_SVG+
      '</div>'+
      (!open ? '' : '<div class="tracks" data-list="sunrise-channels">'+
        (!all ? '<div class="tracks__empty">'+esc(T.loading)+'</div>' : all.length ? all.map(channelRow).join("") : '<div class="tracks__empty">'+esc(T.sunrise.noChannels)+'</div>')+'</div>')+
    '</div>');
}
export async function loadChannels(){
  failed = false;
  if (!has("sunrise")) return;
  try { all = (await api.getLatest("sunrise-channels", URL + "/channels")).map(c => ({ ...c, hay: hay(c.name + " " + (c.now || "")) })); }
  catch(e){ if (e.aborted) return; failed = !all; }
  renderChannels();
}
export const channelsOpen = () => open;

/** An answer still on its way would open the guide again. */
function closeGuide(){ guide = null; api.cancel("sunrise-guide"); }

/** New state (lists.sunrise). */
export function onSunrise(){
  if (!sunriseKnown()) return;
  if (!sunriseOpen()) closeGuide();
  else if (guide && s.playing.channel !== guideFor) loadGuide();
  // The first screen brings the channel list with it.
  if (open && all && !all.length && s.screens && !had) setTimeout(loadChannels, 8000);
  had = s.screens;
  renderSunrise();
}

const midnight = back => { const d = new Date(); d.setHours(0, 0, 0, 0); d.setDate(d.getDate() - back); return Math.floor(d / 1000); };
async function loadGuide(){
  const ch = s.playing.channel;
  if (!ch){ closeGuide(); return; }
  guideFor = ch; guide = "loading"; renderSunrise();
  try { guide = (await api.getLatest("sunrise-guide", URL + "/programme?channel=" + encodeURIComponent(ch) + "&from=" + midnight(day) + "&to=" + midnight(day - 1))).reverse(); }
  catch(e){ if (e.aborted) return; guide = "failed"; }
  renderSunrise();
}

/** Click on the card or the channel list; `true` if it belonged here. */
export function handleSunriseClick(e){
  const at = q => e.target.closest(q);
  if (at("[data-sr]")){
    const cmd = JSON.parse(at("[data-sr]").dataset.sr);
    if (cmd === "play" || cmd === "pause") pauseSunrise(cmd === "pause"); else send("/control", cmd);
  }
  else if (at("[data-sr-event]")) send("/play", { channel: guideFor, event: at("[data-sr-event]").dataset.srEvent });
  else if (at("[data-sr-channel]")){
    const channel = at("[data-sr-channel]").dataset.srChannel, name = (all.find(c => c.id === channel) || {}).name;
    send("/play", { channel }, { open: s.open ?? 1, pos: null, failed: false, paused: false, playing: { channel, name } });
  }
  else if (at("[data-sr-guide]")){ if (guide){ closeGuide(); renderSunrise(); } else { day = 0; loadGuide(); } }
  else if (at("[data-sr-channels]")){ open = !open; if (open) loadChannels(); renderChannels(); }
  else return false;
  return true;
}

export function initSunrise(){
  const box = $("sunrise");
  box.addEventListener("change", e => {
    if (e.target.matches("[data-sr-day]")){ day = Number(e.target.value); e.target.blur(); loadGuide(); }
  });
}
