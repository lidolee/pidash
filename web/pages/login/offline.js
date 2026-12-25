/* offline.js – the first screen of a device without a network: what to do, in place of a code that
   no phone could use. The device asks again every few seconds, so it disappears by itself. */
import { T } from "../../settings/js/i18n.js";

const $ = id => document.getElementById(id);

/** `offline`: from GET /api/v1/login/setup-code; empty as soon as there is a network. */
export function showOffline(offline){
  $("show").hidden = !!offline;
  $("offline").hidden = !offline;
  const text = offline && T.server.wifi[offline.reason];
  const why = typeof text === "function" ? text(offline.wifi) : text || "";
  // Asked every few seconds: only a new sentence is one for a screen reader.
  if ($("offline-why").textContent !== why) $("offline-why").textContent = why;
  $("offline-why").hidden = !why;
  // Only where something reads the file; a cable always works.
  $("offline-file").hidden = !(offline && offline.wifi_file);
  // While it is connecting there is nothing to do.
  $("offline-how").hidden = !!offline && offline.reason === "connecting";
}
