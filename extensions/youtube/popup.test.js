// The popup against a PiDash that has an account: every call carries the key, and a refused one is
// not reported as a wrong address.
const code = Deno.readTextFileSync(new URL("popup.js", import.meta.url));

/** Runs popup.js on a YouTube tab; `answer(url, init)` is PiDash. */
async function popup(apiKey, answer) {
  const elements = {}, calls = [];
  const element = () => ({ textContent: "", className: "", value: "", style: {}, addEventListener() {}, appendChild() {} });
  const get = (id) => elements[id] ??= element();
  const chrome = {
    storage: { sync: { get: () => Promise.resolve({ host: "pidash.local" }) }, local: { get: () => Promise.resolve({ apiKey }) } },
    tabs: { query: () => Promise.resolve([{ url: "https://www.youtube.com/watch?v=abcdefghijk", title: "Song" }]) },
  };
  const fetch = (url, init) => { calls.push(init); return Promise.resolve().then(() => answer(url, init)); };
  const names = ["chrome", "document", "window", "fetch", "PidashHost", "t"];
  new Function(...names, code)(chrome, { getElementById: get, createElement: element }, { addEventListener() {} }, fetch,
    { normalizeHost: (host) => ({ ok: true, host }) }, (key) => key);
  await new Promise((done) => setTimeout(done, 20));
  return { status: get("status").textContent, blocked: get("sendBtn").disabled, calls };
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
