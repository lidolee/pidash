// The modulepreload lists match the module tree exactly: a missing module loads late, and an
// extra one is downloaded for nothing.
import "./texts.ts"; // loads the English texts
import { eq } from "./fakes.ts";

const STATIC = new URL("../../web/", import.meta.url);
const read = (p: string) => Deno.readTextFileSync(new URL(p, STATIC));

/** All statically imported modules starting from `entry`. */
function tree(entry: string): Set<string> {
  const seen = new Set<string>();
  const walk = (url: URL) => {
    const path = "/" + url.href.slice(STATIC.href.length);
    if (seen.has(path)) return;
    seen.add(path);
    for (const [, dep] of Deno.readTextFileSync(url).matchAll(/(?:from|import)\s*["'](\.[^"']+)["']/g)) {
      walk(new URL(dep, url));
    }
  };
  walk(new URL(entry, STATIC));
  return seen;
}
const listed = (html: string) => [...html.matchAll(/<link rel="modulepreload" href="([^"]+)">/g)].map((m) => m[1]);

Deno.test("preload: modulepreload list = module tree of the wall display", () => {
  eq(listed(read("index.html")).toSorted(), [...tree("pages/dashboard/main.js")].sort());
});

Deno.test("preload: the core, and for each section exactly the modules it needs", () => {
  const html = read("settings/app.html"), core = tree("settings/js/pages/app.js");
  eq(listed(html).toSorted(), [...core].sort(), "core");
  const areas = [...html.matchAll(/^\s*(?:var more=\{)?(\w+):"(pages\/[^"]+)"/gm)];
  eq(areas.map((m) => m[1]), ["home", "listen", "devices", "settings"], "sections");
  for (const [, area, list] of areas) {
    const want = [...tree(`settings/js/pages/${area}.js`)].filter((f) => !core.has(f)).sort();
    eq(list.split(" ").map((m) => `/settings/js/${m}.js`).sort(), want, area);
  }
  // The subpages of the settings: what each one loads with import(), and everything that needs.
  const base = new Set([...core, ...tree("settings/js/pages/settings.js")]);
  const pages = Object.fromEntries([...html.matchAll(/^\s*"(\/settings[^"]*)":"([^"]+)"/gm)].map((m) => [m[1], m[2].split(" ")]));
  eq(Object.keys(pages), [...html.matchAll(/data-path="(\/settings[^"]*)"/g)].map((m) => m[1]), "every subpage");
  for (const [path, list] of Object.entries(pages)) {
    const files = list.map((m) => `/settings/js/${m}.js`);
    const want = new Set(files.flatMap((f) => [...tree(f.slice(1))]).filter((f) => !base.has(f)));
    eq(files.toSorted(), [...want].sort(), path);
  }
});
