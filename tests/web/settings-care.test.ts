// Settings, updates and backup: update.js and backup.js against a fake server with a controlled clock.
import { Doc, El } from "./dom.ts";
import { eq, FakeClock, flush, setGlobals } from "./fakes.ts";

const doc = new Doc(), clock = new FakeClock();
let answer: (method: string, path: string, body: unknown) => Response | null = () => null;
const sent: string[] = [], went: string[] = [];
let reloads = 0;
setGlobals({
  document: doc,
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  addEventListener() {},
  window: globalThis,
  location: { pathname: "/settings/system", reload: () => reloads++, assign: (u: string) => went.push(u) },
  fetch: (url: string, init: { method?: string; body?: unknown } = {}) => {
    const method = init.method ?? "GET";
    if (method !== "GET") sent.push(method + " " + url);
    const r = answer(method, url, init.body);
    return r ? Promise.resolve(r) : Promise.reject(new TypeError("offline"));
  },
});
AbortSignal.timeout = () => new AbortController().signal;
const json = (v: unknown, status = 200) => new Response(JSON.stringify(v), { status });

const JS = "../../web/settings/js/";
const update = await import(JS + "update.js"), backup = await import(JS + "backup.js");

async function settle() {
  for (let i = 0; i < 6; i++) {
    await flush();
    await new Promise((r) => queueMicrotask(() => r(null)));
  }
}
async function mount(id: string, init: () => void): Promise<El> {
  doc.body.innerHTML = `<div id="${id}"></div>`;
  sent.length = went.length = reloads = 0;
  init();
  await settle();
  return doc.getElementById(id)!;
}
const has = (box: El, t: string) => {
  if (!box.textContent.includes(t)) throw new Error(`"${t}" missing in: ${box.textContent}`);
};
const modalOk = async () => {
  doc.querySelector(".pl-modal__ok")!.click();
  await settle();
};

const base = { supported: true, installed: "1.0", running: null, last: null, blocked: null };
const avail = { at: 5, result: "available", installed: "1.0", available: "2.0", message: "" };

Deno.test("both modules do nothing without their container", async () => {
  doc.body.innerHTML = "";
  answer = () => {
    throw new Error("request without a container");
  };
  update.init();
  backup.init();
  await settle();
});

Deno.test("update: without a repository it says so, not 'up to date'", async () => {
  answer = () => json({ ...base, check: { at: 1, result: "no_repo", available: "", message: "" } });
  const box = await mount("sys-update", update.init);
  has(box, "No package source on this device offers PiDash");
  eq(box.querySelector('[data-upd="install"]'), null, "no install button");
});

Deno.test("update: a list of versions that is very old is pointed out", async () => {
  answer = () => json({ ...base, check: { at: 1, result: "current", available: "", message: "", list_at: "86400", list_old: "yes" } });
  const box = await mount("sys-update", update.init);
  has(box, "The list of versions was made on");
  answer = () => json({ ...base, check: { at: 1, result: "current", available: "", message: "", list_at: "86400", list_old: "no" } });
  eq((await mount("sys-update", update.init)).textContent.includes("list of versions"), false, "no hint for a recent list");
});

Deno.test("update: security updates that wait too long are pointed out", async () => {
  const sys = { at: 1, result: "available", count: "3", restart: "no", message: "", security: "1", since: "86400", overdue: "yes" };
  answer = () => json({ ...base, check: null, system_check: sys });
  const box = await mount("sys-update", update.init);
  has(box, "Security updates of the system have been waiting since");
  answer = () => json({ ...base, check: null, system_check: { ...sys, overdue: "no" } });
  eq((await mount("sys-update", update.init)).textContent.includes("have been waiting"), false, "no hint in the first week");
});

Deno.test("update: an image without a signing key says why there are no updates", async () => {
  answer = () => json({ ...base, check: { at: 0, result: "unsigned", available: "", message: "" } });
  const box = await mount("sys-update", update.init);
  has(box, "This system has no key to check updates with");
  eq(box.querySelector('[data-upd="install"]'), null, "no install button");
});

Deno.test("update: near a prayer, installing is blocked with a reason", async () => {
  answer = () => json({ ...base, check: avail, blocked: "Too close to a prayer (Asr at 15:01)." });
  const box = await mount("sys-update", update.init);
  has(box, "Asr at 15:01");
  eq(box.querySelector('[data-upd="install"]')!.disabled, true, "blocked");
});

Deno.test("update: installing survives the restart and reloads afterwards", async () => {
  let now: unknown = { ...base, check: avail };
  answer = (m) => m === "POST" ? json({ queued: true }) : now ? json(now) : null;
  const box = await mount("sys-update", update.init);
  box.querySelector('[data-upd="install"]')!.click();
  eq(sent, [], "only after confirmation");
  await modalOk();
  eq(sent, ["POST /api/v1/update/install"], "request");
  now = { ...base, check: avail, running: "installing" };
  await clock.advance(2000);
  await settle();
  has(box, "Installing");
  now = null; // the service is restarting
  await clock.advance(6000);
  await settle();
  has(box, "Installing");
  now = { ...base, installed: "2.0", check: { ...avail, at: 9, result: "current" }, last: { at: 8, result: "ok", from: "1.0", to: "2.0", message: "" } };
  await clock.advance(6000);
  await settle();
  eq(reloads, 1, "new front end loaded");
  has(box, "Updated from 1.0 to 2.0");
});

Deno.test("update: if the root service does not answer, it does not stay at 'Starting' forever", async () => {
  answer = (m) => json(m === "POST" ? { queued: true } : { ...base, check: null });
  const box = await mount("sys-update", update.init);
  box.querySelector('[data-upd="check"]')!.click();
  await settle();
  has(box, "Starting");
  await clock.advance(2000);
  await settle();
  has(box, "did not answer");
});

const sys = { at: 5, result: "available", count: "7", restart: "no", message: "" };

Deno.test("update: system updates are counted, ask first and say that there is no way back", async () => {
  answer = (m) => json(m === "POST" ? { queued: true } : { ...base, check: { ...avail, result: "current" }, system_check: sys });
  const box = await mount("sys-update", update.init);
  has(box, "7 updates");
  has(box, "operating system");
  eq(box.querySelector('[data-upd="install"]'), null, "PiDash itself is up to date");
  box.querySelector('[data-upd="system"]')!.click();
  has(doc.querySelector(".pl-modal")!, "no automatic way back");
  eq(sent, [], "only after confirmation");
  await modalOk();
  eq(sent, ["POST /api/v1/update/system"], "request");
});

Deno.test("update: system updates are blocked near a prayer; nothing pending means no button", async () => {
  answer = () => json({ ...base, check: null, system_check: sys, blocked: "Too close to a prayer (Asr at 15:01)." });
  let box = await mount("sys-update", update.init);
  has(box, "Asr at 15:01");
  eq(box.querySelector('[data-upd="system"]')!.disabled, true, "blocked");
  answer = () => json({ ...base, check: null, system_check: { ...sys, result: "current", restart: "yes" }, system_last: { at: 8, result: "failed", message: "Broken." } });
  box = await mount("sys-update", update.init);
  eq(box.querySelector('[data-upd="system"]'), null, "no button");
  has(box, "Restart the device to finish");
  has(box, "Broken.");
});

const state = { daily_count: 1, daily_latest: 100, copy: null, safety_copy: null, last_restore: null };
const summary = { created_at: 1000, app_version: "1", playlists: 1, tracks: 12, calendars: 0, skipped: 0 };

Deno.test("backup: says what is missing and that the file is private", async () => {
  answer = () => json(state);
  const box = await mount("sys-backup", backup.init);
  for (const t of ["Not included: the login, connected devices", "private calendar links", "second driveoff"]) has(box, t);
});

Deno.test("backup: check first, then ask, then restore and wait for the restart", async () => {
  let restored = false, down = 0;
  answer = (m, p) => {
    if (p.endsWith("/check")) return json(summary);
    if (m === "POST") return restored = true, down = 2, json({ restarting: true });
    if (down-- > 0) return null;
    return json(restored ? { ...state, last_restore: { ok: true, at: 7, created_at: 1000 } } : state);
  };
  const box = await mount("sys-backup", backup.init);
  const input = box.querySelector("input")! as El & { files: unknown[]; value: string };
  input.files = [new Blob(["x"])];
  input.fire("change");
  await settle();
  eq(sent, ["POST /api/v1/backup/check"], "only checked");
  has(doc.querySelector(".pl-modal")!, "1 playlist, 12 songs and 0 calendars");
  await modalOk();
  eq(sent.at(-1), "POST /api/v1/backup/restore", "restored");
  has(box, "Restoring");
  eq(box.querySelector('[data-bak="choose"]')!.disabled, true, "blocked meanwhile");
  await clock.advance(1500);
  await settle();
  eq(reloads, 0, "still restarting");
  await clock.advance(6000);
  await settle();
  eq(reloads, 1, "done");
});

Deno.test("backup: a signed-out browser is sent to the login", async () => {
  answer = (_m, p) =>
    p.endsWith("/download") ? json({ error: { code: "login_required", message: "Please sign in." } }, 401) : json(state);
  const box = await mount("sys-backup", backup.init);
  box.querySelector('[data-bak="download"]')!.click();
  await settle();
  eq(went, ["/login?next=/settings/system"], "to the login");
  has(box, "Please sign in to PiDash.");
});

Deno.test("backup: a rejected file names the reason and does not ask", async () => {
  answer = (m) => m === "POST" ? json({ error: { message: "This is not a PiDash backup file." } }, 400) : json(state);
  const box = await mount("sys-backup", backup.init);
  const input = box.querySelector("input")! as El & { files: unknown[] };
  doc.querySelector(".pl-modal")?.remove();
  input.files = [new Blob(["x"])];
  input.fire("change");
  await settle();
  has(box, "This is not a PiDash backup file.");
  eq(doc.querySelector(".pl-modal"), null, "no dialog");
});
