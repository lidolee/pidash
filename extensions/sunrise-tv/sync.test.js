// Two simulated screens against a mocked state (src/plugins/sunrise.rs):
// `deno test extensions/sunrise-tv/`. Time is simulated, one step = 100 ms.
import "./sync.js";

const { contentKey, createSync } = globalThis.PidashSync;
const ZDF = "/de/home/linearplayer/SV09007/ZDF%20HD", RTL = "/de/home/linearplayer/SV09068/RTL%20HD";
const REPLAY = "/de/home/replay/SV09007/crid:~~2Fgn.tv,imi:77/Title/null";
const T0 = 1_797_990_000_000, EPOCH = 1_420_070_400;   // time base of the Sunrise player

function assert(ok, msg) { if (!ok) throw new Error(msg); }

function world() {
  const w = { t: T0, down: false, screens: [], st: { open: 1, rev: 1, path: null, paused: false, pos: null, at: 0 } };
  w.change = c => {
    if (c.settle !== undefined && (c.settle !== w.st.rev || w.st.pos != null)) return;
    w.st = { open: 1, rev: c.settle ?? w.st.rev + 1, path: c.path, paused: c.paused, pos: c.pos, at: c.at ?? w.t };
  };
  w.screen = ({ clock = 0, delay = 17 } = {}) => {
    const s = { path: "/de/home", video: null, black: false, gos: 0, reloads: 0, failures: [], seeks: 0 };
    const now = () => w.t + clock;
    // New content loads for 800 ms: live with its own delay, replay from 381 s.
    s.open = path => {
      s.path = path; s.video = null; s.loading = null;
      if (s.dead && contentKey(path)) return;
      if (s.black && contentKey(path)) { s.black = false; return; }
      if (contentKey(path)) s.loading = { at: w.t + 800, live: path.includes("linear") };
    };
    const make = (live, start) => {
      let pos = start ?? (live ? w.t / 1000 - EPOCH - delay : 381);
      const v = {
        live, readyState: 4, seeking: false, paused: false, playbackRate: 1,
        get currentTime() { return pos; },
        set currentTime(x) { pos = x; s.seeks++; v.seeking = true; s.seekEnd = w.t + 200; },
        pause() { if (!v.paused) { v.paused = true; s.sync.media("pause"); } },
        play() { if (v.paused) { if (v.ended) { v.ended = false; pos = 0; } v.paused = false; s.sync.media("play"); } },
        step() { if (!v.paused && !v.seeking) pos += 0.1 * v.playbackRate; },
      };
      return v;
    };
    s.sync = createSync({
      now, path: () => s.path, video: () => s.video, play: v => v.play(),
      go: (path, reload) => {
        s.gos++; if (reload) s.reloads++;
        if (s.stuck && !reload) return;
        if (!s.lag) { s.open(path); return; }
        s.path = "/de/epg/initial"; s.video = s.loading = null; s.arrive = { at: w.t + s.lag, path };
      },
      failed: (rev, yes) => s.failures.push([rev, yes]),
      send: change => {
        if (w.down) return Promise.resolve(null);
        if (s.during) { const fn = s.during; s.during = null; fn(); }   // click while the response is on its way
        if (change) w.change(change);
        return Promise.resolve({ state: { ...w.st }, sent: !!change, rtt: 4, offset: -clock });
      },
    });
    s.user = fn => { s.sync.input(); fn(s.video); };
    s.step = () => {
      if (s.arrive && w.t >= s.arrive.at) { const { path } = s.arrive; s.arrive = null; s.open(path); }
      if (s.video && s.frozen) { s.video.readyState = 1; return; }
      if (s.video && s.endsAt && s.video.currentTime >= s.endsAt && !s.video.ended) { s.video.ended = true; s.video.duration = s.endsAt; s.video.pause(); }
      if (s.loading && w.t >= s.loading.at) { s.video = make(s.loading.live, s.loading.live ? 0 : null); s.loading = null; s.loadedAt = w.t; s.sync.media("loadedmetadata"); }
      // As measured: live starts at 0 and jumps to the live position by itself.
      if (s.video && s.video.live && s.video.currentTime < 300 && w.t >= s.loadedAt + 400) { s.video.currentTime = w.t / 1000 - EPOCH - delay; s.seeks--; }
      if (s.video && s.video.seeking && w.t >= s.seekEnd) { s.video.seeking = false; s.sync.media("seeked"); }
      if (s.video) s.video.step();
    };
    s.video = make(false, 5);   // start page preview
    w.screens.push(s);
    return s;
  };
  w.run = async seconds => {
    for (let i = 0; i < seconds * 10; i++) {
      w.t += 100;
      for (const s of w.screens) s.step();
      if (i % 5 === 0) for (const s of w.screens) await s.sync.tick();
    }
  };
  return w;
}
function together(a, b, what, tolerance = 0.05) {
  assert(contentKey(a.path) === contentKey(b.path), what + ": " + a.path + " / " + b.path);
  assert(a.video && b.video, what + ": no picture");
  assert(a.video.paused === b.video.paused, what + ": pause differs");
  const d = Math.abs(a.video.currentTime - b.video.currentTime);
  assert(d <= tolerance, what + ": " + d.toFixed(3) + " s apart");
}
async function playing(opts) {
  const w = world(), a = w.screen({ delay: 17 }), b = w.screen({ delay: 24, clock: 90_000, ...opts });
  await w.run(1);
  a.user(() => a.open(ZDF));
  await w.run(25);
  return { w, a, b };
}

Deno.test("content: channel without title, program with id", () => {
  assert(contentKey(ZDF) === contentKey("/de/home/linearplayer/SV09007/Another%20Title"), "title is ignored");
  assert(contentKey(ZDF) !== contentKey(RTL), "different channel");
  assert(contentKey(REPLAY) !== contentKey(REPLAY.replace("77", "78")), "different program");
  assert(contentKey("/de/home") === null && contentKey(undefined) === null, "no player");
});

Deno.test("pick a channel: the other screen follows, even with a wrong clock", async () => {
  const { a, b } = await playing();
  together(a, b, "live");
  assert(b.gos === 1 && b.seeks <= 2, "one change, hardly any jumps: " + b.gos + "/" + b.seeks);
  assert(a.gos === 0 && a.seeks === 0, "the screen in use is not disturbed");
});

Deno.test("channel change, rewind, seek and pause work from both screens", async () => {
  const { w, a, b } = await playing();
  b.user(() => b.open(RTL)); await w.run(20); together(a, b, "channel changed");
  assert(a.path === RTL, "a follows");
  a.user(() => a.open(REPLAY)); await w.run(20); together(a, b, "Replay");
  b.user(v => { v.currentTime += 30; }); await w.run(10); together(a, b, "skipped forward");
  const before = a.video.currentTime;
  a.user(v => { v.currentTime -= 10; }); await w.run(10); together(a, b, "back");
  assert(a.video.currentTime < before + 1, "the jump back stayed");
  b.user(v => v.pause()); await w.run(5); together(a, b, "pause");
  assert(a.video.paused, "a pauses");
  a.user(v => v.play()); await w.run(10); together(a, b, "resume");
  assert(!b.video.paused, "b plays");
});

Deno.test("a click during a running request is not lost", async () => {
  const { w, a, b } = await playing();
  b.during = () => b.user(() => b.open(RTL)); await w.run(20);
  together(a, b, "channel changed");
  assert(a.path === RTL && b.path === RTL, a.path + " " + b.path);
  const at = a.video.currentTime;
  b.during = () => b.user(v => { v.currentTime -= 60; }); await w.run(10);
  together(a, b, "rewound");
  assert(a.video.currentTime < at - 40, "the jump stayed");
});

Deno.test("quick channel changes: both end up on the last one", async () => {
  const { w, a, b } = await playing();
  a.user(() => a.open(RTL)); await w.run(0.6);
  a.user(() => a.open(ZDF)); await w.run(0.6);
  a.user(() => a.open(RTL)); await w.run(25);
  together(a, b, "last channel");
  assert(a.path === RTL && b.path === RTL, a.path + " " + b.path);
});

Deno.test("a pause without input (browser blocks sound) does not pause the others", async () => {
  const { w, a, b } = await playing();
  b.video.pause(); await w.run(10);
  together(a, b, "keeps playing");
  assert(!a.video.paused, "a never stopped");
});

Deno.test("browsing the channel menu is not interrupted, but the next command is followed", async () => {
  const { w, a, b } = await playing();
  b.user(() => b.open("/de/tvguide")); await w.run(30);
  assert(b.path === "/de/tvguide" && !a.video.paused, "b browses, a plays");
  a.user(() => a.open(RTL)); await w.run(20);
  together(a, b, "next command");
});

Deno.test("Pi briefly gone: the command is not lost", async () => {
  const { w, a, b } = await playing();
  w.down = true;
  a.user(() => a.open(RTL)); await w.run(3);
  w.down = false; await w.run(20);
  together(a, b, "caught up");
  assert(b.path === RTL, "b follows");
});

Deno.test("change without reload gets stuck: reload after two attempts", async () => {
  const w = world(), a = w.screen(), b = w.screen();
  b.stuck = true;
  await w.run(1);
  a.user(() => a.open(ZDF)); await w.run(50);
  together(a, b, "reloaded");
  assert(b.reloads === 1, "once: " + b.reloads);
});

Deno.test("right page but no player: opened again", async () => {
  const w = world(), a = w.screen(), b = w.screen();
  b.black = true;
  await w.run(1);
  a.user(() => a.open(ZDF)); await w.run(30);
  together(a, b, "after a black picture");
  assert(b.gos === 2, "opened twice: " + b.gos);
});

Deno.test("channel without a picture: reported, reloaded once, then retried only rarely", async () => {
  const { w, a, b } = await playing();
  a.dead = b.dead = true;
  w.change({ path: RTL, paused: false, pos: null }); await w.run(60);
  assert(a.gos === 3 && a.reloads === 1, "three times: " + a.gos + "/" + a.reloads);
  assert(a.failures.length === 1 && a.failures[0][1] === true, "reported once");
  await w.run(600);
  assert(a.gos >= 5 && a.gos <= 6, "rarely: " + a.gos);
  a.dead = b.dead = false;
  w.change({ path: ZDF, paused: false, pos: null }); await w.run(25);
  together(a, b, "next channel");
});

Deno.test("command from PiDash with a position: both play the same spot", async () => {
  const { w, a, b } = await playing();
  w.change({ path: REPLAY, paused: false, pos: 900, at: w.t + 2500 }); await w.run(20);
  together(a, b, "position in the recording");
  const d = a.video.currentTime - (900 + (w.t - w.st.at) / 1000);
  assert(Math.abs(d) < 0.05, "off position: " + d);
  assert(a.failures.length === 0, "nothing reported");
});

Deno.test("unrelated window and closed Sunrise TV: touch nothing", async () => {
  const s = createSync({ now: () => 0, path: () => ZDF, video: () => null, send: () => Promise.resolve({ off: true }) });
  assert(await s.tick() === false, "ticking ends");
  const { w, a } = await playing();
  w.st = { ...w.st, open: null, paused: true }; await w.run(3);
  assert(!a.video.paused, "closed: the player stays as it is");
});

Deno.test("one-minute outage: the picture comes back by itself", async () => {
  const { w, a, b } = await playing();
  a.dead = true; a.video = null; await w.run(60);
  a.dead = false; await w.run(130);
  together(a, b, "after the outage");
});

Deno.test("player stuck: reopened", async () => {
  const { w, a, b } = await playing();
  const gos = a.gos;
  a.frozen = true; await w.run(17);
  assert(a.gos > gos, "reopened");
  a.frozen = false; await w.run(30);
  together(a, b, "plays again");
});

Deno.test("page leaves the channel by itself: brought back", async () => {
  const { w, a, b } = await playing();
  await w.run(5);
  b.open("/de/home"); await w.run(15);
  together(a, b, "back");
});

Deno.test("channel changed while the page is still switching: straight to the new channel", async () => {
  const { w, a, b } = await playing();
  a.lag = b.lag = 1500;
  w.change({ path: RTL, paused: false, pos: null }); await w.run(0.6);
  w.change({ path: REPLAY, paused: false, pos: 900 }); await w.run(5);
  assert(a.path === REPLAY && a.video && b.path === REPLAY, "arrived: " + a.path);
});

Deno.test("recording finished: stops instead of starting over", async () => {
  const { w, a, b } = await playing();
  a.endsAt = b.endsAt = 930;
  w.change({ path: REPLAY, paused: false, pos: 900 }); await w.run(60);
  assert(a.video.currentTime > 929 && b.video.currentTime > 929, "at the end: " + a.video.currentTime);
  assert(!w.st.paused, "no pause reported");
});
