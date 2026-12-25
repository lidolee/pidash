// Shared fakes: a controllable clock and a DOM that only counts what the wall display code
// really writes. Contains no tests (file name without .test).

/** Timers that only `advance()` moves on; microtasks really run in between. */
export class FakeClock {
  now = 0;
  private seq = 1;
  private timers = new Map<number, { at: number; every: number; fn: () => void }>();

  setTimeout = (fn: () => void, ms = 0): number => this.add(fn, ms, 0);
  setInterval = (fn: () => void, ms = 0): number => this.add(fn, ms, Math.max(1, ms));
  clear = (id: number | null | undefined): void => {
    if (id != null) this.timers.delete(id);
  };
  private add(fn: () => void, ms: number, every: number): number {
    const id = this.seq++;
    this.timers.set(id, { at: this.now + ms, every, fn });
    return id;
  }
  /** The timers of now belong to the page: they survive `restart`. */
  keep(): void {
    this.kept = new Set(this.timers.keys());
  }
  private kept = new Set<number>();
  /** Back to 0, with only the kept timers running. */
  restart(): void {
    this.now = 0;
    for (const [id, t] of this.timers) {
      if (this.kept.has(id)) t.at = t.every;
      else this.timers.delete(id);
    }
  }
  get pending(): number {
    return this.timers.size;
  }
  async advance(ms: number): Promise<void> {
    const end = this.now + ms;
    await flush();
    for (;;) {
      let next: [number, { at: number; every: number; fn: () => void }] | null = null;
      for (const t of this.timers) if (t[1].at <= end && (!next || t[1].at < next[1].at)) next = t;
      if (!next) break;
      const [id, t] = next;
      this.now = t.at;
      if (t.every) t.at += t.every;
      else this.timers.delete(id);
      t.fn();
      await flush();
    }
    this.now = end;
  }
}

/** Runs all pending promise chains. */
export async function flush(): Promise<void> {
  for (let i = 0; i < 50; i++) await Promise.resolve();
}

/** For chains through several modules: a loaded answer that starts the next request. */
export async function settle(rounds = 8): Promise<void> {
  for (let i = 0; i < rounds; i++) await flush();
}

/** The steps of the setup wizard: already loaded when it fetches one. */
export async function loadSteps() {
  for (const step of ["keys", "place", "sound", "calendar", "screens", "devices", "ready"]) {
    await import(`../../web/pages/start/${step}.js`);
  }
}

/** Replaces global names (including those Deno defines as getters). */
export function setGlobals(o: Record<string, unknown>): void {
  for (const [k, value] of Object.entries(o)) {
    Object.defineProperty(globalThis, k, { value, writable: true, configurable: true });
  }
}

/** Open response: the test decides when it arrives and with what. */
export interface Call {
  url: string;
  aborted: boolean;
  reply(body: unknown, status?: number): Promise<void>;
  fail(): Promise<void>;
}

/** Fake fetch that never answers by itself and respects `signal`. */
export function hangingFetch(calls: Call[]) {
  return (url: string, init: { signal?: AbortSignal } = {}) =>
    new Promise((resolve, reject) => {
      const call: Call = {
        url,
        aborted: false,
        reply(body, status = 200) {
          resolve({ ok: status < 300, status, json: () => Promise.resolve(body) });
          return flush();
        },
        fail() {
          reject(new TypeError("Failed to fetch"));
          return flush();
        },
      };
      init.signal?.addEventListener("abort", () => {
        call.aborted = true;
        reject(new DOMException("aborted", "AbortError"));
      });
      calls.push(call);
    });
}

/** Element that counts writes to text, classes, style and children. */
export class FakeElement {
  writes = 0;
  hidden = false;
  style: Record<string, string>;
  dataset: Record<string, string> = {};
  children: FakeElement[] = [];
  classes = new Set<string>();
  listeners: Record<string, (() => void)[]> = {};
  parts: Record<string, FakeElement> = {};
  private text = "";
  constructor() {
    this.style = new Proxy({} as Record<string, string>, {
      set: (t, k, v) => {
        this.writes++;
        t[k as string] = v;
        return true;
      },
      get: (t, k) => t[k as string] ?? "",
    });
  }
  get textContent(): string {
    return this.text;
  }
  set textContent(v: string) {
    this.writes++;
    this.text = String(v);
    this.children = [];
  }
  get innerHTML(): string {
    return this.text;
  }
  set innerHTML(v: string) {
    this.writes++;
    this.text = v;
  }
  // As in the browser: toggle(x, same state) does not write the attribute again, while
  // add()/remove() always do.
  classList = {
    toggle: (c: string, on: boolean) => {
      if (this.classes.has(c) !== on) {
        this.writes++;
        if (on) this.classes.add(c);
        else this.classes.delete(c);
      }
      return on;
    },
    add: (c: string) => {
      this.writes++;
      this.classes.add(c);
    },
    remove: (c: string) => {
      this.writes++;
      this.classes.delete(c);
    },
    contains: (c: string) => this.classes.has(c),
  };
  querySelector(sel: string): FakeElement {
    return this.parts[sel] ??= new FakeElement();
  }
  append(...e: FakeElement[]) {
    this.writes++;
    this.children.push(...e);
  }
  appendChild(e: FakeElement) {
    this.append(e);
  }
  addEventListener(t: string, fn: () => void) {
    (this.listeners[t] ??= []).push(fn);
  }
}

/** The wall display's `document`: every ID and every prayer row exists exactly once. */
export function fakeDocument() {
  const byId: Record<string, FakeElement> = {};
  const rows: Record<string, FakeElement> = {};
  for (const k of ["fajr", "sunrise", "dhuhr", "asr", "maghrib", "isha"]) {
    rows[k] = new FakeElement();
    rows[k].dataset.k = k;
  }
  const get = (id: string) => byId[id] ??= new FakeElement();
  const doc = {
    hidden: false,
    documentElement: new FakeElement(),
    getElementById: get,
    createElement: () => new FakeElement(),
    addEventListener() {},
    querySelector: (sel: string) => rows[/data-k="(\w+)"/.exec(sel)?.[1] ?? ""] ?? null,
    querySelectorAll: () => Object.values(rows).map((r) => r.querySelector(".p-prog")),
  };
  const writes = () => {
    let n = 0;
    const count = (e: FakeElement) => {
      n += e.writes;
      Object.values(e.parts).forEach(count);
    };
    Object.values(byId).forEach(count);
    Object.values(rows).forEach(count);
    return n;
  };
  return { doc, get, rows, writes };
}

export function eq(a: unknown, b: unknown, msg = ""): void {
  if (JSON.stringify(a) !== JSON.stringify(b)) {
    throw new Error(`${msg}: expected ${JSON.stringify(b)}, got ${JSON.stringify(a)}`);
  }
}

/** For files whose tests share a page: `Deno.test`, but every test starts after `fresh()`. So each
 *  one also passes alone (`--filter`) and in any order (`--shuffle`). */
export const testsAfter = (fresh: () => void | Promise<void>) => (name: string, run: (t: Deno.TestContext) => void | Promise<void>) =>
  Deno.test(name, async (t) => {
    await fresh();
    await run(t);
  });
