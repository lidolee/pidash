// PiDash must always know about the Sunrise window, otherwise it would keep playing through the
// call to prayer. Chrome and the Pi are mocked.
const sleep = ms => new Promise(r => setTimeout(r, ms));
const read = f => Deno.readTextFile(new URL(f, import.meta.url));
const code = await read("./background.js"), wallCode = await read("./wall.js");
const local = await read("./local.js").catch(() => "");

function boot({ createMs = 10, callMs = 2 } = {}) {
  const area = () => {
    const data = {};
    return { data, get: ks => Promise.resolve(Object.fromEntries(ks.filter(k => k in data).map(k => [k, data[k]]))), set: v => { Object.assign(data, v); return Promise.resolve(); },
      remove: ks => { for (const k of ks) delete data[k]; return Promise.resolve(); } };
  };
  const b = { wins: new Map(), pi: { open: null }, callMs, session: area(), local: area(), posts: [], calls: [], rules: [], tabs: [], reloaded: [], injected: [], updates: 0, checks: 0, status: 200, proof: undefined };
  let next = 1, message, removed, installed, available;
  const chrome = {
    storage: { session: b.session, local: b.local },
    windows: {
      async create({ type, state }) { const id = next++; b.wins.set(id, { id, type, state }); b.created?.(id); await sleep(createMs); return { id, tabs: [{ id: id + 100 }] }; },
      get: id => b.wins.has(id) ? Promise.resolve(b.wins.get(id)) : Promise.reject(new Error("gone")),
      remove(id) { if (!b.wins.delete(id)) return Promise.reject(new Error("gone")); removed(id); return Promise.resolve(); },
      onRemoved: { addListener: f => removed = f },
    },
    runtime: { onMessage: { addListener: f => message = f }, onInstalled: { addListener: f => installed = f },
      onUpdateAvailable: { addListener: f => available = f }, reload() { b.updates++; },
      requestUpdateCheck() { b.checks++; return Promise.resolve({ status: "throttled" }); } },
    scripting: { executeScript({ target, files }) {
      if (b.noScript) return Promise.reject(new Error("Cannot access contents"));
      b.injected.push(target.tabId + ":" + files.join()); return Promise.resolve([]);
    } },
    declarativeNetRequest: { updateSessionRules({ addRules }) { b.rules = addRules; return Promise.resolve(); } },
    tabs: { query: () => Promise.resolve(b.tabs),
      sendMessage: (_id, m) => m.type === "proof" && b.answers !== false ? Promise.resolve({ token: b.proof }) : Promise.reject(new Error("nobody there")), reload(id) { b.reloaded.push(id); return Promise.resolve(); } },
  };
  const fetch = async (url, { method, headers, credentials }) => {
    b.calls.push({ url, auth: headers && headers.authorization, credentials });
    if (url.endsWith("/api/v1/login")) return { ok: true, json: () => Promise.resolve(url.startsWith("http://pi/") ? { setup: false, signed_in: false } : {}) };
    const open = b.pi.open;
    if (method === "POST") b.posts.push(url);
    await sleep(b.callMs);
    return { ok: b.status === 200, status: b.status, json: () => Promise.resolve({ open, rev: 1, now: 0 }) };
  };
  new Function("chrome", "fetch", "importScripts", code)(chrome, fetch, () => new Function(local)());
  b.wall = (...a) => { const [open, token, url = "http://pi/"] = a.length > 1 ? a : [a[0], null]; b.pi.open = open; message({ type: "wall", open, token }, { tab: { windowId: 99 }, url }, () => {}); };
  b.sync = id => new Promise(r => message({ type: "sync" }, { tab: { windowId: id } }, r));
  b.closed = id => removed(id);
  b.available = () => available({ version: "9" });
  b.outdated = () => message({ type: "outdated" }, { tab: { windowId: 99 }, url: "http://pi/" }, () => {});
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

Deno.test("after installing, only PiDash gets the new script, not the router, and nothing reloads", async () => {
  const b = boot();
  b.tabs = [{ id: 1, url: "http://pi/" }, { id: 2, url: "http://192.168.1.1/" }, { id: 3, url: "http://evil.example/" }];
  await b.update(); same(b.injected.join(), "1:local.js,wall.js", "new script");
  same(b.reloaded.join(), "", "the wall may be playing the call to prayer");
  same(b.calls.some(c => c.url.includes("evil")), false, "unrelated site not contacted");
});

Deno.test("the wall cannot take the new script: reload it", async () => {
  const b = boot();
  b.tabs = [{ id: 1, url: "http://pi/" }]; b.noScript = true;
  await b.update(); await sleep(5); same(b.reloaded.join(), "1", "reloaded");
});

Deno.test("update ready: at once while closed, otherwise as soon as the window closes", async () => {
  const b = boot();
  b.available(); await sleep(10); same(b.updates, 1, "closed: at once");
  for (const close of [b => b.wall(null), b => { b.wins.delete(1); b.closed(1); }]) {
    const b = boot();
    b.wall(1); await sleep(40);
    b.available(); await sleep(20); same(b.updates, 0, "playing");
    b.wall(1, "8.b"); await sleep(60); same(b.updates + ids(b), "02", "only replaced");
    b.wins.set(1, { id: 1 }); b.session.data.win = 1; b.wins.delete(2);
    close(b); await sleep(40); same(b.updates, 1, "closed");
  }
});

Deno.test("closed by hand, then updated: it stays closed", async () => {
  const b = boot();
  b.wall(5); await sleep(40);
  await b.available(); b.wins.delete(1); b.closed(1); await sleep(40);
  same(b.updates, 1, "updated");
  for (const k of Object.keys(b.session.data)) delete b.session.data[k];
  await b.update();
  b.wall(5); await sleep(40); same(ids(b), "", "the same opening");
  b.wall(6); await sleep(40); same(ids(b), "2", "the next one");
});

Deno.test("PiDash offers a newer version: ask Chrome to fetch it", async () => {
  const b = boot();
  b.outdated(); await sleep(10);
  same([b.checks, b.updates].join(), "1,0", "asked");
});

Deno.test("no proof to be had: no window that would stay blank", async () => {
  const b = boot();
  b.wall(1, undefined); await sleep(40); same(ids(b), "", "not opened");
  b.wall(1, "7.a"); await sleep(40); same(ids(b), "1", "as soon as there is one");
});

Deno.test("proof refused: a new one from the wall, otherwise the wall itself says why", async () => {
  const start = async () => {
    const b = boot();
    b.tabs = [{ id: 1, url: "http://pi/" }];
    b.wall(1, "7.a"); await sleep(40);
    b.status = 401;
    return b;
  };
  let b = await start();
  b.proof = "8.b";
  same((await b.sync(1)).denied, true, "the window knows");
  await sleep(60); same(ids(b), "2", "reopened with the new one");
  same(b.rules[0].action.requestHeaders[0].value, "Bearer 8.b", "new proof");

  b = await start();
  b.proof = "7.a"; await b.sync(1); await sleep(40);
  same(ids(b), "1", "same one: the window stays and says so");

  // Not paired: the wall is on the page with the code (nobody answers) or on its way there.
  for (const answers of [true, false]) {
    b = await start();
    b.answers = answers; await b.sync(1); await sleep(40);
    same(ids(b), "", "does not cover the wall");
    same(b.posts.length, 0, "the other screens keep playing");
    b.wall(1, undefined); await sleep(40); same(ids(b), "", "not with the refused one");
    b.status = 200; b.wall(1, "9.c"); await sleep(40); same(ids(b), "2", "paired: the same opening again");
  }
});

Deno.test("Pi unreachable is not the same as refused", async () => {
  const b = boot();
  b.wall(1); await sleep(40); b.status = 503;
  const r = await b.sync(1); same([r.down, r.denied].join(), "true,", "down");
  same(ids(b), "1", "stays");
});

/** Loads wall.js on the start page of `origin`. */
function page(origin, sunrise, { update = false, status = 200 } = {}) {
  const p = { asked: [], told: [], bodies: [], html: { dataset: sunrise === undefined ? {} : { sunrise } }, now: 0, reloads: 0, timers: new Map() };
  p.chrome = { runtime: {
    id: "x", getManifest: () => ({ version: "1.4.4" }), sendMessage: m => { p.told.push(m); return Promise.resolve(); },
    onMessage: { addListener: f => p.ask = f },
  } };
  const fetch = (url, { body } = {}) => {
    p.asked.push(url); if (body) p.bodies.push(body);
    return Promise.resolve({ ok: status === 200, json: () => Promise.resolve(url.endsWith("/extension") ? { update } : { token: "7.a" }) });
  };
  const { hostname, protocol } = new URL(origin);
  const location = { pathname: "/", origin, hostname, protocol, reload() { p.reloads++; } };
  let id = 0;
  p.run = () => new Function("chrome", "fetch", "location", "document", "MutationObserver", "Date", "setInterval", "clearInterval", local + "\n" + wallCode)(
    p.chrome, fetch, location, { documentElement: p.html }, class { constructor(f) { p.change = f; } observe() {} disconnect() {} },
    { now: () => p.now }, f => { p.timers.set(++id, f); return id; }, id => p.timers.delete(id));
  p.run();
  p.minute = async () => { p.now += 60000; for (const f of [...p.timers.values()]) f(); await sleep(2); };
  p.wall = () => p.told.filter(m => m.type === "wall").map(m => m.open + "/" + m.token).join();
  return p;
}

Deno.test("wall: asks for the proof only on the home network and only while Sunrise TV is open", async () => {
  const load = async (origin, sunrise) => {
    const p = page(origin, sunrise); await sleep(5);
    return [p.asked.filter(u => !u.endsWith("/extension")).join(), p.wall()].join(" ");
  };
  same(await load("http://pidash.lan", "5"), "/api/v1/login/screen/frame 5/7.a", "wall");
  same(await load("http://pidash.lan", ""), " null/undefined", "closed: no proof");
  same(await load("http://192.168.1.1", undefined), " ", "other start page on the home network");
  same(page("http://192.168.1.1", undefined).asked.length, 0, "no version for the router");
  for (const far of ["http://evil.example", "http://8.8.8.8"]) same(await load(far, "5"), " ", far);
});

Deno.test("wall: reports its version once an hour and passes on that a newer one is there", async () => {
  const p = page("http://pidash.lan", "", { update: true }); await sleep(5);
  const count = () => p.told.filter(m => m.type === "outdated").length;
  same(p.bodies.join(), '{"version":"1.4.4"}', "version");
  same(count(), 1, "passed on");
  for (let i = 0; i < 59; i++) await p.minute();
  same(count(), 1, "within the hour");
  await p.minute(); same(count(), 2, "after an hour");
  const current = page("http://pidash.lan", ""); await sleep(5);
  same(current.told.some(m => m.type === "outdated"), false, "current");
});

Deno.test("wall: without a proof it asks again every minute; the background can ask too", async () => {
  const p = page("http://pidash.lan", "5", { status: 401 }); await sleep(5);
  same(p.wall(), "5/undefined", "none"); await p.minute(); same(p.wall(), "5/undefined,5/undefined", "again");
  const ok = page("http://pidash.lan", "5");
  same((await new Promise(r => ok.ask({ type: "proof" }, {}, r))).token, "7.a", "asked");
});

Deno.test("wall: after an update only the new script speaks; a cut-off one reloads for Sunrise TV", async () => {
  const p = page("http://pidash.lan", "5"); await sleep(5);
  p.run(); await sleep(5); p.told.length = 0;
  await p.minute(); same(p.wall(), "5/7.a", "once"); same(p.timers.size, 1, "the old one stopped");
  p.chrome.runtime.id = undefined; p.html.dataset.sunrise = "";
  await p.minute(); same(p.reloads, 0, "closed: leave the wall alone");
  p.html.dataset.sunrise = "6"; await p.minute(); same(p.reloads, 1, "open");
});
