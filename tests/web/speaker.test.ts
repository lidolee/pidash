// "Connect speaker" (speaker-box.js, speaker-dialog.js) in Settings and in the sound step of the
// setup, against the real pages and a small made-up server.
import { Doc, loadApp } from "./dom.ts";
import { eq, FakeClock, flush, setGlobals } from "./fakes.ts";
import { catalogue, pageHtml } from "./texts.ts";

const clock = new FakeClock();
const doc = new Doc();
const sent: string[] = [];
const bodies: unknown[] = [];
const T = catalogue("en");
const IDLE = { by_hand: false, error: null, found: [], other: null, speaker: null, state: "idle" };
const BOX = { address: "AA:BB:CC:DD:EE:FF", name: "Kitchen <b>box</b>" };
const OWN = { ...BOX, connected: true, paired: true };
// deno-lint-ignore no-explicit-any
let server: any = IDLE, causes: string[] = [], refuse = "", away = false;
Date.now = () => clock.now;
setGlobals({
  document: doc,
  location: { pathname: "/settings/speakers", hash: "" },
  addEventListener() {},
  dispatchEvent() {},
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  fetch: (url: string, init: { method: string; body?: string }) => {
    const u = url.split("?")[0].replace("/api/v1/bluetooth", "");
    if (init.method !== "GET") sent.push(init.method + " " + u);
    if (init.body) bodies.push(JSON.parse(init.body));
    let out: unknown = {}, status = 200;
    if (away) return Promise.reject(new TypeError("network"));
    if (init.method === "POST" && refuse) [status, out] = [409, { error: { message: refuse } }];
    else if (url === "/api/v1/bluetooth") out = server;
    else if (u === "/test") out = { speakers: ["Kitchen"], causes };
    else if (init.method === "POST") server = { ...server, state: u === "/search" ? "searching" : "connecting", error: null };
    else if (url === "/api/v1/start/sound") out = { speakers: ["Kitchen"], causes: [] };
    return Promise.resolve(new Response(JSON.stringify(out), { status }));
  },
});
const JS = "../../web/settings/js/";
const { init: initSpeaker, loadSpeaker } = await import(JS + "speaker-box.js");
await import(JS + "speaker-dialog.js"); // already loaded when the button fetches it

const $ = (s: string) => doc.querySelector(s)!;
const title = () => $("#pl-modal-t")?.textContent;
const settle = async () => {
  for (let i = 0; i < 20; i++) await import(JS + "speaker-dialog.js"), await flush();
};
const click = async (s: string) => ($(s).click(), await settle());
const press = (i: number) => click(`[data-step="${i}"]`);
let changes = 0;
/** The page with this answer of the server. */
async function open(state: object = {}) {
  [causes, refuse, away, changes] = [[], "", false, 0];
  server = { ...IDLE, ...state };
  loadApp(doc, "/settings/speakers");
  initSpeaker(() => changes++);
  await loadSpeaker();
  sent.length = bodies.length = 0;
}
/** One second later the server says this. */
async function then(state: object) {
  server = { ...server, ...state };
  await clock.advance(1000);
  await settle();
}

Deno.test("speaker: press the button, search, tap the name, hear it", async () => {
  await open();
  eq($("#bt-speaker").textContent, T.bt.none + T.bt.connect);
  await click("#bt-add");
  eq([title(), $(".pl-modal__text").textContent, sent], [T.bt.connect, T.bt.hold, []], "nothing is searched before the button is pressed");
  await press(1);
  eq([title(), sent], [T.bt.search, ["POST /search"]]);
  await then({ state: "searching" });
  eq([$("#bt-found").hidden, $(".add__wait").textContent], [true, T.bt.searching]);
  await then({ found: [BOX] });
  const row = $("#bt-found button");
  eq(title(), T.bt.searchTitle);
  await then({ found: [BOX, { address: "11:22:33:44:55:66", name: "Den" }] });
  eq($("#bt-found button") === row, true, "a row under a finger stays");
  eq(doc.querySelectorAll("#bt-found .trk__title").map((e) => e.textContent), [BOX.name, "Den"], "a name is text");
  eq(doc.querySelectorAll("#bt-found b").length, 0);
  row.click();
  await settle();
  eq([title(), sent.at(-1), bodies.at(-1)], [BOX.name, "POST /speaker", { address: BOX.address }]);
  await then({ state: "connecting" });
  eq([$(".add__wait").textContent, $('[data-step="0"]').textContent], [T.bt.connecting, T.cancel]);
  await then({ state: "saving" });
  eq([$(".add__wait").textContent, $('[data-step="0"]').textContent], [T.bt.saving, T.con.close], "too late to cancel");
  await then({ state: "connected", speaker: OWN });
  eq([title(), sent.at(-1)], [BOX.name + " is connected", "POST /test"]);
  eq($("#bt-help").textContent, T.bt.quiet);
  causes = ["muted"];
  await press(0);
  eq([sent.at(-1), $("#bt-help").textContent], ["POST /test", T.start.causes.muted.join(" ")]);
  await press(1);
  eq([$(".pl-modal"), changes, sent.at(-1)], [null, 1, "DELETE /search"]);
  eq($("#bt-speaker .trk__title").textContent, BOX.name);
});

Deno.test("speaker: leaving ends the search, also when it had not begun yet", async () => {
  await open();
  await click("#bt-add");
  await press(1);
  await then({ state: "searching" });
  await press(0);
  eq([sent, $(".pl-modal")], [["POST /search", "DELETE /search"], null]);
  sent.length = 0;
  await clock.advance(5000);
  eq(sent, [], "nobody asks any more");
  await click("#bt-add");
  $('[data-step="1"]').click();
  $('[data-step="0"]').click();
  await settle();
  eq(sent.at(-1), "DELETE /search", "after the answer to the start");
});

Deno.test("speaker: every way to fail says what to do, and one tap begins again", async () => {
  const fails: [object, string][] = [
    [{ state: "searched" }, "not_found"],
    [{ state: "idle" }, "not_found"],
    [{ state: "failed", error: "no_bluetooth" }, "no_bluetooth"],
  ];
  for (const [state, error] of fails) {
    await open();
    await click("#bt-add");
    await press(1);
    await then(state);
    eq([title(), $(".pl-modal__text").textContent], [T.add.failTitle, T.bt.errors[error]], error);
    await press(1);
    eq(title(), T.bt.connect);
    await press(0);
  }
  for (const [state, error] of [["failed", "no_answer"], ["failed", "not_saved"], ["failed", "busy"], ["idle", "no_answer"]]) {
    await open();
    await click("#bt-add");
    await press(1);
    await then({ state: "searched", found: [BOX] });
    eq([title(), $(".add__wait")], [T.bt.searchTitle, null], "found ones stay when the search is over");
    await click("#bt-found button");
    await then({ state, error: state === "failed" ? error : null });
    eq($(".pl-modal__text").textContent, T.bt.errors[error]);
    await press(0);
  }
});

Deno.test("speaker: a refusal is shown, a lost network is waited for", async () => {
  await open();
  await click("#bt-add");
  refuse = "The call to prayer is playing.";
  await press(1);
  eq($(".pl-modal__text").textContent, refuse);
  refuse = "";
  await press(1);
  await press(1);
  away = true;
  await clock.advance(3000);
  await settle();
  eq(title(), T.bt.search);
  away = false;
  await then({ state: "searching", found: [BOX] });
  eq(doc.querySelectorAll("#bt-found button").length, 1);
  refuse = "Too close to a prayer.";
  await click("#bt-found button");
  eq($(".pl-modal__text").textContent, refuse);
  await press(0);
});

Deno.test("speaker: shown with its state, replaced or removed after a question", async () => {
  await open({ speaker: { ...OWN, connected: false } });
  eq($("#bt-speaker .trk__meta").textContent, T.bt.away);
  await click("#bt-add");
  eq($(".pl-modal .add").textContent.includes("takes the place of “" + BOX.name + "”"), true);
  await press(0);
  sent.length = 0;
  await click("#bt-remove");
  eq([title(), sent], [`Remove “${BOX.name}”?`, []]);
  server = IDLE;
  await click(".pl-modal__ok");
  eq([sent, $(".pl-modal"), $("#bt-speaker").textContent.includes(T.bt.none)], [["DELETE /speaker"], null, true]);
  await open({ speaker: { address: BOX.address, name: null, connected: false, paired: true } });
  eq($("#bt-speaker .trk__title").textContent, BOX.address, "without a name the address");
});

Deno.test("speaker: the keyboard stays in the box when a state replaces its buttons", async () => {
  await open({ speaker: OWN });
  const at = () => doc.activeElement.id || doc.activeElement.getAttribute("role");
  $("#bt-remove").focus();
  await click("#bt-remove");
  server = IDLE;
  await click(".pl-modal__ok");
  eq(at(), "bt-add", "the removed speaker has no button any more");
  server = { ...IDLE, state: "connecting" };
  await loadSpeaker();
  eq(at(), "status", "no button while it connects");
  await then({ state: "idle", speaker: OWN });
  eq($("#bt-speaker").contains(doc.activeElement) && doc.activeElement.tagName, "button");
  $("#bt-add").focus();
  await then({ speaker: { ...OWN, connected: false } });
  await loadSpeaker();
  eq(at(), "bt-add");
});

Deno.test("speaker: one set by hand can only be looked at", async () => {
  await open({ by_hand: true, speaker: OWN });
  eq([$("#bt-speaker .trk__meta").textContent, $("#bt-speaker .st-hint").textContent], [T.add.connected, T.bt.byHand]);
  eq(doc.querySelectorAll("#bt-speaker button").length, 0);
});

Deno.test("speaker: the sound step of the setup has the same box", async () => {
  await open({ speaker: OWN });
  const html = pageHtml("start.html");
  doc.body.innerHTML = html.slice(html.indexOf("<main"), html.indexOf("</main>") + 7);
  const sound = await import("../../web/pages/start/sound.js");
  sound.init({ only: false });
  await sound.enter();
  eq([$("#step-sound #bt-speaker .trk__title").textContent, $("#speaker").textContent], [BOX.name, "Kitchen"]);
  $("#speaker").textContent = "";
  await click("#bt-add");
  await press(0);
  eq($("#speaker").textContent, "Kitchen", "asked again after the dialog");
});

Deno.test("speaker: cancel while connecting reaches the server, and the box waits for the outcome", async () => {
  await open({ speaker: OWN });
  await click("#bt-add");
  await press(1);
  await then({ state: "searching", found: [{ address: "11:22:33:44:55:66", name: "Next door" }] });
  await click("#bt-found button");
  server = { ...server, state: "connecting" };
  await press(0);
  eq([$(".pl-modal"), sent.at(-1), changes], [null, "DELETE /search", 1]);
  eq($("#bt-speaker").textContent, T.bt.busy);
  await then({});
  eq($("#bt-speaker").textContent, T.bt.busy);
  away = true;
  await then({});
  away = false;
  await then({ state: "idle" });
  eq([$("#bt-speaker .trk__title").textContent, changes], [BOX.name, 2], "the rest of the page hears of it too");
  const at = clock.now;
  server = { ...server, speaker: null };
  await clock.advance(5000);
  eq([clock.now > at, $("#bt-speaker .trk__title").textContent], [true, BOX.name], "nobody asks any more");
});

Deno.test("speaker: a look at the dialog does not end what somebody else has begun", async () => {
  await open();
  await click("#bt-add");
  await press(0);
  refuse = "A speaker is being connected.";
  await click("#bt-add");
  await press(1);
  await press(0);
  eq(sent, ["POST /search"]);
});

Deno.test("speaker: two with the same name can be told apart, and no row moves", async () => {
  await open();
  await click("#bt-add");
  await press(1);
  const marks = () => doc.querySelectorAll("#bt-found button").map((e) => e.querySelector("[data-mark]")?.textContent ?? null);
  await then({ state: "searching", found: [BOX, { address: "11:22:33:44:55:66", name: "Den" }] });
  eq(marks(), [null, null]);
  await then({ found: [...server.found, { address: "AA:BB:CC:DD:EE:01", name: BOX.name }] });
  await then({});
  eq(marks(), ["EE:FF", null, "EE:01"]);
  eq(doc.querySelectorAll("#bt-found [data-mark]").length, 2);
  await press(0);
});

Deno.test("speaker: one that was paired elsewhere is named and chosen with one tap", async () => {
  await open({ other: BOX });
  eq($("#bt-speaker .st-hint").textContent, T.bt.other.replace("{name}", BOX.name));
  await click("#bt-keep");
  eq([sent, bodies], [["POST /speaker"], [{ address: BOX.address }]]);
  await then({ state: "connected", speaker: OWN, other: null });
  await press(1);
  eq($("#bt-speaker .trk__title").textContent, BOX.name);
});

Deno.test("speaker: without its keys it does not promise to come back", async () => {
  await open({ speaker: { ...OWN, connected: false, paired: false } });
  eq([$("#bt-speaker .trk__meta").textContent, $("#bt-add").textContent], [T.bt.lost, T.bt.connect]);
  await open({ by_hand: true, speaker: { ...OWN, connected: false, paired: false } });
  eq($("#bt-speaker .trk__meta").textContent, T.bt.away, "the page cannot connect that one");
});
