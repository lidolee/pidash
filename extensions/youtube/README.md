# PiDash – browser extension “Send to home audio”

Chrome/Chromium extension (Manifest V3) that sends the **current YouTube video** to a
**playlist** in PiDash on the home network. Fully local: the extension only calls
the PiDash API on your device (default `http://pidash.local`), no cloud.

Even when the video is opened from a playlist (URL contains `&list=…`), only that single
video is sent: the extension strips `list`, `index`, `pp`, `t` and all other parameters down
to a clean `https://www.youtube.com/watch?v=<id>`.

## Install (unpacked, home network only)

1. Chrome → `chrome://extensions` → enable **Developer mode**.
2. Click **“Load unpacked”** → select this folder (`extensions/youtube/`).
3. Optional: under **Details → Extension options** change the address of PiDash
   (default `pidash.local`).

## Use

1. Open a YouTube video.
2. Click the extension icon.
3. Pick a playlist (or create a new one with **+ Create playlist**) → **Send & pre-cache**.

PiDash downloads the audio in the background with yt-dlp, so playback starts from the cache,
and plays it over the house speakers.

## PiDash endpoints used (local)

- `GET  /api/v1/playlists` – list the playlists.
- `POST /api/v1/playlists` `{name, url:""}` – create a new (empty) playlist.
- `POST /api/v1/playlists/{id}/add` `{url}` – add a single-video URL + cache it.

## Permissions / trust model

- `host_permissions` contains only the default address (`http://pidash.local/*`). `popup.js` builds every URL from the configured host, default
  `pidash.local`; the server sends no CORS headers, so each used host needs a permission.
- `optional_host_permissions` (`http://*/*`) exists solely so that a *different*
  address entered on the options page can be granted at runtime; Chrome asks the user
  for that one origin, nothing is granted up front. (Match patterns cannot express
  private IP ranges, so this cannot be narrowed further.)
- The address is validated (`host.js`): host name or IPv4, optionally `:port` — no
  scheme, path or user name. Tests: `deno test extensions/youtube/`.

## Limits

- Works while you browse on the **home network** (PiDash must be
  reachable), no cloud.
- The popup and options page follow the browser language (German or Italian, otherwise English;
  texts in `_locales/`). Error messages from PiDash itself arrive in English.
- As soon as PiDash has an **account**, the extension needs an **API key**: create one on
  the PiDash device with `sudo pidash key add youtube` and paste it on the options page. It is stored in
  `chrome.storage.local` (not synced) and sent as `Authorization: Bearer …`. If
  `PIDASH_EXTENSION_IDS` is set on the device, the extension ID must be listed as well.
