/* speaker-box.js – the Bluetooth speaker of this device and the ways to connect and remove it, in
   Settings → Speakers and in the setup wizard. The dialogs are only loaded by the click
   (speaker-dialog.js). */
import { T } from "./i18n.js";
import { api } from "./api.js";
import { $, esc, keepFocus, mutedBox, setBoxHtml } from "./dom.js";
import { LI } from "./icons.js";

const POLL_MS = 1000;
let known = null, timer = null, changed = () => {}, arrived = () => {};

const connecting = s => ["connecting", "saving"].includes(s?.state);

function boxHtml(s){
  const { speaker, other, by_hand } = s;
  const t = T.bt;
  const button = (id, label, cls = "", attr = "") => '<button type="button" class="btn '+cls+'" id="bt-'+id+'"'+attr+'>'+esc(label)+'</button>';
  if (connecting(s)) return '<p class="st-hint" role="status" tabindex="-1">'+esc(t.busy)+'</p>';
  if (other) return '<p class="st-hint">'+esc(t.other(other.name))+'</p>'+button("keep", t.keep)+button("add", t.another);
  if (!speaker) return '<p class="st-hint">'+esc(t.none)+'</p>'+button("add", t.connect);
  const name = nameOf(speaker), lost = !speaker.paired && !by_hand;
  return '<div class="list"><div class="trk trk--static"><span class="list__icon">'+LI.speaker+'</span>'+
    '<div class="trk__body"><span class="trk__title">'+esc(name)+'</span><span class="trk__meta">'+esc(speaker.connected ? T.add.connected : lost ? t.lost : t.away)+'</span></div>'+
    (by_hand ? "" : button("remove", T.remove, "btn--sm", ' aria-label="'+esc(T.removeName(name))+'"'))+'</div></div>'+
    (by_hand ? '<p class="st-hint">'+esc(t.byHand)+'</p>' : button("add", lost ? t.connect : t.another));
}
const nameOf = speaker => speaker.name || speaker.address;

/** The focus stays in the box: with the button it was on, otherwise with what stands there now. */
function draw(){
  const box = $("bt-speaker"), inside = box.contains(document.activeElement);
  keepFocus(box, () => setBoxHtml(box, boxHtml(known)));
  if (inside && !box.contains(document.activeElement)) (box.querySelector("button") || box.children[0]).focus({ preventScroll: true });
}

/** Follows a connection until it is made: the dialog may be closed before that, and the setup has
 *  no other poll. */
export async function loadSpeaker(){
  clearTimeout(timer);
  const before = known;
  try { known = await api.getLatest("bluetooth", "/api/v1/bluetooth"); }
  catch(e){
    if (e.aborted) return;
    if (!known) setBoxHtml($("bt-speaker"), mutedBox(e.message || T.netLoadFailed));
    if (connecting(known)) timer = setTimeout(loadSpeaker, POLL_MS);
    return false;
  }
  draw();
  if (connecting(known)) timer = setTimeout(loadSpeaker, POLL_MS);
  else if (connecting(before)) arrived();
}

/** `after`: what else on the page depends on the speaker. */
export function init(after = () => {}){
  arrived = after;
  changed = () => { loadSpeaker(); after(); };
  $("bt-speaker").addEventListener("click", e => {
    const hit = what => e.target.closest("#bt-"+what);
    const add = hit("add"), keep = hit("keep");
    if (!add && !keep && !hit("remove")) return;
    const name = known.speaker && nameOf(known.speaker);
    const stale = () => dispatchEvent(new Event("pidash:stale"));
    if (add || keep) import("./speaker-dialog.js").then(m => m.addSpeaker(name, changed, keep && known.other)).catch(stale);
    else import("./speaker-dialog.js").then(m => m.removeSpeaker(name, changed)).catch(stale);
  });
}
