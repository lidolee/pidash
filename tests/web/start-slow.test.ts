// Setup wizard on a slow network: the file of a step arrives after the time a step waits for its
// data. Here no step is loaded beforehand, and that time is over at once.
import { pageHtml } from "./texts.ts";
import { Doc } from "./dom.ts";
import { eq, setGlobals } from "./fakes.ts";

const doc = new Doc();
const ENTER_MS = 1500;
const state = "0".repeat(32);
const here = { pathname: "/start", search: "", host: "pidash.local", hash: "#" + new URLSearchParams({ place: "47.377,8.542", state }) };
const tab = new Map([["pidash-locate", state]]);
const later = globalThis.setTimeout;
const asked: string[] = [];
const answers: Record<string, unknown> = {
  "/api/v1/start": { step: "place", steps: ["place", "ready"], have: {} },
  "/api/v1/start/methods": [],
  "/api/v1/start/locate": { url: null },
  "/api/v1/geocode": [],
};
setGlobals({
  document: doc,
  location: here,
  sessionStorage: { getItem: (k: string) => tab.get(k) ?? null, setItem: (k: string, v: string) => tab.set(k, v), removeItem: (k: string) => tab.delete(k) },
  history: { state: null, pushState() {}, replaceState: () => here.hash = "" },
  addEventListener() {},
  setTimeout: (fn: () => void, ms: number) => ms === ENTER_MS ? (fn(), 0) : later(fn, ms),
  fetch: (url: string) => (asked.push(decodeURIComponent(url)), Promise.resolve(new Response(JSON.stringify(answers[url.split("?")[0]] ?? {})))),
});

Deno.test("a step whose file arrives late still gets the place from the address", async () => {
  const html = pageHtml("start.html");
  doc.body.innerHTML = html.slice(html.indexOf("<main"), html.indexOf("</main>") + 7);
  await import("../../web/pages/start/start.js");
  for (let i = 0; i < 100 && !asked.includes("/api/settings"); i++) await new Promise((done) => later(done, 10));
  await new Promise((done) => later(done, 20));
  eq(asked.filter((url) => url.startsWith("/api/v1/geocode")).length, 1);
});
