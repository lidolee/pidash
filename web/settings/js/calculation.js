/* calculation.js – names of the calculation methods for the settings and the setup wizard; the
   server only names ids. */
import { T } from "./i18n.js";

/** Without its angles, e.g. "Türkiye, Diyanet". */
export const methodName = m => T.start.methods[m.key] || m.key;
/** Name and angles, e.g. "Türkiye, Diyanet (18° / 17°)". */
export const methodLabel = m => methodName(m) + " (" + m.fajr_angle + "° / " + (m.isha_minutes ? T.start.calc.after(m.isha_minutes) : m.isha_angle + "°") + ")";

const MINUTES = ["fajr", "sunrise", "dhuhr", "asr", "maghrib", "isha"];
/** Which method from `list` the settings `s` contain; "" = custom values (config.rs, method_key). */
export function methodKey(s, list){
  if (s.calculation) return s.calculation;
  const same = m => m.key === "pidash" && m.fajr_angle === s.fajr_angle && m.isha_angle === s.isha_angle && MINUTES.every((k, i) => s["adj_" + k] === m.corrections[i]);
  return list.some(same) ? "pidash" : "";
}
