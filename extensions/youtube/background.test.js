// The background worker against a Chrome and an offscreen document that are stood in for here:
// what it stores, what it asks of the offscreen document, and that it cleans up after itself.
import "./host.js";
import "./video.js";
import "./follow.js";

const code = Deno.readTextFileSync(new URL("background.js", import.meta.url));
const same = (got, want, msg = "") => {
  if (JSON.stringify(got) !== JSON.stringify(want)) throw new Error(`${msg} ${JSON.stringify(got)} instead of ${JSON.stringify(want)}`);
};
const settle = () => new Promise((done) => setTimeout(done, 10));
const watch = (id) => `https://www.youtube.com/watch?v=${id}`;

/** Runs background.js. `offscreen(msg)` answers for the offscreen document. */
function worker(offscreen = () => ({ ok: true, session: 1 })) {
  const w = {
    session: {}, // chrome.storage.session
    doc: false, // does the offscreen document exist
    tabs: {}, // id -> what chrome.tabs.get shows
    sent: [], // messages to the offscreen document
    badge: "",
    timer: null,
    capture: () => Promise.resolve("stream-1"),
    on: {},
  };
  const listen = (name) => ({ addListener: (heard) => { w.on[name] = heard; } });
  const chrome = {
    storage: {
      sync: { get: () => Promise.resolve({ host: "192.168.0.5:8080" }) },
      local: { get: () => Promise.resolve({ apiKey: "good" }) },
      session: {
        get: (defaults) => Promise.resolve({ ...defaults, ...w.session }),
        set: (values) => { Object.assign(w.session, structuredClone(values)); return Promise.resolve(); },
        remove: (key) => { delete w.session[key]; return Promise.resolve(); },
      },
    },
    runtime: {
      getContexts: () => Promise.resolve(w.doc ? [{}] : []),
      sendMessage: (msg) => {
        w.sent.push(msg);
        if (!w.doc) return Promise.reject(new Error("Receiving end does not exist."));
        return Promise.resolve().then(() => offscreen(msg));
      },
      onMessage: listen("message"),
    },
    offscreen: {
      createDocument: (o) => { w.created = o; w.doc = true; return Promise.resolve(); },
      closeDocument: () => { w.doc = false; return Promise.resolve(); },
    },
    tabCapture: { getMediaStreamId: (o) => { w.captured = o; return w.capture(); } },
    tabs: {
      get: (id) => w.tabs[id] ? Promise.resolve(w.tabs[id]) : Promise.reject(new Error("No tab with id")),
      onUpdated: listen("updated"),
      onRemoved: listen("removed"),
    },
    // Runs the function as Chrome would in the tab, against the page given in `w.page`.
    scripting: {
      executeScript: ({ target, func }) => {
        w.read = target;
        if (!w.page) return Promise.reject(new Error("Cannot access contents of the page."));
        const before = globalThis.document;
        globalThis.document = w.page;
        try {
          return Promise.resolve([{ frameId: 0, result: new Function(`return (${func})()`)() }]);
        } finally {
          globalThis.document = before;
        }
      },
    },
    action: { setBadgeText: ({ text }) => { w.badge = text; return Promise.resolve(); } },
  };
  new Function("chrome", "importScripts", "setTimeout", "clearTimeout", code)(
    chrome, () => {}, (run, ms) => { w.timer = { run, ms }; return 1; }, () => { w.timer = null; });
  /** A message from the popup or the offscreen document; resolves with the answer. */
  w.ask = (msg) => new Promise((done) => {
    if (w.on.message({ target: "background", ...msg }, {}, done) !== true) done(undefined);
  });
  w.types = () => w.sent.map((m) => m.type);
  return w;
}
const song = { type: "start", tabId: 7, url: watch("aaaaaaaaaaa") + "&list=PL1", title: "(2) First - YouTube" };

Deno.test("worker: starts the relay: PiDash first, then the tab's sound", async () => {
  const w = worker();
  same(await w.ask({ type: "status" }), { ok: true, relay: null });
  const relay = { tabId: 7, id: "aaaaaaaaaaa", title: "First", pending: null };
  same(await w.ask(song), { ok: true, relay });
  same(w.created.reasons, ["USER_MEDIA"]);
  same(w.sent, [
    { target: "offscreen", type: "open", base: "http://192.168.0.5:8080", headers: { Authorization: "Bearer good" }, id: "aaaaaaaaaaa", title: "First" },
    { target: "offscreen", type: "capture", streamId: "stream-1" },
  ]);
  same(w.captured, { targetTabId: 7 });
  same(w.session.relay, relay);
  same(w.badge, "♪");
  // The popup, opened again from any tab, is told the same after the worker slept.
  same(await w.ask({ type: "status" }), { ok: true, relay });

  same(await w.ask({ type: "stop" }), { ok: true, relay: null });
  same(w.sent.at(-1), { target: "offscreen", type: "release", tell: true });
  same([w.doc, w.session.relay, w.badge], [false, undefined, ""]);
});

Deno.test("worker: messages for others are left alone", () => {
  const w = worker();
  same(w.on.message({ target: "offscreen", type: "open" }, {}, () => {}), false);
  same(w.on.message({ target: "background", type: "unknown" }, {}, () => {}), false);
  same(w.on.message(undefined, {}, () => {}), false);
});

Deno.test("worker: PiDash refuses, so the tab is not captured and nothing is left open", async () => {
  const w = worker(() => ({ ok: false, status: 401, message: "Please sign in to PiDash." }));
  same(await w.ask(song), { ok: false, status: 401, message: "Please sign in to PiDash." });
  same(w.types(), ["open"]);
  same(w.captured, undefined);
  same([w.doc, w.session.relay, w.badge], [false, undefined, ""]);
  // Not a video: nothing is even opened.
  same((await w.ask({ ...song, url: "https://www.youtube.com/feed/library" })).ok, false);
  same((await w.ask({ ...song, url: "https://example.com/watch?v=aaaaaaaaaaa" })).ok, false);
  same(w.types(), ["open"]);
});

Deno.test("worker: Chrome refuses the capture, so PiDash is told to stop again", async () => {
  const w = worker();
  w.capture = () => Promise.reject(new Error("Extension has not been invoked for the current page"));
  const answer = await w.ask(song);
  same([answer.ok, answer.code], [false, "capture"]);
  same(w.types(), ["open", "release"]);
  same(w.sent.at(-1).tell, true);
  same([w.doc, w.session.relay, w.badge], [false, undefined, ""]);

  // The same when the offscreen document cannot open the stream.
  const v = worker((msg) => msg.type === "capture" ? { ok: false, code: "capture", message: "NotAllowedError" } : { ok: true, session: 1 });
  same((await v.ask(song)).code, "capture");
  same(v.types(), ["open", "capture", "release"]);
  same([v.doc, v.session.relay], [false, undefined]);
});

Deno.test("worker: a second tab takes over with the offscreen document that is there", async () => {
  const w = worker();
  await w.ask(song);
  w.created = null;
  same((await w.ask({ type: "start", tabId: 9, url: "https://music.youtube.com/watch?v=bbbbbbbbbbb", title: "Second - YouTube Music" })).relay,
    { tabId: 9, id: "bbbbbbbbbbb", title: "Second", pending: null });
  same(w.created, null);
  same(w.types(), ["open", "capture", "open", "capture"]);
  same(w.captured, { targetTabId: 9 });
});

Deno.test("worker: the relay follows its tab to the next video", async () => {
  const w = worker();
  await w.ask(song);
  w.sent.length = 0;
  // Another tab, and changes that say nothing about the video, cost no look at PiDash.
  w.tabs[8] = { url: watch("ccccccccccc"), title: "Other - YouTube" };
  w.on.updated(8, { url: watch("ccccccccccc") });
  w.tabs[7] = { url: watch("aaaaaaaaaaa"), title: "First - YouTube" };
  w.on.updated(7, { audible: true });
  w.on.updated(7, { title: "(3) First - YouTube" });
  await settle();
  same(w.sent, []);

  // YouTube changes the address first: wait for the title.
  w.tabs[7] = { url: watch("bbbbbbbbbbb"), title: "First - YouTube" };
  w.on.updated(7, { url: watch("bbbbbbbbbbb") });
  await settle();
  same(w.sent, []);
  same(w.session.relay.pending.id, "bbbbbbbbbbb");
  same(w.timer !== null, true);
  w.tabs[7].title = "Second - YouTube";
  w.on.updated(7, { title: "Second - YouTube" });
  await settle();
  same(w.sent, [{ target: "offscreen", type: "announce", id: "bbbbbbbbbbb", title: "Second" }]);
  same(w.session.relay, { tabId: 7, id: "bbbbbbbbbbb", title: "Second", pending: null });
  same(w.timer, null);
  same(w.doc, true);
});

Deno.test("worker: a title that never comes is not waited for, and a refused video is tried again", async () => {
  let taken = false;
  const w = worker((msg) => msg.type === "announce" && !taken ? { ok: false, status: 0, message: "" } : { ok: true, session: 2 });
  await w.ask(song);
  w.sent.length = 0;
  w.tabs[7] = { url: watch("bbbbbbbbbbb"), title: "First - YouTube" };
  w.on.updated(7, { url: watch("bbbbbbbbbbb") });
  await settle();
  same(w.sent, []);
  // The timer looks again. Three seconds have not really passed here, so the title does it.
  w.tabs[7].title = "Second - YouTube";
  w.timer.run();
  await settle();
  same(w.types(), ["announce"]);
  same(w.session.relay.id, "aaaaaaaaaaa"); // PiDash did not take it: still the old video
  same(w.timer !== null, true);
  taken = true;
  w.timer.run();
  await settle();
  same(w.types(), ["announce", "announce"]);
  same(w.session.relay.id, "bbbbbbbbbbb");
  same(w.timer, null);
});

Deno.test("worker: the relay ends when its tab leaves YouTube or is closed", async () => {
  const w = worker();
  await w.ask(song);
  // Chrome shows no address any more once the tab is on another site.
  w.tabs[7] = { title: "" };
  w.on.updated(7, { status: "complete" });
  await settle();
  same(w.sent.at(-1), { target: "offscreen", type: "release", tell: true });
  same([w.doc, w.session.relay, w.badge], [false, undefined, ""]);

  await w.ask(song);
  w.on.removed(8);
  await settle();
  same(w.doc, true);
  w.on.removed(7);
  await settle();
  same([w.doc, w.session.relay, w.badge], [false, undefined, ""]);
});

Deno.test("worker: the relay ended by itself, and leftovers do not count as a relay", async () => {
  const w = worker();
  await w.ask(song);
  w.sent.length = 0;
  same(await w.ask({ type: "ended", reason: "replaced" }), { ok: true });
  same(w.sent, []); // the offscreen document has let go already
  same([w.doc, w.session.relay, w.badge], [false, undefined, ""]);

  // Stored, but the offscreen document is gone (the browser closed it).
  await w.ask(song);
  w.doc = false;
  same(await w.ask({ type: "status" }), { ok: true, relay: null });
  same([w.session.relay, w.badge], [undefined, ""]);
  // The other way round: a document nobody knows about is closed.
  w.doc = true;
  same(await w.ask({ type: "status" }), { ok: true, relay: null });
  same(w.doc, false);
  // Stop with nothing running is harmless.
  same(await w.ask({ type: "stop" }), { ok: true, relay: null });
});

Deno.test("worker: reads where the video is from the relayed tab", async () => {
  /** A page with these elements: selector -> element. */
  const page = (found) => ({ querySelector: (q) => found[q] || null });
  const player = (...classes) => ({ classList: { contains: (c) => classes.includes(c) } });
  const w = worker();
  w.page = page({ video: { currentTime: 1, paused: false } });
  same(await w.ask({ type: "position" }), { ok: false }); // no relay: the tab is not looked at
  same(w.read, undefined);
  await w.ask(song);
  same(await w.ask({ type: "position" }), { ok: true, seen: { pos: 1, paused: false, ad: false } });
  same(w.read, { tabId: 7 });
  // The main video counts, not a preview elsewhere on the page.
  w.page = page({ "video.html5-main-video": { currentTime: 61.5, paused: true }, video: { currentTime: 2, paused: false },
    ".html5-video-player": player("playing-mode") });
  same((await w.ask({ type: "position" })).seen, { pos: 61.5, paused: true, ad: false });
  w.page = page({ "video.html5-main-video": { currentTime: 4, paused: false }, ".html5-video-player": player("ad-showing", "playing-mode") });
  same((await w.ask({ type: "position" })).seen, { pos: 4, paused: false, ad: true });
  // No player, or Chrome does not let the extension look: no reading, and the relay stays.
  w.page = page({});
  same(await w.ask({ type: "position" }), { ok: false });
  w.page = null;
  same(await w.ask({ type: "position" }), { ok: false });
  same([w.doc, w.session.relay.id], [true, "aaaaaaaaaaa"]);
});
