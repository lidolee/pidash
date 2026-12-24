/* keys.js – setup wizard, "Earlier devices": keep or delete keys from before the account. List and
   buttons are the ones from the settings (settings/js/login.js). */
import { init as initOld } from "../../settings/js/login.js";
import { setDone } from "./flow.js";

let loaded = null;
export const enter = () => loaded = loaded || initOld(left => setDone("keys", !left));
export function init(){ loaded = null; }
