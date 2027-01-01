// Wall display: what is playing, Live TV and Mecca, the live push, and the reload after an update.
import { catalogue } from "./texts.ts";
import { eq, FakeElement } from "./fakes.ts";
import { calls, clock, dom, FakeSse, mecca, media, open, push, pushJs, sse, told, wallTest } from "./wall.ts";

wallTest("loadMedia: polls do not overlap; it goes on after the timeout", async () => {
  calls.length = 0;
  const id = clock.setInterval(media.loadMedia, 2000);
  await clock.advance(6000); // three polls, the first request hangs
  eq(open("/api/v1/audio/nowplaying").length, 1, "only one open request");
  await clock.advance(6000); // timeout 8 s -> aborted, the next poll starts over
  eq(open("/api/v1/audio/nowplaying").map((c) => c.aborted), [true, false], "new attempt");
  await open("/api/v1/audio/nowplaying")[1].reply({ title: "Song", source: "local" });
  await open("/api/v1/volume")[1].reply({ percent: 40, muted: false });
  eq([dom.get("np-title").textContent, dom.get("vol-val").textContent], ["Local ambient", "40%"], "display");
  clock.clear(id);
});

wallTest("loadMedia: a late old answer does not overwrite Live TV", async () => {
  calls.length = 0;
  told.ltv.length = 0;
  media.loadMedia(); // poll 1 (old state) hangs …
  await clock.advance(2000);
  media.loadMedia(); // … and poll 2 joins it
  await clock.advance(0);
  const np = open("/api/v1/audio/nowplaying");
  const vol = open("/api/v1/volume");
  // Answer the newer ones first, then the older ones (if there are any).
  for (let i = np.length - 1; i >= 0; i--) {
    await np[i].reply(i === np.length - 1 ? { livetv: { hls_url: "/tv" }, source: "livetv:1" } : { title: "old" });
    await vol[i].reply({ percent: 40 });
  }
  eq(told.ltv, ["show /tv"], "the old answer hides nothing");
});

wallTest("loadMedia: Live TV shows 'Live TV' on top, station and program beside it, YouTube without the video title", async () => {
  for (const [livetv, paused, label, name] of [
    [{ hls_url: "/tv", station: true, title: "Das Erste · Tagesschau" }, false, "Live TV", "Das Erste · Tagesschau"],
    [{ hls_url: "/tv", station: true, title: "One TV" }, true, "Paused · Live TV", "One TV"],
    [{ hls_url: "/tv", station: false, title: "🔴 LIVE 24/7 clickbait" }, false, "Live TV", "YouTube"],
  ] as const) {
    calls.length = 0;
    media.loadMedia();
    await clock.advance(0);
    await open("/api/v1/audio/nowplaying")[0].reply({ livetv, paused, source: "livetv:x" });
    await open("/api/v1/volume")[0].reply({ percent: 40 });
    eq([dom.get("np-title").textContent, dom.get("np-src-name").textContent], [label, name], name);
  }
});

wallTest("loadMedia: music and radio show the source on top and what is playing beside it", async () => {
  for (const [np, label, name] of [
    [{ title: "Song", source: "favorites" }, "Favorites", "Song"],
    [{ title: "Song", source: "favorites", paused: true }, "Paused · Favorites", "Song"],
    [{ title: "Song", source: "local", friday_playlist: true }, "Friday Nasheed", "Song"],
    [{ title: "Favorites", source: "favorites" }, "Music", "Favorites"],
    [{ title: "Local ambient" }, "Music", "Local ambient"],
    [{ title: "X", source: "radio:1", stream_title: "Band - Track" }, "Radio", "Radio · Band - Track"],
    [{ title: "X", source: "radio:1" }, "Radio", "Radio"],
    [{ source: "local", paused: true }, "Music", "Nothing playing"],
  ] as const) {
    calls.length = 0;
    media.loadMedia();
    await clock.advance(0);
    await open("/api/v1/audio/nowplaying")[0].reply(np);
    await open("/api/v1/volume")[0].reply({ percent: 40 });
    eq([dom.get("np-title").textContent, dom.get("np-src-name").textContent], [label, name], label);
  }
});

wallTest("names of playlists and stations: \"Music\" until they are known, then the name, also after a dropout", async () => {
  const label = () => (push({ title: "Song", source: "quiet" }), dom.get("np-title").textContent);
  eq(label(), "Music");
  for (const [reply, want] of [[true, "Calm"], [false, "Calm"]] as const) {
    calls.length = 0;
    media.loadSrcNames();
    await clock.advance(0);
    for (const [url, list] of [["/api/v1/playlists", [{ id: "quiet", name: "Calm" }]], ["/api/v1/radio", [{ id: "radio:bern", name: "Bern FM" }]]] as const) {
      if (reply) await open(url)[0].reply(list);
      else await open(url)[0].fail();
    }
    eq(dom.get("np-title").textContent, "Calm", "without a new state");
    eq(label(), want);
  }
  push({ title: "X", source: "radio:bern", stream_title: "Band - Track" });
  eq(dom.get("np-src-name").textContent, "Bern FM \u00b7 Band - Track");
});

wallTest("the sound of a browser tab: YouTube on top, the title next to the equalizer", () => {
  push({ title: "A song", source: "tab:aqz-KE-bpKQ" });
  eq([dom.get("np-title").textContent, dom.get("np-src-name").textContent], ["YouTube", "A song"]);
});

wallTest("language: another one is loaded once and rewrites the texts of the page, without a reload", async () => {
  const lines = [new FakeElement()], named = new FakeElement() as FakeElement & { title?: string };
  const said: Record<string, string> = {};
  const region = Object.assign(new FakeElement(), { setAttribute: (name: string, v: string) => void (said[name] = v) });
  lines[0].dataset.t = "wall.fajr";
  named.dataset.tTitle = "wall.volume";
  region.dataset.tLabel = "wall.audio";
  // deno-lint-ignore no-explicit-any
  const doc = dom.doc as any, scripts: any[] = [], all = doc.querySelectorAll;
  doc.documentElement.lang = "en";
  doc.head = { appendChild: (s: unknown) => scripts.push(s) };
  doc.querySelectorAll = (sel: string) => sel === "[data-t]" ? lines : sel === "[data-t-title]" ? [named] : sel === "[data-t-label]" ? [region] : all(sel);
  const before = told.backs, create = doc.createElement;
  doc.createElement = () => Object.assign(new FakeElement(), { remove() {} });
  const use = (lang: string) => {
    push({ title: "Song", source: "favorites", paused: true, lang });
    push({ title: "Song", source: "favorites", paused: true, lang }); // the next state does not load it again
    return scripts.length;
  };
  eq(use("en"), 0, "already shown");
  eq([use("de"), scripts[0].src.endsWith("/web/settings/js/i18n/de.js")], [1, true]);
  scripts[0].onerror();
  eq(use("de"), 2, "tries again after an error");
  for (const [lang, morning, volume, paused] of [["de", "Morgen", "Lautstärke", "Pausiert · Favoriten"], ["en", "Morning", "Volume", "Paused · Favorites"]]) {
    use(lang);
    Object.assign(globalThis, { pidashText: catalogue(lang) });
    scripts.at(-1).onload();
    eq([said["aria-label"], told.labels.splice(0)], [catalogue(lang).wall.audio, [catalogue(lang).liveTv, catalogue(lang).wall.mecca]], lang + ": names for a screen reader");
    eq([lines[0].textContent, named.title, dom.get("np-title").textContent, doc.documentElement.lang], [morning, volume, paused, lang]);
  }
  eq([scripts.length, told.backs - before], [3, 2], "everything else is fetched again in the new language");
  await clock.advance(0);
  Object.assign(doc, { querySelectorAll: all, createElement: create });
});

wallTest("loadMedia: without prayer times nothing is called 'Friday Nasheed'", async () => {
  dom.doc.documentElement.dataset.off = "weather prayer";
  calls.length = 0;
  media.loadMedia();
  await clock.advance(0);
  await open("/api/v1/audio/nowplaying")[0].reply({ title: "Song", source: "favorites", friday_playlist: true });
  await open("/api/v1/volume")[0].reply({ percent: 40 });
  delete dom.doc.documentElement.dataset.off;
  eq(dom.get("np-title").textContent, "Favorites");
});

wallTest("loadMedia: a request from before switching does not bring the old video back", async () => {
  calls.length = 0;
  told.ltv.length = 0;
  media.loadMedia(); // sent before the click, not answered yet
  await clock.advance(0);
  const next = { source: "livetv:tv-a", livetv: { id: "tv-a", hls_url: "/new", station: true, title: "Das Erste" } };
  push(next);
  await open("/api/v1/audio/nowplaying")[0].reply({ source: "livetv:yt", livetv: { id: "yt", hls_url: "/old", station: false, title: "x" } });
  eq([told.ltv, dom.get("np-src-name").textContent], [["show /new"], "Das Erste"], "only the new station");
  eq(open("/api/v1/audio/nowplaying").length, 1, "the push carries the full state: no further request");
  eq(dom.get("app").classes.has("tv"), true, "wide picture");
  push({ source: "local", title: "Song", paused: true });
  eq([told.ltv, dom.get("app").classes.has("tv")], [["show /new", "hide"], false], "stop");
  await open("/api/v1/volume")[0].reply({ percent: 40 });
});

wallTest("push: title, adhan, radio song and volume without a single request", () => {
  calls.length = 0;
  const shown = () => [dom.get("np-title").textContent, dom.get("np-src-name").textContent];
  push({ title: "X", source: "radio:1", stream_title: "Band - Track" });
  eq(shown(), ["Radio", "Radio · Band - Track"], "song");
  push({ title: "X", source: "radio:1", event: "Fajr" });
  eq(shown(), ["Adhan", "Al Fajr"], "adhan");
  push({ title: "X", source: "radio:1", event: "Friday morning" });
  eq(shown(), ["Barakat", "Friday Barakat"], "Friday morning");
  push({ title: "X", source: "radio:1", event: "Freitag früh" });
  eq(shown(), ["Barakat", "Friday Barakat"], "the label of a server before 0.13");
  push({ title: "X", source: "radio:1", event: "Salawat" });
  eq(shown(), ["Salawat", "Salawat"], "Salawat");
  push({ title: "X", source: "radio:1", event: "Fajr", event_test: true });
  eq(shown(), ["Test", "Adhan"], "played as a test");
  sse().send("message", { bt_ok: true, bt_percent: 35, bt_muted: false });
  eq(dom.get("vol-val").textContent, "35%", "volume");
  sse().send("message", { bt_ok: true, bt_percent: 35, bt_muted: true });
  eq(dom.get("vol-val").textContent, "Muted", "muted");
  sse().send("message", { bt_ok: false, bt_percent: 35, bt_muted: true });
  eq(dom.get("vol-val").textContent, "–", "snapserver gone");
  eq(calls.length, 0, "requests");
});

wallTest("Live TV: pause only stops an ordinary video; without a picture the equalizer rests", () => {
  const seen = () => [told.paused, dom.get("np").classes.has("idle")];
  const tv = (livetv: Record<string, unknown>, paused: boolean) =>
    push({ source: "livetv:x", paused, livetv: { id: "x", station: false, title: "x", ...livetv } });
  tv({ hls_url: "/tv", is_live: false }, true);
  eq(seen(), [true, true], "video paused");
  tv({ hls_url: "/tv", is_live: false }, false);
  eq(seen(), [false, false], "resumed");
  tv({ hls_url: "/tv", is_live: true }, true);
  eq(seen(), [false, true], "live keeps running");
  tv({ hls_url: null, state: "starting" }, false);
  eq(seen()[1], true, "still starting");
  tv({ hls_url: null, state: "error", retry_in_ms: null }, false);
  eq(seen()[1], true, "given up");
  push({ title: "Song", source: "local" });
});

wallTest("Live TV: the player gets the delay of the sound and how far the start is", () => {
  const tv = (livetv: Record<string, unknown>) => push({ source: "livetv:x", livetv: { id: "x", ...livetv } });
  tv({ hls_url: null, state: "starting", step: "resolving", cached: true });
  eq([told.delay, told.load], [null, { phase: "resolving", cached: true }]);
  tv({ hls_url: null, state: "starting", step: "spawning" });
  eq(told.load, { phase: "spawning", cached: false });
  tv({ hls_url: "/tv", sync: { delay_ms: 3530 } });
  eq([told.delay, told.load], [3530, { phase: "buffering", cached: false }]);
  push({ title: "Song", source: "local" });
});

wallTest("Live TV gives way to the call to prayer, also without a picture from Mecca, and comes back", () => {
  const tv = { source: "livetv:a", livetv: { id: "a", hls_url: "/tv", station: true, title: "Station" } };
  const wide = () => [dom.get("prayers").classes.has("ltv"), dom.get("app").classes.has("tv")];
  for (const [name, more] of [["Mecca off", {}], ["Mecca still loading", { mecca: { hls_url: "/mecca", show: true } }]] as const) {
    push(tv);
    eq(wide(), [true, true], name);
    mecca.load = { phase: "buffering" };
    told.ltv.length = 0;
    push({ ...tv, ...more, event: "Fajr" });
    eq([told.ltv.filter((l) => l !== "show /mecca"), wide()], [["hide"], [false, false]], name + ": prayer times");
    eq([dom.get("np-title").textContent, dom.get("np-src-name").textContent], ["Adhan", "Al Fajr"], name);
    push(tv);
    eq([told.ltv.filter((l) => l.endsWith("/tv")), wide()], [["show /tv"], [true, true]], name + ": afterwards");
  }
  push({ title: "Song", source: "local" });
});

wallTest("Mecca: preloads invisibly, appears only with a running picture, then Live TV comes back", async () => {
  const tv = { source: "livetv:a", livetv: { id: "a", hls_url: "/tv", station: true, title: "Station" } };
  const pic = (show: boolean) => ({ mecca: { hls_url: "/mecca", show } });
  const seen = () => [dom.get("prayers").classes.has("ltv"), dom.get("app").classes.has("tv")];
  push({ title: "Song", source: "local" });
  told.ltv.length = 0;
  push(tv);
  push({ ...tv, ...pic(false) });
  mecca.load = { phase: "playing" };
  eq(told.ltv, ["show /tv", "show /mecca", "show /tv"], "Live TV stays, Mecca loads next to it");
  told.ltv.length = 0;
  push({ ...tv, ...pic(true), event: "Fajr" });
  eq([told.ltv, seen()], [["show /mecca", "hide"], [true, true]], "adhan: Mecca instead of Live TV");
  eq([dom.get("np-title").textContent, dom.get("np-src-name").textContent], ["Adhan", "Al Fajr"], "header as usual");
  told.ltv.length = 0;
  push({ ...tv, ...pic(true) }); // silence before the salawat
  eq(told.ltv, ["show /mecca"], "Live TV does not flash up");
  push({ ...tv, ...pic(false) });
  eq([told.ltv.at(-1), seen()], ["show /tv", [true, true]], "Live TV is back");
  push(tv);
  eq(mecca.video, null, "Mecca ended");

  // No running picture: prayer times as without this feature, until it does run.
  mecca.load = { phase: "buffering" };
  push({ source: "local", event: "Fajr", ...pic(true) });
  eq(seen(), [false, false], "no picture yet");
  mecca.load = { phase: "playing" };
  await clock.advance(600);
  eq(seen(), [true, true], "picture there");
  mecca.load = { phase: "buffering" }; // the player rebuilds after a stall
  await clock.advance(600);
  eq(seen(), [false, false], "picture gone");
  push({ title: "Song", source: "local" });
  eq([mecca.video, seen()], [null, [false, false]], "over");
});

wallTest("push: a late volume from before the push is discarded", async () => {
  calls.length = 0;
  media.loadMedia();
  await clock.advance(0);
  sse().send("message", { bt_ok: true, bt_percent: 50, bt_muted: false });
  await open("/api/v1/volume")[0].reply({ percent: 20, muted: false });
  eq(dom.get("vol-val").textContent, "50%");
  await open("/api/v1/audio/nowplaying")[0].fail();
});

wallTest("push: silence, errors and stragglers: always exactly one live connection", async () => {
  const tick = clock.setInterval(pushJs.watchPush, 2000);
  const n = FakeSse.all.length, b = told.backs;
  push({ title: "Song", source: "local" });
  for (let i = 0; i < 20; i++) { // 5 min of quiet: the ping keeps it alive
    await clock.advance(15_000);
    sse().send("ping", 1);
  }
  eq([FakeSse.all.length - n, pushJs.pushAlive()], [0, true], "quiet but alive");
  await clock.advance(44_000); // the network is gone silently, the browser does not notice
  eq([FakeSse.all.length - n, FakeSse.all.at(-2)!.closed, pushJs.pushAlive()], [1, true, false], "reconnected");
  const old = FakeSse.all.at(-2)!;
  push({ title: "New", source: "radio:1" });
  eq([pushJs.pushAlive(), told.backs - b], [true, 1], "back, catches up once");
  old.send("nowplaying", { title: "Old", source: "local" });
  eq(dom.get("np-title").textContent, "Radio", "straggler of the old connection");
  sse().onerror(); // the server restarts
  eq(pushJs.pushAlive(), false, "error: polls again right away");
  await clock.advance(3600_000); // no server for 1 h
  const made = FakeSse.all.length - n;
  if (made < 250) throw new Error("only " + made + " attempts");
  eq(FakeSse.all.filter((e) => !e.closed).length, 1, "never more than one open");
  push({ title: "Song", source: "local" });
  eq([pushJs.pushAlive(), told.backs - b], [true, 2], "recovered");
  clock.clear(tick);
});

wallTest("music: without a playing file the wall display shows no title as playing", () => {
  push({ source: "", title: "Local ambient", paused: false });
  eq([dom.get("np-src-name").textContent, dom.get("np").classes.has("idle")], ["Nothing playing", true]);
  push({ source: "local", title: "Local ambient", paused: false });
  eq([dom.get("np-src-name").textContent, dom.get("np").classes.has("idle")], ["Local ambient", false]);
});

wallTest("loadMedia: a 503 for the volume does not hold up the title", async () => {
  calls.length = 0;
  media.loadMedia();
  await clock.advance(0);
  await open("/api/v1/audio/nowplaying")[0].reply({ title: "New", source: "local" });
  await open("/api/v1/volume")[0].reply({ error: { message: "snapserver" } }, 503);
  eq([dom.get("np-title").textContent, dom.get("vol-val").textContent], ["Local ambient", "–"], "display");
});

wallTest("update: a new file revision reloads the page, but not during the adhan", async () => {
  let reloads = 0;
  (globalThis as unknown as { location: { reload: () => void } }).location.reload = () => reloads++;
  const answer = async (np: Record<string, unknown>) => {
    calls.length = 0;
    media.loadMedia();
    await clock.advance(0);
    await open("/api/v1/audio/nowplaying")[0].reply({ title: "Song", source: "local", ...np });
    await open("/api/v1/volume")[0].reply({ percent: 40 });
    return reloads;
  };
  eq(await answer({}), 0, "server without ui_rev");
  eq(await answer({ ui_rev: "a" }), 0, "first revision");
  eq(await answer({ ui_rev: "a" }), 0, "unchanged");
  const html = (globalThis as unknown as { document: { documentElement: { classList: { add(c: string): void; remove(c: string): void } } } })
    .document.documentElement.classList;
  html.add("kiosk");
  eq(await answer({ ui_rev: "b" }), 0, "a new revision must settle first");
  await clock.advance(31_000);
  eq(await answer({ ui_rev: "b", event: "Dhuhr" }), 0, "adhan playing");
  eq(await answer({ ui_rev: "b" }), 1, "reloads afterwards");
  // Not a kiosk, audio in the browser, already tapped: a reload would take the audio away.
  html.remove("kiosk");
  const snap = dom.get("snapaudio") as unknown as { src: string };
  const src = snap.src;
  snap.src = "http://pi:1780/";
  const nav = navigator as unknown as { userActivation?: { hasBeenActive: boolean } };
  const tapped = (v: boolean) =>
    Object.defineProperty(nav, "userActivation", { value: { hasBeenActive: v }, configurable: true });
  tapped(true);
  eq(await answer({ ui_rev: "b" }), 1, "audio unlocked: does not reload");
  tapped(false);
  eq(await answer({ ui_rev: "b" }), 2, "never tapped: reloads");
  snap.src = src;
  await answer({ ui_rev: "a" });
});
