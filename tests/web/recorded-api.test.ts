// The answers recorded for the page audit (tests/lighthouse/api.json) have every field the server
// sends (tests/snapshots/api_shapes.txt), and no list is empty: what is missing is never audited.
import { eq } from "./fakes.ts";

const read = (file: string) => Deno.readTextFileSync(new URL("../" + file, import.meta.url));
const API: Record<string, unknown> = JSON.parse(read("lighthouse/api.json"));

/** What `answer` lacks of the lines of a shape; a value that may be missing altogether (`null`) lacks nothing. */
function lacks(answer: unknown, shape: string[], depth: number, name: string): string[] {
  if (Array.isArray(answer)) return answer.length ? answer.flatMap((row, i) => lacks(row, shape, depth, `${name}[${i}]`)) : [name + " is empty"];
  if (typeof answer !== "object" || answer === null) return [];
  const here = " ".repeat(depth * 2);
  return shape.flatMap((line, i) => {
    const key = line.startsWith(here) && line.slice(here.length).match(/^(\w+): /)?.[1];
    if (!key) return [];
    if (!(key in answer)) return [`${name}.${key}`];
    const next = shape.findIndex((other, j) => j > i && !other.startsWith(here + "  "));
    const inner = shape.slice(i + 1, next < 0 ? undefined : next);
    return inner.length ? lacks((answer as Record<string, unknown>)[key], inner, depth + 1, `${name}.${key}`) : [];
  });
}

Deno.test("recorded answers: every field of the server's answers is there", () => {
  const shapes = read("snapshots/api_shapes.txt").split("\n\n").map((block) => block.split("\n"));
  const missing = shapes.flatMap(([head, , ...shape]) => {
    const path = head.match(/^GET (\S+) -> 200/)?.[1].replace("{id}", "evening");
    // An address without a recording is not asked by any page; the audit names one that is.
    const recorded = Object.keys(API).filter((url) => url.split("?")[0] === path);
    return recorded.flatMap((url) => lacks(API[url], shape, 2, url));
  });
  eq(missing, []);
});
