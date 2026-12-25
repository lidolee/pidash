/* message.js – the bar at the bottom of the settings. */
import { $ } from "./dom.js";

const SAVED_MS = 4000;
let timer = null;
/** Shows `text`; "ok" disappears by itself. */
export function setMsg(text, cls){
  const m = $("msg"); m.textContent = text; m.className = cls || "";
  clearTimeout(timer);
  if (cls === "ok") timer = setTimeout(() => setMsg(""), SAVED_MS);
}
