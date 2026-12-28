/* speakers.js – who plays along (GET /api/v1/audio/sync): for the page of the speakers, the list
   of the settings and the status. */
import { api } from "./api.js";

/** A speaker of its own: a connected client that is the only one on its machine, or a known one
 *  that is away with nothing playing in its place ("missing"). Not a browser next to the player of
 *  its machine ("double", the device mutes it) and not a browser client that was replaced
 *  ("stale"): the device decides which is which (`state`). */
const isSpeaker = c => c.state === "connected" || c.state === "missing";

/** `{ clients, playing, doubles, baseline }`: the speakers, those of them that are connected, and
 *  the muted browsers. `key` as for api.getLatest, one per place that shows them. `null` = the
 *  answer does not name any clients, not even none. */
export async function fetchSpeakers(key){
  const d = await api.getLatest(key, "/api/v1/audio/sync");
  if (!d || !Array.isArray(d.clients)) return null;
  const clients = d.clients.filter(isSpeaker);
  return { clients, playing: clients.filter(c => c.connected), doubles: d.clients.filter(c => c.state === "double"), baseline: d.baseline || {} };
}
