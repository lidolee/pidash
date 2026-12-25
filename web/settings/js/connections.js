/* connections.js – Settings → Calendars: by link, from Google and from Outlook. The server never
   returns links or tokens; only name and state are shown here. */
import { T, tell } from "./i18n.js";
import { $, esc, keepFocus, setBoxHtml } from "./dom.js";
import { api, confirmedFor, draft } from "./api.js";
import { LI } from "./icons.js";
import { fmtTs } from "./format.js";
import { openModal } from "./modal.js";
import { pageVisible } from "./nav.js";
import { every } from "./tick.js";
import { toast } from "./toast.js";

const URL_BASE = "/api/v1/profile/connections", FLOW = "/api/v1/profile/outlook";
const GOOGLE = "/login/google/calendar";   // leads to Google through the password prompt
const DRAFT = "pd-calendar";   // the link, while the way leads through the login page
const t = T.con;
const NAMES = { google: "Google", outlook: "Outlook", apple: "Apple" };
let result = "";      // key from `results`
let data = null;      // null = not loaded yet
let flow = null;      // running or failed sign-in at Microsoft
let reload = () => {};
let saving = Promise.resolve();
/* This is how the page shows it; the setup wizard (pages/start/calendar.js) draws and reports differently. */
let page = { visible: () => pageVisible("/settings/calendars"), html: pageHtml, say: text => toast.show(text, "ok") };

/* ---------------- Drawing ---------------- */
// The provider sends #rrggbb; anything else would end up unchecked in a style attribute.
const dot = color => '<span class="cal-dot" aria-hidden="true"'+(/^#[0-9a-f]{6}$/i.test(color) ? ' style="--cal:'+color+'"' : "")+'></span>';

/** A calendar row with color dot and switch. */
const calRow = (c, id) => '<label class="trk" for="'+id+'">'+dot(c.color)+
  '<span class="trk__body"><span class="trk__title" dir="auto">'+esc(c.name)+'</span>'+(c.selected && c.problem ? '<span class="trk__meta">'+t.broken+'</span>' : c.primary ? '<span class="trk__meta">'+t.main+'</span>' : "")+'</span>'+
  '<span class="ptog"><input type="checkbox" role="switch" id="'+id+'" data-cal="'+esc(c.id)+'"'+(c.selected ? " checked" : "")+'><span class="ptog__sl"></span></span></label>';
const title = c => c.name || (c.provider in NAMES ? t.calendarOf(NAMES[c.provider]) : t.calendar);

function boxHtml(c, i){
  const from = c.kind === "file" ? t.onDevice : c.kind === "account" ? NAMES[c.provider] : c.provider === "other" ? t.link : t.linkOf(NAMES[c.provider]);
  const when = c.last_sync ? t.updated(fmtTs(c.last_sync)) : c.problem ? t.notLoaded : t.loading;
  const problem = c.problem ? '<div class="con__problem"><p class="disp-hint disp-hint--warn">'+esc(tell({ code: c.problem }) || T.server.calendar_failed)+(c.last_sync ? " "+t.lastKnown : "")+'</p>'+
    (c.reconnect && data[c.provider] ? '<button type="button" class="btn btn--primary" data-again="'+esc(c.id)+'" id="con-again-'+i+'">'+t.again+'</button>' : "")+'</div>' : "";
  return '<div class="list con"><div class="list__head"><span class="list__icon">'+LI.calendar+'</span>'+
    '<div class="trk__body"><h3 class="list__name" dir="auto">'+esc(title(c))+'</h3><span class="trk__meta">'+esc(from+" · "+when)+'</span></div>'+
    (c.id ? '<span class="list__actions"><button type="button" class="btn btn--sm" id="con-off-'+i+'" data-off="'+esc(c.id)+'" aria-label="'+esc(t.disconnectOne(title(c)))+'">'+t.disconnect+'</button></span>' : "")+'</div>'+
    problem + c.calendars.map((k, n) => calRow(k, "con-"+i+"-"+n)).join("")+'</div>';
}

function flowHtml(){
  if (!flow) return "";
  const btn = (id, label, cls = "") => '<button type="button" class="btn'+cls+'" id="'+id+'">'+label+'</button>';
  const waiting = flow.state === "waiting";
  return '<div class="list con-flow" id="con-flow" tabindex="-1" role="group" aria-label="'+t.flow+'">'+(waiting ?
    '<p class="con-flow__text">'+t.flowText+'</p>'+
    '<p class="con-flow__code" id="con-code">'+esc(flow.code)+'</p>'+
    '<div class="con__btns"><a class="btn btn--primary" href="'+esc(flow.url)+'" target="_blank" rel="noopener">'+t.flowOpen+'</a>'+btn("con-copy", t.flowCopy)+btn("con-cancel", t.cancel)+'</div>'+
    '<p class="st-hint">'+t.flowWait+' <button type="button" class="con__link" id="con-link">'+t.flowLink+'</button></p>'
    : '<p class="disp-hint disp-hint--warn">'+t.ended[flow.state]+'</p>'+
    '<div class="con__btns">'+(flow.state === "blocked" ? "" : btn("con-retry", t.retry, " btn--primary"))+btn("con-link", t.flowLink)+btn("con-cancel", t.close)+'</div>')+'</div>';
}

function pageHtml({ result, flow, boxes }){
  const adds = Object.keys(t.guides).map(id => '<button type="button" class="btn" id="con-add-'+id+'" data-add="'+id+'">'+(NAMES[id] || t.other)+'</button>').join("");
  return '<h2 class="st-section__title sr-only">'+t.title+'</h2>'+
    '<p class="st-hint profile__note">'+t.note+'</p>'+result+
    '<div class="con__btns con__adds" role="group" aria-label="'+t.add+'">'+adds+'</div>'+flow+boxes;
}
function draw(){
  const box = $("profile-connections");
  keepFocus(box, () => setBoxHtml(box, page.html({
    result: result ? '<p class="disp-hint disp-hint--warn" id="con-result" role="alert">'+t.results[result]+'</p>' : "",
    flow: '<div id="con-live" role="status">'+flowHtml()+'</div>',
    boxes: data.connections.map(boxHtml).join(""),
    flowing: !!flow, google: data.google, connections: data.connections,
  })));
}

export async function loadConnections(){
  const first = !data;
  const [d, f] = await Promise.all([api.getLatest("connections", URL_BASE), api.getLatest("outlook", FLOW)]);
  data = d;
  setFlow(f);
  if (!first) return;
  const link = draft(DRAFT);
  if (!result && !confirmedFor(URL_BASE) && !confirmedFor(FLOW)) return;
  $("profile-connections").scrollIntoView({ block: "start" });
  if (link) askLink(link.provider, link.url);
}

function setFlow(f){
  flow = f;
  if (f && f.state === "connected"){
    flow = null;
    result = "";
    page.say(t.outlookOn);
    // Clear it first, then load: otherwise "connected" would come right back.
    api.del(FLOW).then(() => reload(), () => {});
  }
  draw();
}

/* ---------------- Connecting ---------------- */
function askLink(id, value){
  const g = t.guides[id];
  openModal({
    title: id === "other" ? t.askOther : t.askTitle(NAMES[id]),
    text: data[id] === false ? t.askNoSignIn(NAMES[id]) : "", steps: g.steps.map(s => s.replace("{address}", location.host + "/settings/calendars")), warn: g.warn,
    field: { label: t.askLabel, value, placeholder: id === "apple" ? "webcal://…" : "https://…", required: t.askEmpty },
    okLabel: t.askOk,
    onOk: async url => {
      const body = { provider: id, url };
      result = "";   // how the attempt before ended no longer counts
      draft(DRAFT, body);
      try { await api.post(URL_BASE, body); }
      catch(x){
        if (x.code !== "reauth_required") draft(DRAFT);
        return x.message;
      }
      draft(DRAFT);
      page.say(t.linked);
      await reload();
      return null;
    },
  });
}

/** Google's answer appears in the address only once. */
function readResult(){
  const end = new URLSearchParams(location.search).get("calendar");
  if (!end) return;
  globalThis.history.replaceState(globalThis.history.state, "", location.pathname);
  if (end === "connected") page.say(t.googleOn);
  else result = Object.hasOwn(t.results, end) ? end : "google";
}

async function startOutlook(connection){
  result = "";
  api.cancel("outlook");
  const r = await api.mutate(t.connecting, "POST", FLOW, connection ? { connection } : {});
  if (!r.ok) return;
  setFlow(r.data);
  const box = $("con-flow");
  if (box){ box.focus({ preventScroll: true }); box.scrollIntoView({ block: "nearest" }); }
}

async function closeFlow(){
  api.cancel("outlook");
  flow = null; draw();
  $("con-add-outlook").focus({ preventScroll: true });
  await api.mutate(t.cancelling, "DELETE", FLOW);
}

/* navigator.clipboard needs https; on the home network PiDash mostly runs over http. */
function copyCode(){
  const range = document.createRange(), sel = document.getSelection();
  range.selectNodeContents($("con-code"));
  sel.removeAllRanges(); sel.addRange(range);
  let ok = false;
  try { ok = document.execCommand("copy"); } catch(_){ /* stays selected */ }
  toast.show(ok ? t.copied : t.selected, ok ? "ok" : "");
}

function askRemove(c){
  openModal({
    title: t.disconnectAsk(title(c)),
    text: t.disconnectText + " " + (c.kind !== "account" ? t.guides[c.provider].off : c.provider === "google" ? t.offGoogle : t.offMicrosoft),
    okLabel: t.disconnect, danger: true,
    onOk: async () => {
      let r;
      try { r = await api.del(URL_BASE + "/" + c.id); } catch(x){ return x.message; }
      if (r && r.revoked === false) toast.show(t.notRevoked, "err");
      await reload();
      return null;
    },
  });
}

/** Switch: takes effect at once. Send one after the other, because every call lists everything that is off. */
function toggle(input){
  const [, i, n] = input.id.split("-"), con = data.connections[i], cal = con.calendars[n];
  api.cancel("connections");   // a running response does not know the change yet
  const want = cal.selected = input.checked;
  saving = saving.then(async () => {
    const off = con.calendars.filter(c => !c.selected).map(c => c.id);
    const r = await api.mutate(t.saving, "PUT", URL_BASE + "/" + con.id, { off });
    if (r.ok || cal.selected !== want) return;
    cal.selected = !want;
    const now = $(input.id);
    if (now) now.checked = !want;
  });
}

function onClick(e){
  const btn = e.target.closest("button");
  if (!btn) return;
  const { add, off, again } = btn.dataset;
  if (add === "outlook" && data.outlook) startOutlook();
  else if (add === "google" && data.google) location.assign(GOOGLE);
  else if (add) askLink(add);
  else if (off) askRemove(data.connections.find(c => c.id === off));
  else if (again) data.connections.find(c => c.id === again).provider === "google" ? location.assign(GOOGLE) : startOutlook(again);
  else if (btn.id === "con-copy") copyCode();
  else if (btn.id === "con-cancel") closeFlow();
  else if (btn.id === "con-retry") startOutlook();
  else if (btn.id === "con-link") closeFlow().then(() => askLink("outlook"));
}

export function initConnections(load, other = {}){
  reload = load;
  page = { ...page, ...other };
  readResult();
  const box = $("profile-connections");
  box.addEventListener("click", onClick);
  box.addEventListener("change", e => { if (e.target.dataset.cal) toggle(e.target); });
  every(3000, async () => setFlow(await api.getLatest("outlook", FLOW)), () => !!flow && flow.state === "waiting" && page.visible());
  // Just connected: the calendars arrive within a few seconds.
  every(2000, () => reload(), () => !!data && !api.pending() && page.visible() && data.connections.some(c => !c.last_sync && !c.problem));
}
