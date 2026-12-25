// PiDash's frame over Sunrise TV: a click into the picture moves it away, and it must always
// come back. sync.js, frame.js and sunrise.js are the real ones; page, time and Chrome are
// mocked.
const read = f => Deno.readTextFile(new URL(f, import.meta.url));
const code = (await Promise.all(["./sync.js", "./frame.js", "./sunrise.js"].map(read))).join("\n");
const ZDF = "/de/home/linearplayer/SV09007/ZDF%20HD", GUIDE = "/de/epg/initial", SERVER = "http://pi";

function same(a, b, msg) { if (a !== b) throw new Error(msg + ": " + a + " instead of " + b); }

/** A screen playing ZDF. `answer`: what the background says instead of the state. */
async function screen(answer = null) {
  const w = { t: 1_797_990_000_000, rev: 1, answer }, timers = [], on = [];
  const listen = (type, fn) => on.push([type, fn]);
  const fire = (type, e = {}) => { for (const [t, fn] of on) if (t === type) fn({ isTrusted: true, ...e }); };
  const element = tag => ({ tag, style: {}, on: {}, append() {}, addEventListener(t, fn) { this.on[t] = fn; }, contentWindow: { postMessage() {} } });
  const made = [], location = { pathname: ZDF, origin: "https://www.sunrisetv.ch" };
  const video = () => ({
    readyState: 4, paused: false, volume: 1, currentTime: w.t / 1000,
    play: () => Promise.resolve(), pause() {},
    getBoundingClientRect: () => ({ left: 0, top: 0 }),
  });
  const document = {
    video: video(), fullscreenElement: null,
    querySelector() { return this.video; },
    createElement(tag) { const e = element(tag); made.push(e); return e; },
    exitFullscreen() { this.fullscreenElement = null; return Promise.resolve(); },
    documentElement: { append() {} },
    addEventListener: listen,
  };
  const env = {
    document, location, addEventListener: listen, dispatchEvent() {}, innerWidth: 1920, innerHeight: 1080,
    Date: { now: () => w.t },
    history: { pushState: (_s, _t, path) => location.pathname = path },
    PopStateEvent: class {},
    performance: { setResourceTimingBufferSize() {}, getEntriesByType: () => [] },
    sessionStorage: { getItem: () => null, setItem() {} },
    setTimeout: (fn, ms) => timers.push({ at: w.t + ms, fn }),
    setInterval: (fn, every) => timers.push({ at: w.t + every, every, fn }),
    clearInterval() {},
    chrome: { i18n: { getMessage: k => k }, runtime: { sendMessage: m => Promise.resolve(m.type === "sync"
      ? w.answer ?? { state: { open: 1, rev: w.rev, path: ZDF, paused: false, pos: null, at: w.t, volume: 100, now: w.t }, sent: false, rtt: 2, offset: 0, server: SERVER } : true) } },
  };
  env.globalThis = env;
  new Function("env", `with (env) { ${code} }`)(env);
  if (made.length) throw new Error("frame before the first response");
  const s = { w, location, document, fire };
  s.run = async ms => {
    for (const end = w.t + ms; w.t < end;) {
      w.t += 100;
      for (const t of timers.filter(t => t.at <= w.t)) {
        if (t.every) t.at += t.every; else timers.splice(timers.indexOf(t), 1);
        t.fn();
      }
      for (let i = 0; i < 20; i++) await Promise.resolve();
    }
  };
  /** The sentence that covers the page, if any. */
  s.notice = () => made.find(e => e.textContent && e.style.display === "flex")?.textContent ?? "";
  if (answer !== null) return s;
  await s.run(1000);
  const [inner, box, pane] = ["iframe", "div", "div"].map((tag, i) => made.filter(e => e.tag === tag && !("textContent" in e))[i === 2 ? 1 : 0]);
  s.inner = inner;
  same(s.notice() + inner.style.cssText.endsWith("opacity:0"), "waittrue", "nothing blank while the wall loads");
  const report = () => fire("message", { source: inner.contentWindow, origin: SERVER, data: { pidash: "frame", x: 10, y: 10, w: 800, h: 450, radius: 4 } });
  s.report = report;
  report();
  timers.push({ at: w.t + 5000, every: 5000, fn: () => s.mute || report() });
  await s.run(400);
  /** Does the frame cover the page? */
  s.framed = () => box.style.display !== "none" && !document.fullscreenElement;
  s.input = () => { fire("pointerdown"); fire("pointerup"); };
  s.peek = async () => { s.input(); pane.on.click({ isTrusted: true }); await s.run(400); same(s.framed(), false, "click into the picture"); };
  s.open = async path => { s.input(); location.pathname = path; await s.run(400); };
  s.load = async () => { document.video = video(); fire("loadedmetadata", { target: document.video }); await s.run(400); };
  same(s.framed(), true, "at the start");
  return s;
}

Deno.test("same channel picked again: the frame comes back", async () => {
  const s = await screen();
  await s.peek();
  await s.run(5000);
  await s.open(GUIDE);
  await s.run(5000);
  same(s.framed(), false, "usable in the TV guide");
  await s.open(ZDF);
  same(s.framed(), true, "back on the same channel");
});

Deno.test("same channel from the player's list: the address stays, the picture reloads", async () => {
  const s = await screen();
  await s.peek();
  await s.run(10_000);
  await s.load();
  same(s.framed(), false, "the page stays usable when it reloads by itself");
  await s.run(10_000);
  s.input();
  await s.run(500);
  await s.load();
  same(s.framed(), true, "picked");
});

Deno.test("60 s without input: the frame comes back, whatever page is shown", async () => {
  for (const path of [ZDF, GUIDE, "/de/home"]) {
    const s = await screen();
    await s.peek();
    if (path !== ZDF) await s.open(path);
    await s.run(50_000);
    s.input();
    // Events the page triggers itself are not user input.
    for (let i = 0; i < 55; i++) { s.fire("keydown", { isTrusted: false }); await s.run(1000); }
    same(s.framed(), false, path + ": still in use");
    for (let i = 0; i < 7; i++) { s.fire("keydown", { isTrusted: false }); await s.run(1000); }
    same(s.framed(), true, path);
  }
});

Deno.test("the page's fullscreen would cover the frame: it ends too", async () => {
  const s = await screen();
  await s.peek();
  s.document.fullscreenElement = {};
  await s.run(61_000);
  same(s.framed(), true, "after 60 s");
});

Deno.test("channel changed, also in PiDash: the frame comes back at once", async () => {
  const s = await screen();
  await s.peek();
  s.w.rev = 2;
  await s.run(1000);
  same(s.framed(), true, "new state");
});

Deno.test("the wall does not load in the frame: a sentence instead of a white page, and it comes back", async () => {
  const s = await screen();
  same(s.notice(), "", "playing");
  s.mute = true; s.inner.src = "";
  await s.run(19_000); same(s.notice(), "", "one report late");
  await s.run(7_000); same(s.notice(), "silent", "says so");
  same([s.inner.src, s.inner.style.opacity].join(), SERVER + "/?sunrise=1,0", "loads again, Chrome's error page hidden");
  s.inner.src = ""; await s.run(21_000); same(s.inner.src, SERVER + "/?sunrise=1", "and again");
  s.mute = false; await s.run(6_000);
  same([s.notice(), s.inner.style.opacity].join(), ",", "back");
});

Deno.test("in the background the wall is slow: no reload", async () => {
  const s = await screen();
  s.mute = true; s.inner.src = ""; s.document.hidden = true;
  await s.run(120_000); same(s.notice() + s.inner.src, "", "left alone");
});

Deno.test("refused or no answer from the start: it says so until it works", async () => {
  for (const [answer, early, late] of [[{ denied: true }, "wait", "denied"], [{ down: true }, "wait", "down"]]) {
    const s = await screen(answer);
    await s.run(1000); same(s.notice(), early, "at first");
    await s.run(11_000); same(s.notice(), late, "then");
    s.w.answer = null; await s.run(1000); same(s.notice(), "wait", "the wall loads");
  }
});

Deno.test("refused later: it says so and goes on once the proof counts again", async () => {
  const s = await screen();
  s.w.answer = { denied: true }; await s.run(5000); same(s.notice(), "denied", "refused");
  s.w.answer = null; await s.run(1000); same(s.notice(), "", "again");
});

Deno.test("a Sunrise TV the user opened is never covered", async () => {
  for (const answer of [{ off: true }, undefined]) {
    const s = await screen(answer ?? false);
    await s.run(30_000); same(s.notice(), "", "untouched");
  }
});
