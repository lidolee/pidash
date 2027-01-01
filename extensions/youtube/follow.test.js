// Tests for follow.js: `deno test extensions/youtube/`.
import "./video.js";
import "./follow.js";

const { step, announced, TITLE_WAIT_MS } = globalThis.PidashFollow;
const same = (got, want, msg = "") => {
  if (JSON.stringify(got) !== JSON.stringify(want)) throw new Error(`${msg} ${JSON.stringify(got)} instead of ${JSON.stringify(want)}`);
};
const relay = { tabId: 7, id: "aaaaaaaaaaa", title: "First", pending: null };
const watch = (id) => `https://www.youtube.com/watch?v=${id}`;

Deno.test("follow: nothing happens while the video stays", () => {
  for (const tab of [
    { url: watch("aaaaaaaaaaa"), title: "First - YouTube" },
    { url: watch("aaaaaaaaaaa") + "&t=42s", title: "(2) First - YouTube" },
    // A page without a video: the player may go on in the corner.
    { url: "https://www.youtube.com/results?search_query=x", title: "x - YouTube" },
    { url: "https://music.youtube.com/library", title: "YouTube Music" },
  ]) {
    const r = step(relay, tab, 1000);
    same(r.action, { type: "none" }, tab.url);
    same(r.relay, relay, tab.url);
  }
});

Deno.test("follow: a new video is announced once its title is there", () => {
  // YouTube changes the address first; the title is still the old one.
  let r = step(relay, { url: watch("bbbbbbbbbbb"), title: "First - YouTube" }, 1000);
  same(r.action, { type: "wait", ms: TITLE_WAIT_MS });
  same(r.relay.pending, { id: "bbbbbbbbbbb", since: 1000 });
  same(r.relay.id, "aaaaaaaaaaa");
  // In between the tab may show only the site's name.
  r = step(r.relay, { url: watch("bbbbbbbbbbb"), title: "YouTube" }, 1400);
  same(r.action, { type: "wait", ms: TITLE_WAIT_MS - 400 });
  r = step(r.relay, { url: watch("bbbbbbbbbbb"), title: "(1) Second - YouTube" }, 1500);
  same(r.action, { type: "announce", id: "bbbbbbbbbbb", title: "Second" });
  // Only when PiDash took it is it the relay's video.
  same(r.relay.id, "aaaaaaaaaaa");
  const done = announced(r.relay, "bbbbbbbbbbb", "Second");
  same(done, { tabId: 7, id: "bbbbbbbbbbb", title: "Second", pending: null });
  same(step(done, { url: watch("bbbbbbbbbbb"), title: "Second - YouTube" }, 1600).action, { type: "none" });
});

Deno.test("follow: address and title in one go", () => {
  const r = step(relay, { url: "https://music.youtube.com/watch?v=ccccccccccc&list=RD", title: "Third - YouTube Music" }, 5);
  same(r.action, { type: "announce", id: "ccccccccccc", title: "Third" });
});

Deno.test("follow: a title that does not change is not waited for forever", () => {
  // Two videos with the same name, or a title that never arrives.
  let r = step(relay, { url: watch("bbbbbbbbbbb"), title: "First - YouTube" }, 1000);
  r = step(r.relay, { url: watch("bbbbbbbbbbb"), title: "First - YouTube" }, 1000 + TITLE_WAIT_MS - 1);
  same(r.action, { type: "wait", ms: 1 });
  r = step(r.relay, { url: watch("bbbbbbbbbbb"), title: "First - YouTube" }, 1000 + TITLE_WAIT_MS);
  same(r.action, { type: "announce", id: "bbbbbbbbbbb", title: "First" });
  r = step(relay, { url: watch("bbbbbbbbbbb") }, 1000);
  r = step(r.relay, { url: watch("bbbbbbbbbbb") }, 1000 + TITLE_WAIT_MS);
  same(r.action, { type: "announce", id: "bbbbbbbbbbb", title: "" });
});

Deno.test("follow: PiDash did not take the new video, so it is tried again", () => {
  let r = step(relay, { url: watch("bbbbbbbbbbb"), title: "Second - YouTube" }, 1000);
  same(r.action.type, "announce");
  // Not confirmed: the next look announces it again.
  r = step(r.relay, { url: watch("bbbbbbbbbbb"), title: "Second - YouTube" }, 4050);
  same(r.action, { type: "announce", id: "bbbbbbbbbbb", title: "Second" });
});

Deno.test("follow: skipping on and going back", () => {
  let r = step(relay, { url: watch("bbbbbbbbbbb"), title: "First - YouTube" }, 1000);
  // Skipped before the second one was announced: the wait starts again for the third.
  r = step(r.relay, { url: watch("ccccccccccc"), title: "First - YouTube" }, 2000);
  same(r.relay.pending, { id: "ccccccccccc", since: 2000 });
  same(r.action, { type: "wait", ms: TITLE_WAIT_MS });
  // Back to the video that plays on the speakers anyway.
  r = step(r.relay, { url: watch("aaaaaaaaaaa"), title: "First - YouTube" }, 2500);
  same(r.action, { type: "none" });
  same(r.relay, relay);
});

Deno.test("follow: the relay ends when the tab leaves YouTube", () => {
  for (const tab of [{ url: "https://example.com/", title: "Example" }, { title: "Example" }, { url: "" }, {}]) {
    same(step(relay, tab, 1000).action, { type: "stop" }, JSON.stringify(tab));
  }
});
