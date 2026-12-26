/* server-clock.js – the time of the device as this browser reckons it, for a picture that has to be
   in step with the sound of the speakers. Measured by round trips against /api/time, like the wall
   display does (web/pages/dashboard/clock.js). */
import { api } from "./api.js";

const SAMPLES = 5;
let offsetMs = 0;

/** This browser's clock in ms; never jumps, unlike Date.now(). */
const localMs = () => performance.timeOrigin + performance.now();

/** One round trip: `{ rtt, offset }` of the device's clock against this browser's, both in ms.
 *  `null` if the request fails or tells no time. */
async function sample(){
  const t0 = localMs();
  let t;
  try { t = (await api.get("/api/time")).t; } catch(_e){ return null; }
  const t1 = localMs();
  // The answer was written about half a round trip ago.
  return Number.isFinite(t) ? { rtt: t1 - t0, offset: t + (t1 - t0) / 2 - t1 } : null;
}

/** The offset of the sample with the shortest round trip, the one least blurred by the network.
 *  `null` without a sample. */
function bestOffset(samples){
  let best = null;
  for (const s of samples) if (s && (!best || s.rtt < best.rtt)) best = s;
  return best ? best.offset : null;
}

async function measure(){
  const seen = [];
  for (let i = 0; i < SAMPLES; i++) seen.push(await sample());
  const best = bestOffset(seen);
  if (best !== null) offsetMs = best;
}

let measuring = null;
/** Measures the offset anew; without an answer the last one stays. Whoever asks while a
 *  measurement runs waits for that one. */
export function syncClock(){
  measuring = measuring || measure().finally(() => { measuring = null; });
  return measuring;
}

/** The time of the device now, in ms. */
export const serverNowMs = () => localMs() + offsetMs;
