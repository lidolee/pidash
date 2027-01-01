# PiDash – browser extension “Send to home audio”

Chrome/Chromium extension (Manifest V3, Chrome 116 or newer) with two actions for the
**current YouTube video**:

- **Send & pre-cache** adds it to a **playlist** in PiDash. PiDash downloads the audio itself.
- **Play on the speakers now** plays it on the house speakers right away. The video plays in your
  browser, with your own YouTube account; the extension takes the sound of that tab and passes it
  on to PiDash live. PiDash downloads nothing from YouTube for this.

Fully local: the extension only calls the PiDash API on your device (default
`http://pidash.local`), no cloud.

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

### Play on the speakers now

1. Open a video on `youtube.com` or a song on `music.youtube.com` and let it play.
2. Click the extension icon → **Play on the speakers now**.

PiDash switches its speakers to the tab. While this runs:

- The tab is **silent on the computer**: Chrome stops playing a tab's sound locally once an
  extension captures it, and the extension does not play it back. The sound comes from the house
  speakers only, a moment later than the picture. Stopping gives the tab its sound back.
- The relay **follows the tab**: the next video, an autoplayed one or one you pick in the same
  tab, goes on playing and PiDash shows its title. Pause, seek and volume on YouTube work as
  usual (a paused video is silence on the speakers).
- PiDash also hears **where the video is** (position and pause), so its screens can show the
  picture in step with the sound. During an ad the screens wait where the video stopped.
- The icon shows **♪**. Open the popup from any tab to see what plays and to press **Stop**.

It ends when you press **Stop**, close the tab, leave YouTube in that tab, or choose something
else in PiDash.

Limits of this action:

- The **computer and the tab must stay open** (and awake): the sound exists only while the
  browser plays it. Nothing is stored on the PiDash device, so there is nothing to play later;
  use a playlist for that.
- **One relay at a time**. Starting it in a second tab moves the speakers to that tab.
- Chrome only hands over a tab's sound right after you click the extension icon **in that tab**.
- It needs a page with a video in its address (`watch?v=…`, Shorts, live). On YouTube Music the
  title in PiDash follows the song as long as the address of the tab does.
- Needs **PiDash 0.20.0 or newer**.
- The sound travels uncompressed (48 kHz, 16 bit, stereo: about 1.5 Mbit/s) over the home
  network. On a connection too slow for that, sound is dropped rather than played late; after
  three failed requests in a row the relay stops.

How it works: the popup asks the background worker (`background.js`), which opens an offscreen
document (`offscreen.html`) and gets a stream id for the tab from `chrome.tabCapture`. The
offscreen document opens the stream, reads it through an audio worklet (`tap-worklet.js`) and
posts the samples to PiDash about every 200 ms (`pcm.js`, `relay.js`). Every two seconds it asks
the background worker for the player's position, which the worker reads from the tab. The popup may close; the
offscreen document lives until the relay ends.

## PiDash endpoints used (local)

- `GET  /api/v1/playlists` – list the playlists.
- `POST /api/v1/playlists` `{name, url:""}` – create a new (empty) playlist.
- `POST /api/v1/playlists/{id}/add` `{url}` – add a single-video URL + cache it.
- `POST /api/v1/youtube/tab` `{id, title}` – start the relay of a tab, or name its next video;
  answers with a session number.
- `POST /api/v1/youtube/tab/audio?session=N` – the sound: raw PCM, signed 16-bit little-endian,
  48 000 Hz, stereo. `409` means PiDash has moved on, and the extension lets go of the tab.
- `POST /api/v1/youtube/tab/position` `{session, pos, paused}` – where the video is, about every
  two seconds and right after a new video starts.
- `POST /api/v1/youtube/tab/stop` – end the relay.

## Permissions / trust model

- `activeTab` – read the address and title of the tab you click the icon in. It is also what
  lets the relay follow its tab from video to video: the grant lasts while the tab stays on the
  same site, and the relay stops when the tab leaves it. The extension has no access to YouTube
  or to other tabs otherwise, and injects nothing into pages.
- `storage` – the PiDash address, the API key, and (for the browser session only) which tab
  plays on the speakers.
- `tabCapture` – take the sound of the tab for **Play on the speakers now**. Only sound is
  captured, never the picture, and only after your click in the popup.
- `scripting` – while a relay runs, read from the player in that tab where the video is, whether
  it is paused and whether an ad shows (about every two seconds), so PiDash can show the picture
  in step with the sound. It works through the `activeTab` grant of that tab only, reads nothing
  else and changes nothing in the page. Without the grant this is skipped and the sound goes on.
- `offscreen` – the invisible page that holds the captured sound while the popup is closed. A
  background worker cannot open media streams, and the popup closes on the next click.
- `host_permissions` contains only the default address (`http://pidash.local/*`). `popup.js` and `background.js` build every URL from the configured host, default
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
- The popup and options page follow the browser language (German, otherwise English;
  texts in `_locales/`). Error messages from PiDash itself arrive in English.
- As soon as PiDash has an **account**, the extension needs an **API key**: create one on
  the PiDash device with `sudo pidash key add youtube` and paste it on the options page. It is stored in
  `chrome.storage.local` (not synced) and sent as `Authorization: Bearer …`. If
  `PIDASH_EXTENSION_IDS` is set on the device, the extension ID must be listed as well.
