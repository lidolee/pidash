/* speakers.js – which speakers play along (GET /api/v1/audio/sync): for the page of the speakers, the
   list of the settings and the status. */
import { api } from "./api.js";

/** Only the fixed, native speakers: connected, and not a transient Snapweb browser client (these
 *  report the host "Snapweb client" and come and go with every browser tab, which would make the
 *  list fluctuate). */
const isSpeaker = c => c.connected && c.host !== "Snapweb client";

/** `{ clients, baseline }`; `key` as for api.getLatest, one per place that shows them. `null` =
 *  the answer does not name any clients, not even none. */
export async function fetchSpeakers(key){
  const d = await api.getLatest(key, "/api/v1/audio/sync");
  if (!d || !Array.isArray(d.clients)) return null;
  return { clients: d.clients.filter(isSpeaker), baseline: d.baseline || {} };
}
