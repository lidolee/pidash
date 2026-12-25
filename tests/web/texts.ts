// Catalogues and pages for the tests, as the server delivers them (src/i18n.rs). The import
// loads the English texts before any front-end module needs them.
const STATIC = new URL("../../web/", import.meta.url);

/** Every language with a catalogue; English is the one the others are compared with. */
export const LANGUAGES = [...Deno.readDirSync(new URL("settings/js/i18n/", STATIC))].map((f) => f.name.replace(".js", "")).sort();
// deno-lint-ignore no-explicit-any
export type Texts = Record<string, any>;
export function catalogue(lang: string): Texts {
  const file = Deno.readTextFileSync(new URL(`settings/js/i18n/${lang}.js`, STATIC));
  return JSON.parse(file.slice(file.indexOf("{"), file.lastIndexOf("}") + 1));
}
// deno-lint-ignore no-explicit-any
export const at = (texts: Texts, key: string) => key.split(".").reduce((o, k) => o?.[k], texts) as any;

/** Page from web/ with texts in place of `{{key}}`, without the plugins in `off` (src/pages.rs,
 *  `plugin_parts`). */
export function pageHtml(file: string, lang = "en", off = ""): string {
  const texts = catalogue(lang);
  const isOff = (id: string) => off.split(" ").includes(id);
  const html = Deno.readTextFileSync(new URL(file, STATIC))
    .replace(/<!--(plugin|without) ([\w-]+)-->([^]*?)<!--\/plugin-->/g, (_, kind, id, part) => isOff(id) === (kind === "without") ? part : "");
  return html.replace(/\{\{([\w.-]+)((?: \w+=[^ }]+)*)\}\}/g, (_, key, values) => {
    if (key === "lang") return lang;
    let text = at(texts, key) as string;
    for (const [, name, value] of values.matchAll(/(\w+)=(\S+)/g)) text = text.replaceAll(`{${name}}`, value);
    return text.replaceAll("&", "&amp;").replaceAll('"', "&quot;");
  });
}

Object.assign(globalThis, { pidashText: catalogue("en") });
