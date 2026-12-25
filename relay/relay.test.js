// The relay page: redirects only into the home network, and only what it started itself.
// Browser and Google are mocked.
const html = await Deno.readTextFile(new URL("./index.html", import.meta.url));
const code = /<script>([\s\S]*)<\/script>/.exec(html)[1];
// The script is a single async call: its result tells when it is done.
const run = "return " + code.slice(code.indexOf("(async () => {"));
const PAGE = "https://relay.example/pidash/";
const SEED = "5".repeat(64), RANDOM = "a".repeat(64);

function same(a, b, msg) { if (a !== b) throw new Error(`${msg}: ${a} instead of ${b}`); }
function area() {
  const m = new Map();
  return { m, getItem: k => m.has(k) ? m.get(k) : null, setItem: (k, v) => void m.set(k, v), removeItem: k => void m.delete(k) };
}
const browser = () => ({ local: area(), session: area() });

/** Opens the page; `click`: the person confirms the address shown. */
async function open(b, url, { click = true, framed = false, trusted = true, lang = "en-GB", spot = null } = {}) {
  const u = new URL(url, PAGE), out = { to: null, asked: false, cleared: null };
  const els = {};
  let ask;
  const asks = new Promise(r => ask = r);
  const $ = id => els[id] ??= { hidden: true, textContent: "", addEventListener(_t, f) { this.f = f; ask(); } };
  const location = { hash: u.hash, search: u.search, pathname: u.pathname, origin: u.origin, replace: to => out.to = to };
  const self = {}, history = { replaceState: (_a, _b, to) => out.cleared = to };
  const names = ["location", "history", "document", "sessionStorage", "localStorage", "top", "self", "navigator"];
  const done = new Function(...names, run)(location, history, { getElementById: $, documentElement: out.root = {} }, b.session, b.local, framed ? {} : self, self, { language: lang, geolocation: { getCurrentPosition: (yes, no, how) => { out.located = how; spot ? yes({ coords: spot }) : no({ code: 1 }); } } });
  await Promise.race([done, asks]);   // done, or the page waits for the click
  if (els.go && els.go.f) {
    out.asked = true; out.where = els.where.textContent; out.button = els.go.textContent;
    if (click) els.go.f({ isTrusted: trusted });
    // Nothing may happen without a real click; there is no event for that, only a short wait.
    await (click && trusted ? done : Promise.race([done, new Promise(r => setTimeout(r, 10))]));
  }
  out.text = els.text && els.text.textContent;
  return out;
}
const start = (host, extra = {}) => "#" + new URLSearchParams({ client_id: "id-1", scope: "openid email", state: RANDOM + "~" + host, nonce: "n", seed: SEED, ...extra });
const google = to => { const u = new URL(to); same(u.origin + u.pathname, "https://accounts.google.com/o/oauth2/v2/auth", "Google"); return u.searchParams; };
const back = (q, extra = { code: "c0de" }) => "?" + new URLSearchParams({ state: q.get("state"), iss: "https://accounts.google.com", ...extra });

Deno.test("there and back: one click per device, the rest by itself", async () => {
  const b = browser();
  const a = await open(b, start("192.168.1.20"));
  same(a.asked, true, "new address asks");
  same(a.where, "192.168.1.20", "address in large type");
  same(a.button, "Continue to PiDash at 192.168.1.20", "button");
  same(a.cleared, "/pidash/", "removed from the address");
  const q = google(a.to);
  same(q.get("prompt"), "select_account consent", "nothing passes silently");
  same(q.get("access_type"), "offline", "offline access");
  same(q.has("login_hint"), false, "no account preselected");
  same(q.get("redirect_uri"), PAGE, "redirect address");
  same(q.get("code_challenge_method"), "S256", "PKCE");
  const r = await open(b, back(q));
  const to = new URL(r.to);
  same(to.origin + to.pathname, "http://192.168.1.20/login/google/callback", "target");
  same(to.searchParams.get("state"), RANDOM + "~192.168.1.20", "state unchanged");
  same(to.searchParams.get("code"), "c0de", "code");
  same(r.asked, false, "back without a click");
  same(r.cleared, "/pidash/", "code removed from the address");
  same((await open(b, start("192.168.1.20"))).asked, false, "no click the second time");
  same((await open(b, start("192.168.1.21"))).asked, true, "another device asks again");
});

// src/login/flow.rs checks the same values.
Deno.test("the PKCE proof belongs to the target address, computed exactly as on the device", async () => {
  const challenge = async host => google((await open(browser(), start(host))).to).get("code_challenge");
  same(await challenge("192.168.1.20"), "Y95tVJYo92gHlUc6Ssfs_wSegxqLwnyOBrzgl_y_O4k", "known value");
  same(await challenge("192.168.1.66") === await challenge("192.168.1.20"), false, "other address");
});

Deno.test("ATTACK: target address swapped", async () => {
  // The link straight from Google, without this page: no code for anyone.
  const b = browser();
  await open(b, start("192.168.1.20"));
  b.session.m.clear();
  const evil = "?" + new URLSearchParams({ code: "c0de", state: RANDOM + "~192.168.1.66" });
  const r = await open(b, evil);
  same(r.to, null, "not redirected");
  same(r.text.includes("not started"), true, "says so");
  // Nor while a real login is running.
  const q = google((await open(b, start("192.168.1.20"))).to);
  same((await open(b, evil)).to, null, "without this tab's random value");
  same((await open(b, back(q))).to, null, "which is now used up");
  // Through this page: it shows the foreign address and waits for the click.
  const s = await open(b, start("192.168.1.66"), { click: false });
  same(s.where, "192.168.1.66", "the attacker's address");
  same(s.to, null, "no Google without a click");
  same((await open(b, start("192.168.1.66"), { trusted: false })).to, null, "only a real click");
});

Deno.test("browser language: the known ones, otherwise English, with the same texts", async () => {
  for (const [lang, root, button] of [["de-CH", "de", "Weiter zu PiDash unter pidash"], ["de", "de", "Weiter zu PiDash unter pidash"], ["it-CH", "it", "Continua con PiDash su pidash"], ["fr", "en", "Continue to PiDash at pidash"], ["constructor", "en", "Continue to PiDash at pidash"], ["del", "en", "Continue to PiDash at pidash"]]) {
    const r = await open(browser(), start("pidash"), { lang, click: false });
    same(r.root.lang, root, lang); same(r.button, button, lang);
  }
  const text = new Function("return " + /const TEXT = (\{[\s\S]*?\n  \});/.exec(code)[1])();
  for (const lang in text) same(Object.keys(text[lang]).join(), Object.keys(text.en).join(), "keys in " + lang);
  same(/[ß„“]/.test(Object.values(text.de).join()), false, "Swiss spelling");
});

Deno.test("ATTACK: someone else's code is planted", async () => {
  // The attacker consented with their own account and sends the return link to someone else.
  const evil = google((await open(browser(), start("192.168.1.20"))).to);
  const b = browser();
  same((await open(b, back(evil))).to, null, "without a flow of its own");
  const mine = google((await open(b, start("192.168.1.20"))).to);
  same(mine.get("state") === evil.get("state"), false, "random value per tab");
  same((await open(b, back(evil))).to, null, "nor during its own flow");
});

Deno.test("only into the home network", async () => {
  const yes = ["10.0.0.5", "172.16.0.1:8080", "192.168.1.20", "169.254.3.4", "127.0.0.1:8080", "localhost:8080", "[::1]", "[fd12:3456::1]", "[fe80::1]:81",
    "pidash", "pidash.lan", "pidash.local", "pidash.home.arpa", "pidash.internal", "pidash.home", "pidash.fritz.box", "pidash.localdomain"];
  const no = ["", "evil.example", "8.8.8.8", "172.32.0.1", "192.169.0.1", "11.0.0.1", "[2001:db8::1]", "[::ffff:8.8.8.8]", "10.0.0.1.evil.example", "evillan.example",
    "xlan.evil", "10.0.0.1@evil.example", "evil.example/.lan", "evil.example#.lan", "evil.example?.lan", "evil.example\\.lan", "pidash lan", "0x8.8.8.8", "134744072", "PIDASH.lan", "a_b.lan", "ä.lan"];
  for (const h of yes) same((await open(browser(), start(h))).to !== null, true, h);
  for (const h of no) {
    const r = await open(browser(), start(h));
    same(r.to, null, h); same(r.asked, false, h);
  }
});

Deno.test("canceling takes the same way back", async () => {
  const b = browser();
  const q = google((await open(b, start("pidash.lan"))).to);
  const to = new URL((await open(b, back(q, { error: "access_denied" }))).to);
  same(to.host + " " + to.searchParams.get("error") + " " + to.searchParams.has("code"), "pidash.lan access_denied false", "error");
});

const ID = "0123456789abcdef".repeat(2);
const locate = (host, extra = {}) => "#" + new URLSearchParams({ locate: "1", state: ID + "~" + host, ...extra });
const SPOT = { latitude: 47.3769234, longitude: 8.5416999 };

Deno.test("location: asks every time, rounds, sends it only after # into the home network", async () => {
  const b = browser();
  b.local.setItem("pidash-devices", '["192.168.1.20"]');   // already confirmed for Google
  for (let i = 0; i < 2; i++) {
    const r = await open(b, locate("192.168.1.20"), { spot: SPOT });
    same(r.asked + " " + r.where + " " + r.button, "true 192.168.1.20 Send location to 192.168.1.20", "question");
    same(r.cleared, "/pidash/", "removed from the address");
    const to = new URL(r.to), h = new URLSearchParams(to.hash.slice(1));
    same(to.origin + to.pathname + to.search, "http://192.168.1.20/start", "target with nothing for the server to see");
    same(h.get("place") + " " + h.get("state"), "47.377,8.542 " + ID + "~192.168.1.20", "fragment");
  }
  same(JSON.stringify([...b.local.m, ...b.session.m]), '[["pidash-devices","[\\"192.168.1.20\\"]"]]', "remembers nothing");
  const south = new URL((await open(browser(), locate("pidash"), { spot: { latitude: -6.2, longitude: 106.80049 } })).to);
  same(new URLSearchParams(south.hash.slice(1)).get("place"), "-6.200,106.800", "south");
});

Deno.test("location: a refusal leads back quietly", async () => {
  const to = new URL((await open(browser(), locate("pidash.local"))).to);
  same(new URLSearchParams(to.hash.slice(1)).get("place"), "none", "no location");
});

Deno.test("ATTACK: location to a foreign target", async () => {
  for (const h of ["evil.example", "8.8.8.8", "[2001:db8::1]", "10.0.0.1@evil.example", "evil.example/.lan", ""]) {
    const r = await open(browser(), locate(h), { spot: SPOT });
    same(r.to, null, h); same(r.asked, false, h); same(r.located, undefined, h);
  }
  // Own network but not the own device: without a real click it never asks the browser.
  for (const o of [{ click: false }, { trusted: false }]) {
    const r = await open(browser(), locate("192.168.1.66"), { spot: SPOT, ...o });
    same(r.where, "192.168.1.66", "the attacker's address"); same(r.to, null, "nothing sent"); same(r.located, undefined, "not asked");
  }
  same((await open(browser(), locate("pidash"), { spot: SPOT, framed: true })).to, null, "frame");
  same((await open(browser(), "#locate=1&state=x~pidash", { spot: SPOT })).to, null, "without an id");
  // Confirming here does not count for Google, and Google's way back does not count here.
  const b = browser();
  await open(b, locate("192.168.1.66"), { spot: SPOT });
  same((await open(b, start("192.168.1.66"), { click: false })).asked, true, "Google still asks");
});

Deno.test("remembers neither code nor state, does not run in a frame", async () => {
  const b = browser();
  const q = google((await open(b, start("pidash"))).to);
  await open(b, back(q));
  const kept = JSON.stringify([...b.local.m, ...b.session.m]);
  same(kept, '[["pidash-devices","[\\"pidash\\"]"]]', "stored");
  same((await open(browser(), start("pidash"), { framed: true })).to, null, "frame");
  same((await open(browser(), "")).text.includes("open PiDash"), true, "without parameters");
});

Deno.test("CSP: exactly this script, nothing foreign", async () => {
  const csp = /Content-Security-Policy" content="([^"]*)"/.exec(html)[1];
  const hash = async t => "'sha256-" + btoa(String.fromCharCode(...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(t))))) + "'";
  const css = /<style>([\s\S]*)<\/style>/.exec(html)[1];
  same(csp, `default-src 'none'; script-src ${await hash(code)}; style-src ${await hash(css)}; base-uri 'none'; form-action 'none'`, "CSP");
  const file = await Deno.readTextFile(new URL("./_headers", import.meta.url));
  same(/Content-Security-Policy: (.*)/.exec(file)[1], csp + "; frame-ancestors 'none'", "header");
  same(/Permissions-Policy: (.*)/.exec(file)[1], "camera=(), geolocation=(self), microphone=()", "only the location, only here");
  same(html.match(/<script/g).length, 1, "one script");
  same(/(src|href)=/.test(html), false, "loads nothing else");
  same(html.includes('name="referrer" content="no-referrer"'), true, "Referrer");
});
