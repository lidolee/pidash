// Validates the Pi address for the popup and the options page.
//
// The address goes verbatim into `http://${host}/api/...` and into
// `permissions.request({origins:[...]})`. An unchecked value ("evil.com/x", "user@evil.com",
// "http://...") would send the requests, including the YouTube URL, to another host or ask for
// too broad a host permission. So only a host name or IPv4 address is allowed, optionally with
// ":port": no scheme, no path, no credentials.
"use strict";

const HOST_LABEL = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;

/**
 * Normalizes the input (trimmed, lower case, no trailing slashes) and validates it.
 * @param {string} input Raw value from the input field or from storage.
 * @returns {{ok: true, host: string} | {ok: false, error: string}} `error` is a key from _locales.
 */
function normalizeHost(input) {
  const raw = String(input == null ? "" : input).trim().replace(/\/+$/, "").toLowerCase();
  if (!raw) return { ok: false, error: "hostEmpty" };
  if (/[\s/\\@?#]|:\/\//.test(raw)) {
    return {
      ok: false,
      error: "hostExtra",
    };
  }

  let name = raw;
  let port = "";
  const colon = raw.lastIndexOf(":");
  if (colon !== -1) {
    name = raw.slice(0, colon);
    port = raw.slice(colon + 1);
    const p = Number(port);
    if (!/^\d{1,5}$/.test(port) || p < 1 || p > 65535) {
      return { ok: false, error: "hostPort" };
    }
  }
  if (!name || name.length > 253) {
    return { ok: false, error: "hostInvalid" };
  }

  const labels = name.split(".");
  if (!labels.every((l) => HOST_LABEL.test(l))) {
    return { ok: false, error: "hostInvalid" };
  }
  // A purely numeric address must be a valid IPv4 address (4 octets, 0-255).
  if (labels.every((l) => /^\d+$/.test(l))) {
    const okIp = labels.length === 4 && labels.every((l) => Number(l) <= 255);
    if (!okIp) return { ok: false, error: "hostIp" };
  }
  return { ok: true, host: port ? `${name}:${port}` : name };
}

globalThis.PidashHost = { normalizeHost };
