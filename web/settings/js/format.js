/* format.js – pure formatters (time, duration, names, picture of a song) without state. */
import { T } from "./i18n.js";
import { esc } from "./dom.js";
import { ytPicture } from "./titles.js";

export function fmtDur(sec){
  sec = Math.max(0, Math.round(Number(sec)||0));
  const m = Math.floor(sec/60), s = sec%60;
  return m + ":" + String(s).padStart(2,"0");
}
export function ytThumb(t){
  if (t && t.thumb) return t.thumb;                       // backend-provided full URL wins
  const id = t && (typeof t === "string" ? t : t.yt_id);
  return ytPicture(id);
}
/** Picture of a song row with its length; `t` as for ytThumb, `attrs` = more for the image. */
export function songThumb(t, sec, attrs = ""){
  const url = ytThumb(t);
  return '<div class="trk__thumb">'+(url ? '<img src="'+esc(url)+'" alt="" loading="lazy" referrerpolicy="no-referrer" '+attrs+'onerror="this.remove()">' : '')+
    (sec != null ? '<span class="dur">'+fmtDur(sec)+'</span>' : '')+'</div>';
}
export function fmtTs(sec){
  const d = new Date(sec*1000), p = n => String(n).padStart(2,"0");
  const t = p(d.getHours())+":"+p(d.getMinutes())+":"+p(d.getSeconds());
  return (d.toDateString()===new Date().toDateString())
    ? t : (d.toLocaleDateString(T.locale, { day: "numeric", month: "short" })+" "+t);
}
/** Date and time written out ("3 Nov 2026, 14:05"). */
export const fmtDay = (sec, more = { timeStyle: "short" }) => new Date(sec*1000).toLocaleString(T.locale, { dateStyle: "medium", ...more });
/** "0.14.0" of a package version such as 0.14.0-1.el10: what follows names the build, not the version. */
export const version = v => String(v ?? "").replace(/-\d[\w.]*$/, "");
/** "in 2 h 5 min" */
export function inTime(min){
  const h = Math.floor(min / 60), m = min % 60;
  return !h ? T.inM(m) : m ? T.inHm({ h, m }) : T.inH(h);
}
export function ago(s){
  if (s < 60) return T.agoNow;
  return s < 3600 ? T.agoMin(Math.floor(s/60)) : s < 86400 ? T.agoHour(Math.floor(s/3600)) : T.agoDay(Math.floor(s/86400));
}
/** Accessible name of a button that every row has: what it does, and with which one. */
export const named = (action, name) => name ? action + ": " + name : action;
/** "Repeat on" etc. for the switches of a playlist. */
export const modeText = (loop, on) => loop ? (on ? T.repeatOn : T.repeatOff) : on ? T.shuffleOn : T.shuffleOff;
export function n1(x){ return (Number.isFinite(x) ? x : 0).toFixed(1); }
export function fmtUptime(sec){
  sec = Math.floor(Number(sec) || 0);
  const d = Math.floor(sec/86400), h = Math.floor(sec%86400/3600), m = Math.floor(sec%3600/60);
  const p = []; if (d) p.push(T.sys.upDays(d)); if (h || d) p.push(T.sys.upHours(h)); p.push(T.sys.upMinutes(m));
  return p.join(" ");
}
