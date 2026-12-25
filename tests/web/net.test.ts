// web/pages/net.js: a timeout for every request and polls without overlap.
import { type Call, eq, FakeClock, flush, hangingFetch, setGlobals, testsAfter } from "./fakes.ts";

const clock = new FakeClock();
const calls: Call[] = [];
setGlobals({ setTimeout: clock.setTimeout, clearTimeout: clock.clear });
const net = await import("../../web/pages/net.js");
const test = testsAfter(() => {
  calls.length = 0;
  setGlobals({ fetch: hangingFetch(calls) });
});

test("getJson: a hanging request is aborted after the timeout", async () => {
  let error = "";
  net.getJson("/x", { timeoutMs: 8000 }).catch((e: Error) => error = e.message);
  await clock.advance(7999);
  eq([calls[0].aborted, error], [false, ""], "before the timeout");
  await clock.advance(1);
  eq([calls[0].aborted, error], [true, "no answer after 8 s"], "after the timeout");
});

test("getJson: the default timeout is above the server's 20 s network timeout", async () => {
  net.getJson("/x").catch(() => {});
  await clock.advance(20_000);
  eq(calls[0].aborted, false, "the server may still answer");
  await clock.advance(net.TIMEOUT_MS - 20_000);
  eq(calls[0].aborted, true, "then it ends");
});

test("getJson: a hanging body counts too; success clears the timer", async () => {
  setGlobals({
    fetch: (_u: string, i: { signal: AbortSignal }) =>
      Promise.resolve({
        ok: true,
        json: () => new Promise((_r, rej) => i.signal.addEventListener("abort", () => rej(new Error("x")))),
      }),
  });
  let failed = false;
  net.getJson("/x", { timeoutMs: 10 }).catch(() => failed = true);
  await clock.advance(10);
  eq(failed, true, "body aborted");
  setGlobals({ fetch: hangingFetch(calls) });
  calls.length = 0;
  const p = net.getJson("/x");
  await calls[0].reply({ a: 1 });
  eq(await p, { a: 1 }, "answer");
  eq(clock.pending, 0, "no timer is left");
});

test("getJson: mustBeOk turns 503 into an error, otherwise the JSON counts", async () => {
  const a = net.getJson("/x");
  await calls[0].reply({ error: 1 }, 503);
  eq(await a, { error: 1 }, "without mustBeOk");
  let msg = "";
  net.getJson("/x", { mustBeOk: true }).catch((e: Error) => msg = e.message);
  await calls[1].reply({ error: 1 }, 503);
  eq(msg, "HTTP 503", "with mustBeOk");
});

test("singleFlight: never two runs at once, fresh() adds exactly one afterwards", async () => {
  const open: (() => void)[] = [];
  const args: number[] = [];
  const run = net.singleFlight((n: number) => {
    args.push(n);
    return new Promise<void>((r) => open.push(r));
  });
  run(1);
  await flush();
  run(2); // poll during the run: skipped
  await flush();
  eq(args, [1], "no second run");
  run.fresh(3);
  run.fresh(4); // several requests -> one follow-up run with the last one
  open[0]();
  await flush();
  eq(args, [1, 4], "one follow-up run");
  open[1]();
  await flush();
  run(5);
  await flush();
  eq(args, [1, 4, 5], "free again afterwards");
});

test("singleFlight: an error frees the poll again", async () => {
  let n = 0;
  const run = net.singleFlight(() => {
    n++;
    throw new Error("broken");
  });
  await run().catch(() => {});
  await run().catch(() => {});
  eq(n, 2, "runs");
});

test("net: 401 means not paired (any more): the wall display shows the code and keeps its settings", async () => {
  const went: string[] = [];
  setGlobals({
    location: { pathname: "/", search: "", replace: (u: string) => went.push(u) },
    fetch: () => Promise.resolve(new Response("{}", { status: 401 })),
  });
  await net.getJson("/api/today");
  Object.assign(globalThis.location, { search: "?kiosk=1&room=Living%20room" });
  await net.getJson("/api/today");
  eq(went, ["/login?screen", "/login?screen&kiosk=1&room=Living%20room"]);
});
