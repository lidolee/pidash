/* profile.js – Settings → Account, Calendars (connections.js) and Screens. */
import { T } from "./i18n.js";
import { $, esc, keepFocus, setBoxHtml } from "./dom.js";
import { api } from "./api.js";
import { LI } from "./icons.js";
import { fmtTs } from "./format.js";
import { showLoadError } from "./load-error.js";
import { openModal } from "./modal.js";
import { currentPage, revealAfter } from "./nav.js";
import { pairScreen, restorePairing } from "./pair-screen.js";
import { isOff } from "./plugins.js";
import { every } from "./tick.js";
import { toast } from "./toast.js";
import { initConnections, loadConnections } from "./connections.js";

const URL_BASE = "/api/v1/profile";
const CLIENTS = "/api/v1/login/clients";
const PASSWORD = "/api/v1/login/password";
let screens = [];

/* ---------------- Account ---------------- */
const initials = name => name.split(/[\s.@]+/).filter(Boolean).slice(0, 2).map(w => [...w][0].toUpperCase()).join("");

function meHtml({ username }){
  const field = (id, label, auto, more) => '<div class="st-field"><label class="gh-field-label" for="'+id+'">'+label+'</label>'+
    '<input class="gh-input" id="'+id+'" type="password" autocomplete="'+auto+'" maxlength="200" aria-describedby="password-err"></div>'+(more || "");
  return '<h2 class="sr-only">'+T.prof.account+'</h2><div class="list profile-me"><div class="profile-me__who">'+
    '<span class="profile-me__pic" aria-hidden="true">'+esc(initials(username))+'</span>'+
    '<div class="profile-me__txt"><div class="profile-me__name">'+esc(username)+'</div></div></div>'+
    '<button type="button" class="btn" id="password-open" aria-expanded="false" aria-controls="password-form">'+T.prof.changePassword+'</button>'+
    '<form class="st-fields" id="password-form" method="post" novalidate hidden>'+
      '<input type="text" autocomplete="username" value="'+esc(username)+'" hidden>'+
      field("password-old", T.prof.oldPassword, "current-password")+
      field("password-new", T.prof.newPassword, "new-password")+
      '<p class="st-hint">'+T.prof.passwordHint+'</p>'+
      '<div class="pl-modal__err" id="password-err" role="alert"></div>'+
      '<button type="submit" class="btn btn--primary">'+T.prof.savePassword+'</button></form>'+
    '<button type="button" class="btn" id="profile-out">'+T.prof.signOut+'</button></div>';
}

function openPassword(on){
  $("password-form").hidden = !on;
  $("password-open").setAttribute("aria-expanded", String(on));
  if (on) $("password-old").focus();
}

async function onPassword(e){
  e.preventDefault();
  const old = $("password-old"), fresh = $("password-new"), ok = e.target.querySelector("[type=submit]");
  const say = (text, el) => { $("password-err").textContent = text; if (el) el.focus(); };
  if (!old.value) return say(T.prof.needOld, old);
  if ([...fresh.value].length < 10) return say(T.prof.needNew, fresh);
  say(""); ok.disabled = true;
  try { await api.post(PASSWORD, { current: old.value, new: fresh.value }); }
  catch(x){ return say(x.message, old); }
  finally { ok.disabled = false; }
  old.value = fresh.value = "";
  openPassword(false);
  toast.show(T.prof.passwordChanged, "ok");
}

/* ---------------- Screens ---------------- */
const SCREENS_HTML = '<h2 class="st-section__title sr-only">'+T.prof.screens+'</h2>'+
  '<p class="st-hint profile__note">'+T.prof.screensHint+'</p>'+
  '<form class="st-fields" id="screen-form" novalidate>'+
    '<div class="st-field"><label class="gh-field-label" for="screen-code">'+T.prof.screenCode+'</label><input class="gh-input" id="screen-code" autocomplete="off" inputmode="numeric" maxlength="12" aria-describedby="screen-err"></div>'+
    '<div class="st-field"><label class="gh-field-label" for="screen-name">'+T.prof.screenName+'</label><input class="gh-input" id="screen-name" autocomplete="off" maxlength="40" placeholder="'+T.prof.screenExample+'" aria-describedby="screen-err"></div>'+
    '<button type="submit" class="btn btn--primary">'+T.prof.pairScreen+'</button></form>'+
  '<div class="pl-modal__err" id="screen-err" role="alert"></div><div id="screen-list"></div>';

function drawScreens(){
  const box = $("profile-screens"), first = !$("screen-form");
  setBoxHtml(box, SCREENS_HTML);
  if (first && restorePairing()) box.scrollIntoView({ block: "start" });
  setBoxHtml($("screen-list"), screens.length ? '<div class="list login-list">'+screens.map(c =>
    '<div class="trk"><span class="list__icon">'+LI.tv+'</span><div class="trk__body"><span class="trk__title" dir="auto">'+esc(c.name)+'</span><span class="trk__meta">'+esc(T.prof.lastSeen(fmtTs(c.last_used)))+'</span></div>'+
    '<button type="button" class="btn btn--sm" data-screen="'+esc(c.id)+'" aria-label="'+esc(T.removeName(c.name))+'">'+T.remove+'</button></div>').join("")+'</div>' : "");
}

/* ---------------- Load, draw, change ---------------- */
/** Address -> section, what fills it and its name in an error message. */
const PAGES = {
  "/settings/account": ["profile-me", async () => {
    const me = meHtml(await api.getLatest("profile", URL_BASE)), box = $("profile-me");
    keepFocus(box, () => setBoxHtml(box, me));
  }, T.load.account],
  "/settings/calendars": ["profile-connections", loadConnections, T.load.calendars],
  "/settings/screens": ["profile-screens", async () => {
    screens = (await api.getLatest("profile-clients", CLIENTS)).clients.filter(x => x.kind === "screen");
    drawScreens();
  }, T.load.screens],
};
const loaded = new Set();

async function load(path){
  const [id, fill, what] = PAGES[path];
  try { await fill(); loaded.add(path); }
  catch(e){
    if (e.aborted) return;
    if (loaded.has(path) && !e.lasting) return false;   // a dropout: the last state stays
    loaded.delete(path);
    showLoadError($(id), id, what, () => load(path));
    return false;
  }
}

function onClick(e){
  if (e.target.closest("#password-open")) openPassword($("password-form").hidden);
  else if (e.target.closest("#profile-out")) signOut();
}

function onScreens(e){
  const btn = e.target.closest("[data-screen]"), c = btn && screens.find(x => String(x.id) === btn.dataset.screen);
  if (c) openModal({
    title: T.removeAsk(c.name), text: T.acc.removeScreen, okLabel: T.remove, danger: true,
    onOk: async () => {
      try { await api.del(CLIENTS + "/" + c.id); } catch(x){ return x.message; }
      await load("/settings/screens");
      return null;
    },
  });
}

async function signOut(){
  if ((await api.mutate(T.what.signOut, "POST", "/api/v1/login/logout", {})).ok) location.assign("/login");
}

export function init(){
  $("profile-me").addEventListener("click", onClick);
  $("profile-screens").addEventListener("click", onScreens);
  $("profile-screens").addEventListener("submit", e => pairScreen(e, () => load("/settings/screens")));
  $("profile-me").addEventListener("submit", onPassword);
  if (!isOff("calendar")) initConnections(() => load("/settings/calendars"));
  every(60000, () => { if (!api.pending()) return load(currentPage()); }, () => currentPage() in PAGES);
}
/** `also`: the load of the list below: the connected devices (login.js), the room climate (climate.js). */
export function show(path, also){
  const done = load(path);
  if (path === "/settings/account") revealAfter("profile-me", Promise.all([done, also]), "sys-login");
  else if (path === "/settings/calendars") revealAfter("profile-connections", done);
  else revealAfter("profile-screens", Promise.all([done, also]));
}
