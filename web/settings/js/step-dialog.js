/* step-dialog.js – a dialog that leads through steps (add a device, connect a speaker): one title,
   content and buttons at a time, and parts that these steps share. */
import { esc } from "./dom.js";
import { openFrame } from "./modal.js";

export const text = s => '<p class="pl-modal__text">'+esc(s)+'</p>';
export const wait = s => '<p class="add__wait" role="status"><span class="add__spin" aria-hidden="true"></span><span>'+esc(s)+'</span></p>';
/** One thing to choose. `attr` is markup, everything else is text. */
export const row = (attr, icon, name, meta, end = "") => '<button type="button" class="trk add__pick" '+attr+'><span class="list__icon">'+icon+'</span>'+
  '<span class="trk__body"><span class="trk__title">'+esc(name)+'</span>'+(meta ? '<span class="trk__meta">'+esc(meta)+'</span>' : "")+'</span>'+end+'</button>';

export function openSteps(onClose){
  let step = 0, timer = null;   // step: late responses of an old step expire
  const expire = () => { step++; clearTimeout(timer); };
  const { box, close, hold } = openFrame("", () => { expire(); onClose(); });
  const $ = q => box.querySelector(q);
  /** Is the step that is shown now still the current one later? */
  const current = () => { const mine = step; return () => mine === step; };

  /** One step: title, content, buttons [text, action, class]. Returns whether it is still current. */
  function show(title, body, buttons){
    expire();
    box.innerHTML = '<h3 class="pl-modal__title" id="pl-modal-t" tabindex="-1">'+esc(title)+'</h3><div class="add">'+body+'</div>'+
      '<div class="pl-modal__err" role="alert"></div><div class="pl-modal__actions">'+
      buttons.map(([label, , cls = ""], i) => '<button type="button" class="btn '+cls+'" data-step="'+i+'">'+esc(label)+'</button>').join("")+'</div>';
    buttons.forEach(([, fn], i) => $('[data-step="'+i+'"]').addEventListener("click", fn));
    for (const el of box.querySelectorAll("input")) el.addEventListener("keydown", e => { if (e.key === "Enter") $(".btn--primary").click(); });
    ($("input") || $("#pl-modal-t")).focus();
    return current();
  }
  const fail = e => { $(".pl-modal__err").textContent = e.message || String(e); };
  /** Sends a command that closing would not take back: until its answer the dialog stays, so that an
   *  error is seen. Returns whether it worked. */
  async function run(send){
    const buttons = box.querySelectorAll(".pl-modal__actions .btn");
    const busy = on => { hold(on); for (const b of buttons) b.disabled = on; };
    busy(true); fail({ message: "" });
    let error = null;
    try { await send(); } catch(e){ error = e; }
    busy(false);
    if (error){ fail(error); $(".btn--primary").focus(); }
    return !error;
  }
  return {
    box, $, close, show, current, fail, run,
    /** Once, unless the step is over by then. */
    later: (fn, ms) => { timer = setTimeout(fn, ms); },
  };
}
