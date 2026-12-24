/* pair-screen.js – pair a screen by its code: the form #screen-form in Settings and in the setup
   wizard (fields #screen-code and #screen-name, errors in #screen-err). */
import { T } from "./i18n.js";
import { $ } from "./dom.js";
import { api, confirmedFor, draft } from "./api.js";
import { toast } from "./toast.js";

const SCREENS = "/api/v1/login/screens";
const DRAFT = "pd-screen";   // code and name while the way leads through the login page

/** Back from the login page: the input is restored. Returns whether that was the case. */
export function restorePairing(){
  if (!confirmedFor(SCREENS)) return false;
  const d = draft(DRAFT);
  if (d){ $("screen-code").value = d.code; $("screen-name").value = d.name; }
  return true;
}

/** Submits the form; `done(name)` runs after pairing. */
export async function pairScreen(e, done){
  e.preventDefault();
  const code = $("screen-code"), name = $("screen-name"), ok = e.target.querySelector("[type=submit]");
  const say = (text, el) => { $("screen-err").textContent = text; if (el) el.focus(); };
  const body = { code: code.value.replace(/[\s-]/g, ""), name: name.value.trim() };
  if (!body.code) return say(T.prof.needCode, code);
  if (!body.name) return say(T.prof.needName, name);
  say(""); ok.disabled = true;
  draft(DRAFT, body);
  try { await api.post(SCREENS, body); }
  catch(x){
    ok.disabled = false;
    if (x.code !== "reauth_required") draft(DRAFT);
    return say(x.message, code);
  }
  draft(DRAFT);
  ok.disabled = false; code.value = name.value = "";
  toast.show(T.prof.paired(body.name), "ok");
  await done(body.name);
}
