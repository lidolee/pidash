// The popup against a PiDash that has an account: every call carries the key, and a refused one is
// not reported as a wrong address.
import "./video.js";

const code = Deno.readTextFileSync(new URL("popup.js", import.meta.url));

/** Runs popup.js on a YouTube tab; `answer(url, init)` is PiDash. `click(id)` presses a button and
 *  `tick()` lets the time between two looks at the lists pass. */
async function popup(apiKey, answer, worker = () => ({ ok: true, relay: null })) {
  const elements = {}, calls = [], asked = [];
  let relayChanged = null;
  let poll = null;
  const element = () => ({
    textContent: "", className: "", value: "", style: {}, on: {},
    addEventListener(type, handler) { this.on[type] = handler; }, appendChild() {},
  });
  const get = (id) => elements[id] ??= element();
  const chrome = {
    storage: {
      sync: { get: () => Promise.resolve({ host: "pidash.local" }) }, local: { get: () => Promise.resolve({ apiKey }) },
      session: { onChanged: { addListener(heard) { relayChanged = heard; } } },
    },
    tabs: { query: () => Promise.resolve([{ id: 7, url: "https://www.youtube.com/watch?v=abcdefghijk&list=x", title: "Song - YouTube" }]) },
    // The background worker.
    runtime: { sendMessage: (msg) => { asked.push(msg); return Promise.resolve().then(() => worker(msg)); } },
  };
  const fetch = (url, init) => { calls.push(init); return Promise.resolve().then(() => answer(url, init)); };
  const names = ["chrome", "document", "window", "fetch", "PidashHost", "t", "setInterval", "clearInterval"];
  new Function(...names, code)(chrome, { getElementById: get, createElement: element }, { addEventListener() {} }, fetch,
    { normalizeHost: (host) => ({ ok: true, host }) }, (key) => key, (run) => { poll = run; return 1; }, () => { poll = null; });
  const settle = () => new Promise((done) => setTimeout(done, 20));
  await settle();
  return {
    get status() { return get("status").textContent; },
    get blocked() { return get("sendBtn").disabled; },
    calls,
    asked,
    shown: (id) => !get(id).hidden,
    text: (id) => get(id).textContent,
    relayChanged: (relay) => relayChanged({ relay: { newValue: relay } }),
    choose: (id) => { get("group").value = id; },
    click: (id) => { get(id).on.click(); return settle(); },
    tick: () => { poll?.(); return settle(); },
  };
}
const pidash = (_url, init) => init.headers?.Authorization === "Bearer good"
  ? Response.json([{ id: "a", name: "A", track_count: 1 }])
  : Response.json({ error: { code: "login_required", message: "Please sign in to PiDash." } }, { status: 401 });
const same = (got, want) => { if (got !== want) throw new Error(`${got} instead of ${want}`); };

Deno.test("popup: the lists are read with the key", async () => {
  const p = await popup("good", pidash);
  same(p.status, "");
  same(p.blocked, false);
  same(p.calls.length, 1);
});
Deno.test("popup: says that the key is missing, refused, or PiDash is away", async () => {
  same((await popup("", pidash)).status, "keyMissing");
  same((await popup("old", pidash)).status, "keyRefused");
  same((await popup("good", () => { throw new TypeError("Failed to fetch"); })).status, "unreachableAt");
});
Deno.test("popup: what was said about the video stays while the counts move", async () => {
  let add = () => new Response(null, { status: 204 }), away = false;
  const p = await popup("good", (url, init) => {
    if (url.endsWith("/add")) return add();
    if (away) throw new TypeError("Failed to fetch");
    return pidash(url, init);
  });
  p.choose("a");
  await p.click("sendBtn");
  same(p.status, "sent");
  await p.tick();
  same(p.status, "sent");
  away = true;
  await p.tick();
  same(p.status, "sent");
  away = false;

  // A second video while the first one is still being watched.
  let answer;
  add = () => new Promise((done) => { answer = done; });
  await p.click("sendBtn");
  await p.tick();
  same(p.status, "sending");
  same(p.blocked, true);
  answer(new Response("Disk full", { status: 507 }));
  await p.tick();
  same(p.status, "failed");
  same(p.blocked, false);
});

Deno.test("popup: offers to play the tab on the speakers, and shows a relay that runs", async () => {
  const running = { tabId: 7, id: "abcdefghijk", title: "Song", pending: null };
  const p = await popup("good", pidash, (msg) => msg.type === "start" ? { ok: true, relay: running } : { ok: true, relay: null });
  same(p.shown("playBtn"), true);
  same(p.shown("relay"), false);
  await p.click("playBtn");
  // The worker gets the tab as it is; it works out the video and the title itself.
  same(JSON.stringify(p.asked.at(-1)), JSON.stringify({ target: "background", type: "start", tabId: 7,
    url: "https://www.youtube.com/watch?v=abcdefghijk&list=x", title: "Song - YouTube" }));
  same(p.status, "relayStarted");
  same(p.shown("playBtn"), false);
  same(p.shown("relay"), true);
  same(p.text("relayTitle"), "Song");
  await p.click("stopBtn");
  same(p.asked.at(-2).type, "stop");
  same(p.status, "relayStopped");
  same(p.shown("playBtn"), true);
  same(p.shown("relay"), false);
});
Deno.test("popup: a relay from another tab is shown, and one that ends by itself disappears", async () => {
  const p = await popup("good", pidash, () => ({ ok: true, relay: { tabId: 3, id: "ABCDEFGHIJK", title: "", pending: null } }));
  same(p.shown("relay"), true);
  same(p.text("relayTitle"), "YouTube");
  same(p.shown("playBtn"), false);
  p.relayChanged(null);
  same(p.shown("relay"), false);
  same(p.shown("playBtn"), true);
});
Deno.test("popup: says why the speakers do not play", async () => {
  const why = async (apiKey, answer) => {
    const p = await popup(apiKey, pidash, (msg) => msg.type === "start" ? answer : { ok: true, relay: null });
    await p.click("playBtn");
    same(p.shown("playBtn"), true);
    return p.status;
  };
  same(await why("good", { ok: false, code: "capture" }), "relayNoCapture");
  same(await why("good", { ok: false, status: 0, message: "" }), "unreachable");
  same(await why("", { ok: false, status: 401, message: "Please sign in to PiDash." }), "keyMissing");
  same(await why("old", { ok: false, status: 401, message: "Please sign in to PiDash." }), "keyRefused");
  same(await why("good", { ok: false, status: 404, message: "" }), "relayTooOld");
  same(await why("good", { ok: false, status: 400, message: "Bad id" }), "failed");
});
