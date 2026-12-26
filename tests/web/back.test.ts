// Back in the browser inside the app: an open dialog closes first, the page stays. The same module
// in the setup wizard: start.test.ts.
import { Doc, loadApp } from "./dom.ts";
import { eq, setGlobals } from "./fakes.ts";

const doc = new Doc();
const here = { pathname: "", hash: "", search: "" };
let popstate = (_e: { state: unknown }) => {};
/** The browser's history: the last address is the one shown. */
let entries: string[] = [];
/** Events on the window, by name. */
const told: string[] = [];
const show = () => Object.assign(here, { pathname: entries.at(-1) });
const back = () => {
  entries.pop();
  show();
  popstate({ state: null });
};
setGlobals({
  document: doc,
  location: here,
  history: {
    state: null,
    pushState: (_s: unknown, _t: string, url = entries.at(-1)!) => (entries.push(url), show()),
    replaceState: (_s: unknown, _t: string, url: string) => (entries.splice(-1, 1, url), show()),
    back,
  },
  addEventListener: (type: string, fn: typeof popstate) => type === "popstate" && (popstate = fn),
  dispatchEvent: (e: Event) => e.type.startsWith("pidash:") && told.push(e.type),
  localStorage: { getItem: () => null, setItem() {} },
});
entries = ["/home"];
loadApp(doc, "/home");
const { initNav, currentPage } = await import("../../web/settings/js/nav.js");
const { openModal } = await import("../../web/settings/js/modal.js");
const ask = () => openModal({ title: "Remove?", okLabel: "Remove", onOk: () => null } as unknown as Parameters<typeof openModal>[0]);
const dialog = () => !!doc.querySelector(".pl-modal");
const cancel = () => doc.querySelector(".pl-modal__cancel")!.click();
const go = (path: string) => doc.querySelector(`a[href="${path}"]`)!.click();

Deno.test("Back closes an open dialog and stays on the page", () => {
  initNav(() => {});
  go("/settings/speakers");
  eq(told, ["pidash:page"], "whoever depends on being seen learns of the new page");
  ask();
  eq([dialog(), entries], [true, ["/home", "/settings/speakers", "/settings/speakers"]]);
  back();
  eq([dialog(), currentPage(), told.length], [false, "/settings/speakers", 1], "only the dialog");
  back();
  eq([currentPage(), told.length], ["/home", 2], "then the page");
});

Deno.test("Back after a dialog that was cancelled leads to the page before, with one press", () => {
  go("/settings/speakers");
  for (let i = 0; i < 2; i++) ask(), cancel();
  eq(entries, ["/home", "/settings/speakers", "/settings/speakers"], "one entry for all dialogs");
  back();
  eq([currentPage(), entries], ["/home", ["/home"]]);
});

Deno.test("the next page takes over the entry of a closed dialog", () => {
  go("/settings/speakers");
  ask();
  cancel();
  go("/settings/screens");
  eq(entries, ["/home", "/settings/speakers", "/settings/screens"]);
  back();
  eq(currentPage(), "/settings/speakers");
});
