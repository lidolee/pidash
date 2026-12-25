/* look.js – changes the font (app and wall) and the color (app) of a page that is open. A page that
   loads has both in its HTML already (src/appearance.rs). */
const sheets=()=>[...document.querySelectorAll("link[data-font]")];

/** `id` = id of the font; null = the wall's built-in one. The old font stays until the new
 *  stylesheet has arrived. */
export function useFont(id){
  if(!id) return sheets().forEach(l=>l.remove());
  const url="/fonts/"+id+".css", now=sheets().pop();
  if(now&&now.getAttribute("href").endsWith(url)) return;
  const link=document.createElement("link");
  link.rel="stylesheet"; link.dataset.font=""; link.href=url;
  link.onload=()=>{ const all=sheets(); all.slice(0,all.indexOf(link)).forEach(l=>l.remove()); };
  link.onerror=()=>link.remove();
  document.head.append(link);
}

/** Color of the app, "#rrggbb" or "" for the default (settings.css). */
export function useAccent(color){
  const root=document.documentElement;
  root.toggleAttribute("data-accent",!!color);
  if(color) root.style.setProperty("--pick",color); else root.style.removeProperty("--pick");
}
