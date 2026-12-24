// Live TV: the pure sync control function of the wall display (web/livetv.js). The classic
// script runs as in the browser (vm context) and the exported function is tested directly,
// without DOM or hls.js.
import { createContext, runInContext } from "node:vm";

const SRC = Deno.readTextFileSync(new URL("../../web/livetv.js", import.meta.url));

// deno-lint-ignore no-explicit-any
function load(): any {
  // deno-lint-ignore no-explicit-any
  const ctx: any = { Number, Math, setInterval: () => 0, clearInterval: () => {} };
  ctx.globalThis = ctx;
  createContext(ctx);
  runInContext(SRC, ctx, { filename: "livetv.js" });
  return ctx.PidashLiveTv;
}

const L = load();

function eq(a: unknown, b: unknown, msg = "") {
  if (JSON.stringify(a) !== JSON.stringify(b)) {
    throw new Error(`${msg} expected ${JSON.stringify(b)}, got ${JSON.stringify(a)}`);
  }
}
function near(a: number, b: number, eps = 1e-9, msg = "") {
  if (Math.abs(a - b) > eps) throw new Error(`${msg} expected ${b}, got ${a}`);
}

Deno.test("livetv sync: waits without a target or a playingDate", () => {
  eq(L.syncStep({ playingDateMs: null, targetMs: 1000, currentTime: 1 }).action, "wait");
  eq(L.syncStep({ playingDateMs: 1000, targetMs: null, currentTime: 1 }).action, "wait");
  eq(L.syncStep(null).action, "wait");
});

Deno.test("livetv sync: normal speed within the dead band", () => {
  const s = L.syncStep({ playingDateMs: 10_030, targetMs: 10_000, currentTime: 5 });
  eq([s.action, s.rate], ["rate", 1]);
});

Deno.test("livetv sync: video ahead -> slower, behind -> faster, limited", () => {
  const ahead = L.syncStep({ playingDateMs: 10_200, targetMs: 10_000, currentTime: 5 });
  eq(ahead.action, "rate");
  near(ahead.rate, 0.95, 1e-9, "1 - 200/2000 = 0.9 -> clamped to 0.95");
  const slightlyBehind = L.syncStep({ playingDateMs: 9_900, targetMs: 10_000, currentTime: 5 });
  near(slightlyBehind.rate, 1.05);
  const small = L.syncStep({ playingDateMs: 10_060, targetMs: 10_000, currentTime: 5 });
  near(small.rate, 0.97);
  eq(small.diffMs, 60);
});

Deno.test("livetv sync: more than 1 s off -> seeks by exactly the difference", () => {
  // The video shows PDT 12.5 s, target 10 s: 2.5 s back.
  const s = L.syncStep({ playingDateMs: 12_500, targetMs: 10_000, currentTime: 40 });
  eq(s.action, "seek");
  near(s.to, 37.5);
  // The video is 3 s behind: 3 s forward.
  const t = L.syncStep({ playingDateMs: 7_000, targetMs: 10_000, currentTime: 40 });
  near(t.to, 43);
});

Deno.test("livetv sync: a seek stays in the seekable window, away from the live edge", () => {
  const s = L.syncStep({ playingDateMs: 5_000, targetMs: 10_000, currentTime: 40, seekable: { start: 20, end: 42 } });
  eq(s.action, "seek");
  near(s.to, 42 - L.SYNC.EDGE_S);
  const back = L.syncStep({ playingDateMs: 40_000, targetMs: 10_000, currentTime: 40, seekable: { start: 20, end: 42 } });
  near(back.to, 20);
});

Deno.test("livetv sync: target time = server time minus delay", () => {
  eq(L.targetMs(1_794_870_246_541, 3_530), 1_794_870_243_011);
  eq(L.targetMs(1000, null), null);
});
