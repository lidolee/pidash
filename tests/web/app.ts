// The real app.html with a made-up server and a controlled clock, for tests of single modules. Contains
// no tests (file name without .test).
import { Doc, El, loadApp } from "./dom.ts";
import { FakeClock, setGlobals } from "./fakes.ts";

export const JS = "../../web/settings/js/";
export const clock = new FakeClock(), doc = new Doc();
export const sent: [string, string, unknown][] = [], gets: string[] = [];
/** An answer that is an error of the server; status 0 = no connection. */
export class Fail {
  constructor(public status = 503, public text = "broken") {}
}
/** What the server answers: a value, a Fail, or a promise of one. */
export const server = { answer: (_url: string, _method: string, _body: unknown): unknown => ({}) };
/** An answer that arrives when the test says so. */
export function late() {
  let arrive = (_v: unknown) => {};
  const answer = new Promise((r) => arrive = r);
  return { answer, arrive };
}

const listeners: [string, (e: Event) => void][] = [];
export const here = { pathname: "/home", hash: "", search: "", reloads: 0, went: [] as string[], assign: (u: string) => void here.went.push(u), reload: () => void here.reloads++ };
Date.now = () => clock.now;
setGlobals({
  document: doc,
  location: here,
  innerWidth: 1280,
  innerHeight: 800,
  history: { state: null, pushState() {}, replaceState: (_s: unknown, _t: string, u: string) => void here.went.push(u) },
  addEventListener: (t: string, fn: (e: Event) => void) => void listeners.push([t, fn]),
  dispatchEvent: (e: Event) => (listeners.filter(([t]) => t === e.type).forEach(([, fn]) => fn(e)), true),
  localStorage: { getItem: () => null, setItem() {} },
  setTimeout: clock.setTimeout,
  clearTimeout: clock.clear,
  fetch: async (url: string, init: { method?: string; body?: string | Blob; signal?: AbortSignal } = {}) => {
    const method = init.method ?? "GET", body = typeof init.body === "string" ? JSON.parse(init.body) : init.body;
    if (method === "GET") gets.push(url);
    else sent.push([method, url, body]);
    const data = await server.answer(url, method, body);
    if (init.signal?.aborted) throw new DOMException("x", "AbortError");
    if (data instanceof Fail && !data.status) throw new TypeError("Failed to fetch");
    const [out, status] = data instanceof Fail ? [{ error: { message: data.text } }, data.status] : [data, 200];
    return new Response(JSON.stringify(out), { status });
  },
});

/** Shows the page at `path` as if freshly opened. */
export function open(path: string) {
  loadApp(doc, path);
  here.pathname = path;
  here.hash = here.search = "";
  sent.length = gets.length = here.went.length = 0;
}
export const $ = (s: string): El => {
  const el = doc.querySelector(s);
  if (!el) throw new Error("missing: " + s);
  return el;
};
export const texts = (s: string) => doc.querySelectorAll(s).map((e) => e.textContent);
export const change = (s: string, value: string | boolean) => {
  Object.assign($(s), typeof value === "string" ? { value } : { checked: value });
  $(s).fire("change");
};
open("/home");
