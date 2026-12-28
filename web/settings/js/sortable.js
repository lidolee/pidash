/* sortable.js – generic sorting of cards and rows with pointer events (mouse and touch; native
   HTML5 drag and drop does not work on the Pi's touchscreen). One delegated listener on the
   container survives the innerHTML rebuild of the children.
   o: { itemSel, handleSel, idOf(el), commit(order) -> Promise<bool>, reload() -> Promise,
        reveal(target) – optional: show hidden entries before moving
        (dragging: without a target; arrow key: the entry to swap with) }
   - Dragging the handle reorders the DOM live.
   - Keyboard: focus the handle (tabindex=0), arrow up/down moves it.
   - If commit fails (false), the previous order is restored.
   - sortable.busy() is true while dragging or saving: rebuilds wait. */
import { holdReload } from "./new-version.js";

export const sortable = (() => {
  let active = 0;
  holdReload(() => active > 0);   // a reload in the middle of a drag would lose the new order
  function attach(container, o){
    if (!container || container._sortable) return;
    container._sortable = true;
    const items = () => [...container.querySelectorAll(o.itemSel)];
    const ids = list => list.map(o.idOf);
    const sameOrder = (a, b) => a.length === b.length && a.every((v, i) => v === b[i]);

    async function persist(before, parent){
      const order = ids(items());
      if (sameOrder(order, ids(before))) return;
      active++;
      let ok = false;
      try { ok = await o.commit(order); } catch(_){ ok = false; }
      if (!ok) before.forEach(el => { if (el.parentNode === parent) parent.appendChild(el); });
      active--;
      if (o.reload) await o.reload();
    }

    function place(item, y){
      const others = items().filter(c => c !== item);
      for (const c of others){
        const r = c.getBoundingClientRect();
        if (y < r.top + r.height / 2){
          if (item.nextElementSibling !== c) c.parentNode.insertBefore(item, c);
          return;
        }
      }
      const last = others[others.length - 1];
      if (last && last.nextSibling !== item) last.parentNode.insertBefore(item, last.nextSibling);
    }

    container.addEventListener("pointerdown", e => {
      if (e.button != null && e.button > 0) return;     // primary only (left button/touch)
      const handle = e.target.closest(o.handleSel);
      if (!handle || !container.contains(handle)) return;
      const item = handle.closest(o.itemSel);
      if (!item) return;
      const before = items(), parent = item.parentNode, startY = e.clientY, pid = e.pointerId;
      let moved = false;
      active++;
      try { handle.setPointerCapture(pid); } catch(_){ /* capture unavailable: dragging works anyway */ }
      const onMove = ev => {
        if (ev.pointerId !== pid) return;
        if (!moved){
          if (Math.abs(ev.clientY - startY) < 5) return;   // threshold: tap, not a drag
          moved = true; item.classList.add("dragging");
          if (o.reveal) o.reveal();   // hidden rows have no position to sort by
        }
        ev.preventDefault();
        place(item, ev.clientY);
      };
      const onUp = async ev => {
        if (ev && ev.pointerId !== pid) return;
        document.removeEventListener("pointermove", onMove);
        document.removeEventListener("pointerup", onUp);
        document.removeEventListener("pointercancel", onUp);
        // Release the capture explicitly.
        try { if (handle.hasPointerCapture(pid)) handle.releasePointerCapture(pid); } catch(_){ /* already released */ }
        item.classList.remove("dragging");
        active--;
        if (moved) await persist(before, parent);
      };
      document.addEventListener("pointermove", onMove);
      document.addEventListener("pointerup", onUp);
      document.addEventListener("pointercancel", onUp);
      e.preventDefault();
    });

    // Keyboard alternative to dragging.
    container.addEventListener("keydown", async e => {
      if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
      const handle = e.target.closest(o.handleSel);
      if (!handle || !container.contains(handle)) return;
      const item = handle.closest(o.itemSel);
      if (!item) return;
      e.preventDefault();
      const list = items(), i = list.indexOf(item), j = e.key === "ArrowUp" ? i - 1 : i + 1;
      if (j < 0 || j >= list.length) return;
      if (o.reveal) o.reveal(list[j]);
      const before = list, parent = item.parentNode;
      if (e.key === "ArrowUp") parent.insertBefore(item, list[j]);
      else parent.insertBefore(item, list[j].nextSibling);
      handle.focus();
      await persist(before, parent);
      // The rebuild after saving replaces the handle -> return the focus, unless it has moved
      // elsewhere meanwhile.
      const a = document.activeElement;
      if (a && a !== document.body && a !== handle) return;
      const again = [...container.querySelectorAll(o.itemSel)].find(el => o.idOf(el) === o.idOf(item));
      const h = again && again.querySelector(o.handleSel);
      if (h) h.focus({ preventScroll: true });
    });

    // A click on the handle must not trigger the expand/collapse toggle of the head.
    container.addEventListener("click", e => { if (e.target.closest(o.handleSel)) e.stopPropagation(); });
  }
  return { attach, busy: () => active > 0 };
})();
