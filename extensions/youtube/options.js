// Options page: stores the Pi address (host name or IP) and the API key.
"use strict";

const DEFAULT_HOST = "pidash.local";
const $ = (id) => document.getElementById(id);

chrome.storage.sync.get({ host: DEFAULT_HOST }).then(({ host }) => {
  const v = PidashHost.normalizeHost(host || DEFAULT_HOST);
  $("host").value = v.ok ? v.host : DEFAULT_HOST;
});

// local instead of sync: the key is a secret and stays on this device.
chrome.storage.local.get({ apiKey: "" }).then(({ apiKey }) => {
  $("key").value = apiKey;
});

function show(msg, isErr) {
  const s = $("s");
  s.textContent = msg;
  s.className = isErr ? "err" : "";
}

$("save").addEventListener("click", async () => {
  // Validate the host before it is stored or requested as a permission.
  const v = PidashHost.normalizeHost($("host").value.trim() || DEFAULT_HOST);
  if (!v.ok) {
    show(t(v.error), true);
    return;
  }
  const host = v.host;
  // For a different host, request the optional host permission (otherwise MV3
  // blocks the fetch to the new address).
  let granted = true;
  try {
    granted = await chrome.permissions.request({ origins: [`http://${host}/*`] });
  } catch (e) {
    granted = false; // User may decline; the default host stays allowed.
  }
  await chrome.storage.sync.set({ host });
  await chrome.storage.local.set({ apiKey: $("key").value.trim() });
  show(
    t(granted ? "saved" : "savedNoAccess", host),
    !granted,
  );
});
