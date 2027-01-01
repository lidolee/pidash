// The relay follows its tab: YouTube changes the video without loading a new page, so the
// background worker looks at the tab on every change and asks here what to do.
"use strict";

// YouTube changes the address first and the title a moment later. A new video is announced as
// soon as its title is there, at the latest after this long.
const TITLE_WAIT_MS = 3000;

/**
 * @typedef {{tabId: number, id: string, title: string, pending: null | {id: string, since: number}}} Relay
 *   What is stored about the running relay. `pending` is a video that is seen but not announced yet.
 *
 * @param {Relay} relay
 * @param {{url?: string, title?: string}} tab The tab as Chrome shows it now. Without `url` the
 *   extension may no longer look at it, which means it left YouTube.
 * @param {number} now Milliseconds.
 * @returns {{relay: Relay, action: {type: "none"} | {type: "stop"} | {type: "wait", ms: number}
 *   | {type: "announce", id: string, title: string}}}
 */
function step(relay, tab, now) {
  const { isYouTube, videoId, cleanTitle } = globalThis.PidashVideo;
  if (!isYouTube(tab.url || "")) return { relay, action: { type: "stop" } };
  const id = videoId(tab.url);
  // A page without a video (search, a channel): the player may go on in the corner, so the relay
  // stays. The same video again: nothing new, and a video on the way is forgotten.
  if (!id || id === relay.id) {
    return { relay: relay.pending ? { ...relay, pending: null } : relay, action: { type: "none" } };
  }
  const pending = relay.pending && relay.pending.id === id ? relay.pending : { id, since: now };
  const next = { ...relay, pending };
  const title = cleanTitle(tab.title);
  const waited = now - pending.since;
  if ((title && title !== relay.title) || waited >= TITLE_WAIT_MS) {
    return { relay: next, action: { type: "announce", id, title } };
  }
  return { relay: next, action: { type: "wait", ms: TITLE_WAIT_MS - waited } };
}

/** The relay after PiDash took the new video. Until then `pending` stays, so it is tried again. */
function announced(relay, id, title) {
  return { ...relay, id, title, pending: null };
}

globalThis.PidashFollow = { step, announced, TITLE_WAIT_MS };
