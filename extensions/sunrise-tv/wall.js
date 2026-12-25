/* wall.js – on the wall page ("/" only): tells the background whether Sunrise TV should be
   open. The wall writes the id of the opening to <html data-sunrise>, empty = closed. Runs on
   every http start page and does nothing outside the home network. */
if (location.pathname === "/" && pidashLocal(location.origin)) {
  const TELL_MS = 60000, REPORT_MS = 3600000;
  const html = document.documentElement;
  /** An update puts the new wall.js into the open page, next to this one: the last one counts. */
  const mine = html.dataset.pidashTv = String(Math.random());
  let reportedAt = -Infinity;

  const post = (path, body) => fetch("/api/v1" + path, {
    method: "POST", ...body && { headers: { "content-type": "application/json" }, body: JSON.stringify(body) },
  });
  /** Proof for the frame on sunrisetv.ch, where Chrome sends no PiDash cookie. `null` when
      PiDash runs without a login; `undefined` when it cannot be fetched. */
  const pass = () => post("/login/screen/frame").then(r => r.ok ? r.json() : {}).then(r => r.token, () => undefined);
  const send = m => chrome.runtime.sendMessage(m).catch(() => {});

  /** Which version runs here? PiDash tells the owner about an old one, and knows a newer one. */
  async function report() {
    if (Date.now() - reportedAt < REPORT_MS) return;
    reportedAt = Date.now();
    const { version } = chrome.runtime.getManifest();
    const r = await post("/sunrise/extension", { version }).then(r => r.ok ? r.json() : {}, () => null);
    if (!r) reportedAt = -Infinity;
    else if (r.update) send({ type: "outdated" });
  }

  const tell = async changed => {
    if (html.dataset.pidashTv !== mine) { clearInterval(timer); observer.disconnect(); return; }
    const open = html.dataset.sunrise;
    if (open === undefined) return;   // no connection to the Pi yet
    // Cut off from an extension that was replaced, and nobody took over: start again.
    if (!chrome.runtime?.id) { if (open) location.reload(); return; }
    report();
    // Also when nothing changed: the proof may have been missing the last time.
    if (open) { const token = await pass(); send({ type: "wall", open, token }); }
    else if (changed) send({ type: "wall", open: null });
  };
  chrome.runtime.onMessage.addListener((m, _sender, reply) => {
    if (m.type !== "proof") return false;
    pass().then(token => reply({ token }));
    return true;
  });
  const observer = new MutationObserver(() => tell(true)), timer = setInterval(tell, TELL_MS);
  observer.observe(html, { attributes: true, attributeFilter: ["data-sunrise"] });
  tell(true);
}
