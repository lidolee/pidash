/* modal.js – reusable dialog with focus trap and focus return. */
import { T } from "./i18n.js";
import { esc } from "./dom.js";
import { dialogClosed, dialogOpened } from "./back.js";
import { closeMenus } from "./menu.js";

/* One look for all dialogs (confirmation, input).
   opts: { title, text?, steps?: [text], warn?, field?: {label, placeholder?, value?, required?},
           okLabel, danger?: bool, onOk: async (value) => error text | null }
   Escape, a click outside and Cancel close it; Enter in the field = OK. If onOk returns an error
   text, the dialog stays open and shows it. Tab and Shift+Tab stay inside the dialog; on closing,
   the focus returns to the element that opened it, or to the title of the page. */
const FOCUSABLE = 'button:not([disabled]),input:not([disabled]),[href],select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';

/** Empty dialog (the title with id="pl-modal-t" belongs in `html`): focus trap, Escape, click
 *  outside. `onClose` runs on every close. `hold(true)` keeps it open while a command runs: what
 *  the command says must not get lost. */
export function openFrame(html, onClose, described = false){
  closeMenus();
  const opener = document.activeElement;
  const ov = document.createElement("div");
  ov.className = "pl-modal";
  ov.innerHTML = '<div class="pl-modal__box" role="dialog" aria-modal="true" aria-labelledby="pl-modal-t"'+
    (described ? ' aria-describedby="pl-modal-d"' : '')+'>'+html+'</div>';
  document.body.appendChild(ov);
  let held = false;
  const close = () => {
    if (!ov.isConnected) return;   // closed while onOk was running: another dialog may be open by now
    ov.remove();
    document.removeEventListener("keydown", onKey, true);
    dialogClosed();
    if (onClose) onClose();
    // Its row may be gone (removed): then the title of the page, so that Tab does not start at the top.
    const back = opener && opener.isConnected ? opener : document.getElementById("page-title");
    if (back && typeof back.focus === "function") back.focus({ preventScroll: true });
  };
  const dismiss = () => { if (!held) close(); };
  const onKey = e => {
    if (e.key === "Escape"){ e.preventDefault(); dismiss(); return; }
    if (e.key !== "Tab") return;
    const els = [...ov.querySelectorAll(FOCUSABLE)].filter(el => el.offsetParent !== null || el === document.activeElement);
    if (!els.length){ e.preventDefault(); return; }
    const first = els[0], last = els[els.length - 1], at = document.activeElement;
    // Backwards from the box itself or a heading in it would leave the dialog too.
    const to = !ov.contains(at) ? first : e.shiftKey ? (at === first || !els.includes(at)) && last : at === last && first;
    if (to){ e.preventDefault(); to.focus(); }
  };
  ov.addEventListener("click", e => { if (e.target === ov) dismiss(); });
  document.addEventListener("keydown", onKey, true);
  dialogOpened(close);
  return { box: ov.querySelector(".pl-modal__box"), close, dismiss, hold: on => { held = on; } };
}

export function openModal(opts){
  const f = opts.field;
  const { box, close, dismiss, hold } = openFrame(
    '<h3 class="pl-modal__title" id="pl-modal-t">'+esc(opts.title)+'</h3>'+
    (opts.text ? '<p class="pl-modal__text" id="pl-modal-d">'+esc(opts.text)+'</p>' : '')+
    (opts.steps ? '<ol class="pl-modal__steps">'+opts.steps.map(s => '<li>'+esc(s)+'</li>').join("")+'</ol>' : '')+
    (opts.warn ? '<p class="disp-hint disp-hint--warn">'+esc(opts.warn)+'</p>' : '')+
    (f ? '<label class="gh-field-label" for="pl-modal-in">'+esc(f.label)+'</label>'+
         '<input class="gh-input pl-modal__input" id="pl-modal-in" type="text" autocomplete="off"'+
           ' placeholder="'+esc(f.placeholder||'')+'" value="'+esc(f.value||'')+'">' : '')+
    '<div class="pl-modal__err" role="alert"></div>'+
    '<div class="pl-modal__actions">'+
      '<button type="button" class="btn pl-modal__cancel">'+esc(T.cancel)+'</button>'+
      '<button type="button" class="btn '+(opts.danger?'pl-modal__ok--danger':'btn--primary')+' pl-modal__ok">'+esc(opts.okLabel)+'</button>'+
    '</div>', null, !!opts.text);
  const input = box.querySelector(".pl-modal__input");
  const okBtn = box.querySelector(".pl-modal__ok"), cancelBtn = box.querySelector(".pl-modal__cancel");
  const busy = on => { okBtn.disabled = cancelBtn.disabled = on; hold(on); };
  const err = box.querySelector(".pl-modal__err");
  const submit = async () => {
    if (okBtn.disabled) return;
    const val = input ? input.value.trim() : null;
    if (input && !val){ err.textContent = (f && f.required) || T.nameRequired; input.focus(); return; }
    busy(true); err.textContent = "";
    let msg = null;
    try { msg = await opts.onOk(val); } catch(e){ msg = String(e && e.message || e); }
    busy(false);
    if (msg){ err.textContent = msg; (input || okBtn).focus(); return; }
    close();
  };
  cancelBtn.addEventListener("click", dismiss);
  okBtn.addEventListener("click", submit);
  if (input) input.addEventListener("keydown", e => { if (e.key === "Enter"){ e.preventDefault(); submit(); } });
  // For a plain confirmation focus "Cancel" first (the safe default), otherwise the field.
  (input || cancelBtn).focus();
}
