/* locate.js – setup wizard, "Use my location". Browsers give the location only to https pages, and
   PiDash runs without https on the home network. So the relay page (relay/index.html) asks and
   sends the coordinates back after `#`, where no server sees them. Only what this tab requested
   is accepted: the id is valid once. */
import { api } from "../../settings/js/api.js";
import { START } from "./flow.js";

const TICKET = "pidash-locate";
const PLACE = /^-?\d{1,2}\.\d{3},-?\d{1,3}\.\d{3}$/;

/** Page that can get the location; `null` as long as the published one cannot. */
export const locator = () => api.get(START + "/locate").then(r => r.url, () => null);

export function ask(url){
  const id = Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, "0")).join("");
  sessionStorage.setItem(TICKET, id);
  location.assign(url + "#" + new URLSearchParams({ locate: "1", state: id + "~" + location.host }));
}

/** Just back? { place: "47.377,8.542" }, without a location { place: "" }, otherwise `null`.
 *  Removes it from the address bar in any case. */
export function arrived(){
  const got = new URLSearchParams((location.hash || "").slice(1));
  if (!got.has("place")) return null;
  globalThis.history.replaceState(globalThis.history.state, "", location.pathname + location.search);
  const id = sessionStorage.getItem(TICKET);
  if (!id || (got.get("state") || "").split("~")[0] !== id) return null;   // not requested here
  sessionStorage.removeItem(TICKET);
  return { place: PLACE.test(got.get("place")) ? got.get("place") : "" };
}
