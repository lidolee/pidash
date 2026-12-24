// Boot guard in web/index.html: if a CSS or JS file is missing while loading, the kiosk
// reloads as soon as the server answers, and otherwise never.
import { pageHtml } from "./texts.ts";
import { createContext, runInContext } from "node:vm";
import { type Call, eq, FakeClock, hangingFetch } from "./fakes.ts";

const HTML = pageHtml("index.html");
const GUARD = /<script>([\s\S]*?)<\/script>/.exec(HTML)![1];

function boot(offlineCopy = false) {
  const clock = new FakeClock();
  const calls: Call[] = [];
  const on: Record<string, (e?: unknown) => void> = {};
  let reloads = 0;
  // deno-lint-ignore no-explicit-any
  const ctx: any = {
    document: {
      addEventListener: (t: string, fn: () => void) => on[t] = fn,
      documentElement: { hasAttribute: (a: string) => offlineCopy && a === "data-offline-copy" },
    },
    addEventListener: (t: string, fn: () => void) => on[t] = fn,
    removeEventListener: (t: string) => delete on[t],
    location: { pathname: "/", reload: () => reloads++ },
    fetch: hangingFetch(calls),
    AbortController,
    setTimeout: clock.setTimeout,
    setInterval: clock.setInterval,
  };
  ctx.window = ctx;
  createContext(ctx);
  runInContext(GUARD, ctx);
  return { ctx, on, clock, calls, reloads: () => reloads };
}

Deno.test("boot guard: a complete start triggers nothing", async () => {
  const b = boot();
  b.ctx.pidashStarted = true;
  b.on.DOMContentLoaded();
  eq(b.on.error, undefined, "later load errors (hls.js, images) do not count");
  await b.clock.advance(3600_000);
  eq([b.calls.length, b.reloads()], [0, 0], "quiet");
});

for (const what of ["stylesheet missing", "module chain missing"]) {
  Deno.test(`boot guard: ${what} -> reloads as soon as the server answers`, async () => {
    const b = boot();
    if (what === "stylesheet missing") {
      b.on.error({ target: { tagName: "LINK", rel: "stylesheet" } });
      b.ctx.pidashStarted = true;
    }
    b.on.DOMContentLoaded();
    await b.clock.advance(3600_000); // the server hangs
    if (b.calls.length < 230) throw new Error("only " + b.calls.length + " checks");
    eq(b.calls.filter((c) => !c.aborted).length <= 1, true, "checks do not overlap");
    eq(b.reloads(), 0, "no blind reload");
    await b.calls.at(-1)!.reply("", 503);
    eq(b.reloads(), 0, "503 does not count");
    await b.clock.advance(15_000);
    await b.calls.at(-1)!.reply("");
    eq(b.reloads(), 1, "reloaded");
  });
}

Deno.test("boot guard: a lazily loaded module is missing (frame around Sunrise TV) -> reloads", async () => {
  const b = boot();
  b.ctx.pidashStarted = true;
  b.on.DOMContentLoaded();
  b.ctx.pidashRecover(new TypeError("Failed to fetch"));
  await b.clock.advance(15_000);
  await b.calls.at(-1)!.reply("");
  eq(b.reloads(), 1, "reloaded");
});

Deno.test("boot guard: a missing image is no reason", () => {
  const b = boot();
  b.on.error({ target: { tagName: "IMG" } });
  b.ctx.pidashStarted = true;
  b.on.DOMContentLoaded();
  eq(b.clock.pending, 0, "no timer");
});

Deno.test("boot guard: the offline copy makes way as soon as the server answers", async () => {
  const b = boot(true);
  b.ctx.pidashStarted = true;
  b.on.DOMContentLoaded();
  await b.clock.advance(15_000);
  await b.calls.at(-1)!.fail();
  eq(b.reloads(), 0, "still offline");
  await b.clock.advance(15_000);
  await b.calls.at(-1)!.reply("");
  eq(b.reloads(), 1, "reloaded");
});

Deno.test("app: missing files of an old HTML -> reloads once, never in a loop", async () => {
  const html = pageHtml("settings/app.html");
  const at = html.indexOf('addEventListener("error"');
  eq(at > 0 && at < html.indexOf('rel="stylesheet"'), true, "the guard comes before the stylesheets");
  const code = html.slice(at, html.indexOf("</script>", at));
  const store = new Map<string, unknown>();
  let on: (e: unknown) => void = () => {}, now = 1e12, reloads = 0, ok = true;
  new Function("addEventListener", "sessionStorage", "Date", "fetch", "location", code)(
    (_t: string, fn: typeof on, capture: boolean) => (eq(capture, true, "load errors do not bubble"), on = fn),
    { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: unknown) => store.set(k, v) },
    { now: () => now },
    () => Promise.resolve({ ok }),
    { pathname: "/home", reload: () => reloads++ },
  );
  const fail = async (target: unknown) => {
    on({ target });
    await new Promise((r) => setTimeout(r));
    return reloads;
  };
  eq(await fail({ tagName: "IMG" }), 0, "image");
  eq(await fail(globalThis), 0, "script error");
  eq(await fail({ tagName: "SCRIPT" }), 1, "module missing");
  eq(await fail({ tagName: "LINK", rel: "stylesheet" }), 1, "again right away: quiet");
  now += 10_000;
  eq(await fail({ tagName: "LINK", rel: "stylesheet" }), 2, "later again");
  now += 10_000;
  ok = false;
  eq(await fail({ tagName: "SCRIPT" }), 2, "the server does not answer properly");
});
