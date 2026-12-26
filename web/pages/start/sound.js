/* sound.js – setup wizard, "Can you hear the call?": play the call to prayer, volume, help without sound. */
import { api } from "../../settings/js/api.js";
import { $, esc, fillRange } from "../../settings/js/dom.js";
import { T } from "../../settings/js/i18n.js";
import { init as initSpeaker, loadSpeaker } from "../../settings/js/speaker-box.js";
import { fail, flow, run, START } from "./flow.js";

const S = T.start;
const LEAD_MS = 3000, LONGEST_MS = 240000, GAP_MS = 200;
let playing = false, timer = null, volTimer = null;

export const enter = () => Promise.all([
  nameSpeakers(),
  loadSpeaker(),
  api.get("/api/v1/volume").then(v => { $("vol").value = v.muted ? 0 : v.percent; paintVolume(); $("vol-row").hidden = false; }, () => {}),
]);
/** Asks for what PiDash can detect. */
async function check(){
  const s = await api.get(START + "/sound");
  $("speaker").textContent = s.speakers.join(", ") || S.sound.nobody;
  return s;
}
const nameSpeakers = () => check().catch(() => { $("speaker").textContent = S.sound.unknown; });
function help(s){
  $("help").innerHTML = '<ul>'+(s.causes.length ? s.causes : ["none"]).map(id => {
    const [text, hint] = S.causes[id];
    return '<li><strong>'+esc(text.replace("{speakers}", s.speakers.join(", ")))+'</strong><span>'+esc(hint)+'</span></li>';
  }).join("")+'</ul>';
}
function setPlaying(on){
  clearTimeout(timer);
  playing = on;
  $("play").classList.toggle("on", on);
  $("play").setAttribute("aria-label", on ? S.sound.stop : S.sound.play);
  $("play-text").textContent = on ? S.sound.starting : S.sound.tap;
  if (on) timer = setTimeout(() => {
    $("play-text").textContent = S.sound.playing;
    timer = setTimeout(setPlaying, LONGEST_MS, false);
  }, LEAD_MS);
}
/** Also when leaving the step. */
export async function stop(){ if (playing){ setPlaying(false); await api.post("/api/stop"); } }
function paintVolume(){ fillRange($("vol")); $("vol-val").textContent = T.percent($("vol").value); }

export function init({ only }){
  playing = false;
  $("sound-skip").hidden = only;
  initSpeaker(() => { $("help").innerHTML = ""; nameSpeakers(); });
  run($("play"), async () => {
    if (playing) return stop();
    $("help").innerHTML = "";
    try { await api.post("/api/test/dhuhr"); }
    catch(e){
      // Refused because the time of day is not known: the help says what to do about it.
      const s = e.status === 409 ? await check().catch(() => null) : null;
      if (!s?.causes.includes("clock")) throw e;
      return help(s);
    }
    setPlaying(true);
    const s = await check();
    if (!s.causes.length) return;
    help(s);
    if (s.causes.some(id => !["muted", "quiet"].includes(id))) await stop();   // there will certainly be no sound
  });
  run($("silent"), async () => { help(await check()); $("help").scrollIntoView({ block: "nearest" }); });
  run($("heard"), () => flow.next({ heard: true }));
  $("vol").addEventListener("input", () => {
    paintVolume();
    clearTimeout(volTimer);
    volTimer = setTimeout(() => api.post("/api/v1/volume?actor=manual", { percent: +$("vol").value, muted: false }).catch(fail), GAP_MS);
  });
}
