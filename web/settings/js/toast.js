/* toast.js – small, non-blocking message for errors and feedback, centered at the bottom and read
   aloud (role=status). It is styled inline with palette variables. */
export const toast = (() => {
  // Two permanent live regions (status/alert): screen readers often do not announce a role change on
  // the same element.
  const hosts = {}, timers = {};
  const BASE = "position:fixed;left:50%;bottom:var(--toast-bottom);transform:translateX(-50%);z-index:1200;" +
    "max-width:min(92vw,520px);padding:10px 16px;border-radius:var(--radius);font-size:14px;line-height:1.4;" +
    "background:var(--canvas-default);color:var(--fg-default);border:1px solid var(--border-default);" +
    "box-shadow:0 4px 16px rgba(0,0,0,.18)";
  const ERR = ";border-color:var(--danger-fg);color:var(--danger-fg)";
  function ensure(kind){
    const h = hosts[kind];
    if (h && h.isConnected) return h;
    const el = document.createElement("div");
    el.className = "pd-toast";
    el.setAttribute("role", kind === "err" ? "alert" : "status");
    el.setAttribute("aria-live", kind === "err" ? "assertive" : "polite");
    el.style.cssText = BASE + (kind === "err" ? ERR : "") + ";display:none";
    document.body.appendChild(el);
    return (hosts[kind] = el);
  }
  /** kind: "err" | "ok" | undefined. A new message replaces the old one. */
  function show(msg, kind){
    const k = kind === "err" ? "err" : "ok";
    const other = hosts[k === "err" ? "ok" : "err"];
    if (other) other.style.display = "none";
    const el = ensure(k);
    el.textContent = msg;
    el.style.cssText = BASE + (k === "err" ? ERR : "");
    clearTimeout(timers[k]);
    timers[k] = setTimeout(() => { el.style.display = "none"; }, k === "err" ? 6000 : 3500);
  }
  return { show };
})();
