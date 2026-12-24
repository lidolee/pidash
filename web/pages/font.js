/* font.js – changes the font of an open page (app and wall). On load it is already in the HTML
   (src/api/appearance.rs). */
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
