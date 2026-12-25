/* own-screen.js – the browser on the device's own screen: the only place that shows the code for a
   new password (src/login/forgot.rs). Used by the wall display and the login page. */

/** Opened on the device itself? The server decides; this only saves the others the question. */
export const onDevice = () => ["localhost", "127.0.0.1", "[::1]"].includes(location.hostname);

/** Digits in groups, easier to read and type. */
export const grouped = code => String(code).replace(/^(.{3,4})(.{3,4})$/, "$1 $2");

/** The code to show right now, or null. Asking also tells the server that this screen is on.
    Not through api.js or net.js: a refusal must not lead the wall to the login page. */
export async function passwordCode(signal){
  const r = await fetch("/api/v1/login/forgot", { cache: "no-store", signal });
  return r.ok ? (await r.json()).code : null;
}
