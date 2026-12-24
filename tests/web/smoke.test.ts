// Smoke test: loads every page in web/ (inline <script>, local <script src> and ES modules) in a
// minimal fake DOM and checks that loading does not end in a ReferenceError or SyntaxError.
//
// ES modules (web/settings/js/**) are loaded with a real dynamic import(), so missing or misnamed
// exports and broken import paths fail here too. Modules do not run in the vm context, therefore
// the fake DOM is placed on globalThis for them.
//
// `deno lint` (check-js.sh) only sees syntax and redeclarations. A call to a missing function, a
// TDZ access or a misspelled identifier at page start would only show up in the browser. This test
// really runs the top-level code, with nothing but Deno.
//
// The fake DOM is one universal proxy: every property and every call returns the proxy again and
// iteration is empty. That is deliberately coarse: it catches programming errors in page code, not
// logic errors. fetch returns an empty JSON object; timers never run.
import { pageHtml } from "./texts.ts";
import { createContext, runInContext } from "node:vm";

const STATIC_DIR = new URL("../../web/", import.meta.url);

/** Universal callable fake (element, document, navigator, ...). */
// deno-lint-ignore no-explicit-any
function stub(): any {
  const target = function () {};
  // deno-lint-ignore no-explicit-any
  const p: any = new Proxy(target, {
    get(_t, prop) {
      if (prop === "then") return undefined; // never treat it as a promise
      if (prop === Symbol.toPrimitive) return () => "";
      if (prop === Symbol.iterator) return function* () {};
      if (prop === "length") return 0;
      if (prop === "dataset" || prop === "style") return {};
      if (prop === "innerWidth" || prop === "innerHeight") return 1024;
      return p;
    },
    set() {
      return true;
    },
    apply() {
      return p;
    },
    construct() {
      return p;
    },
  });
  return p;
}

function makeSandbox(): Record<string, unknown> {
  const fakeResponse = {
    ok: true,
    status: 200,
    json: () => Promise.resolve({}),
    text: () => Promise.resolve(""),
    headers: { get: () => null },
    body: null,
  };
  const sandbox: Record<string, unknown> = {
    document: stub(),
    navigator: stub(),
    location: stub(),
    history: stub(),
    localStorage: stub(),
    sessionStorage: stub(),
    CSS: { escape: (s: string) => s },
    fetch: () => Promise.resolve(fakeResponse),
    EventSource: class {
      close() {}
      addEventListener() {}
    },
    URL,
    URLSearchParams,
    performance: { now: () => 0 },
    atob,
    btoa,
    structuredClone,
    AbortController,
    TextEncoder,
    TextDecoder,
    FormData,
    Blob,
    Event: class {},
    CustomEvent: class {},
    Image: class {},
    MutationObserver: class {
      observe() {}
      disconnect() {}
    },
    IntersectionObserver: class {
      observe() {}
      disconnect() {}
    },
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
    Audio: class {
      play() {
        return Promise.resolve();
      }
      pause() {}
      addEventListener() {}
    },
    // No real polling in the test: timers are accepted but never run.
    setTimeout: () => 0,
    setInterval: () => 0,
    clearTimeout: () => {},
    clearInterval: () => {},
    requestAnimationFrame: () => 0,
    matchMedia: () => ({ matches: true, addEventListener() {} }),
    addEventListener: () => {},
    removeEventListener: () => {},
    console: { log() {}, info() {}, debug() {}, warn() {}, error() {} },
  };
  sandbox.window = sandbox;
  sandbox.self = sandbox;
  sandbox.globalThis = sandbox;
  return sandbox;
}

/** The real timer, taken before the fake disables it for the page code. */
const realSetTimeout = globalThis.setTimeout.bind(globalThis);

/** Global names that the fake replaces for modules. */
const MODULE_STUBS = [
  "document", "navigator", "location", "history", "localStorage",
  "sessionStorage", "CSS", "fetch", "EventSource", "Image", "MutationObserver",
  "IntersectionObserver", "ResizeObserver", "Audio", "setTimeout",
  "setInterval", "clearTimeout", "clearInterval", "requestAnimationFrame",
  "matchMedia",
];

/**
 * Puts the fake DOM on globalThis so that imported ES modules see it. Timers are disabled; the
 * test itself uses `realSetTimeout`. Uses defineProperty because Deno defines some names
 * (navigator, location, ...) as getters. Idempotent.
 */
function installModuleGlobals(): void {
  const sb = makeSandbox();
  // Only replace what the browser provides and Deno lacks or does differently. Deno's own
  // classes (Event, URL, Blob, ...) and the global event methods stay: the test relies on them.
  for (const k of MODULE_STUBS) {
    const v = sb[k];
    Object.defineProperty(globalThis, k, {
      value: v,
      writable: true,
      configurable: true,
    });
  }
  Object.defineProperty(globalThis, "window", {
    value: globalThis,
    writable: true,
    configurable: true,
  });
}

interface PageScript {
  label: string;
  code: string;
  /** Set for <script type="module">: file URL of the entry module. */
  moduleUrl?: URL;
}

/** Scripts of a page in document order (inline and local src). */
function pageScripts(htmlFile: string, html: string): PageScript[] {
  const out: PageScript[] = [];
  const re = /<script\b([^>]*)>([\s\S]*?)<\/script>/gi;
  let m: RegExpExecArray | null;
  let i = 0;
  while ((m = re.exec(html))) {
    const attrs = m[1];
    const src = /\bsrc=["']([^"']+)["']/i.exec(attrs);
    if (src) {
      if (/^(https?:)?\/\//i.test(src[1])) continue; // external: cannot be checked
      const rel = src[1].replace(/^\//, "").split("?")[0];
      const code = Deno.readTextFileSync(new URL(rel, STATIC_DIR));
      const isModule = /\btype=["']module["']/i.test(attrs);
      out.push({
        label: `${htmlFile} -> ${rel}`,
        code,
        moduleUrl: isModule ? new URL(rel, STATIC_DIR) : undefined,
      });
    } else {
      out.push({ label: `${htmlFile} inline#${i}`, code: m[2] });
    }
    i++;
  }
  return out;
}

function htmlPages(): string[] {
  const pages: string[] = [];
  for (const e of Deno.readDirSync(STATIC_DIR)) {
    if (e.isFile && e.name.endsWith(".html")) pages.push(e.name);
  }
  for (const e of Deno.readDirSync(new URL("settings/", STATIC_DIR))) {
    if (e.isFile && e.name.endsWith(".html")) pages.push(`settings/${e.name}`);
  }
  return pages.sort();
}

const FATAL = ["ReferenceError", "SyntaxError"];

for (const page of htmlPages()) {
  Deno.test(`smoke: ${page} loads without ReferenceError/SyntaxError`, async () => {
    const html = pageHtml(page);
    const scripts = pageScripts(page, html);
    const asyncErrors: unknown[] = [];
    const onRejection = (ev: PromiseRejectionEvent) => {
      ev.preventDefault();
      asyncErrors.push(ev.reason);
    };
    globalThis.addEventListener("unhandledrejection", onRejection);
    try {
      const ctx = createContext(makeSandbox());
      for (const s of scripts) {
        try {
          if (s.moduleUrl) {
            installModuleGlobals();
            // A query string per page makes the entry module run again for each page.
            await import(`${s.moduleUrl.href}?smoke=${encodeURIComponent(page)}`);
          } else if (!s.code.includes("function showPage(")) { // needs a real DOM: settings-html.test.ts
            runInContext(s.code, ctx, { filename: s.label });
          }
        } catch (e) {
          // Top-level errors are always fatal: the browser would stop initializing the page here.
          const err = e as Error;
          throw new Error(`${s.label}: ${err.name}: ${err.message}`);
        }
      }
      // Let asynchronous starters (such as async init()) run briefly.
      for (let k = 0; k < 20; k++) await Promise.resolve();
      await new Promise((r) => realSetTimeout(r, 20));
      const fatal = asyncErrors.filter((e) =>
        FATAL.includes((e as Error | undefined)?.name ?? "")
      ) as Error[];
      if (fatal.length) {
        throw new Error(
          `${page}: asynchronous ${fatal[0].name}: ${fatal[0].message}`,
        );
      }
    } finally {
      globalThis.removeEventListener("unhandledrejection", onRejection);
    }
  });
}

Deno.test("smoke: at least one page found", () => {
  if (htmlPages().length === 0) throw new Error("no HTML pages in web/");
});
