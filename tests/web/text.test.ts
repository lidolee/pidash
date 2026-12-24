import "./texts.ts"; // loads the English texts
import { hay, match } from "../../web/settings/js/text.js";
import { eq } from "./fakes.ts";

const list = ["Radio Zürich", "Müller TV", "Straße 7", "ÖRF Sport", "Zu\u0308ri Süd", "Arte"].map((name) => ({ name, hay: hay(name) }));
const find = (q: string) => match(list, q).map((x: { name: string }) => x.name);

Deno.test("search: umlauts in every spelling", () => {
  for (const q of ["Zürich", "zurich", "ZUERICH", "zu\u0308rich", "radio zuerich"]) eq(find(q), ["Radio Zürich"], q);
  for (const q of ["müller", "muller", "mueller"]) eq(find(q), ["Müller TV"], q);
  for (const q of ["straße", "strasse"]) eq(find(q), ["Straße 7"], q);
  eq([find("oerf"), find("zueri sued").length, find("xyz"), find("").length], [["ÖRF Sport"], 1, [], 6], "others");
  eq(match([{ hay: hay("zuerich") }], "Zürich").length, 1, "stored spelled out");
});
