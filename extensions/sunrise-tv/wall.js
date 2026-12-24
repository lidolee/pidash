/* wall.js – on the wall page ("/" only): tells the background whether Sunrise TV should be
   open. The wall writes the id of the opening to <html data-sunrise>, empty = closed. Runs on
   every http start page and does nothing outside the home network. */
if (location.pathname === "/" && pidashLocal(location.origin)) {
  const html = document.documentElement;
  /** Proof for the frame on sunrisetv.ch, where Chrome sends no PiDash cookie. `null` when
      PiDash runs without a login; `undefined` when it cannot be fetched. */
  const pass = () => fetch("/api/v1/login/screen/frame", { method: "POST" })
    .then(r => r.ok ? r.json() : {}).then(r => r.token, () => undefined);
  const tell = async () => {
    if (html.dataset.sunrise === undefined) return;   // no connection to the Pi yet
    const token = html.dataset.sunrise ? await pass() : undefined;
    chrome.runtime.sendMessage({ type: "wall", open: html.dataset.sunrise || null, token }).catch(() => {});
  };
  new MutationObserver(tell).observe(html, { attributes: true, attributeFilter: ["data-sunrise"] });
  tell();
}
