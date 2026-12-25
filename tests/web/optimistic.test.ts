// A choice is shown at once and sent afterwards: what a failed command and a late answer leave behind.
import { $, change, clock, doc, Fail, JS, late, open, sent, server, texts } from "./app.ts";
import { eq, flush, settle } from "./fakes.ts";

const { showThenSend } = await import(JS + "optimistic.js");
const { state } = await import(JS + "state.js");
const { onClick } = await import(JS + "clicks.js");
const { connectLists } = await import(JS + "lists.js");
const { initAudioClicks } = await import(JS + "audio-clicks.js");
const { handlePlayerClick } = await import(JS + "player-clicks.js");
const { initPlayer, applyNowPlaying } = await import(JS + "player.js");
const { loadRadio, renderRadio } = await import(JS + "radio.js");
onClick(handlePlayerClick);
initAudioClicks();
const gone = new Fail(503, "gone");

Deno.test("optimistic: a failure takes back only what the command changed", async () => {
  const seen: unknown[] = [], a: Record<string, unknown> = { x: 1, y: 1 }, b: Record<string, unknown> = { z: 1 };
  let end = (_ok: boolean) => {};
  const paint = () => seen.push([a.x, a.y, b.z]);
  const done = showThenSend([[a, { x: 2, y: 2 }], [b, { z: 2 }]], { paint, send: () => new Promise((r) => end = r) });
  eq(seen, [[2, 2, 2]], "shown at once");
  a.y = 3; // chosen or reported meanwhile
  end(false);
  eq([await done, seen[1]], [false, [1, 3, 1]]);
});

Deno.test("optimistic: of several commands for one field, only what the server accepted counts", async () => {
  // Per case: the values chosen one after the other, the answers [command, worked], and what is shown at the end.
  const cases: [number[], [number, boolean][], number | undefined][] = [
    [[1, 2], [[0, false], [1, false]], 0],
    [[1, 2], [[1, false], [0, false]], 0],
    [[1, 0, 1], [[0, false], [1, false], [2, false]], 0],
    [[1, 2], [[0, true], [1, false]], 1],
    [[1, 2], [[0, false], [1, true]], 2],
    [[1, 1], [[1, true], [0, false]], 1],
  ];
  for (const start of [0, undefined]) {
    for (const [values, answers, end] of cases) {
      const target: Record<string, unknown> = start === undefined ? {} : { x: start }, arrive: ((ok: boolean) => void)[] = [];
      for (const x of values) showThenSend([[target, { x }]], { paint() {}, send: () => new Promise((r) => arrive.push(r)) });
      for (const [i, ok] of answers) arrive[i](ok), await flush();
      eq(target, end === 0 && start === undefined ? {} : { x: end }, JSON.stringify([start, values, answers]));
    }
  }
});

Deno.test("displays: a command that failed leaves the one after it in place", async () => {
  open("/devices");
  const { initDisplays, loadDisplays } = await import(JS + "displays.js");
  initDisplays();
  const status = { power: true, brightness: 50, backlight: 50, volume: 20, source: "hdmi1", mute: false, energy_saving: "off", network_standby: true };
  server.answer = () => [{ id: "d", name: "Left", status }];
  await loadDisplays();
  const at = (a: string) => '[data-disp-action="' + a + '"]', slow = late();
  server.answer = (_u, _m, body) => (body as { action: string }).action === "brightness" ? slow.answer : {};
  change(at("brightness"), "80");
  change(at("mute"), true);
  await flush();
  slow.arrive(gone);
  await flush();
  eq([$(at("brightness")).getAttribute("value"), $(at("mute")).hasAttribute("checked")], ["50", true]);
});

Deno.test("radio: a star that could not be saved goes back", async () => {
  open("/listen");
  connectLists({ paint: renderRadio });
  server.answer = () => [{ id: "radio:a", name: "Station" }];
  await loadRadio();
  const star = () => $("[data-radio-fav]");
  server.answer = () => gone;
  star().click();
  eq(star().getAttribute("aria-pressed"), "true", "at once");
  await flush();
  eq(star().getAttribute("aria-pressed"), "false");
});

Deno.test("radio: a star tapped twice while the device is away ends as it was", async () => {
  const star = () => $("[data-radio-fav]"), first = late(), second = late(), answers = [first, second];
  server.answer = () => answers.shift()!.answer;
  star().click();
  star().click();
  first.arrive(gone);
  await flush();
  second.arrive(gone);
  await flush();
  eq(star().getAttribute("aria-pressed"), "false");
});

Deno.test("appearance: a color that was not saved goes back in the whole app", async () => {
  open("/settings/appearance");
  const { init: initAppearance, loadAppearance } = await import(JS + "appearance.js");
  const root = doc.documentElement;
  initAppearance();
  server.answer = () => ({ accent: "#0b63ce", app: "system", screens: "system", rleud: true });
  await loadAppearance();
  const chosen = () => texts(".color.on");
  eq([chosen(), root.style["--pick"]], [["Blue"], "#0b63ce"]);
  server.answer = () => gone;
  change('.color[data-color="#c62839"] input', "#c62839");
  eq([chosen(), root.style["--pick"]], [["Red"], "#c62839"], "at once");
  await settle();
  eq([chosen(), root.style["--pick"], !!doc.querySelector("#appearance-fonts .load-err")], [["Blue"], "#0b63ce", false], "even if the device does not answer at all");
});

Deno.test("appearance: each choice sends the field the device knows", async () => {
  server.answer = () => ({ accent: "", app: "system", screens: "system", rleud: true });
  sent.length = 0;
  for (const [where, font] of [["app", "rubik"], ["screens", "almarai"]]) change(`input[name="font-${where}"][value="${font}"]`, font);
  change('.color[data-color="#c62839"] input', "#c62839");
  await settle();
  eq(sent, [{ app: "rubik" }, { screens: "almarai" }, { accent: "#c62839" }].map((body) => ["POST", "/api/v1/appearance?actor=manual", body]));
});

Deno.test("language: a choice that was not saved goes back", async () => {
  const { init: initLanguage, loadLanguage } = await import(JS + "language.js");
  initLanguage();
  server.answer = () => ({ language: "", screen_language: "de" });
  await loadLanguage();
  const shown = () => $("#screen_language").querySelectorAll("option").filter((o) => o.hasAttribute("selected")).map((o) => o.value || o.getAttribute("value"));
  const before = $("#screen_language");
  sent.length = 0;
  server.answer = (_u, m) => m === "GET" ? { language: "", screen_language: "de" } : gone;
  change("#screen_language", "en");
  await settle();
  eq([sent.map((s) => s[2]), shown()], [[{ screen_language: "en" }], ["de"]]);
  eq($("#screen_language") === before, false, "drawn anew: the browser keeps the choice in the old field");
});

Deno.test("player: Pause and Repeat that failed go back; Stop also ends a call to prayer", async () => {
  open("/home");
  initPlayer();
  applyNowPlaying({ source: "p", title: "Song", paused: false });
  state.amb = { source: "p", loop: false };
  server.answer = () => gone;
  const name = () => $("#np-play").getAttribute("aria-label");
  $("#np-play").click();
  eq(name(), "Play", "at once");
  await flush();
  eq(name(), "Pause", "the music still plays");
  $("#np-loop").click();
  eq($("#np-loop").getAttribute("aria-pressed"), "true", "at once");
  await flush();
  eq($("#np-loop").getAttribute("aria-pressed"), "false");
  sent.length = 0;
  $("#np-stop").click();
  await flush();
  eq(sent, [["POST", "/api/v1/audio/transport?actor=manual", { action: "stop" }], ["POST", "/api/stop", undefined]]);
});

Deno.test("calls: a test that could not be stopped keeps its Stop button", async () => {
  open("/settings/prayers");
  const { init: initPrayers } = await import(JS + "prayers.js");
  initPrayers();
  const button = () => $("[data-test=fajr]");
  server.answer = () => ({});
  button().click();
  await flush();
  applyNowPlaying({ event: "fajr", event_test: true });
  server.answer = () => gone;
  button().click();
  await flush();
  eq([button().dataset.run, button().getAttribute("aria-label")], ["1", "Stop Al Fajr"]);
});

Deno.test("lamps: saturation stays where it was set until the hub reports it", async () => {
  open("/devices");
  const { initLamps, loadLamps, showLamps } = await import(JS + "lamps.js");
  initLamps();
  const lamp = { id: "1", name: "Reading <lamp>", kind: "light", online: true, on: true, can_color: true, can_level: true, hue: 200, sat: 1, level: 40, mode: "color" };
  let hub = lamp;
  server.answer = (_u, m) => m === "GET" ? [hub] : {};
  await loadLamps();
  showLamps("light");
  const shown = () => $("[data-dev-sat]").getAttribute("value");
  change("[data-dev-sat]", "0.2");
  await flush();
  await loadLamps();
  eq(shown(), "0.2", "the hub still says 1");
  hub = { ...lamp, sat: 0.204 };
  await loadLamps(); // confirmed, rounded by the hub
  hub = { ...lamp, sat: 0.5 };
  await loadLamps();
  eq(shown(), "0.5", "from now on the hub counts again");
  change("[data-dev-sat]", "0.51");
  await flush();
  await loadLamps();
  eq(shown(), "0.51", "one step of the slider is a change too");
  hub = { ...lamp, sat: 0.51 };
  await loadLamps();
});

Deno.test("lamps: two moves of a slider that both fail end on the value from before, also after a poll", async () => {
  const { loadLamps } = await import(JS + "lamps.js");
  const level = () => $("[data-dev-level]").getAttribute("value"), first = late(), second = late(), answers = [first, second];
  const list = server.answer("", "GET", undefined);
  server.answer = (_u, m) => m === "GET" ? structuredClone(list) : answers.shift()!.answer;
  change("[data-dev-level]", "70");
  change("[data-dev-level]", "90");
  await loadLamps();
  eq(level(), "90");
  first.arrive(gone);
  await flush();
  eq(level(), "90", "the second may still work");
  second.arrive(gone);
  await flush();
  eq(level(), "40");
  await loadLamps();
  eq(level(), "40");
});

Deno.test("lamps: a slider names its lamp and says its value with the unit", () => {
  const level = $("[data-dev-level]");
  eq([level.getAttribute("aria-label"), level.getAttribute("aria-valuetext")], ["Brightness, Reading <lamp>", "40%"]);
  level.value = "55";
  level.fire("input");
  eq(level.getAttribute("aria-valuetext"), "55%");
});

Deno.test("Sunrise TV: a guide that was closed again stays closed", async () => {
  open("/listen");
  doc.documentElement.dataset.has = "sunrise";
  const { initSunrise, onSunrise } = await import(JS + "sunrise.js"), { loadSunrise } = await import(JS + "sunrise-state.js");
  const guide = late();
  server.answer = (u) => u.includes("/programme") ? guide.answer : { open: 1, screens: 1, volume: 100, playing: { channel: "c", name: "Channel", title: "Show", start: 1, end: 2, time: 1 } };
  connectLists({ sunrise: onSunrise });
  initSunrise();
  await loadSunrise();
  $("#sunrise [data-sr-guide]").click();
  $("#sunrise [data-sr-guide]").click();
  guide.arrive([{ id: "e", title: "Show", start: 1, end: 2 }]);
  await clock.advance(100);
  eq(doc.querySelector("#sunrise [data-sr-event]"), null);
});
