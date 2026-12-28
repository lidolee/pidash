// Small real DOM for the list tests: HTML strings are parsed, rows can be moved, selectors
// find them again. Covers what web/settings/js uses.
import { pageHtml } from "./texts.ts";

type Handler = (e: FakeEvent) => unknown;
export interface FakeEvent {
  type: string;
  target: El;
  key?: string;
  button?: number;
  pointerId?: number;
  ctrlKey?: boolean;
  clientY?: number;
  defaultPrevented: boolean;
  preventDefault(): void;
  stopPropagation(): void;
}

const VOID = new Set(["img", "input", "br", "path", "circle"]);

export class El {
  parentNode: El | null = null;
  childNodes: (El | string)[] = [];
  attrs = new Map<string, string>();
  handlers: [string, Handler][] = [];
  style = {
    setProperty(k: string, v: string) {
      this[k] = v;
    },
    removeProperty(k: string) {
      delete this[k];
    },
  } as Record<string, string> & { setProperty(k: string, v: string): void; removeProperty(k: string): void };
  rect = { top: 0, bottom: 0, left: 0, right: 0, height: 0 };
  offsetHeight = 0;
  offsetWidth = 0;
  tabIndex = 0;
  title = "";
  scrollTop = 0;
  private typed: string | null = null;
  checked = false;
  constructor(public doc: Doc, public tagName: string) {}

  getAttribute(n: string) {
    return this.attrs.get(n) ?? null;
  }
  setAttribute(n: string, v: string) {
    this.attrs.set(n, String(v));
  }
  hasAttribute(n: string) {
    return this.attrs.has(n);
  }
  removeAttribute(n: string) {
    this.attrs.delete(n);
  }
  toggleAttribute(n: string, on: boolean) {
    if (on) this.attrs.set(n, "");
    else this.attrs.delete(n);
  }
  get id() {
    return this.attrs.get("id") ?? "";
  }
  get className() {
    return this.attrs.get("class") ?? "";
  }
  set className(v: string) {
    this.attrs.set("class", v);
  }
  get dataset(): Record<string, string> {
    const name = (k: string) => "data-" + k.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());
    return new Proxy({}, {
      get: (_t, k) => this.attrs.get(name(String(k))),
      set: (_t, k, v) => (this.attrs.set(name(String(k)), String(v)), true),
    });
  }
  classList = {
    list: () => this.className.split(/\s+/).filter(Boolean),
    [Symbol.iterator]: () => this.classList.list().values(),
    contains: (c: string) => this.classList.list().includes(c),
    add: (c: string) => {
      if (!this.classList.contains(c)) this.className = [...this.classList.list(), c].join(" ");
    },
    remove: (c: string) => {
      this.className = this.classList.list().filter((x) => x !== c).join(" ");
    },
    toggle: (c: string, on = !this.classList.contains(c)) => {
      this.classList[on ? "add" : "remove"](c);
      return on;
    },
  };
  get hidden() {
    return this.attrs.has("hidden");
  }
  set hidden(v: boolean) {
    if (v) this.attrs.set("hidden", "");
    else this.attrs.delete("hidden");
  }
  /** What was typed or set; before that the attribute counts. */
  get value(): string {
    return this.typed ?? this.attrs.get("value") ?? "";
  }
  set value(v: string) {
    this.typed = v;
  }
  /** What the HTML says; typing and `.value =` leave it alone. */
  get defaultValue(): string {
    return this.attrs.get("value") ?? "";
  }
  get name() {
    return this.attrs.get("name") ?? "";
  }
  get type() {
    return this.attrs.get("type") ?? "";
  }
  set type(v: string) {
    this.attrs.set("type", v);
  }
  get open() {
    return this.attrs.has("open");
  }
  set open(v: boolean) {
    if (v) this.attrs.set("open", "");
    else this.attrs.delete("open");
  }
  get disabled() {
    return this.attrs.has("disabled");
  }
  set disabled(v: boolean) {
    if (v) this.attrs.set("disabled", "");
    else this.attrs.delete("disabled");
  }

  get children(): El[] {
    return this.childNodes.filter((c): c is El => c instanceof El);
  }
  get lastElementChild(): El | null {
    return this.children.at(-1) ?? null;
  }
  get nextSibling(): El | string | null {
    const s = this.parentNode!.childNodes;
    return s[s.indexOf(this) + 1] ?? null;
  }
  get nextElementSibling(): El | null {
    const s = this.parentNode!.children;
    return s[s.indexOf(this) + 1] ?? null;
  }
  get isConnected(): boolean {
    for (let n: El | null = this; n; n = n.parentNode) if (n === this.doc.body) return true;
    return false;
  }
  /** Only whether it is shown: `null` in the page's hidden parts and outside of it. */
  get offsetParent(): El | null {
    for (let n: El | null = this; n; n = n.parentNode) if (n.hidden) return null;
    return this.isConnected ? this.parentNode : null;
  }
  contains(o: El | null): boolean {
    for (let n = o; n; n = n.parentNode) if (n === this) return true;
    return false;
  }
  remove() {
    // As in the browser, an element removed from the document loses the focus.
    if (this.contains(this.doc.activeElement)) this.doc.activeElement = this.doc.body;
    if (this.parentNode) this.parentNode.childNodes = this.parentNode.childNodes.filter((c) => c !== this);
    if (this.parentNode) changed(this.parentNode);
    this.parentNode = null;
  }
  insertBefore(c: El, ref: El | string | null) {
    c.remove();
    const i = ref == null ? -1 : this.childNodes.indexOf(ref);
    this.childNodes.splice(i < 0 ? this.childNodes.length : i, 0, c);
    c.parentNode = this;
    changed(this);
  }
  appendChild(c: El) {
    this.insertBefore(c, null);
  }
  append(...cs: (El | string)[]) {
    for (const c of cs) {
      if (c instanceof El) this.appendChild(c);
      else this.childNodes.push(c);
    }
    changed(this);
  }
  replaceWith(c: El) {
    this.before(c);
    this.remove();
  }
  select() {}
  before(c: El) {
    this.parentNode!.insertBefore(c, this);
  }
  insertAdjacentHTML(pos: string, html: string) {
    const nodes = parse(this.doc, html);
    if (pos === "beforeend") this.append(...nodes);
    else for (const n of nodes) if (n instanceof El) this.parentNode!.insertBefore(n, this);
  }

  get textContent(): string {
    return this.childNodes.map((c) => c instanceof El ? c.textContent : c).join("");
  }
  set textContent(v: string) {
    for (const c of this.children) c.remove();
    this.childNodes = [String(v)];
    changed(this);
  }
  // Only for `esc()` and comparisons: text is escaped, elements lose their attributes.
  get innerHTML(): string {
    return this.childNodes.map((c) =>
      c instanceof El
        ? `<${c.tagName}>${c.innerHTML}</${c.tagName}>`
        : c.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
    ).join("");
  }
  set innerHTML(html: string) {
    for (const c of this.children) c.remove();
    this.childNodes = [];
    this.append(...parse(this.doc, html));
  }
  set outerHTML(html: string) {
    for (const n of parse(this.doc, html)) if (n instanceof El) this.parentNode!.insertBefore(n, this);
    this.remove();
  }

  matches(sel: string): boolean {
    return split(sel, ",").some((s) => matchChain(this, s.trim()));
  }
  closest(sel: string): El | null {
    for (let n: El | null = this; n; n = n.parentNode) if (n.matches(sel)) return n;
    return null;
  }
  querySelectorAll(sel: string): El[] {
    const out: El[] = [];
    const walk = (e: El) => e.children.forEach((c) => (c.matches(sel) && out.push(c), walk(c)));
    walk(this);
    return out;
  }
  querySelector(sel: string): El | null {
    return this.querySelectorAll(sel)[0] ?? null;
  }

  focus() {
    if (this.isConnected) this.doc.activeElement = this;
  }
  getBoundingClientRect() {
    return this.rect;
  }
  scrollIntoView() {}
  setPointerCapture() {}
  hasPointerCapture() {
    return false;
  }
  addEventListener(t: string, fn: Handler, { once = false }: { once?: boolean } = {}) {
    const run: Handler = once ? (e) => (this.removeEventListener(t, run), fn(e)) : fn;
    this.handlers.push([t, run]);
  }
  removeEventListener(t: string, fn: Handler) {
    this.handlers = this.handlers.filter(([a, b]) => a !== t || b !== fn);
  }
  /** Fires an event; it bubbles up to the document. */
  fire(type: string, init: Partial<FakeEvent> = {}): void {
    let stopped = false;
    const e: FakeEvent = {
      type,
      target: this,
      defaultPrevented: false,
      preventDefault() {
        this.defaultPrevented = true;
      },
      stopPropagation() {
        stopped = true;
      },
      ...init,
    };
    const run = (hs: [string, Handler][]) => hs.filter(([t]) => t === type).forEach(([, fn]) => fn(e));
    for (let n: El | null = this; n && !stopped; n = n.parentNode) run(n.handlers);
    if (!stopped) run(this.doc.handlers);
  }
  click() {
    this.fire("click");
  }
}

/** `MutationObserver` for content (children and text) below the observed elements; like the browser
 *  it reports after the running script, in a microtask. */
const observers = new Set<Observer>();
class Observer {
  targets: El[] = [];
  queue: { target: El }[] = [];
  constructor(public fn: (changes: { target: El }[]) => void) {}
  observe(target: El) {
    this.targets.push(target);
    observers.add(this);
  }
  disconnect() {
    this.targets = [];
    this.queue = [];
    observers.delete(this);
  }
}
function changed(target: El) {
  for (const o of observers) {
    if (!o.targets.some((t) => t.contains(target))) continue;
    if (!o.queue.length) queueMicrotask(() => o.queue.length && o.fn(o.queue.splice(0)));
    o.queue.push({ target });
  }
}
(globalThis as unknown as Record<string, unknown>).MutationObserver = Observer;

export class Doc {
  hidden = false;
  title = "";
  head: El = new El(this, "head");
  handlers: [string, Handler][] = [];
  body: El = new El(this, "body");
  documentElement: El = new El(this, "html");
  activeElement: El = this.body;
  createElement = (t: string) => new El(this, t);
  getElementById = (id: string) => this.body.querySelectorAll("[id]").find((e) => e.id === id) ?? null;
  querySelector = (s: string) => this.body.querySelector(s);
  querySelectorAll = (s: string) => this.body.querySelectorAll(s);
  addEventListener = (t: string, fn: Handler) => void this.handlers.push([t, fn]);
  removeEventListener = (t: string, fn: Handler) => {
    this.handlers = this.handlers.filter(([a, b]) => a !== t || b !== fn);
  };
  /** Event on the document itself (`visibilitychange`). */
  fire(type: string) {
    for (const [t, fn] of [...this.handlers]) if (t === type) fn({ type } as FakeEvent);
  }
}

export const appHtml = pageHtml("settings/app.html");
/** Loads app.html into `doc`, without the plugins in `<html data-off>`, and shows the page for `path`
 *  like the browser; returns `showPage`. */
export function loadApp(doc: Doc, path: string): (path: string) => string {
  const html = pageHtml("settings/app.html", "en", doc.documentElement.dataset.off);
  const body = html.slice(html.indexOf("<body>") + 6, html.indexOf("</body>"));
  doc.body.innerHTML = body.replace(/<script[^]*?<\/script>/g, "");
  const inline = body.match(/<script>([^]*?)<\/script>/)![1];
  const show = new Function("document", "location", inline + ";return showPage")(doc, { pathname: path });
  (globalThis as unknown as Record<string, unknown>).showPage = show;
  return show;
}

function parse(doc: Doc, html: string): (El | string)[] {
  const root = new El(doc, "root"), text = (s: string) =>
    s.replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, "&");
  let cur = root;
  for (const m of html.matchAll(/<!--.*?-->|<(\/?)([\w-]+)((?:[^">]|"[^"]*")*)>|[^<]+/gs)) {
    if (m[0].startsWith("<!--")) continue;
    if (!m[2]) cur.childNodes.push(text(m[0]));
    else if (m[1]) cur = cur.parentNode ?? root;
    else {
      const el = new El(doc, m[2]);
      for (const a of m[3].matchAll(/([\w-]+)(?:="([^"]*)")?/g)) el.attrs.set(a[1], text(a[2] ?? ""));
      cur.childNodes.push(el);
      el.parentNode = cur;
      if (!VOID.has(m[2]) && !m[3].endsWith("/")) cur = el;
    }
  }
  root.children.forEach((c) => c.parentNode = null);
  return root.childNodes;
}

/** Splits at `sep`, but not inside [] or (). */
function split(s: string, sep: string): string[] {
  const out = [""];
  let depth = 0;
  for (const c of s) {
    if ("[(".includes(c)) depth++;
    if ("])".includes(c)) depth--;
    if (c === sep && !depth) out.push("");
    else out[out.length - 1] += c;
  }
  return out;
}

function matchChain(el: El, sel: string): boolean {
  const parts = split(sel, " ").filter(Boolean);
  const last = parts.pop()!;
  if (!matchOne(el, last)) return false;
  const child = parts.at(-1) === ">";
  if (child) parts.pop();
  if (!parts.length) return true;
  for (let n = el.parentNode; n; n = child ? null : n.parentNode) if (matchChain(n, parts.join(" "))) return true;
  return false;
}

function matchOne(el: El, sel: string): boolean {
  const part = /:not\(([^)]*)\)|:(\w+)|\[([\w-]+)(?:="?([^"\]]*)"?)?\]|\.([\w-]+)|#([\w-]+)|([\w-]+)|(.)/g;
  for (const m of sel.matchAll(part)) {
    const ok = m[1] != null ? !el.matches(m[1])
      : m[2] != null ? m[2] === "disabled" && el.disabled
      : m[3] != null ? el.hasAttribute(m[3]) && (m[4] == null || el.getAttribute(m[3]) === m[4])
      : m[5] != null ? el.classList.contains(m[5])
      : m[6] != null ? el.id === m[6]
      : m[7] != null ? el.tagName === m[7]
      : false;
    if (m[8] != null) throw new Error("unsupported selector: " + sel);
    if (!ok) return false;
  }
  return true;
}
