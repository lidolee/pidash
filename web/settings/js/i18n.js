/* i18n.js – the texts in the chosen language. Each language has a file in i18n/ with the
   same keys (checked in i18n.test.ts); the page loads only one of them, before the modules. How to
   add texts or a language: docs/i18n.md.

   T.key             fixed text
   T.key(value)      text with one placeholder
   T.key({ a, b })   text with several; plural forms { one, other } depend on {n} */

export let T;

const DATE = /^\d{1,2} [A-Z][a-z]+ \d{4}$/;   // how the server writes a day in its English texts
function show(name, v){
  if (v && v.code) return tell(v) ?? "";
  return name === "date" && DATE.test(v)
    ? new Date(v).toLocaleDateString(T.locale, { day: "numeric", month: "long", year: "numeric" }) : String(v ?? "");
}
const fill = (text, values) => text.replace(/\{(\w+)\}/g, (_, name) => show(name, values[name]));

function build(v, rules){
  if (Array.isArray(v)) return v;
  if (typeof v === "string"){
    const first = /\{(\w+)\}/.exec(v)?.[1];
    return first ? a => fill(v, a && typeof a === "object" ? a : { [first]: a }) : v;
  }
  if (v.one) return a => {
    const values = typeof a === "object" ? a : { n: a };
    return fill(v[rules.select(Number(values.n))] ?? v.other, values);
  };
  return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, build(x, rules)]));
}

/** Takes over the loaded texts (the wall calls this again when the language changes). */
export function useTexts(){
  const texts = globalThis.pidashText;
  T = build(texts, new Intl.PluralRules(texts.locale));
}
useTexts();

/** Message from the server { code, values } as text; `undefined` if nobody knows it here. `text` is
 *  only present when `code` covers several messages (src/error.rs). */
export function tell({ code, values, text: id }){
  const text = (id || code || "").split(".").reduce((o, k) => o && Object.hasOwn(o, k) ? o[k] : undefined, T.server);
  return typeof text === "function" ? text(values || {}) : text;
}
/** Text in the field `key` of a response: translated, otherwise as the server sends it. */
export const said = (o, key) => o[key + "_i18n"] && tell(o[key + "_i18n"]) || o[key] || "";
