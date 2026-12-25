// Texts of both extensions: the same keys in every language, none missing, none left over.
const root = new URL("../../", import.meta.url);
const read = (f) => Deno.readTextFileSync(new URL(f, root));
const same = (a, b, msg) => {
  if (String(a) !== String(b)) throw new Error(`${msg}: ${a} instead of ${b}`);
};

for (const dir of ["extensions/youtube/", "extensions/sunrise-tv/"]) {
  Deno.test(`${dir}: texts in every language`, () => {
    const texts = [...Deno.readDirSync(new URL(dir + "_locales/", root))].map((l) => [l.name, JSON.parse(read(`${dir}_locales/${l.name}/messages.json`))]);
    same(texts.map(([lang]) => lang).sort(), ["de", "en", "it"], "languages");
    const en = Object.fromEntries(texts).en;
    const keys = Object.keys(en).sort();
    for (const [lang, own] of texts) {
      same(Object.keys(own).sort(), keys, "keys in " + lang);
      for (const k of keys) {
        same(own[k].message.includes("$1"), en[k].message.includes("$1"), `placeholder in ${lang} ${k}`);
        // Lower case only in the command and the address.
        if (/\bpidash\b(?! key add|\.local)/.test(own[k].message)) throw new Error(`${lang} ${k}: write PiDash`);
      }
      if (/ß/.test(JSON.stringify(own))) throw new Error(`${lang}: use ss instead of ß`);
      if (own.lang) same(own.lang.message, lang, "name of the language");
    }
    const code = [...Deno.readDirSync(new URL(dir, root))].map((f) => f.name)
      .filter((f) => /\.(js|html|json)$/.test(f) && !f.endsWith(".test.js")).map((f) => read(dir + f)).join("\n");
    const used = [/__MSG_(\w+)__/g, /data-t(?:-[\w-]+)?="(\w+)"/g, /\bt\((?:granted \? )?"(\w+)"/g, /: "(savedNoAccess)"/g, /error: "(\w+)"/g]
      .flatMap((re) => [...code.matchAll(re)].map((m) => m[1]));
    same([...new Set(used)].sort(), keys, "keys in use");
    // Chrome truncates longer ones or rejects the extension.
    for (const [, m] of texts) if (m.description.message.length > 132) throw new Error("description is too long");
  });
}
