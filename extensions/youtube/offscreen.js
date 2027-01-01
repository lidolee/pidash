// Offscreen document: holds the captured sound of the YouTube tab and sends it to PiDash. It lives
// as long as the relay; the background worker opens it, tells it what to do and closes it.
//
// Chrome plays a captured tab no longer on the computer unless the extension plays the stream
// itself. This one does not, on purpose: the sound comes from the house speakers only.
"use strict";

const RATE = 48000;
const BYTES_PER_SECOND = RATE * PidashPcm.BYTES_PER_FRAME;
const SEND_BYTES = BYTES_PER_SECOND / 5; // a request about every 200 ms
const MAX_WAITING = BYTES_PER_SECOND * 2; // live sound: never more than 2 s behind

const PLACE_MS = 2000; // how often PiDash hears where the video is

const backlog = PidashPcm.createBacklog(MAX_WAITING);
let relay = null;
let placeTimer = null;
let lastPos = null; // where the video itself was when last seen (an ad has its own clock)
let capture = null; // { stream, ctx, nodes }: the nodes are kept so they are not collected

// Where the video is, for screens that show the picture. This document cannot look into the tab,
// and the background worker sleeps when nothing happens, so the rhythm is kept here and the
// worker is asked each time. No answer (the worker may no longer look at the tab) says nothing.
async function place() {
  const r = relay;
  if (!r) return;
  let seen = null;
  try {
    const answer = await chrome.runtime.sendMessage({ target: "background", type: "position" });
    if (answer && answer.ok) seen = answer.seen;
  } catch {
    /* skipped this time */
  }
  if (relay !== r) return;
  const say = PidashRelay.placeFor(seen, lastPos);
  if (seen && !seen.ad && say) lastPos = say.pos;
  if (say) r.place(say.pos, say.paused);
}

function freeCapture() {
  clearInterval(placeTimer);
  placeTimer = null;
  if (!capture) return;
  for (const track of capture.stream.getTracks()) {
    track.onended = null;
    track.stop(); // this gives the tab its own sound back
  }
  capture.ctx.close().catch(() => {});
  capture = null;
}

// The background worker ends the relay (the user pressed Stop, or starts another one).
async function release(tell) {
  const r = relay;
  relay = null;
  freeCapture();
  if (r) await r.stop(tell);
}

// The relay ends by itself: PiDash moved on ("replaced"), does not answer ("failed"), or the tab
// is gone ("tab"). The background worker then closes this document.
function ended(r, reason) {
  if (relay !== r) return; // an older relay that was replaced meanwhile
  relay = null;
  freeCapture();
  // After "replaced" and "failed" the relay is over already and tells PiDash nothing.
  r.stop(true).finally(() => {
    chrome.runtime.sendMessage({ target: "background", type: "ended", reason }).catch(() => {});
  });
}

async function open({ base, headers, id, title }) {
  await release(false); // PiDash replaces the old session with the new one
  const r = PidashRelay.createRelay({
    fetch: (url, init) => fetch(url, init),
    base,
    headers,
    backlog,
    minBytes: SEND_BYTES,
    onEnd: (reason) => ended(r, reason),
  });
  const answer = await r.announce(id, title);
  if (answer.ok) {
    relay = r;
    lastPos = null;
  }
  return answer;
}

async function startCapture(streamId) {
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: { mandatory: { chromeMediaSource: "tab", chromeMediaSourceId: streamId } },
  });
  const ctx = new AudioContext({ sampleRate: RATE });
  capture = { stream, ctx, nodes: [] };
  try {
    await ctx.audioWorklet.addModule("tap-worklet.js");
    // Two channels whatever the video has: the audio engine doubles mono and mixes surround down.
    const tap = new AudioWorkletNode(ctx, "pidash-tap", {
      numberOfInputs: 1,
      numberOfOutputs: 1,
      outputChannelCount: [2],
      channelCount: 2,
      channelCountMode: "explicit",
      channelInterpretation: "speakers",
    });
    const r = relay;
    tap.port.onmessage = ({ data }) => {
      backlog.push(PidashPcm.toS16le(data.left, data.right));
      r.pump();
    };
    const source = ctx.createMediaStreamSource(stream);
    // The tap's (silent) output ends in the destination through a closed gain: only a node that
    // leads to the destination is certain to be processed, and nothing may be heard here.
    const closed = ctx.createGain();
    closed.gain.value = 0;
    source.connect(tap);
    tap.connect(closed);
    closed.connect(ctx.destination);
    capture.nodes = [source, tap, closed];
    if (ctx.state !== "running") await ctx.resume();
    // The tab was closed, or Chrome ended the capture.
    for (const track of stream.getAudioTracks()) track.onended = () => ended(r, "tab");
    placeTimer = setInterval(place, PLACE_MS);
    place();
  } catch (e) {
    freeCapture();
    throw e;
  }
}

async function handle(msg) {
  switch (msg.type) {
    case "open":
      return open(msg);
    case "announce": {
      if (!relay) return { ok: false, status: 0, message: "" };
      const answer = await relay.announce(msg.id, msg.title);
      if (answer.ok) {
        // Another video: the old position means nothing, and the screens hear the new one at once.
        lastPos = null;
        place();
      }
      return answer;
    }
    case "capture":
      if (!relay) return { ok: false, code: "capture" };
      await startCapture(msg.streamId);
      return { ok: true };
    case "release":
      await release(msg.tell);
      return { ok: true };
    default:
      return { ok: false };
  }
}

chrome.runtime.onMessage.addListener((msg, _sender, reply) => {
  // Messages go to every page of the extension; only those for this one are answered here.
  if (!msg || msg.target !== "offscreen") return false;
  handle(msg).then(reply, (e) => reply({ ok: false, code: "capture", message: String((e && e.message) || e) }));
  return true; // the answer comes later
});
