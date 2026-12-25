// The popup against a PiDash that has an account: every call carries the key, and a refused one is
// not reported as a wrong address.
const code = Deno.readTextFileSync(new URL("popup.js", import.meta.url));

/** Runs popup.js on a YouTube tab; `answer(url, init)` is PiDash. `click(id)` presses a button and
 *  `tick()` lets the time between two looks at the lists pass. */
async function popup(apiKey, answer) {
  const elements = {}, calls = [];
  let poll = null;
  const element = () => ({
    textContent: "", className: "", value: "", style: {}, on: {},
    addEventListener(type, handler) { this.on[type] = handler; }, appendChild() {},
  });
  const get = (id) => elements[id] ??= element();
  const chrome = {
    storage: { sync: { get: () => Promise.resolve({ host: "pidash.local" }) }, local: { get: () => Promise.resolve({ apiKey }) } },
    tabs: { query: () => Promise.resolve([{ url: "https://www.youtube.com/watch?v=abcdefghijk", title: "Song" }]) },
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
