// The row of tabs (tabs.js) on its own, and on the pages that use it: Devices and Player.
import { Doc, loadApp } from "./dom.ts";
import { eq, setGlobals, settle } from "./fakes.ts";

const doc = new Doc();
const loc = { pathname: "/devices", hash: "" };
const listeners: Record<string, (() => void)[]> = {};
const answers: Record<string, unknown> = {};
let gets: string[] = [], held: Promise<unknown> | null = null;   // held: the lamps answer after it
setGlobals({
  document: doc,
  location: loc,
  innerWidth: 1280,
  history: { replaceState: (_s: unknown, _t: string, u: string) => loc.hash = u.startsWith("#") ? u : "", pushState() {} },
  addEventListener: (t: string, f: () => void) => (listeners[t] ??= []).push(f),
  dispatchEvent: () => true,
  localStorage: { getItem: () => null, setItem() {} },
  setTimeout: () => 0,
  clearTimeout() {},
  setInterval: () => 0,
  clearInterval() {},
  fetch: async (url: string) => {
    gets.push(url.split("?")[0]);
    if (held && url.includes("/lights/")) await held;
    return new Response(JSON.stringify(answers[url.split("?")[0]] ?? []));
  },
});
loadApp(doc, "/devices");
const JS = "../../web/settings/js/";
const { createTabs, tabInAddress } = await import(JS + "tabs.js");
const all = (s: string) => doc.querySelectorAll(s);
const chosen = (bar: string) => all(bar + " [data-tab]").filter((t) => t.getAttribute("aria-selected") === "true").map((t) => t.dataset.tab);
const $ = (id: string) => doc.getElementById(id)!;

const LIST = [{ id: "a", label: "A <b>", count: 3, panel: "pa" }, { id: "b", label: "B", panel: "pa" }, { id: "c", label: "C", panel: "pc" }];
function bare() {
  doc.body.innerHTML = '<div id="bar" role="tablist" hidden></div><div id="pa"></div><div id="pc"></div>';
  loc.hash = "";
  const shown: string[] = [], picked: string[] = [];
  const tabs = createTabs($("bar"), { onShow: (id: string) => shown.push(id), onPick: (id: string) => picked.push(id) });
  return { tabs, shown, picked };
}
const key = (k: string) => {
  let stopped = false;
  // deno-lint-ignore no-explicit-any
  ($("bar") as any).fire("keydown", { key: k, preventDefault: () => stopped = true });
  return stopped;
};

Deno.test("tabs: the first one shows, with its panel; tabs can share a panel", () => {
  const { tabs, shown, picked } = bare();
  tabs.set(LIST);
  eq([$("bar").hidden, chosen("#bar"), $("pa").hidden, $("pc").hidden], [false, ["a"], false, true]);
  eq(all("#bar [data-tab]").map((t) => t.tabIndex), [0, -1, -1], "one stop for the keyboard");
  eq($("pa").getAttribute("aria-labelledby"), "tab-a");
  eq(all("#bar b").length, 0, "a label is text");
  all("#bar [data-tab]")[1].click();
  eq([$("pa").hidden, $("pa").getAttribute("aria-labelledby")], [false, "tab-b"]);
  all("#bar [data-tab]")[2].click();
  eq([$("pa").hidden, $("pc").hidden, loc.hash], [true, false, "#c"], "and the address says so");
  eq([shown, picked], [["a", "b", "c"], ["b", "c"]]);
});

Deno.test("tabs: arrow keys, Home and End choose, other keys do nothing", () => {
  const { tabs } = bare();
  tabs.set(LIST);
  const after = (k: string) => (key(k), chosen("#bar")[0]);
  eq([after("ArrowLeft"), after("ArrowRight"), after("End"), after("Home"), after("x")], ["c", "a", "c", "a", "a"]);
  eq([key("ArrowRight"), key("Tab")], [true, false]);
});

Deno.test("tabs: a new list keeps the choice; what is gone gives way to the first; one alone needs no row", () => {
  const { tabs, shown } = bare();
  tabs.set(LIST, "c");
  tabs.set(LIST);
  eq([tabs.current(), shown], ["c", ["c"]], "nothing shows twice");
  tabs.set(LIST.slice(0, 2));
  eq([tabs.current(), $("pa").hidden], ["a", false]);
  tabs.set(LIST.slice(0, 1));
  eq([$("bar").hidden, $("pa").hidden], [true, false]);
  tabs.set([]);
  eq([tabs.current(), $("bar").hidden], [null, true]);
});

Deno.test("tabs: the address names one, also a section from before the tabs", () => {
  const at = (h: string) => (loc.hash = h, tabInAddress());
  eq(["", "#sensors", "#desk-box", "#displays-box"].map(at), ["", "sensors", "desk", "displays"]);
  const { tabs } = bare();
  tabs.set(LIST);
  $("bar").offsetWidth = 300;
  const go = (h: string) => { loc.hash = h; listeners.popstate.forEach((f) => f()); return tabs.current(); };
  eq([go("#b"), go("#nothing")], ["b", "b"]);
  $("bar").offsetWidth = 0;
  eq(go("#a"), "b", "another page is open");
});

Deno.test("devices page: a tab per kind there is, and only the visible one asks again", async () => {
  loadApp(doc, "/devices");
  Object.assign(loc, { pathname: "/devices", hash: "" });
  doc.documentElement.dataset.has = "any desk devices displays ikea lights";
  answers["/api/v1/lights/devices"] = [
    { id: "1", name: "Lamp", room: "Bath", kind: "light", on: true }, { id: "2", name: "Door", room: "Bath", kind: "sensor", sensor: "door" },
  ];
  const page = await import(JS + "pages/devices.js");
  page.init();
  page.show();
  await settle();
  eq(all("#device-tabs [data-tab]").map((t) => t.textContent.trim()), ["Lamps 1", "Sensors 1", "Desk", "Displays"]);
  eq([$("lamps-box").hidden, $("desk-box").hidden, $("displays-box").hidden], [false, true, true]);
  eq(all("#lamps .trk__title").map((t) => t.textContent), ["Lamp"]);
  all("#device-tabs [data-tab=sensors]")[0].click();
  await settle();
  eq([all("#lamps .trk__title").map((t) => t.textContent), $("lamps-box").hidden], [["Door"], false]);
  gets = [];
  all("#device-tabs [data-tab=desk]")[0].click();
  await settle();
  eq([$("lamps-box").hidden, $("desk-box").hidden, gets.some((u) => /lights/.test(u))], [true, false, false]);
  loc.hash = "#displays-box";
  page.show();
  await settle();
  eq([chosen("#device-tabs"), $("displays-box").hidden], [["displays"], false], "the old address of the section");
});

Deno.test("devices page: a tab tapped while a device still answers stays chosen", async () => {
  const page = await import(JS + "pages/devices.js");
  let arrive = () => {};
  held = new Promise<void>((r) => arrive = r);
  Object.assign(loc, { pathname: "/devices", hash: "#desk" });
  page.show();
  await settle();
  all("#device-tabs [data-tab=displays]")[0].click();
  arrive();
  await settle();
  held = null;
  eq([chosen("#device-tabs"), $("displays-box").hidden, loc.hash], [["displays"], false, "#displays"]);
});

Deno.test("player page: playlists first, and the old address of Live TV opens its tab", async () => {
  loadApp(doc, "/listen");
  Object.assign(loc, { pathname: "/listen", hash: "" });
  const page = await import(JS + "pages/listen.js");
  page.init();
  page.show();
  eq(all("#listen-tabs [data-tab]").map((t) => t.textContent), ["Playlists", "Radio", "Live TV", "YouTube", "Recently played"]);
  const open = () => ["lists", "radio-box", "tv", "recent-box"].filter((id) => !$(id).hidden);
  eq(open(), ["lists"]);
  loc.hash = "#tv";
  page.show();
  eq(open(), ["tv"]);
  await settle();
});
