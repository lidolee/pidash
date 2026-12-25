// Texts in two languages: catalogues are complete and built the same, every key is used and
// exists, no fixed text in HTML and JS. How to add texts: docs/i18n.md. That every server
// message has a template is checked by src/i18n.rs.
import { at, catalogue, pageHtml, type Texts } from "./texts.ts";
import { eq } from "./fakes.ts";

const ROOT = new URL("../../", import.meta.url);
const read = (p: string) => Deno.readTextFileSync(new URL(p, ROOT));
function files(dir: string, end: string): string[] {
  return [...Deno.readDirSync(new URL(dir, ROOT))].flatMap((e) =>
    e.isDirectory ? files(dir + e.name + "/", end) : e.name.endsWith(end) ? [dir + e.name] : []
  );
}
const en = catalogue("en"), de = catalogue("de");
const isLeaf = (v: unknown) => typeof v !== "object" || Array.isArray(v) || (v as Texts).one !== undefined;
const leaves = (o: Texts, pre = ""): string[] => Object.entries(o).flatMap(([k, v]) => isLeaf(v) ? [pre + k] : leaves(v, pre + k + "."));
/** All versions of a text (plural, lists). */
const forms = (v: unknown): string[] => typeof v === "string" ? [v] : Object.values(v as Texts);
const KEYS = leaves(en);

const HTML = files("web/", ".html");
const JS = files("web/", ".js").filter((f) => !/\/(vendor|i18n)\/|i18n\.js$/.test(f));

Deno.test("catalogues: same keys, same placeholders", () => {
  eq(leaves(de).filter((k) => !KEYS.includes(k)), [], "only in German");
  eq(KEYS.filter((k) => !leaves(de).includes(k)), [], "only in English");
  const names = (v: unknown) => [...new Set(forms(v).flatMap((t) => t.match(/\{\w+\}/g) ?? []))].sort();
  for (const k of KEYS) {
    const [a, b] = [at(en, k), at(de, k)];
    // A German sentence for a server message may leave out technical details.
    if (k.startsWith("server.")) eq(names(b).filter((n) => !names(a).includes(n)), [], k + ": placeholders");
    else eq(names(b), names(a), k + ": placeholders");
    if (Array.isArray(a)) eq(b.length, a.length, k + ": length of the list");
    for (const t of [...forms(a), ...forms(b)]) if (!k.endsWith(".off")) eq(t.trim() === t && t !== "", true, k + ": empty or surrounded by whitespace");
  }
});

Deno.test("German: Swiss spelling, informal address", () => {
  for (const k of KEYS) {
    for (const t of forms(at(de, k))) {
      if (/[ß„]|\b(Ihr|Ihre|Ihnen|Ihrem|Ihren)\b|\.\.\./.test(t)) throw new Error(`${k}: ${t}`);
    }
  }
});

/** Keys named in HTML and JS, with their location. */
function references(): [string, string][] {
  const found: [string, string][] = [];
  for (const f of HTML.concat("web/manifest.webmanifest")) {
    const s = read(f);
    for (const [, k] of s.matchAll(/\{\{([\w.-]+)[^}]*\}\}|data-t="[^"]+"/g)) if (k && k !== "lang") found.push([k, f]);
    for (const [, k] of s.matchAll(/data-t(?:-title)?="([^"]+)"/g)) found.push([k, f]);
  }
  for (const f of JS) {
    const s = read(f);
    // const t = T.add; … t.names
    const short = new Map([["T", ""]]);
    for (const [, name, k] of s.matchAll(/\b(\w+) = T((?:\.\w+)*)[,;\n]/g)) short.set(name, k.slice(1));
    for (const [, name, k] of s.matchAll(/(?<![\w.$])(\w+)\.((?:\w+\.)*\w+)/g)) {
      const pre = short.get(name);
      if (pre !== undefined) found.push([(pre && pre + ".") + k, f]);
    }
  }
  return found;
}
/** The part of `key` that exists in the catalogue; methods such as `.length` may follow. */
function known(key: string): string | null {
  const parts = key.split(".");
  let o = en as unknown, n = 0;
  while (n < parts.length && !(n > 0 && isLeaf(o)) && at(en, parts.slice(0, n + 1).join(".")) !== undefined) o = at(en, parts.slice(0, ++n).join("."));
  return n === parts.length || (n > 0 && isLeaf(o)) ? parts.slice(0, n).join(".") : null;
}

/** Templates for server texts: they appear there literally or as a code. */
function onServer(key: string): boolean {
  const parts = (at(en, key) as string).split(/\{\w+\}/).toSorted((a, b) => b.length - a.length);
  const code = key.replace(/^server\.(field\.)?/, "");
  return parts.some((p, i) => (i === 0 || p.length > 20) && RUST.includes(p.trim().slice(0, 30))) || RUST.includes(`"${code}"`);
}
const RUST = files("src/", ".rs").filter((f) => f !== "src/i18n.rs").concat("packaging/libexec/pidash-update.sh")
  .map((f) => read(f).replace(/\\\n\s*/g, "").replaceAll('\\"', '"')).join("\n");

Deno.test("keys: none missing, none left over", () => {
  const refs = references();
  eq(refs.filter(([k]) => !known(k)), [], "missing in the catalogue");
  const used = [...new Set(refs.map(([k]) => known(k)!))];
  const unused = KEYS.filter((k) => !used.some((u) => k === u || k.startsWith(u + ".")) && !(k.startsWith("server.") && onServer(k)));
  eq(unused.filter((k) => k !== "locale"), [], "unused");
});

/* What is the same in both languages: proper names, prayers, symbols. */
const NAMES = /^(PiDash|YouTube|Shafi|Hanafi|(Al )?(Fajr|Shuruq|Dhuhr|Asr|Maghrib|Isha)|Adhan|Salawat|Barakat|Test|Radio|Sunrise TV|Europe\/Zurich|HDMI \d|DisplayPort|Google|Outlook|Apple|Deutsch|English|DE|EN|IKEA DIRIGERA|Philips Hue|LUFS|DIRIGERA|Alexandria|Estedad|Google Sans|Rubik|IBM Plex Sans Arabic|Almarai|Fustat|Onest|Geist|Figtree|Rleud)$/;
const plain = (s: string) => s.replace(/&\w+;|&#\d+;/g, " ").trim();

Deno.test("html: no fixed text", () => {
  const found: string[] = [];
  for (const f of HTML) {
    const s = read(f).replace(/<!--[\s\S]*?-->|<(script|style)\b[\s\S]*?<\/\1>/g, "").replace(/\{\{[^}]*\}\}/g, "");
    const texts = [...s.matchAll(/>([^<>]+)</g), ...s.matchAll(/(?<!data-t-)\b(?:aria-label|title|placeholder|alt|data-title(?:-\w+)?)="([^"]*)"/g),
      ...s.matchAll(/<meta name="description" content="([^"]*)"/g)].map((m) => plain(m[1]));
    for (const t of texts) if (/\p{Script=Latin}{2}/u.test(t) && !NAMES.test(t)) found.push(f + ": " + t);
  }
  eq(found, []);
});

/** String literals of a script, without comments and regular expressions. */
function strings(code: string): string[] {
  const out: string[] = [];
  const token = /\/\*[\s\S]*?\*\/|\/\/[^\n]*|(?<=[=(,:[!&|?{};\n]\s*)\/(?:\[(?:\\.|[^\]\\\n])*\]|\\.|[^/\\\n])+\/[a-z]*|"((?:\\.|[^"\\\n])*)"|'((?:\\.|[^'\\\n])*)'|`((?:\\.|[^`\\])*)`/g;
  for (const m of code.matchAll(token)) out.push(m[1] ?? m[2] ?? m[3] ?? "");
  return out;
}
/* Words in strings that nobody sees: keys, browser APIs, errors meant only for the console, and
   the English marker the wall display uses for hidden appointments. */
const HIDDEN = /^(Preview\\',var\(--font-sans\)">|Snapweb client|Enter|Escape|Tab|Home|End|Space|Arrow\w+|Page\w+|Media\w+|Delete|Backspace|Shift|AbortError|TimeoutError|NotAllowedError|Content-Type|Busy|Local ambient|no weather yet|Friday morning|Freitag früh|Warnsignal)$/;

Deno.test("js: no fixed text", () => {
  const found: string[] = [];
  for (const f of JS.filter((f) => f !== "web/sw.js" && !f.endsWith("/debug.js"))) {
    for (const s of strings(read(f))) {
      // Strip markup, even when cut off; what remains is readable text.
      const attrs = [...s.matchAll(/\b(?:aria-label|title|placeholder|alt)="([^"]+)"/g)].map((m) => m[1]);
      const rest = s.replace(/<[^>]*>/g, "\n").replace(/<[^>]*$|^[^<]*?["\w]?>(?=\S)|\\u\w{4}/g, "\n").split("\n");
      for (const t of [...attrs, ...rest].map(plain)) {
        const read = /(^|[\s(“«])\p{Lu}\p{Ll}{2,}/u.test(t) || /\p{L}{2} ?[…?!]$|\p{L}{3},? \p{L}+ \p{L}+ \p{L}/u.test(t);
        if (read && !t.startsWith("/") && !NAMES.test(t) && !HIDDEN.test(t)) found.push(f + ": " + t);
      }
    }
  }
  eq(found, []);
});

Deno.test("markup only appears in texts meant as HTML", () => {
  const html = new Set(references().filter(([, f]) => f.endsWith(".html")).map(([k]) => k));
  const raw = ["acc.signedInAs"]; // login.js inserts it as HTML with the name escaped
  for (const k of KEYS) if (/[<>](?=\S)/.test(forms(at(de, k)).concat(forms(at(en, k))).join("")) && !html.has(k) && !raw.includes(k)) throw new Error(k);
});

Deno.test("pages: German is filled in completely", () => {
  for (const f of HTML.map((f) => f.replace("web/", ""))) {
    const s = pageHtml(f, "de");
    eq([/\{\{/.test(s), /<html[^>]* lang="de"/.test(s), s.includes("/i18n/de.js")], [false, true, true], f);
  }
});

// deno-lint-ignore no-explicit-any
const i18n: any = await import("../../web/settings/js/i18n.js");
const { tell, said, useTexts } = i18n;
const load = (lang: string) => (Object.assign(globalThis, { pidashText: catalogue(lang) }), useTexts());

Deno.test("i18n.js: values, plural, server messages", () => {
  eq([i18n.T.songs(1), i18n.T.songs(2)], ["1 Song", "2 Songs"], "plural");
  load("de");
  const why = { code: "value_invalid", values: { field: { code: "field.latitude" }, value: "95", lo: "-90", hi: "90" } };
  eq(tell({ code: "settings_save", values: { why } }),
    "Die Einstellungen konnten nicht gespeichert werden: Breitengrad: 95 geht nicht, erlaubt ist -90 bis 90.", "nested");
  eq(tell({ code: "forbidden", text: "password_wrong", values: {} }), "Das Passwort stimmt nicht.", "`text` before `code`");
  eq(tell({ code: "does_not_exist" }), undefined, "unknown");
  eq(said({ text: "New.", text_i18n: { code: "does_not_exist" } }, "text"), "New.", "unknown: as sent by the server");
  eq(said({ text: "x", text_i18n: { code: "clock_old", values: { date: "20 December 2026" } } }, "text").includes("20. Dezember 2026"), true, "date");
  eq(i18n.T.songs(1).startsWith("1 "), true, "the switch applies at once");
  load("en");
});
