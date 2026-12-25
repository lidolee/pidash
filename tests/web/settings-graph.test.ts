// Module graph of the front end: no import cycles, no dead exports, and the core and the start
// page do not load the list modules (purely lexical).
const ROOT = new URL("../../web/settings/js/", import.meta.url);

const sources = new Map<string, string>();
function collect(dir: string) {
  for (const e of Deno.readDirSync(new URL(dir, ROOT))) {
    if (e.isDirectory) collect(dir + e.name + "/");
    else if (e.name.endsWith(".js")) {
      sources.set(dir + e.name, Deno.readTextFileSync(new URL(dir + e.name, ROOT)));
    }
  }
}
collect("");

/** File -> [(target file, imported names)]. */
const imports = new Map<string, [string, string[]][]>();
for (const [file, src] of sources) {
  imports.set(
    file,
    [...src.matchAll(/^import\s*\{([^}]*)\}\s*from\s*"([^"]+)"/gm)].map((m) => [
      new URL(m[2], new URL(file, ROOT)).href.slice(ROOT.href.length),
      m[1].split(",").map((n) => n.trim().split(" as ")[0]).filter(Boolean),
    ]),
  );
}

function reachable(entry: string): Set<string> {
  const seen = new Set<string>();
  const visit = (f: string) => {
    if (seen.has(f)) return;
    seen.add(f);
    for (const [to] of imports.get(f) ?? []) visit(to);
  };
  visit(entry);
  return seen;
}

Deno.test("modules: no import cycles", () => {
  const done = new Set<string>();
  const visit = (f: string, path: string[]) => {
    if (path.includes(f)) throw new Error([...path, f].join(" -> "));
    if (done.has(f)) return;
    for (const [to] of imports.get(f) ?? []) visit(to, [...path, f]);
    done.add(f);
  };
  for (const f of sources.keys()) visit(f, []);
});

Deno.test("modules: every export is imported", () => {
  const used = new Set<string>();
  for (const list of imports.values()) {
    for (const [to, names] of list) for (const n of names) used.add(`${to}#${n}`);
  }
  // Lazily loaded modules: their init() is called.
  for (const [file, src] of sources) {
    for (const m of src.matchAll(/\bimport\("([^"]+)"\)/g)) {
      used.add(new URL(m[1], new URL(file, ROOT)).href.slice(ROOT.href.length) + "#init");
    }
    for (const m of src.matchAll(/\bimport\("\.\.?\/([^"]+)"\)\)?\.then\(m => m\.(\w+)/g)) used.add(`${m[1]}#${m[2]}`);
  }
  // The pages next to web/settings/js use its modules too.
  for (const page of ["start", "login", "dashboard"]) {
    const dir = new URL(`../../web/pages/${page}/`, import.meta.url);
    for (const { name } of Deno.readDirSync(dir)) {
      const src = Deno.readTextFileSync(new URL(name, dir));
      for (const m of src.matchAll(/^import\s*\{([^}]*)\}\s*from\s*"[^"]*settings\/js\/([\w-]+\.js)"/gm)) {
        for (const n of m[1].split(",")) used.add(`${m[2]}#${n.trim().split(" ")[0]}`);
      }
    }
  }
  used.add("i18n.js#useTexts"); // language switch on the wall display (pages/dashboard/media.js)
  const dead: string[] = [];
  used.add("api.js#ApiError"); // part of the interface of api.js
  for (const [file, src] of sources) {
    if (file.startsWith("pages/")) continue; // pages/app.js calls init/show after import()
    for (const m of src.matchAll(/^export (?:async )?(?:function|const|class|let) ([\w$]+)/gm)) {
      if (!used.has(`${file}#${m[1]}`)) dead.push(`${file}#${m[1]}`);
    }
  }
  if (dead.length) throw new Error("unused: " + dead.join(", "));
});

Deno.test("modules: the core and the start page do not load the lists", () => {
  for (const entry of ["pages/app.js", "pages/home.js"]) {
    const got = reachable(entry);
    const heavy = ["playlists.js", "tracks.js", "recent.js", "radio.js", "livetv.js", "search.js"]
      .filter((f) => got.has(f));
    if (heavy.length) throw new Error(entry + " also loads: " + heavy.join(", "));
  }
});
