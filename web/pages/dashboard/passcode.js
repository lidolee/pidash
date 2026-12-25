/* passcode.js – the code for a new password in the banner, only on the device's own screen. */
import { T } from "../../settings/js/i18n.js";
import { grouped, onDevice, passwordCode } from "../../settings/js/own-screen.js";
import { singleFlight, withTimeout } from "../net.js";
import { setNotice } from "./warn.js";

const ASK_MS=5000;

export const loadPasscode=singleFlight(async ()=>{
  let code;
  try{ code=await withTimeout(ASK_MS,passwordCode); }
  catch(_){ return; }   // briefly gone: the code stays, the server knows whether it still counts
  setNotice(code?T.wall.passcode({code:grouped(code)}):null);
});
export function watchPasscode(){
  if(!onDevice()) return;
  loadPasscode();
  setInterval(loadPasscode,ASK_MS);
}
