/* speaker-dialog.js – connect a Bluetooth speaker, step by step: press its button, search, tap its
   name, hear it. The server searches and pairs (GET /api/v1/bluetooth, src/bluetooth.rs); this
   follows it and ends the search, or cancels the connection, on close. Also the question before a speaker is removed. */
import { T } from "./i18n.js";
import { api } from "./api.js";
import { esc } from "./dom.js";
import { LI } from "./icons.js";
import { openModal } from "./modal.js";
import { openSteps, row, text, wait } from "./step-dialog.js";

const URL = "/api/v1/bluetooth", SEARCH = URL + "/search", SPEAKER = URL + "/speaker?actor=manual";
const POLL_MS = 1000;

/** `before`: name of the speaker that the new one replaces. `after` runs when the dialog closes.
 *  `ready`: a speaker that is connected already, so nothing has to be searched. */
export function addSpeaker(before, after, ready = null){
  const t = T.bt;
  let begun = false;   // what somebody else has begun on another phone goes on
  const leave = () => api.del(SEARCH).catch(() => {});
  const d = openSteps(async () => {
    if (begun) await leave();
    after();
  });
  const cancel = [T.cancel, () => d.close()];

  const start = () => d.show(t.connect, text(t.hold)+(before ? text(t.replaces(before)) : ""), [cancel, [t.search, search, "btn--primary"]]);
  const failed = message => d.show(T.add.failTitle, text(message), [cancel, [T.add.again, start, "btn--primary"]]);

  /** Asks every second until `step` says that it is done. A question without answer (the phone was
   *  dark, the network was away) is asked again. */
  async function follow(step){
    const now = d.current();
    let s = null;
    try { s = await api.get(URL); } catch(_e){ /* next attempt */ }
    if (now() && !(s && step(s))) d.later(() => follow(step), POLL_MS);
  }

  /** Has the server start something. Whether to go on: not after a refusal, nor if the step is over. */
  async function begin(now, url, body){
    try { await api.post(url, body); } catch(e){ if (now()) failed(e.message); return false; }
    begun = true;
    if (!d.box.isConnected) leave();   // closed before the answer
    return now();
  }

  async function search(){
    const now = d.show(t.search, '<div class="list add__list" id="bt-found" hidden></div>'+wait(t.searching), [cancel]);
    if (!await begin(now, SEARCH)) return;
    const listed = new Map();
    follow(s => {
      // Only added at the end: nothing moves under a finger.
      for (const f of s.found.filter(f => !listed.has(f.address))){
        const list = d.$("#bt-found");
        list.insertAdjacentHTML("beforeend", row("", LI.speaker, f.name, ""));
        list.hidden = false;
        list.lastElementChild.addEventListener("click", () => connect(f));
        listed.set(f.address, { name: f.name, row: list.lastElementChild });
      }
      tellApart(listed);
      if (listed.size) d.$("#pl-modal-t").textContent = t.searchTitle;
      if (s.state === "searching") return false;
      if (s.error || !listed.size) failed(t.errors[s.error || "not_found"]);
      else d.$(".add__wait").remove();
      return true;
    });
  }

  async function connect(f){
    const now = d.show(f.name, wait(t.connecting), [cancel]);
    if (await begin(now, SPEAKER, { address: f.address })) follow(s => connected(s, f.name));
  }
  function connected(s, name, saving = false){
    if (s.state === "connecting" || s.state === "saving" && saving) return false;
    if (s.state === "saving"){
      // The speaker is chosen, so there is nothing left to cancel.
      d.show(name, wait(t.saving), [[T.con.close, () => d.close()]]);
      follow(s => connected(s, name, true));
    }
    else if (s.state === "connected") done(name);
    else failed(t.errors[s.error || "no_answer"]);
    return true;
  }

  function done(name){
    d.show(T.add.doneTitle(name), text(t.listen)+'<p class="st-hint" id="bt-help" role="status"></p>', [[t.play, play], [T.add.finish, () => d.close(), "btn--primary"]]);
    play();
  }
  async function play(){
    const now = d.current();
    let help = t.quiet;
    try {
      const s = await api.post(URL + "/test");
      if (s.causes.length) help = T.start.causes[s.causes[0]].join(" ");
    } catch(e){ help = e.message; }
    if (now()) d.$("#bt-help").textContent = help;
  }
  if (ready) connect(ready); else start();
}

/** Speakers with the same name get the end of their address, on the right: a second line would move
 *  the rows under a finger. */
function tellApart(listed){
  const all = [...listed];
  for (const [address, { name, row }] of all){
    const twin = all.some(([a, other]) => a !== address && other.name === name);
    if (twin && !row.querySelector("[data-mark]")) row.insertAdjacentHTML("beforeend", '<span class="trk__meta" data-mark>'+esc(address.slice(-5))+'</span>');
  }
}

export const removeSpeaker = (name, after) => openModal({
  title: T.removeAsk(name), text: T.bt.removeText, okLabel: T.remove, danger: true,
  onOk: async () => {
    try { await api.del(SPEAKER); } catch(e){ return e.message; }
    after();
    return null;
  },
});
