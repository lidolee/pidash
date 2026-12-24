// The core alone: every plugin off. What the tests of the wall and of the settings pages share:
// the ids of all plugins and the routes that are left without them. Contains no tests.
const lines = (file: string) => Deno.readTextFileSync(new URL("../snapshots/" + file, import.meta.url)).trim().split("\n");

/** Every plugin, as `<html data-off>` names them when all are off (src/core_alone_tests.rs). */
export const ALL_OFF = "calendar desk displays hue ikea livetv mecca prayer snapcast sunrise weather youtube";

const ofPlugins = new Set(lines("plugin_access.txt").map((line) => line.slice(0, line.indexOf(": "))));
const routes = lines("routes.txt").map((line) => {
  const [method, pattern] = line.split(" ");
  const route = method === "SERVICE" ? ["GET", pattern + "/{*path}"] : [method, pattern];
  return { method: route[0], pattern: route[1], core: !ofPlugins.has(line) };
});

/** How many segments `pattern` spells out for `path`, or -1 if it does not fit. */
function fits(pattern: string, path: string): number {
  const want = pattern.split("/"), got = path.split("/");
  let literal = 0;
  for (let i = 0; i < want.length; i++) {
    if (want[i].startsWith("{*")) return i < got.length ? literal : -1;
    if (i >= got.length) return -1;
    if (want[i] === got[i]) literal++;
    else if (!want[i].startsWith("{")) return -1;
  }
  return want.length === got.length ? literal : -1;
}

/** Does the router still answer this request with every plugin off? It picks the route that
 *  spells out most of the address; that one must belong to the core. */
export function answered(method: string, url: string): boolean {
  const path = url.split(/[?#]/)[0];
  const fitting = routes.filter((r) => r.method === method).map((r) => ({ r, n: fits(r.pattern, path) })).filter((f) => f.n >= 0);
  fitting.sort((a, b) => b.n - a.n);
  return fitting.length > 0 && fitting[0].r.core;
}

/** The requests that no core route answers. */
export const gone = (asked: [string, string][]) =>
  [...new Set(asked.filter(([method, url]) => !answered(method, url)).map(([method, url]) => method + " " + url.split("?")[0]))].sort();
