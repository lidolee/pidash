// What arrives after the page has its place kept from the start, so nothing on the page jumps.
import { Doc, loadApp } from "./dom.ts";
import { eq, setGlobals } from "./fakes.ts";

const doc = new Doc();
setGlobals({
  document: doc,
  location: { pathname: "/listen", hash: "", search: "" },
  addEventListener() {},
  setTimeout: () => 0,
  clearTimeout() {},
  setInterval: () => 0,
  fetch: () => Promise.resolve(new Response("{}")),
});
loadApp(doc, "/listen");
const $ = (id: string) => doc.getElementById(id)!;
const { applyNowPlaying } = await import("../../web/settings/js/player.js");
const { state } = await import("../../web/settings/js/state.js");

Deno.test("player: the line below the title keeps its height until the first answer", () => {
  const kept = $("np-sub").textContent;
  eq(kept.length > 0, true, "never empty in the page");
  state.np = { paused: false, title: "–" };
  applyNowPlaying({});
  eq($("np-sub").textContent, kept, "an answer without a source says nothing yet");
  applyNowPlaying({ source: "local", title: "Rain", paused: false });
  eq($("np-sub").textContent === kept, false);
});

Deno.test("tabs: a row has its height before it has its tabs", () => {
  for (const id of ["listen-tabs", "device-tabs"]) eq($(id).hasAttribute("hidden"), false, id);
  const css = Deno.readTextFileSync(new URL("../../web/settings/settings.css", import.meta.url));
  eq(/\.tabs\{[^}]*min-height:44px/.test(css), true);
});
