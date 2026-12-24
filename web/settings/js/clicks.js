/* clicks.js – one click listener for all pages. The order matters: menus and buttons first, the row
   they are in last. Every area registers its own buttons. */

const handlers = [];
let listening = false;

/** `fn(event)` returns `true` if the click belonged to it. `last`: only after all others. */
export function onClick(fn, last = false){
  handlers.push({ fn, last });
  handlers.sort((a, b) => a.last - b.last);   // stable: otherwise the order of registration applies
  if (listening) return;
  listening = true;
  document.addEventListener("click", e => { handlers.some(h => h.fn(e)); });
}
