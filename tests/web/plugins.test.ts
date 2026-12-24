// A plugin that is off: the settings ask nothing about it and do not offer its device.
import { eq } from "./fakes.ts";

const JS = new URL("../../web/settings/js/", import.meta.url).href;

Deno.test("isOff reads the names from <html data-off>", async () => {
  const g = globalThis as Record<string, unknown>, before = g.document;
  for (const [off, expected] of [[undefined, [false, false]], ["sunrise weather", [true, true]], ["weather", [false, true]]] as const) {
    g.document = { documentElement: { dataset: { off } } };
    const { isOff } = await import(`${JS}plugins.js?${off}`);
    eq([isOff("sunrise"), isOff("weather")], expected);
  }
  g.document = before;
});

Deno.test("a device remembered from before its plugin was switched off does not count", async () => {
  const g = globalThis as Record<string, unknown>, before = g.document;
  const has = async (off: string | undefined, stored: string) => {
    const root = { dataset: { off, has: stored } as Record<string, string | undefined>, removeAttribute: () => delete root.dataset.has };
    g.document = { documentElement: root };
    // plugins.js reads the page once; a copy of the module per case would share it.
    const src = Deno.readTextFileSync(new URL(JS + "devices-state.js"));
    const line = src.match(/^if \(\(root\.dataset\.has.*$/m)![0];
    const { isOff } = await import(`${JS}plugins.js?has-${off}`);
    new Function("root", "isOff", line)(root, isOff);
    return root.dataset.has;
  };
  eq(await has(undefined, "any devices ikea lights"), "any devices ikea lights");
  eq(await has(undefined, ""), "");
  eq(await has("ikea", "any devices ikea lights"), undefined);
  eq(await has("ikea", "any devices hue lights"), "any devices hue lights");
  g.document = before;
});
