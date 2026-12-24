/* local.js – is this an address on the home network? For background.js and wall.js. */

/** Manifest permissions cannot express private addresses, so it is decided here. Same list as
    in relay/index.html. */
globalThis.pidashLocal = origin => {
  const { protocol, hostname: name } = new URL(origin);
  if (protocol !== "http:") return false;
  if (name.startsWith("[")) return /^\[(::1\]|f[cd][0-9a-f]{2}:|fe[89ab][0-9a-f]:)/.test(name);
  if (/^\d+\.\d+\.\d+\.\d+$/.test(name))
    return /^(10|127|192\.168|169\.254|172\.(1[6-9]|2\d|3[01]))\./.test(name);
  return !name.includes(".") || /\.(lan|local|home\.arpa|internal|home|localdomain|fritz\.box)$/.test(name);
};
