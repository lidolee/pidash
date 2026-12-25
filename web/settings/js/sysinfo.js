/* sysinfo.js – system resources (read-only: /api/v1/system) with the components
   sys-grid/sys-tile/sys-bar. Fill = percent (temperature scale 0–100 °C); the value is always
   written as text (not color alone). `null` from the endpoint stays `null` ("n/a", no bar) and is
   never turned into "0.0". */
import { T } from "./i18n.js";
import { $, esc, mutedBox, setBoxHtml } from "./dom.js";
import { n1, fmtDay, fmtUptime, version } from "./format.js";
import { api } from "./api.js";

function sysLevel(p){ return p > 90 ? "danger" : (p > 75 ? "warn" : "ok"); }
function sysBar(label, pct){
  const p = Math.max(0, Math.min(100, Number(pct)));
  return '<div class="sys-bar" role="meter" aria-label="' + esc(label) + '"' +
      ' aria-valuenow="' + p.toFixed(0) + '" aria-valuemin="0" aria-valuemax="100">' +
    '<div class="sys-bar__fill sys-bar--' + sysLevel(p) + '" style="width:' + p.toFixed(1) + '%"></div>' +
  '</div>';
}
function sysTile(label, numText, unit, pct, sub){
  const val = (numText === null)
    ? '<span class="sys-tile__na">'+esc(T.notAvailable)+'</span>'
    : esc(numText) + (unit ? ' <span class="sys-tile__unit">' + esc(unit) + '</span>' : '');
  const bar = Number.isFinite(pct) ? sysBar(label, pct) : '';
  const subEl = sub ? '<span class="sys-tile__sub">' + esc(sub) + '</span>' : '';
  return '<div class="sys-tile">' +
    '<span class="sys-tile__label">' + esc(label) + '</span>' +
    '<span class="sys-tile__value">' + val + '</span>' +
    bar + subEl +
  '</div>';
}
let drawn = false;
export async function loadSystem(){
  const box = $("sys-box");
  let d;
  try { d = await api.getLatest("system", "/api/v1/system"); }
  catch(e){
    if (e.aborted || (drawn && !e.lasting)) return;   // a dropout: the last values stay
    drawn = false;
    // /proc unreadable -> 503 in the {"error":{"message":…}} envelope.
    setBoxHtml(box, mutedBox(e.status ? (e.message || ("HTTP " + e.status)) : T.netLoadFailed));
    return;
  }
  const status = await api.getLatest("disk", "/api/v1/status").catch(() => null), disk = status && status.media_disk;
  const media = disk ? n1(disk.avail_bytes / 1e9) + " " + T.kpi.free : T.notAvailable;
  if (!d || typeof d !== "object"){ setBoxHtml(box, mutedBox(T.unreadable)); return; }
  drawn = true;
  // `null` stays "n/a": every source is independent.
  const tempNa = (d.temp_celsius == null);
  const memSub = (d.mem_used_mb == null || d.mem_total_mb == null)
    ? "–" : n1(d.mem_used_mb / 1024) + " / " + n1(d.mem_total_mb / 1024) + " GB";
  const diskSub = (d.disk_used_gb == null || d.disk_total_gb == null)
    ? "–" : n1(d.disk_used_gb) + " / " + n1(d.disk_total_gb) + " GB";
  setBoxHtml(box,
    '<div class="sys-grid">' +
      sysTile(T.sys.cpu, d.cpu_percent == null ? null : n1(d.cpu_percent), "%",
        d.cpu_percent, T.sys.load) +
      sysTile(T.sys.memory, d.mem_percent == null ? null : n1(d.mem_percent), "%",
        d.mem_percent, memSub) +
      sysTile(T.sys.disk, d.disk_percent == null ? null : n1(d.disk_percent), "%",
        d.disk_percent, diskSub) +
      sysTile(T.sys.temperature, tempNa ? null : n1(d.temp_celsius), "°C",
        tempNa ? null : d.temp_celsius, tempNa ? T.sys.sensorNa : T.sys.cpuSensor) +
    '</div>');
  const det = $("sys-details");
  if (det) setBoxHtml(det, '<dl class="sysdl">' +
    sysRow(T.sys.pidash, version(d.version)) +
    sysRow(T.sys.rollout, d.deployed_at != null ? fmtDay(d.deployed_at) : null) +
    sysRow(T.sys.os, d.os) +
    sysRow(T.sys.kernel, d.kernel) +
    sysRow(T.sys.cpuModel, d.cpu_model) +
    sysRow(T.sys.cores, d.cores) +
    sysRow(T.sys.arch, d.arch) +
    sysRow(T.sys.hostname, d.hostname) +
    sysRow(T.sys.ip, (d.ip && d.ip !== "unbekannt" && d.ip !== "unknown") ? d.ip : null) +
    sysRow(T.sys.uptime, d.uptime_s != null ? fmtUptime(d.uptime_s) : null) +
    sysRow(T.kpi.disk, media) +
  '</dl>');
}
function sysRow(label, val){
  return (val == null || val === "") ? "" :
    '<div class="sysdl__row"><dt>' + esc(label) + '</dt><dd>' + esc(String(val)) + '</dd></div>';
}
