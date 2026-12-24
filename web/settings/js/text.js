/* text.js – matching for the search. */

/** Lower case, without accents. */
const norm = s => s.toLowerCase().normalize("NFKD").replace(/[\u0300-\u036f]/g, "").replaceAll("ß", "ss");
/** Umlauts spelled out: ü -> ue. */
const spell = s => norm(s.normalize("NFC").replace(/[äöü]/gi, c => c + "e"));
/** Search text of an entry: "Zürich" is found as zurich and as zuerich. */
export const hay = s => { const a = norm(String(s || "")), b = spell(String(s || "")); return a === b ? a : a + " " + b; };
/** All words must occur; entries starting with the input come first. */
export function match(list, q){
  const words = q.split(/\s+/).filter(Boolean).map(w => [norm(w), spell(w)]), start = words.map(w => w[0]).join(" ");
  const first = x => x.hay.startsWith(start) ? 0 : 1;
  return list.filter(x => words.every(w => w.some(v => x.hay.includes(v)))).sort((a, b) => first(a) - first(b));
}
