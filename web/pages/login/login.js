/* login.js – login page (/login): sign in, create the first account or pair as a screen.
   `next`: the page someone wanted to open. `again`: the owner is signed in, but something
   sensitive asks for the password once more. */
import { T, said } from "../../settings/js/i18n.js";
import { api } from "../../settings/js/api.js";
import { initLang } from "../../settings/js/lang.js";

const $ = id => document.getElementById(id);
const query = new URLSearchParams(location.search);
const LOGIN = "/api/v1/login";

/** Only our own pages and the way to Google that asks for the password: a foreign address in the
    link must not lead anyone away. */
export function nextPage(next){
  return /^\/(home|listen|devices|settings|profile|start|login\/google\/calendar|(listen|house|settings)\/[a-z]+)$/.test(next || "") ? next : "/home";
}
/** The QR code on the screen carries the code for the first account after `#`. It should not stay
    in the address (history, bookmarks). */
const scanned = (/^#code=(\d{8})$/.exec(location.hash || "") || [])[1];
if (scanned) globalThis.history.replaceState(null, "", location.pathname + location.search);
let next = nextPage(query.get("next"));
let again = query.has("again");
/* The location comes back from the relay page after `#`; the cookie is only sent from here on
   (SameSite). The setup wizard checks whether anyone asked for it (start/locate.js). */
const leave = () => location.replace(next + (next === "/start" && location.hash ? location.hash : ""));

/** Are there keys from before the account? They are blocked until the owner decides; the setup
    wizard has a step for that. */
const oldDevices = () => api.get(LOGIN + "/clients").then(r => r.clients.some(c => c.undecided)).catch(() => false);

/** Submits a form; `url` and content are only determined on submit. */
function onSubmit(form, request){
  form.addEventListener("submit", async e => {
    e.preventDefault();
    const go = form.querySelector("[type=submit]");
    if (go.disabled) return;
    go.disabled = true; $("err").textContent = "";
    const [url, body] = request();
    try {
      await api.post(url, body);
      if (!again && next !== "/start" && await oldDevices()) next = "/start";
      leave();
    }
    catch(x){ $("err").textContent = x.message; }
    finally { go.disabled = false; }
  });
}
onSubmit($("login"), () => again
  ? [LOGIN + "/confirm", { password: $("password").value }]
  : [LOGIN, { username: $("username").value, password: $("password").value }]);
onSubmit($("setup"), () => [LOGIN + "/setup",
  { code: $("setup-code").value, username: $("new-username").value, password: $("new-password").value }]);

function start(s){
  if (s.problem){ $("err").textContent = said(s, "problem"); return; }
  if (s.setup) return setup(s.first_start);
  if (s.signed_in && !again){ leave(); return; }
  again = again && s.signed_in;
  $("who").hidden = again; $("lead").hidden = !again;
  // A hidden required field would block the form; the password manager reads it too.
  if (again) $("username").value = s.username;
  if (query.has("screen")) pair();   // from the dashboard: the screen is not (or no longer) paired
  else $(again ? "password" : "username").focus();
}

/* ---------------- First account ---------------- */
const SETUP_MS = 5000;
const onDevice = ["localhost", "127.0.0.1", "[::1]"].includes(location.hostname);
const grouped = code => String(code).replace(/^(.{3,4})(.{3,4})$/, "$1 $2");

/** The code appears only on the screen of the device itself; the server gives it to no one else. */
async function showSetupCode(){
  try {
    const { code, qr } = await api.get(LOGIN + "/setup-code");
    $("code").textContent = $("setup-code").value = grouped(code);
    if (qr){
      $("qr").setAttribute("viewBox", "0 0 " + qr.size + " " + qr.size);
      $("qr").querySelector("path").setAttribute("d", qr.path);
      $("how").textContent = T.login.setupScan;
      $("qr").removeAttribute("hidden");
    } else {
      $("how").textContent = T.login.setupHow;
      $("qr").setAttribute("hidden", "");
    }
    return true;
  } catch(_){ return false; }
}
async function setup(first){
  next = "/start";   // the setup wizard; if nothing is missing it moves on right away
  $("nav").hidden = !first;   // only a new device is sure to have all steps
  $("login").hidden = $("screen").hidden = true;
  $("setup").hidden = false;
  showPair(false);
  // The device's own screen arrives with `?screen`. Whoever opens /login on the device itself has
  // a keyboard: show the form with the code already filled in.
  const shown = onDevice && await showSetupCode();
  if (shown && query.has("screen")){
    $("back").hidden = true;
    showPair(true);
  } else if (shown) $("new-username").focus();
  else {
    if (scanned) $("setup-code").value = grouped(scanned);
    $(scanned ? "new-username" : "setup-code").focus();
  }
  for (;;){
    await wait(SETUP_MS);
    // Created elsewhere in the meantime: this browser signs in or shows its code.
    try { if (!(await api.get(LOGIN)).setup){ location.reload(); return; } } catch(_){ continue; }
    if (onDevice) await showSetupCode();
  }
}

/* ---------------- Pairing as a screen ---------------- */
const SCREEN = "/api/v1/login/screen";
const ASK_MS = 3000, RETRY_MS = 60000;
const wait = ms => new Promise(done => setTimeout(done, ms));
let run = 0;   // counts up when someone goes back: the old run ends

function showPair(on){
  const html = document.documentElement;   // settings.css switches the view
  if (on) html.setAttribute("data-screen", ""); else html.removeAttribute("data-screen");
}
/** Shows codes until the owner approves one; an expired code is replaced by itself, because
 *  nobody stands at the wall to type. */
async function pair(){
  const me = ++run, say = $("err");
  let own = "";   // remove only our own message, not the one about the device
  const failed = text => { if (text || say.textContent === own) say.textContent = text; own = text; };
  showPair(true);
  while (me === run){
    let state = "waiting";
    try {
      const { code } = await api.post(SCREEN, {});
      if (me !== run) return;
      $("code").textContent = grouped(code);
      failed("");
    } catch(e){
      if (me !== run) return;
      failed(e.message);
      await wait(RETRY_MS);
      continue;
    }
    while (me === run && state === "waiting"){
      await wait(ASK_MS);
      try { state = (await api.get(SCREEN)).state; } catch(_){ /* briefly gone: keep asking */ }
    }
    if (me === run && state === "ok"){ location.replace("/"); return; }
  }
}
$("screen").addEventListener("click", () => { $("err").textContent = ""; pair(); $("back").focus(); });
$("back").addEventListener("click", () => { run++; showPair(false); $("err").textContent = ""; ($("setup").hidden ? $("username") : $("setup-code")).focus(); });

/* A code already entered survives the reload. */
initLang(() => {
  const code = $("setup-code").value.replace(/\D/g, "");
  if (code.length === 8) location.hash = "code=" + code;
});

if (navigator.cookieEnabled === false) $("err").textContent = T.login.cookies;
else begin();
/** Asks until the device answers: after power-on the network is often not ready yet, and nobody
    reloads the page on a wall. */
async function begin(){
  for (;;){
    let s;
    try { s = await api.get(LOGIN); }
    catch(e){ $("err").textContent = e.message; await wait(ASK_MS); continue; }
    $("err").textContent = "";
    start(s);
    return;
  }
}
