// Comments that name a file of the repository lead to a file that exists.
import { eq } from "./fakes.ts";

const ROOT = new URL("../../", import.meta.url);
/** Part of the signed extension (scripts/pack-extension-tv.sh): the comment changes with its next version. */
const PACKED = "extensions/sunrise-tv/sync.js: src/sunrise.rs";
const FOLDERS = "src|web|tests|extensions|relay|packaging|scripts|docs";

function* scripts(dir: string): Generator<string> {
  for (const e of Deno.readDirSync(new URL(dir, ROOT))) {
    if (e.isDirectory && !["vendor", "node_modules"].includes(e.name)) yield* scripts(dir + e.name + "/");
    else if (/\.(m?js|ts|html|css)$/.test(e.name)) yield dir + e.name;
  }
}
const exists = (path: string) => {
  try {
    return !!Deno.statSync(new URL(path, ROOT));
  } catch {
    return false;
  }
};

Deno.test("comments: every named file of the repository exists", () => {
  const missing = [];
  for (const file of ["web/", "extensions/", "relay/", "tests/"].flatMap((dir) => [...scripts(dir)])) {
    const text = Deno.readTextFileSync(new URL(file, ROOT));
    // Block comments, HTML comments and lines after //, but not the // of an address.
    const comments = text.match(/\/\*[^]*?\*\/|<!--[^]*?-->|(?<!:)\/\/.*/g) ?? [];
    for (const [path] of comments.join("\n").matchAll(new RegExp(`(?<![\\w./-])(?:${FOLDERS})/[\\w./-]+\\.(?:rs|m?js|ts|html|css|sh|py|md|json|txt)\\b`, "g"))) {
      if (!exists(path)) missing.push(`${file}: ${path}`);
    }
  }
  eq(missing.filter((m) => m !== PACKED), []);
});
