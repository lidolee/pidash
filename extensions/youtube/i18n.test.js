// Texts of both extensions: the same keys in both languages, none missing, none left over.
const root = new URL("../../", import.meta.url);
const read = (f) => Deno.readTextFileSync(new URL(f, root));
const same = (a, b, msg) => {
  if (String(a) !== String(b)) throw new Error(`${msg}: ${a} instead of ${b}`);
};

for (const dir of ["extensions/youtube/", "extensions/sunrise-tv/"]) {
  Deno.test(`${dir}: German and English texts`, () => {
    const [en, de] = ["en", "de"].map((l) => JSON.parse(read(`${dir}_locales/${l}/messages.json`)));
    const keys = Object.keys(en).sort();
    same(Object.keys(de).sort(), keys, "keys");
    for (const k of keys) {
      same(de[k].message.includes("$1"), en[k].message.includes("$1"), `placeholder in ${k}`);
      if (/ß/.test(de[k].message)) throw new Error(`${k}: use ss instead of ß`);
    }
    const code = [...Deno.readDirSync(new URL(dir, root))].map((f) => f.name)
      .filter((f) => /\.(js|html|json)$/.test(f) && !f.endsWith(".test.js")).map((f) => read(dir + f)).join("\n");
    const used = [/__MSG_(\w+)__/g, /data-t(?:-[\w-]+)?="(\w+)"/g, /\bt\((?:granted \? )?"(\w+)"/g, /: "(savedNoAccess)"/g, /error: "(\w+)"/g]
      .flatMap((re) => [...code.matchAll(re)].map((m) => m[1]));
    same([...new Set(used)].sort(), keys, "keys in use");
    // Chrome truncates longer ones or rejects the extension.
    for (const m of [en, de]) if (m.description.message.length > 132) throw new Error("description is too long");
  });
}
