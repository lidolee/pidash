# PiDash TV – Sunrise TV on the wall screens

Chrome extension (Manifest V3) for the PCs behind the wall screens. PiDash → Live TV →
**Sunrise TV** shows the real Sunrise TV in the picture area of the wall on every screen, in
sync. Channel, programme, seeking and pause are controlled in PiDash;
the volume is set on the screen. A click on
the picture shows Sunrise's own page for a minute, for example to log in.

Each screen plays Sunrise TV itself, with the login stored in that browser. The extension
sends PiDash only the player page, pause, position and the public channel list. It does not read cookies or
passwords and does not touch the copy protection. Sound comes from the screen, not from
Snapcast.

## Install by policy (all screens)

PiDash serves the packed extension itself: `/ext/pidash-tv/updates.xml` and
`pidash-tv.crx`. Chrome installs and updates it with this policy
(`/etc/opt/chrome/policies/managed/pidash-tv.json`):

```json
{ "ExtensionSettings": { "liciokckgdihlfopejfabcnbdadcakaf": {
    "installation_mode": "force_installed",
    "update_url": "http://192.0.2.10/ext/pidash-tv/updates.xml",
    "override_update_url": true,
    "runtime_blocked_hosts": ["http://*"],
    "runtime_allowed_hosts": ["http://192.0.2.10"] } },
  "AutoplayAllowlist": ["https://www.sunrisetv.ch"],
  "InsecureContentAllowedForUrls": ["https://www.sunrisetv.ch"],
  "LocalNetworkAccessAllowedForUrls": ["https://www.sunrisetv.ch"] }
```

`192.0.2.10` stands for your PiDash, by address or by name, exactly as the screen opens it. The
extension has no fixed address of its own, so `override_update_url` is needed for updates; without it (or with
`ExtensionInstallForcelist`) a screen keeps its first version forever. The two
`runtime_…` lines are optional: they limit the extension to this one PiDash.

The last two policies let the Sunrise page load the wall (http, home network) as its frame. Without
them the frame stays empty.

After a change: raise `version` in the manifest, run `scripts/pack-extension-tv.sh`. It also writes the version into
`updates.xml`; do not change that by hand, Chrome would keep fetching a version that is not there.

## Updates

Browsers on the screens run for weeks, and Chrome replaces an extension only while it is idle. So the extension
helps: once an hour `wall.js` tells PiDash its version (`POST /api/v1/sunrise/extension`). If PiDash serves a newer
one, `background.js` asks Chrome to fetch it (Chrome allows that every five hours, and looks by itself about as often) and
reloads itself as soon as the Sunrise window is closed. The wall page is not reloaded: it gets the new `wall.js`.

Versions before 1.4.4 do not do this. If one is refused because it knows no proof, or a screen reports an old version for
half a day, PiDash lists it as a problem: “Sunrise TV on …: the browser extension is out of date.” Restarting the browser
on that screen helps.

## Install by hand (once per screen)

1. Open `chrome://extensions`, turn on **Developer mode**.
2. **Load unpacked** → select this folder (`extensions/sunrise-tv/`).
3. Reload the wall (`http://<your PiDash>/`).
4. In PiDash open Live TV → Sunrise TV and log in to Sunrise once on that screen.

## How it works

- `wall.js` reads `<html data-sunrise>` on the wall page and tells `background.js`, which
  opens or closes the window. On start pages outside the home network it does nothing
  (`local.js`). Closing the window by hand closes it on every screen.
- `sunrise.js` + `sync.js` run in that window only. Twice a second they compare the player
  with the shared state (`GET /api/v1/sunrise`) and correct it: a jump above 0.4 s,
  otherwise a slightly different speed. A Sunrise TV you opened yourself is left alone.
- `frame.js` lays the wall (`/?sunrise=1`) over the Sunrise page as an iframe, with a hole
  where the wall has its picture area, and moves Sunrise's `<video>` behind that hole. A click
  into the picture shows the Sunrise page; the wall returns once a channel is chosen (also the
  same one) or after 60 s without a click or key.
- PiDash closes it one minute before the call to prayer and opens it again afterwards: a
  recording at the same point, a channel live. It also closes it when it plays something itself.
- Chrome sends no PiDash cookie into that frame. `wall.js` therefore fetches a proof for the
  frame, and `background.js` adds it as a header to the frame's requests to PiDash, in that
  tab only. It is kept in memory, allows showing only, and ends with the screen's session. Without a proof the
  window does not open, and `wall.js` tries again every minute. If PiDash refuses it later, `background.js` gets a new one
  from the wall or closes the window: the wall then shows how to pair the screen.
- The window is never blank: while the wall is missing, one sentence covers the page and says why, and the
  frame is loaded again every 20 s.

## Permissions

- `http://*/*`: every home has another address, and Chrome cannot express "private addresses
  only" in a manifest. The code ignores everything but private addresses and home network
  names, and it only runs on the start page (`/`) of a site.
- `https://www.sunrisetv.ch/*`: the TV page itself.
- `declarativeNetRequestWithHostAccess`: the header for the frame. It gives no access beyond
  the sites above.
- `scripting`: puts the new `wall.js` into the open wall after an update.
- `storage`: which window belongs to PiDash.

It has no access to cookies, history or other https sites.

Tests: `deno test extensions/sunrise-tv/`.

## Limits

- The screen must be paired (`/login?screen`), again when its address changes.
- If Chrome blocks sound without a click, the picture starts muted until the first click
  or key press. `--autoplay-policy=no-user-gesture-required` avoids that.
- Relies on Sunrise's page addresses and its `<video>` element; a redesign there can break it.
