// Rules of the stylesheet and of app.html that decide whether something can be read, reached and
// tapped (docs/design.md).
import { appHtml } from "./dom.ts";
import { eq } from "./fakes.ts";
import { at, catalogue } from "./texts.ts";

const read = (f: string) => Deno.readTextFileSync(new URL("../../" + f, import.meta.url)).replace(/\/\*[\s\S]*?\*\//g, "");
const css = read("web/settings/settings.css"), base = read("web/fonts/base.css");
/** The declarations of the first rule with exactly this selector. */
function rule(sheet: string, selector: string): string {
  const i = sheet.indexOf(selector + "{");
  if (i < 0) throw new Error("no rule " + selector);
  return sheet.slice(i + selector.length + 1, sheet.indexOf("}", i));
}
const value = (declarations: string, name: string) => new RegExp("(?:^|[;{\\s])" + name + ":\\s*(url\\(\"[^\"]*\"\\)|[^;]+)").exec(declarations)?.[1].trim();

/** Color in a theme: settings.css first, then base.css, which it builds on. */
function color(theme: string, name: string): string {
  const own = theme === "light" ? ":root,:root[data-theme=light]" : ":root[data-theme=dark],:root:not([data-theme])";
  const below = theme === "light" ? ":root,:root[data-theme=light]" : ":root[data-theme=dark]";
  return value(rule(css, own), name) ?? value(rule(base, below), name) ?? "";
}
function luminance(c: string): number {
  const rgb = c.startsWith("#") ? c.slice(1).match(/../g)!.map((h) => parseInt(h, 16)) : c.match(/\d+/g)!.map(Number);
  const [r, g, b] = rgb.map((v) => v / 255).map((v) => v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
function contrast(a: string, b: string): number {
  const [low, high] = [luminance(a), luminance(b)].sort((x, y) => x - y);
  return (high + 0.05) / (low + 0.05);
}

Deno.test("contrast: text at least 4.5:1, icons at least 3:1, on every surface of both themes", () => {
  const weak: string[] = [];
  for (const theme of ["light", "dark"]) {
    const arrow = "#" + /stroke='%23(\w{6})'/.exec(color(theme, "--select-arrow"))![1];
    const need = (name: string, c: string, min: number, on: string[]) => {
      for (const s of on) if (contrast(c, color(theme, s)) < min) weak.push(`${theme} ${name} on ${s}: ${contrast(c, color(theme, s)).toFixed(2)}`);
    };
    const all = ["--canvas-default", "--canvas-subtle", "--canvas-inset"];
    for (const t of ["--fg-default", "--fg-muted"]) need(t, color(theme, t), 4.5, all);
    for (const t of ["--success-fg", "--attention-fg", "--danger-fg"]) need(t, color(theme, t), 4.5, all.slice(0, 2));
    need("--fg-subtle", color(theme, "--fg-subtle"), 3, all);
    need("arrow of a select", arrow, 3, all);
  }
  eq(weak, []);
  eq([value(rule(css, "  select.gh-input"), "background-image"), value(rule(css, "  .pl-mode"), "color")], ["var(--select-arrow)", "var(--fg-muted)"], "a button that is off does not look disabled");
});

Deno.test("touch: what is tapped is at least 44 px high", () => {
  const touch = css.slice(css.indexOf("@media (pointer:coarse){"));
  eq(value(rule(touch, ":root:root,:is(.start,.login)"), "--ctrl-h"), "44px");
  // Every control takes its height from there.
  for (const s of ["  .btn", "  .tbtn", "  .gh-input", "  .trk__x", "  .trk__fav,.trk__yt,.trk__q", ".gh-header .pd-burger", ".gh-header__right .gh-apistatus"]) {
    const at = s.includes("header") ? css.slice(css.indexOf(s + "{display")) : css;
    eq(value(rule(at, s), "height"), "var(--ctrl-h)", s);
  }
  eq(/\.tbtn\{[^}]*flex-shrink:1/.test(css), false, "none gets narrower to fit into a row");
});

Deno.test("dialog: scrolls in a low window, lies above the header, messages above both", () => {
  const layer = (declarations: string) => Number(value(declarations, "z-index"));
  const box = rule(css, "  .pl-modal__box"), toast = Number(/z-index:(\d+)/.exec(read("web/settings/js/toast.js"))![1]);
  eq([value(box, "max-height"), value(box, "overflow-y"), value(box, "box-sizing")], ["100%", "auto", "border-box"]);
  eq(layer(rule(css, "  .pl-modal")) > Number(/\.gh-header\{z-index:(\d+)\}/.exec(css)![1]), true);
  eq(toast > layer(rule(css, "  .pl-modal")), true);
});

Deno.test("phone: names and explanations are written out", () => {
  const phone = css.slice(css.indexOf("@media (max-width:560px){\n    .only-wide"));
  eq([value(rule(phone, "    .list__name"), "overflow-wrap"), value(rule(phone, "    .con .list__head .list__actions"), "flex")], ["anywhere", "0 0 auto"]);
  eq(value(rule(css, "  :is(.dev-row,#features,#devices,#events) .trk__meta"), "white-space"), "normal");
});

Deno.test("prayer page: the number fields offer what the server accepts", () => {
  const rust = read("src/config.rs"), adj = Number(/ADJ_MAX_MINUTES: i64 = (\d+)/.exec(rust)![1]);
  const limits: Record<string, [number, number]> = { latitude: [-90, 90], longitude: [-180, 180], fajr_angle: [0, 30], isha_angle: [0, 30], friday_after_dhuhr_minutes: [0, 720] };
  for (const k of ["fajr", "sunrise", "dhuhr", "asr", "maghrib", "isha"]) limits["adj_" + k] = [-adj, adj];
  const inputs = Object.fromEntries([...appHtml.matchAll(/<input[^>]*type="number"[^>]*>/g)].map(([t]) => [/id="(\w+)"/.exec(t)![1], [/min="([-\d]+)"/, /max="([-\d]+)"/].map((r) => Number(r.exec(t)?.[1]))]));
  eq(inputs, Object.fromEntries(Object.keys(inputs).map((k) => [k, limits[k]])));
});

Deno.test("prayer page: a value the server refused is named in words, with its limits", async () => {
  const { tell } = await import("../../web/settings/js/i18n.js");
  const refused = { code: "value_invalid", text: undefined, values: { field: { code: "field.adj_fajr", values: {} }, value: "999", lo: "-180", hi: "180" } };
  eq(tell(refused), "Invalid value for Fajr offset: 999 (allowed -180 to 180)");
});

Deno.test("help: the way back into the setup is a button below its explanation", () => {
  const button = /<a class="btn" href="\/start\?again">/.exec(appHtml);
  eq([!!button, appHtml.indexOf('id="again-hint"') < (button?.index ?? 0)], [true, true]);
});

Deno.test("texts: plain words first, terminal commands only as the last way out", () => {
  for (const lang of ["en", "de"]) {
    const t = catalogue(lang), all = (k: string) => [at(t, k)].flat().join(" ");
    eq(all("status.api"), "Status", lang);
    for (const k of ["upd.noRepo", "features.missing", "songsEmpty", "start.causes.file_missing", "start.causes.file_damaged", "start.causes.no_sound_build",
      "server.file_hint", "server.upd_sources", "server.upd_nosource", "server.upd_manager", "server.upd_f_keep", "server.upd_f_install", "server.upd_s_failed"])
      eq(/sudo|dnf|assets|[Pp]ackage|Paket/.test(all(k)), false, `${lang} ${k}: ${all(k)}`);
    for (const k of ["login.setupNoScreenText", "server.db_fresh_hint"]) eq(all(k).indexOf("sudo") > all(k).indexOf(lang === "de" ? "ildschirm" : "creen"), true, `${lang} ${k}`);
  }
  const de = catalogue("de");
  eq(["moreLoading", "caching"].map((k) => at(de, k).one), Array(2).fill("{n} wird geladen"), "one song");
  eq(["fridayBarakat", "fridayNasheed"].filter((k) => /Friday/.test(String(at(de, k)))), []);
});
