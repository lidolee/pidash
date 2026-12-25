// Texts in every language: catalogues are complete and built the same, every key is used and
// exists, no fixed text in HTML and JS. How to add texts: docs/i18n.md. That every server
// message has a template is checked by src/i18n.rs.
import { at, catalogue, LANGUAGES, pageHtml, type Texts } from "./texts.ts";
import { eq } from "./fakes.ts";

const ROOT = new URL("../../", import.meta.url);
const read = (p: string) => Deno.readTextFileSync(new URL(p, ROOT));
function files(dir: string, end: string): string[] {
  return [...Deno.readDirSync(new URL(dir, ROOT))].flatMap((e) =>
    e.isDirectory ? files(dir + e.name + "/", end) : e.name.endsWith(end) ? [dir + e.name] : []
  );
}
const en = catalogue("en"), de = catalogue("de"), it = catalogue("it");
const OTHERS = LANGUAGES.filter((l) => l !== "en").map((l) => [l, catalogue(l)] as const);
const isLeaf = (v: unknown) => typeof v !== "object" || Array.isArray(v) || (v as Texts).one !== undefined;
const leaves = (o: Texts, pre = ""): string[] => Object.entries(o).flatMap(([k, v]) => isLeaf(v) ? [pre + k] : leaves(v, pre + k + "."));
/** All versions of a text (plural, lists). */
const forms = (v: unknown): string[] => typeof v === "string" ? [v] : Object.values(v as Texts);
const KEYS = leaves(en);

const HTML = files("web/", ".html");
const JS = files("web/", ".js").filter((f) => !/\/(vendor|i18n)\/|i18n\.js$/.test(f));

Deno.test("catalogues: same keys, same placeholders", () => {
  const names = (v: unknown) => [...new Set(forms(v).flatMap((t) => t.match(/\{\w+\}/g) ?? []))].sort();
  for (const [lang, texts] of OTHERS) {
    eq(leaves(texts).filter((k) => !KEYS.includes(k)), [], `only in ${lang}`);
    eq(KEYS.filter((k) => !leaves(texts).includes(k)), [], `missing in ${lang}`);
    for (const k of KEYS) {
      const [a, b] = [at(en, k), at(texts, k)], where = `${lang} ${k}`;
      // A translated server message may leave out technical details.
      if (k.startsWith("server.")) eq(names(b).filter((n) => !names(a).includes(n)), [], where + ": placeholders");
      else eq(names(b), names(a), where + ": placeholders");
      if (Array.isArray(a)) eq(b.length, a.length, where + ": length of the list");
      for (const t of [...forms(a), ...forms(b)]) if (!k.endsWith(".off")) eq(t.trim() === t && t !== "", true, where + ": empty or surrounded by whitespace");
    }
  }
});

Deno.test("catalogues: no sentence is left in English", () => {
  // Paths such as "Menu → System" are what the device itself shows; two recitations keep their name.
  const sentence = (t: string) => (t.replace(/\{\w+\}/g, "").match(/\p{L}{3,}/gu) ?? []).length > 2 && !t.includes("→");
  for (const [lang, texts] of OTHERS) {
    const said = (k: string) => new Set(forms(at(texts, k)));
    eq(KEYS.filter((k) => !k.startsWith("friday") && forms(at(en, k)).some((t) => sentence(t) && said(k).has(t))), [], lang);
  }
});

Deno.test("German: Swiss spelling, informal address", () => {
  for (const k of KEYS) {
    for (const t of forms(at(de, k))) {
      if (/[ß„]|\b(Ihr|Ihre|Ihnen|Ihrem|Ihren)\b|\.\.\./.test(t)) throw new Error(`${k}: ${t}`);
    }
  }
});

Deno.test("Italian: informal address, one kind of quotes and apostrophe, no article that depends on the day", () => {
  for (const k of KEYS) {
    for (const t of forms(at(it, k))) {
      // "del 8 novembre" would have to be "dell’8 novembre".
      if (/[“”„"']|\b(Lei|Suo|Sua|Suoi|Sue)\b|\.\.\.|\b(il|al|del|dal) \{(date|day|when|ts)\}/.test(t)) throw new Error(`${k}: ${t}`);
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

/** Arguments of a Rust call that starts at `from`, split at the outer commas. */
function rustArgs(code: string, from: number): string[] {
  const out = [""];
  let depth = 1;
  for (const [token] of code.slice(from).matchAll(/"(?:\\.|[^"\\])*"|[^"]/g)) {
    if (/^[([{]/.test(token)) depth++;
    else if (/^[)\]}]/.test(token) && !--depth) break;
    if (token === "," && depth === 1) out.push("");
    else out[out.length - 1] += token;
  }
  return out.map((a) => a.trim());
}
/* What a variable in a call of log_event stands for. Names of devices and measured values are data. */
const LOGGED: Record<string, { act?: string[]; result?: string[] }> = {
  "src/api/appearance.rs": { act: ["font", "color"] },
  "src/api/bluetooth.rs": { act: ["add", "remove"], result: ["ok", "failed"] },
  "src/api/lights.rs": { act: ["toggle", "on", "off", "up", "down"], result: ["error", "daemon n/a"] },
  "src/api/player.rs": { act: ["play_next", "queue_add"] },
  "src/api/update.rs": { act: ["update", "system update"] },
  "src/lights/hub.rs": { act: ["add", "remove"] },
  "src/login.rs": { act: ["signed out", "screen removed", "API key removed"], result: ["ok", "error"] },
  "src/plugins/desk/api.rs": { act: ["pause", "resume"] },
  "src/plugins/displays/api.rs": { act: ["power", "source", "volume", "mute", "brightness", "backlight", "panel", "energy_saving"], result: ["ok", "nak", "unreachable", "bad reply"] },
  "src/plugins/displays/recovery.rs": { result: ["ok", "no-signal", "power-on-failed", "skipped-no-signal-status", "skipped-no-network-standby"] },
  "src/plugins/prayer/problems.rs": { act: ["prayer audio played", "prayer audio not played"], result: ["ok", "failed"] },
  "src/plugins/snapcast/api.rs": { act: ["add", "remove"] },
  "src/plugins/snapcast/sync.rs": { result: [] },
  "src/plugins/sunrise/api.rs": { act: ["add", "remove"] },
};

Deno.test("history: everything the server writes down has a name in every language", () => {
  const missing = new Set<string>(), literal = (a = "") => /^(?:Some\()?"([^"]*)"\)?$/.exec(a)?.[1];
  const check = (part: string, area: string, value: string) => {
    for (const [lang, t] of [["en", en] as const, ...OTHERS]) {
      const names = at(t, "hist." + part) as Texts;
      if (!names[area + ":" + value] && !names[value]) missing.add(`${lang} ${part} ${area}:${value}`);
    }
  };
  let calls = 0;
  for (const f of files("src/", ".rs").filter((f) => !/tests?[/.]|behaviour_snapshots|db\/events/.test(f))) {
    const code = read(f).split("#[cfg(test)]\nmod ")[0];
    for (const m of code.matchAll(/\bdb::log_event\(/g)) {
      calls++;
      const [, , area, action, , result, source] = rustArgs(code, m.index + m[0].length);
      if (source === '"ingest"') continue;   // another program's words stay as they are
      for (const [part, a] of [["act", action], ["result", result]] as const) {
        const said = literal(a) ?? (a === "None" ? [] : LOGGED[f]?.[part]);
        if (!said) missing.add(`${f}: ${part} ${a} is not in LOGGED`);
        for (const v of [said ?? []].flat()) check(part, literal(area)!, v);
      }
    }
    for (const m of code.matchAll(/\.(?:log|event)\("([^"]+)", /g)) if (/^src\/(login|plugins\/calendar)/.test(f)) check("act", "system", m[1]);
  }
  eq([[...missing], calls > 30], [[], true]);
});

/* What is the same in every language: proper names, prayers, symbols. */
const NAMES = /^(PiDash|YouTube|Shafi|Hanafi|(Al )?(Fajr|Shuruq|Dhuhr|Asr|Maghrib|Isha)|Adhan|Salawat|Barakat|Test|Radio|Sunrise TV|Europe\/Zurich|HDMI \d|DisplayPort|Google|Outlook|Apple|Deutsch|English|Italiano|IKEA DIRIGERA|Philips Hue|LUFS|DIRIGERA|Alexandria|Estedad|Google Sans|Rubik|IBM Plex Sans Arabic|Almarai|Fustat|Onest|Geist|Figtree|Rleud)$/;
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
   the English marker the wall display uses for hidden appointments, values in the history. */
const HIDDEN = /^(Preview\\',var\(--font-sans\)">|Snapweb client|Enter|Escape|Tab|Home|End|Space|Arrow\w+|Page\w+|Media\w+|Delete|Backspace|Shift|AbortError|TimeoutError|NotAllowedError|Content-Type|Busy|Local ambient|no weather yet|Friday morning|Freitag früh|Warnsignal|Off|EndOfTrack)$/;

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
  for (const k of KEYS) if (/[<>](?=\S)/.test([en, ...OTHERS.map(([, texts]) => texts)].flatMap((t) => forms(at(t, k))).join("")) && !html.has(k) && !raw.includes(k)) throw new Error(k);
});

Deno.test("pages: every language is filled in completely", () => {
  for (const lang of LANGUAGES) {
    for (const f of HTML.map((f) => f.replace("web/", ""))) {
      const s = pageHtml(f, lang);
      eq([s.includes("{{"), s.includes(`lang="${lang}"`), s.includes(`/i18n/${lang}.js`)], [false, true, true], `${lang} ${f}`);
    }
  }
});

Deno.test("languages: every catalogue can be chosen, by its own name", async () => {
  const { LANGUAGES: NAMED, languageOptions } = await import("../../web/settings/js/lang.js");
  eq(Object.keys(NAMED).sort(), LANGUAGES);
  eq(languageOptions("it", (l: keyof typeof NAMED) => NAMED[l]).match(/<option value="it" lang="it" selected>Italiano</g)?.length, 1);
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
  load("it");
  eq([1, 2, 1_000_000].map((n) => i18n.T.agoDay(n)), ["1 giorno fa", "2 giorni fa", "1000000 giorni fa"], "Italian has a third form for millions");
  eq(tell({ code: "settings_save", values: { why } }),
    "Non è stato possibile salvare le impostazioni: Latitudine: 95 non va bene, sono possibili valori da -90 a 90.", "nested, Italian");
  eq(said({ text: "x", text_i18n: { code: "clock_old_only", values: { date: "8 November 2026" } } }, "text").includes("8 novembre 2026"), true, "date, Italian");
  load("en");
});
