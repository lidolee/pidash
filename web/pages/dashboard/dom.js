/* dom.js – small helpers for the dashboard modules. */
export const $=id=>document.getElementById(id);
export const pad=n=>String(n).padStart(2,"0");

/* Write only on change: the kiosk runs for weeks, and every write costs layout and paint (for
   #warn even a new announcement), even with the same value. */
export function setText(el,s){
  s=s==null?"":String(s);          // like the DOM assignment itself
  if(el.textContent!==s) el.textContent=s;
}
/* Own memory: el.style.width returns the value normalized ("12.30%" -> "12.3%"). */
const widths=new WeakMap();
export function setWidth(el,w){
  if(widths.get(el)!==w){ el.style.width=w; widths.set(el,w); }
}
