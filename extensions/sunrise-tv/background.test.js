// PiDash must always know about the Sunrise window, otherwise it would keep playing through the
// call to prayer. Chrome and the Pi are mocked.
const sleep = ms => new Promise(r => setTimeout(r, ms));
const read = f => Deno.readTextFile(new URL(f, import.meta.url));
const code = await read("./background.js"), wallCode = await read("./wall.js");
const local = await read("./local.js").catch(() => "");

function boot({ createMs = 10, callMs = 2 } = {}) {
  const area = () => {
    const data = {};
    return { data, get: ks => Promise.resolve(Object.fromEntries(ks.filter(k => k in data).map(k => [k, data[k]]))), set: v => { Object.assign(data, v); return Promise.resolve(); } };
  };
  const b = { wins: new Map(), pi: { open: null }, callMs, session: area(), local: area(), posts: [], calls: [], rules: [], tabs: [], reloaded: [] };
  let next = 1, message, removed, installed;
  const chrome = {
    storage: { session: b.session, local: b.local },
    windows: {
      async create({ type, state }) { const id = next++; b.wins.set(id, { id, type, state }); b.created?.(id); await sleep(createMs); return { id, tabs: [{ id: id + 100 }] }; },
      get: id => b.wins.has(id) ? Promise.resolve(b.wins.get(id)) : Promise.reject(new Error("gone")),
      remove(id) { if (!b.wins.delete(id)) return Promise.reject(new Error("gone")); removed(id); return Promise.resolve(); },
      onRemoved: { addListener: f => removed = f },
    },
    runtime: { onMessage: { addListener: f => message = f }, onInstalled: { addListener: f => installed = f } },
    declarativeNetRequest: { updateSessionRules({ addRules }) { b.rules = addRules; return Promise.resolve(); } },
    tabs: { query: () => Promise.resolve(b.tabs), reload(id) { b.reloaded.push(id); return Promise.resolve(); } },
  };
  const fetch = async (url, { method, headers, credentials }) => {
    b.calls.push({ url, auth: headers && headers.authorization, credentials });
    if (url.endsWith("/api/v1/login")) return { ok: true, json: () => Promise.resolve(url.startsWith("http://pi/") ? { setup: false, signed_in: false } : {}) };
    const open = b.pi.open;
    if (method === "POST") b.posts.push(url);
    await sleep(b.callMs);
    return { ok: true, json: () => Promise.resolve({ open, rev: 1, now: 0 }) };
  };
  new Function("chrome", "fetch", "importScripts", code)(chrome, fetch, () => new Function(local)());
  b.wall = (open, token, url = "http://pi/") => { b.pi.open = open; message({ type: "wall", open, token }, { tab: { windowId: 99 }, url }, () => {}); };
  b.sync = id => new Promise(r => message({ type: "sync" }, { tab: { windowId: id } }, r));
  b.closed = id => removed(id);
  b.update = () => installed({ reason: "update" });
  return b;
}
const ids = b => [...b.wins.keys()].join();
function same(a, b, msg) { if (a !== b) throw new Error(msg + ": " + a + " instead of " + b); }

Deno.test("open, close, close by hand", async () => {
  const b = boot();
  b.wall(1); await sleep(40); same(ids(b), "1", "open");
  b.wall(1); await sleep(20); same(ids(b), "1", "only once");
  b.wall(null); await sleep(20); same(ids(b), "", "closed");
  same(b.posts.length, 0, "closing by PiDash reports nothing");
});

Deno.test("the page checks in before Chrome confirms the window", async () => {
  const b = boot({ createMs: 40 });
  let first;
  b.created = id => setTimeout(async () => { first = await b.sync(id); }, 10);
  b.wall(1); await sleep(100);
  same(first && first.off, undefined, "belongs to PiDash");
});

Deno.test("closed and reopened while a request is running", async () => {
  const b = boot();
  b.wall(1); await sleep(40);
  b.callMs = 40; b.pi.open = null; b.sync(1); await sleep(5);
  b.wall(null); await sleep(5); b.wall(2); await sleep(100);
  same(ids(b), "2", "the new one is open");
  b.wall(null); await sleep(40); same(ids(b), "", "and can be closed");
});

Deno.test("extension updated: no window left behind", async () => {
  const b = boot();
  b.wall(1); await sleep(40);
  for (const k of Object.keys(b.session.data)) delete b.session.data[k];   // this is what Chrome does
  await b.update(); same(ids(b), "", "old one closed");
});

Deno.test("proof: only for the frame, only to PiDash, only while the window is open", async () => {
  const b = boot();
  b.wall(1, "7.abc"); await sleep(40);
  same(b.rules.length, 2, "rules");
  for (const r of b.rules) {
    same(r.condition.tabIds.join(), "101", "only this tab");
    same(r.condition.urlFilter, "|http://pi/", "only PiDash");
    same(r.action.requestHeaders[0].value, "Bearer 7.abc", "proof");
  }
  same(b.rules[0].condition.resourceTypes.join(), "sub_frame", "Sunrise loads only the frame");
  same(b.rules[1].condition.excludedInitiatorDomains.join(), "sunrisetv.ch", "nothing else");
  await b.sync(1);
  const c = b.calls.at(-1);
  same([c.auth, c.credentials].join(), "Bearer 7.abc,omit", "own calls without a cookie");
  same(b.calls.some(c => c.url.includes("7.abc")), false, "never in the address");
  same("token" in b.local.data, false, "never on disk");
  b.wall(null); await sleep(40); same(b.rules.length, 0, "gone afterwards");
});

Deno.test("new session: new window; proof temporarily unavailable: it stays", async () => {
  const b = boot();
  b.wall(1, "7.a"); await sleep(40);
  b.wall(1, undefined); await sleep(40); same(ids(b), "1", "stays");
  b.wall(1, "8.b"); await sleep(60); same(ids(b), "2", "reopened");
  same(b.rules[0].action.requestHeaders[0].value, "Bearer 8.b", "new proof");
  // Closed by hand stays closed, even with a new session.
  b.wins.delete(2); await b.closed(2); await sleep(30);
  same(b.rules.length, 0, "proof gone");
  b.wall(1, "9.c"); await sleep(40); same(ids(b), "", "stays closed");
});

Deno.test("no proof without a login", async () => {
  const b = boot();
  b.wall(1, null); await sleep(40);
  same(b.rules.length, 0, "no rule");
  await b.sync(1); same(b.calls.at(-1).auth, undefined, "no header");
});

Deno.test("only devices on the home network", async () => {
  const yes = ["http://192.168.1.20/", "http://172.20.0.4:8080/", "http://[fd00::5]/", "http://pidash/", "http://pi.fritz.box/", "http://pidash.local/"];
  const no = ["http://evil.example/", "http://8.8.8.8/", "http://172.32.0.1/", "http://[2001:db8::1]/", "http://10.0.0.1.evil.example/", "https://192.168.1.20/", "http://notlan/".replace("notlan", "x.notlan")];
  for (const url of [...yes, ...no]) {
    const b = boot();
    b.wall(1, null, url); await sleep(40);
    same(ids(b), yes.includes(url) ? "1" : "", url);
  }
});

Deno.test("after installing, only PiDash reloads, not the router", async () => {
  const b = boot();
  b.tabs = [{ id: 1, url: "http://pi/" }, { id: 2, url: "http://192.168.1.1/" }, { id: 3, url: "http://evil.example/" }];
  await b.update(); same(b.reloaded.join(), "1", "reloaded");
  same(b.calls.some(c => c.url.includes("evil")), false, "unrelated site not contacted");
});

Deno.test("wall: asks for the proof only on the home network and only while Sunrise TV is open", async () => {
  /** Loads wall.js on the start page of `origin`; returns its requests and messages. */
  const load = async (origin, sunrise) => {
    const asked = [], told = [], html = { dataset: sunrise === undefined ? {} : { sunrise } };
    const chrome = { runtime: { sendMessage: m => { told.push(m); return Promise.resolve(); } } };
    const fetch = url => { asked.push(url); return Promise.resolve({ ok: true, json: () => Promise.resolve({ token: "7.a" }) }); };
    const { hostname, protocol } = new URL(origin);
    new Function("chrome", "fetch", "location", "document", "MutationObserver", local + "\n" + wallCode)(
      chrome, fetch, { pathname: "/", origin, hostname, protocol }, { documentElement: html }, class { observe() {} });
    await sleep(5);
    return [asked.join(), told.map(m => m.open + "/" + m.token).join()].join(" ");
  };
  same(await load("http://pidash.lan", "5"), "/api/v1/login/screen/frame 5/7.a", "wall");
  same(await load("http://pidash.lan", ""), " null/undefined", "closed: no proof");
  same(await load("http://192.168.1.1", undefined), " ", "other start page on the home network");
  for (const far of ["http://evil.example", "http://8.8.8.8"]) same(await load(far, "5"), " ", far);
});
