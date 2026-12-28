// PiDash was updated while the app is open: it reloads by itself, but never while someone types, a
// dialog is open or a command runs.
import { $, clock, doc, here, JS, late, open, server } from "./app.ts";
import { El } from "./dom.ts";
import { eq, flush } from "./fakes.ts";

const { initNewVersion, holdReload, reloadWhenFree } = await import(JS + "new-version.js");
const { sortable } = await import(JS + "sortable.js");
const { api } = await import(JS + "api.js");
let asked = 0;
initNewVersion(() => asked++);

async function updated(prevent = false) {
  const e = new Event("pidash:updated", { cancelable: true });
  if (prevent) e.preventDefault();
  dispatchEvent(e);
  await clock.advance(0);
  return [here.reloads, asked];
}
function fresh() {
  open("/home");
  here.reloads = asked = 0;
}
function put(html: string): El {
  $("#layout").insertAdjacentHTML("beforeend", html);
  return $("#layout").children.at(-1)!;
}
/** The user goes into the field and types `text`. */
function type(field: El, text: string) {
  field.fire("focusin");
  field.value = text;
  field.fire("input");
}
/** Reloaded by itself within a second, without having asked again. */
async function reloadsNow(why: string) {
  await clock.advance(1000);
  eq(here.reloads, 1, why);
}

Deno.test("new version: reloads at once when nobody is in the middle of something", async () => {
  fresh();
  eq(await updated(), [1, 0]);
  await clock.advance(5000);
  eq(here.reloads, 1, "once");
});

Deno.test("new version: waits for typed text, then reloads by itself", async () => {
  fresh();
  const field = put('<input id="t" type="text">');
  field.value = "half a w";
  field.fire("input");
  eq(await updated(), [0, 1], "asks");
  await clock.advance(5000);
  eq([here.reloads, asked], [0, 1], "still typing, asked once");
  field.value = "";
  await clock.advance(1000);
  eq(here.reloads, 1, "sent or cleared");
});

Deno.test("new version: a switch or a field that is gone is no text", async () => {
  fresh();
  const box = put('<input type="checkbox" value="on">');
  box.fire("input");
  eq(await updated(), [1, 0]);
  fresh();
  const field = put('<textarea></textarea>');
  field.value = "x";
  field.fire("input");
  field.remove();
  eq(await updated(), [1, 0]);
});

Deno.test("new version: waits for an open dialog", async () => {
  fresh();
  const dialog = put('<div class="pl-modal"></div>');
  eq(await updated(), [0, 1]);
  dialog.remove();
  await clock.advance(1000);
  eq(here.reloads, 1);
});

Deno.test("new version: waits for a running command", async () => {
  fresh();
  const { answer, arrive } = late();
  server.answer = () => answer;
  const running = api.mutate("x", "POST", "/api/v1/x", {});
  eq(await updated(), [0, 1]);
  arrive({});
  await running;
  await flush();
  await clock.advance(1000);
  eq(here.reloads, 1);
});

Deno.test("new version: the page that caused the restart reloads by itself", async () => {
  fresh();
  eq(await updated(true), [0, 0]);
  await clock.advance(5000);
  eq(here.reloads, 0);
});

Deno.test("new version: waits while a row is dragged", async () => {
  fresh();
  const list = put('<div><div class="row"><i class="grip"></i></div><div class="row"><i class="grip"></i></div></div>');
  sortable.attach(list, { itemSel: ".row", handleSel: ".grip", idOf: (el: El) => el.id, commit: () => Promise.resolve(true) });
  list.querySelector(".grip")!.fire("pointerdown", { clientY: 0 });
  eq(await updated(), [0, 1], "held by the finger");
  await clock.advance(5000);
  eq(here.reloads, 0);
  doc.fire("pointerup");
  await reloadsNow("let go");
});

Deno.test("new version: text in one field of a form stays unsent while another one is typed in and emptied", async () => {
  fresh();
  const form = put('<form><input id="a"><input id="b"></form>');
  const [a, b] = form.children;
  type(a, "old password");
  a.fire("change"); // leaving the field sends nothing: the form has a button
  type(b, "new");
  type(b, "");
  eq(await updated(), [0, 1], "the first field still holds text");
  a.value = ""; // sent: the page empties the form
  await reloadsNow("form sent");
});

Deno.test("new version: text typed on a page that is no longer shown is not lost", async () => {
  fresh();
  const page = put('<div><form><input></form></div>');
  type(page.querySelector("input")!, "Kitchen");
  page.hidden = true;
  eq(await updated(), [0, 1]);
});

Deno.test("new version: a saved field no longer counts, though it is not empty", async () => {
  fresh();
  let field = put('<input type="number">');
  field.value = "18"; // filled by the page from the server state
  eq(await updated(), [1, 0], "filled, not typed");
  fresh();
  type(field = put('<input type="number">'), "19");
  eq(await updated(), [0, 1], "typed, not confirmed yet");
  field.fire("change"); // outside a form the page saves on `change`
  await reloadsNow("saved");
});

Deno.test("new version: a field put back to what it held is not unsent", async () => {
  fresh();
  const field = put('<form><input value="Den"></form>').children[0];
  type(field, "Dens");
  eq(await updated(), [0, 1]);
  type(field, "Den");
  await reloadsNow("as before");
});

Deno.test("new version: a search term or a chosen file is no unsent text", async () => {
  fresh();
  type(put('<input type="search">'), "jazz");
  type(put('<input type="file">'), "C:\\fakepath\\list.txt");
  eq(await updated(), [1, 0]);
});

Deno.test("new version: waits for an upload that does not go through mutate, but not for a read", async () => {
  fresh();
  const { answer, arrive } = late();
  server.answer = () => answer;
  const reading = api.get("/api/v1/x");
  eq(await updated(), [1, 0], "a read loses nothing");
  fresh();
  const sending = api.post("/api/v1/playlists/import", new Blob(["x"]));
  eq(await updated(), [0, 1]);
  arrive({});
  await Promise.all([reading, sending]);
  await flush();
  await reloadsNow("arrived");
  server.answer = () => ({});
});

Deno.test("new version: waits for what another part still has to send, whatever page is shown", async () => {
  fresh();
  let left = 1;
  holdReload(() => left > 0);
  eq(await updated(), [0, 1]);
  open("/settings/prayer");
  await clock.advance(5000);
  eq(here.reloads, 0);
  left = 0;
  await reloadsNow("sent");
});

Deno.test("new version: a part can ask for the reload itself; it waits like any other", async () => {
  fresh();
  const dialog = put('<div class="pl-modal"></div>');
  reloadWhenFree();
  await clock.advance(5000);
  eq([here.reloads, asked], [0, 0], "no notice of an update");
  dialog.remove();
  await reloadsNow("free");
});
