// Tests for relay.js: `deno test extensions/youtube/`. PiDash is played by `answer`.
import "./pcm.js";
import "./relay.js";

const { createRelay, placeFor } = globalThis.PidashRelay;
const { createBacklog } = globalThis.PidashPcm;
const same = (got, want, msg = "") => {
  if (JSON.stringify(got) !== JSON.stringify(want)) throw new Error(`${msg} ${JSON.stringify(got)} instead of ${JSON.stringify(want)}`);
};
const settle = () => new Promise((done) => setTimeout(done, 5));
const block = (n, fill = 1) => new Uint8Array(n).fill(fill);

/** A relay against a PiDash that answers with `answer(path, init)`. */
function setup(answer, { minBytes = 8, maxWaiting = 64 } = {}) {
  const calls = [], ends = [];
  const backlog = createBacklog(maxWaiting);
  const relay = createRelay({
    fetch: (url, init) => {
      const path = url.replace("http://pidash.local", "");
      calls.push({ path, init, bytes: init.body instanceof Uint8Array ? init.body.length : null });
      return Promise.resolve().then(() => answer(path, init));
    },
    base: "http://pidash.local",
    headers: { Authorization: "Bearer good" },
    backlog,
    minBytes,
    onEnd: (reason) => ends.push(reason),
    timeout: () => undefined,
  });
  return { relay, backlog, calls, ends, paths: () => calls.map((c) => c.path) };
}
const ok = (session = 1) => (path) => path === "/api/v1/youtube/tab" ? Response.json({ session }) : new Response(null, { status: 204 });

Deno.test("relay: announces the video with the key and learns the session", async () => {
  const t = setup(ok(41));
  same(await t.relay.announce("abcdefghijk", "Song"), { ok: true, session: 41 });
  same(t.calls.length, 1);
  same(t.calls[0].path, "/api/v1/youtube/tab");
  same(t.calls[0].init.method, "POST");
  same(t.calls[0].init.headers, { Authorization: "Bearer good", "Content-Type": "application/json" });
  same(JSON.parse(t.calls[0].init.body), { id: "abcdefghijk", title: "Song" });
});

Deno.test("relay: says why PiDash does not take the video", async () => {
  const refuse = (response) => setup(response).relay.announce("abcdefghijk", "");
  same(await refuse(() => Response.json({ error: { code: "login_required", message: "Please sign in to PiDash." } }, { status: 401 })),
    { ok: false, status: 401, message: "Please sign in to PiDash." });
  same(await refuse(() => new Response("<html>not found</html>", { status: 404 })), { ok: false, status: 404, message: "" });
  same(await refuse(() => { throw new TypeError("Failed to fetch"); }), { ok: false, status: 0, message: "" });
  // An answer without a session number is no relay.
  same(await refuse(() => Response.json({})), { ok: false, status: 200, message: "" });

  // No sound goes out without a session.
  const t = setup(() => new Response(null, { status: 500 }));
  await t.relay.announce("abcdefghijk", "");
  t.backlog.push(block(16));
  t.relay.pump();
  await settle();
  same(t.paths(), ["/api/v1/youtube/tab"]);
});

Deno.test("relay: sends the sound that waits, as raw bytes, once enough is there", async () => {
  const t = setup(ok(5));
  await t.relay.announce("abcdefghijk", "Song");
  t.backlog.push(block(4));
  t.relay.pump(); // 4 bytes: not yet worth a request
  await settle();
  same(t.calls.length, 1);
  t.backlog.push(block(4));
  t.backlog.push(block(8));
  t.relay.pump();
  await settle();
  same(t.calls.length, 2);
  same(t.calls[1].path, "/api/v1/youtube/tab/audio?session=5");
  same(t.calls[1].init.headers, { Authorization: "Bearer good", "Content-Type": "application/octet-stream" });
  same(t.calls[1].bytes, 16);
  same(t.backlog.size, 0);
  same(t.ends, []);
});

Deno.test("relay: one request at a time, in order, and a slow network loses the oldest sound", async () => {
  let release = null;
  const t = setup((path) => path.endsWith("/tab") ? Response.json({ session: 1 })
    : new Promise((done) => { release = () => done(new Response(null, { status: 204 })); }));
  await t.relay.announce("abcdefghijk", "");
  t.backlog.push(block(8, 1));
  t.relay.pump();
  await settle();
  same(t.calls.length, 2);
  // The request hangs. Sound keeps arriving: nothing else is sent, and only 64 bytes may wait.
  for (let i = 2; i < 30; i++) {
    t.backlog.push(block(8, i));
    t.relay.pump();
  }
  await settle();
  same(t.calls.length, 2);
  same(t.backlog.size, 64);
  release();
  await settle();
  same(t.calls.length, 2); // the next sound that arrives sends the rest
  t.backlog.push(block(8, 30));
  t.relay.pump();
  await settle();
  same(t.calls.length, 3);
  same(t.calls[2].bytes, 64);
  same([t.calls[2].init.body[0], t.calls[2].init.body[63]], [23, 30]); // the newest 64 bytes, oldest first
  release();
  await settle();
  same(t.ends, []);
});

Deno.test("relay: a new video continues under the new session without a gap in the order", async () => {
  let session = 10, release = null;
  const t = setup((path) => {
    if (path.endsWith("/tab")) return Response.json({ session: ++session });
    return new Promise((done) => { release = () => done(new Response(null, { status: 204 })); });
  });
  await t.relay.announce("aaaaaaaaaaa", "First");
  t.backlog.push(block(8));
  t.relay.pump();
  await settle();
  // The tab moves on while sound for the old session is under way: the announcement waits for it.
  const next = t.relay.announce("bbbbbbbbbbb", "Second");
  t.backlog.push(block(8));
  t.relay.pump();
  await settle();
  same(t.paths(), ["/api/v1/youtube/tab", "/api/v1/youtube/tab/audio?session=11"]);
  release();
  same(await next, { ok: true, session: 12 });
  t.backlog.push(block(8));
  t.relay.pump();
  await settle();
  same(t.paths().slice(2), ["/api/v1/youtube/tab", "/api/v1/youtube/tab/audio?session=12"]);
  same(t.calls[3].bytes, 16);
  same(t.ends, []);
});

Deno.test("relay: 409 means PiDash moved on, and the relay lets go at once", async () => {
  const t = setup((path) => path.endsWith("/tab") ? Response.json({ session: 1 }) : new Response(null, { status: 409 }));
  await t.relay.announce("abcdefghijk", "");
  t.backlog.push(block(8));
  t.relay.pump();
  await settle();
  same(t.ends, ["replaced"]);
  same(t.relay.over, true);
  // Nothing more goes out, and PiDash is not told to stop what it plays now.
  t.backlog.push(block(8));
  t.relay.pump();
  await t.relay.stop(true);
  await settle();
  same(t.paths(), ["/api/v1/youtube/tab", "/api/v1/youtube/tab/audio?session=1"]);
  same(t.backlog.size, 0);
  same((await t.relay.announce("bbbbbbbbbbb", "")).ok, false);
});

Deno.test("relay: three failed requests in a row end it, fewer do not", async () => {
  let fail = true;
  const t = setup((path) => {
    if (path.endsWith("/tab")) return Response.json({ session: 1 });
    if (!fail) return new Response(null, { status: 204 });
    if (t.calls.length % 2) throw new TypeError("Failed to fetch");
    return new Response("busy", { status: 503 });
  });
  await t.relay.announce("abcdefghijk", "");
  const send = async () => { t.backlog.push(block(8)); t.relay.pump(); await settle(); };
  await send();
  await send();
  same(t.ends, []);
  fail = false;
  await send(); // one that works: the count starts again
  fail = true;
  await send();
  await send();
  same(t.ends, []);
  await send();
  same(t.ends, ["failed"]);
  await send();
  same(t.calls.length, 7);
  same(t.ends, ["failed"]);
});

Deno.test("relay: stop tells PiDash once and sends nothing after", async () => {
  const t = setup(ok(3));
  await t.relay.announce("abcdefghijk", "");
  t.backlog.push(block(8));
  await t.relay.stop(true);
  same(t.paths(), ["/api/v1/youtube/tab", "/api/v1/youtube/tab/stop"]);
  same(t.calls[1].init.body, "{}");
  same(t.calls[1].init.headers, { Authorization: "Bearer good", "Content-Type": "application/json" });
  t.backlog.push(block(8));
  t.relay.pump();
  await t.relay.stop(true);
  await settle();
  same(t.calls.length, 2);
  same(t.ends, []); // ended from this side: nobody needs to be told

  // Replaced by a relay in another tab: PiDash has the new session already.
  const quiet = setup(ok(4));
  await quiet.relay.announce("abcdefghijk", "");
  await quiet.relay.stop(false);
  same(quiet.calls.length, 1);
  // PiDash away: stopping still finishes.
  const away = setup((path) => { if (path.endsWith("/stop")) throw new TypeError("Failed to fetch"); return Response.json({ session: 1 }); });
  await away.relay.announce("abcdefghijk", "");
  await away.relay.stop(true);
  same(away.calls.length, 2);
});

Deno.test("relay: tells PiDash where the video is, under the session that counts", async () => {
  let session = 6;
  const t = setup((path) => path.endsWith("/tab") ? Response.json({ session: ++session }) : new Response(null, { status: 204 }));
  await t.relay.place(3, false); // no session yet: nothing to say
  same(t.calls.length, 0);
  await t.relay.announce("aaaaaaaaaaa", "");
  await t.relay.place(12.5, false);
  same(t.calls[1].path, "/api/v1/youtube/tab/position");
  same(t.calls[1].init.headers, { Authorization: "Bearer good", "Content-Type": "application/json" });
  same(JSON.parse(t.calls[1].init.body), { session: 7, pos: 12.5, paused: false });
  // Asked before the new video is announced, sent after: the number is the one valid then.
  const next = t.relay.announce("bbbbbbbbbbb", "");
  const placed = t.relay.place(0, true);
  await next;
  await placed;
  same(t.paths().slice(2), ["/api/v1/youtube/tab", "/api/v1/youtube/tab/position"]);
  same(JSON.parse(t.calls[3].init.body), { session: 8, pos: 0, paused: true });
  // What is no position is not sent.
  for (const pos of [NaN, -1, Infinity, undefined]) await t.relay.place(pos, false);
  same(t.calls.length, 4);
  same(t.ends, []);
});

Deno.test("relay: positions go in order with the sound and do not pile up", async () => {
  const waiting = [];
  const t = setup((path) => path.endsWith("/tab") ? Response.json({ session: 1 })
    : new Promise((done) => waiting.push(() => done(new Response(null, { status: 204 })))));
  await t.relay.announce("aaaaaaaaaaa", "");
  t.backlog.push(block(8));
  t.relay.pump();
  t.relay.place(1, false);
  t.relay.place(2, false); // the first has not left yet: this one is dropped, the next is due soon
  await settle();
  same(t.paths().slice(1), ["/api/v1/youtube/tab/audio?session=1"]);
  waiting.shift()();
  await settle();
  same(t.paths().slice(2), ["/api/v1/youtube/tab/position"]);
  same(JSON.parse(t.calls[2].init.body).pos, 1);
  // Sound waits behind the position in turn.
  t.backlog.push(block(8));
  t.relay.pump();
  await settle();
  same(t.calls.length, 3);
  waiting.shift()();
  await settle();
  same(t.calls[3].path, "/api/v1/youtube/tab/audio?session=1");
  waiting.shift()();
  await settle();
  t.relay.place(3, false);
  await settle();
  same(JSON.parse(t.calls[4].init.body).pos, 3);
  waiting.shift()();
});

Deno.test("relay: a position that fails is not counted, 409 ends the relay", async () => {
  let answer = () => new Response("bad position", { status: 400 });
  const t = setup((path) => {
    if (path.endsWith("/tab")) return Response.json({ session: 1 });
    if (path.endsWith("/position")) return answer();
    return new Response(null, { status: 503 });
  });
  await t.relay.announce("aaaaaaaaaaa", "");
  for (let i = 0; i < 5; i++) await t.relay.place(i, false);
  answer = () => { throw new TypeError("Failed to fetch"); };
  for (let i = 0; i < 5; i++) await t.relay.place(i, false);
  answer = () => new Response(null, { status: 500 });
  for (let i = 0; i < 5; i++) await t.relay.place(i, false);
  same(t.calls.length, 16);
  same(t.ends, []);
  // They neither add to the failed sound requests nor clear them: two of those, many positions,
  // and the third failed sound still ends it.
  const send = async () => { t.backlog.push(block(8)); t.relay.pump(); await settle(); };
  await send();
  await send();
  await t.relay.place(1, false);
  same(t.ends, []);
  await send();
  same(t.ends, ["failed"]);
  await t.relay.place(1, false);
  same(t.calls.length, 20);

  const gone = setup((path) => path.endsWith("/tab") ? Response.json({ session: 1 }) : new Response(null, { status: 409 }));
  await gone.relay.announce("aaaaaaaaaaa", "");
  await gone.relay.place(4, false);
  same(gone.ends, ["replaced"]);
  same(gone.relay.over, true);
  gone.backlog.push(block(8));
  gone.relay.pump();
  await gone.relay.place(5, false);
  await settle();
  same(gone.calls.length, 2);
});

Deno.test("relay: what is said about the position, also during an ad", () => {
  same(placeFor({ pos: 12.5, paused: false, ad: false }, null), { pos: 12.5, paused: false });
  same(placeFor({ pos: 0, paused: true, ad: false }, 40), { pos: 0, paused: true });
  // An ad: the screens wait where the video was, whatever the ad's own clock says.
  same(placeFor({ pos: 3, paused: false, ad: true }, 40), { pos: 40, paused: true });
  same(placeFor({ pos: 3, paused: false, ad: true }, 0), { pos: 0, paused: true });
  // An ad before the video was ever seen, or nothing readable: say nothing.
  same(placeFor({ pos: 3, paused: false, ad: true }, null), null);
  same(placeFor(null, 40), null);
  same(placeFor(undefined, null), null);
  same(placeFor({ pos: NaN, paused: false, ad: false }, 40), null);
  same(placeFor({ pos: -1, paused: false, ad: false }, 40), null);
});
