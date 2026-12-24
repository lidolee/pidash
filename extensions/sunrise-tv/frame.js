/* frame.js – shows Sunrise TV in the picture area of the PiDash wall.

   The wall (/?sunrise=1) covers the whole page as an iframe and reports where its picture area
   is. A hole is cut there and Sunrise's picture is moved right behind it. Everything is
   controlled in PiDash; a click into the picture shows Sunrise's own interface, for example to
   log in or for movies, until someone picks a channel or nothing is used for PEEK_MS. */
(() => {
  const PEEK_MS = 60000;
  const BARE = "html{overflow:hidden!important}";   // no scroll bar next to the wall

  function createFrame(server) {
    const cover = document.createElement("div"), wall = document.createElement("iframe");
    const glass = document.createElement("div"), css = document.createElement("style");
    cover.style.cssText = "position:fixed;inset:0;z-index:2147483646;background:#000";
    glass.style.cssText = "position:fixed;z-index:2147483647;display:none";
    wall.style.cssText = "position:absolute;inset:0;width:100%;height:100%;border:0";
    wall.src = server + "/?sunrise=1";
    cover.append(wall);
    document.documentElement.append(css, cover, glass);

    let hole = null, peekUntil = 0, dx = 0, dy = 0, shown = "", placed = "", broken = false;
    const tell = () => wall.contentWindow && wall.contentWindow.postMessage({ pidash: "screen", failed: broken }, server);
    addEventListener("message", e => {
      const m = e.data;
      if (e.source !== wall.contentWindow || e.origin !== server || !m || m.pidash !== "frame") return;
      if ([m.x, m.y, m.w, m.h, m.radius].every(Number.isFinite) && m.w > 0 && m.h > 0) { hole = m; placed = ""; }
      tell();
    });
    glass.addEventListener("click", e => { if (e.isTrusted) peekUntil = Date.now() + PEEK_MS; });
    for (const type of ["pointerdown", "keydown"])
      addEventListener(type, e => { if (e.isTrusted && peekUntil) peekUntil = Date.now() + PEEK_MS; }, true);

    const outline = ({ x, y, w, h, radius: r }) => {
      const a = (ex, ey) => `A${r} ${r} 0 0 1 ${ex} ${ey}`;
      return `M0 0H${innerWidth}V${innerHeight}H0ZM${x + r} ${y}H${x + w - r}${a(x + w, y + r)}V${y + h - r}${a(x + w - r, y + h)}H${x + r}${a(x, y + h - r)}V${y + r}${a(x + r, y)}Z`;
    };

    /** Place the picture exactly behind the hole. Ancestors with a `transform` shift the
        reference point: measure and compensate. */
    function place(video) {
      const key = JSON.stringify(hole) + innerWidth + "x" + innerHeight;
      const r = video.getBoundingClientRect();
      const off = [hole.x - r.left, hole.y - r.top];
      if (placed === key && Math.abs(off[0]) < 1 && Math.abs(off[1]) < 1) return;
      if (placed === key) { dx += off[0]; dy += off[1]; } else { dx = dy = 0; }
      placed = key;
      css.textContent = BARE + `video{position:fixed!important;left:${hole.x + dx}px!important;top:${hole.y + dy}px!important;` +
        `width:${hole.w}px!important;height:${hole.h}px!important;max-width:none!important;max-height:none!important;` +
        "transform:none!important;clip-path:none!important;object-fit:contain!important}";
    }

    return {
      /** On every tick: `video` = the playing player or null. */
      update(video) {
        if (Date.now() > peekUntil) this.back();
        const peek = !!peekUntil, open = !peek && !!video && !!hole;
        const want = [peek, open, open && JSON.stringify(hole), innerWidth, innerHeight].join();
        if (open) { place(video); place(video); } else { css.textContent = peek ? "" : BARE; placed = ""; }
        if (want === shown) return;
        shown = want;
        cover.style.display = peek ? "none" : "";
        cover.style.clipPath = open ? `path(evenodd,"${outline(hole)}")` : "";
        glass.style.display = peek || !hole ? "none" : "";
        if (hole) Object.assign(glass.style, { left: hole.x + "px", top: hole.y + "px", width: hole.w + "px", height: hole.h + "px" });
      },
      /** Channel changed: show the wall again. The page's fullscreen would cover it. */
      back() {
        if (peekUntil && document.fullscreenElement) document.exitFullscreen().catch(() => {});
        peekUntil = 0;
      },
      /** This screen gets no picture; the wall says so. */
      failed(yes) { broken = yes; tell(); },
    };
  }

  globalThis.PidashFrame = { createFrame };
})();
