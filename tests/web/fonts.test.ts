// Fonts: every file named by pages and stylesheets is in web/fonts/, as .woff2, and nothing else is.
import { eq } from "./fakes.ts";
import { catalogue, LANGUAGES } from "./texts.ts";

const STATIC = new URL("../../web/", import.meta.url);
const read = (p: string) => Deno.readTextFileSync(new URL(p, STATIC));
const FONTS = ["system", "alexandria", "estedad", "google-sans", "rubik", "ibm-plex-sans-arabic", "almarai", "fustat", "onest", "geist", "figtree"];
const CSS = [...FONTS.map((id) => `fonts/${id}.css`), "fonts/preview.css", "fonts/base.css", "pages/dashboard/dashboard.css"];
const HTML = ["index.html", "settings/app.html", "login.html", "start.html"];

Deno.test("fonts: all named files exist", () => {
  for (const f of [...CSS, ...HTML]) {
    for (const [, name] of read(f).matchAll(/\/fonts\/([\w-]+\.\w+)/g)) {
      if (name.startsWith("Rleud-")) continue; // commercial, never part of the project
      Deno.statSync(new URL("fonts/" + name, STATIC));
    }
  }
});

Deno.test("fonts: every face names exactly one file, as WOFF2", () => {
  let n = 0;
  for (const f of CSS) {
    for (const [face] of read(f).matchAll(/@font-face\s*\{[^}]*\}/g)) {
      if (face.includes("local(")) continue;
      eq([...face.matchAll(/url\(/g)].length, 1, f);
      eq([...face.matchAll(/\/fonts\/[\w-]+\.woff2"?\) format\("woff2"\)/g)].length, 1, f);
      n++;
    }
  }
  eq(n, 56, "font faces");
});

Deno.test("fonts: only what a stylesheet of the page uses is preloaded", () => {
  for (const page of HTML) {
    const html = read(page);
    const sheets = [...html.matchAll(/rel="stylesheet" href="\/([^"]+)"/g)].map((m) => read(m[1])).join("");
    for (const [tag, name] of html.matchAll(/<link rel="preload" href="\/fonts\/([\w.-]+)"[^>]*>/g)) {
      if (!sheets.includes("/fonts/" + name)) throw new Error(`${page}: ${name} unused`);
      if (!/as="font" type="font\/woff2" crossorigin/.test(tag)) throw new Error(`${page}: ${tag}`);
    }
  }
});

Deno.test("fonts: web/fonts/ holds nothing that nobody names (it would end up in the RPM)", () => {
  const css = [...CSS, ...HTML, "settings/settings.css"].map(read).join("");
  const used = (n: string) => css.includes("/fonts/" + n) || CSS.includes("fonts/" + n);
  eq([...Deno.readDirSync(new URL("fonts/", STATIC))].map((f) => f.name).filter((n) => !used(n)), [], "unused");
});

Deno.test("fonts: every selectable font has a fallback, a license (pui came without) and Arabic; pages do not preload Arabic", () => {
  for (const id of FONTS) {
    const css = read(`fonts/${id}.css`);
    if (id !== "system" && !read(css.match(/\/(fonts\/\w+-OFL\.txt)/)![1]).includes("SIL OPEN FONT LICENSE")) throw new Error(id);
    const [, name] = css.match(/:root\{--font-family:"([^"]+)","\1 Fallback"\}/)!;
    for (const weight of ["400", "700"]) {
      for (const family of [name, name + " Fallback"]) {
        const faces = [...css.matchAll(/@font-face\{font-family:"([^"]+)";font-weight:([^;]+);/g)].filter((m) => m[1] === family);
        if (!faces.some((m) => m[2].split(" ").includes(weight))) throw new Error(`${family} ${weight}`);
      }
    }
    // Only faces with the same weight range complement each other; otherwise Arabic replaces Latin.
    const faces = [...css.matchAll(/@font-face\{font-family:"([^"]+)";font-weight:([^;]+);([^}]*)/g)].filter((m) => m[1] === name);
    const spans = (part: boolean) => faces.filter((m) => m[3].includes("unicode-range") === part).map((m) => m[2]);
    if (id !== "ibm-plex-sans-arabic") eq([...new Set(spans(true))], spans(false), name);
    // IBM ships Latin and Arabic in one file; everywhere else Arabic loads only when needed.
    if (id !== "ibm-plex-sans-arabic" && !/-Arabic\.woff2[^}]*unicode-range:U\+600-6FF,/.test(css)) throw new Error(id);
    if (!read("fonts/preview.css").includes(`"${name} Preview"`)) throw new Error("preview " + id);
  }
  for (const page of HTML.slice(1)) if (/(Arabic|Preview)\.woff2/.test(read(page))) throw new Error(page);
});

Deno.test("fonts: the wall display's default stays Rleud, the app chooses through --font-family", () => {
  if (!read("settings/settings.css").includes("--font-sans:var(--font-family,")) throw new Error("app");
  if (!read("pages/dashboard/dashboard.css").includes('--font:var(--font-family,"Rleud","Rleud Fallback","Noto Sans Arabic")')) throw new Error("wall");
  if (/data-font/.test(read("index.html"))) throw new Error("index.html");
});

Deno.test("field labels: 12 px, 500, -4 px everywhere, overridden by no other rule", () => {
  const css = read("settings/settings.css").replace(/\/\*[\s\S]*?\*\//g, "").replaceAll(":not(.gh-field-label)", "");
  const label = [...css.matchAll(/([^{}]*\.gh-field-label[^{}]*)\{([^}]*)\}/g)].map((m) => m[2]);
  eq(label, ["margin-bottom:-4px;font-size:12px;font-weight:500;text-transform:uppercase", "margin-top:var(--sp-4)"], "field label");
});

Deno.test("useFont: the old font applies until the new one is there; null takes the built-in one", async () => {
  type L = { rel: string; href: string; dataset: Record<string, string>; onload?: () => void; remove(): void; getAttribute(): string };
  const links: L[] = [];
  const make = (href = ""): L => ({ rel: "", href, dataset: {}, remove() { links.splice(links.indexOf(this), 1); }, getAttribute() { return this.href; } });
  links.push(make("/r/1/fonts/alexandria.css"));
  const g = globalThis as unknown as { document: unknown }, before = g.document;
  g.document = { querySelectorAll: () => [...links], createElement: () => make(), head: { append: (l: L) => links.push(l) } };
  try {
    const { useFont } = await import("../../web/pages/look.js");
    const now = () => links.map((l) => l.href);
    useFont("alexandria");
    eq(links.length, 1, "already there");
    useFont("rubik");
    useFont("fustat");
    eq(now(), ["/r/1/fonts/alexandria.css", "/fonts/rubik.css", "/fonts/fustat.css"], "loading");
    const [, rubik, fustat] = links;
    fustat.onload!();
    rubik.onload!();
    eq(now(), ["/fonts/fustat.css"], "the last choice wins");
    useFont(null);
    eq(now(), [], "built-in");
  } finally { g.document = before; }
});

Deno.test("appearance: cards and server know the same fonts", () => {
  const js = read("settings/js/appearance.js").replace(/^import .*$/gm, "").replaceAll("export ", "");
  const { CHOICES } = new Function(js + "\nreturn { CHOICES };")();
  const rust = Deno.readTextFileSync(new URL("../src/appearance.rs", STATIC));
  eq([...rust.matchAll(/^ +id: (?:"([^"]+)"|APP),$/gm)].map((m) => m[1] ?? "system"), Object.keys(CHOICES.app), "server");
  eq(Object.keys(CHOICES.app), FONTS, "files");
  eq(Object.keys(CHOICES.screens), ["rleud", ...FONTS], "screens");
  // Rleud is commercial: no card unless it is on the device.
  const box = { innerHTML: "" }, look = { screens: "", app: "", evening: "", hint: "", system: "", color: "", colors: {} };
  const { render } = new Function("$", "esc", "T", js + "\nreturn { render };")(() => box, String, { look });
  for (const rleud of [true, false]) {
    render(rleud);
    eq([box.innerHTML.includes('value="rleud"'), box.innerHTML.match(/type="radio" name="font/g)!.length], [rleud, FONTS.length * 2 + +rleud], "cards");
  }
  // The cards only show what the preview files contain.
  const preview = Deno.readTextFileSync(new URL("../scripts/build-fonts.py", STATIC)).match(/^PREVIEW = "(.*)"$/m)![1];
  const shown = Object.values<string>({ ...CHOICES.app, ...CHOICES.screens }).join("") + LANGUAGES.map((l) => catalogue(l).look.evening).join("") + "17:48";
  eq([...shown].filter((c) => !preview.includes(c)), [], "characters");
});
