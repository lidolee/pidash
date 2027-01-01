# HTTP API

PiDash serves its API on the same port as the interface.

- **`/api/v1/…`** is the stable API for other programs.
- **`/api/…`** without a version serves the wall display and the settings. It may change with any release.

On this page:

- [Conventions](#conventions)
- [Sign-in and API keys](#sign-in-and-api-keys)
- [Day, settings and system](#day-settings-and-system)
- [Audio](#audio)
- [Music library](#music-library)
- [Live TV](#live-tv)
- [Live events](#live-events)
- [Setup](#setup)
- [Devices](#devices)
- [Calendars](#calendars)
- [Event log](#event-log)
- [Pages and files](#pages-and-files)
- [Versioning](#versioning)

## Conventions

A request from a script needs a key, created on the device with `sudo pidash key add <name>`:

```sh
curl -H "Authorization: Bearer $KEY" http://pidash.local/api/v1/status
curl -X POST -H "Authorization: Bearer $KEY" http://pidash.local/api/v1/volume/up
```

Bodies are JSON unless stated otherwise. Successful answers are JSON, or a short plain text such as `ok` where
the table says so.

### Errors

```json
{ "error": { "message": "You can connect at most 20 calendars.",
             "code": "calendar_limit", "values": { "max": 20 } } }
```

`message` is English. `code` and `values` exist for messages the interface translates
([i18n.md](i18n.md)). For access errors `code` names the reason (`login_required`, `api_key_required`,
`forbidden`, `wrong_login`, `reauth_required`, `too_many_requests`) and `text` identifies the message. Texts in
other fields are accompanied by `<field>_i18n` with the same `code` and `values`.

| Status | Meaning |
|---|---|
| 400 | Invalid input |
| 401 | Not signed in, or the API key is missing (`login_required`) or not valid (`api_key_required`) |
| 403 | Not allowed, or the request came from another website |
| 404 | Unknown entry |
| 408 | Not answered within 20 seconds (plain text) |
| 409 | Not possible right now, for example too close to a prayer |
| 421 | Unknown host name, see [`PIDASH_ALLOWED_HOSTS`](configuration.md#environment-variables) |
| 429 | Too many failed attempts |
| 503 | Something PiDash relies on does not answer, such as snapserver or yt-dlp |

### The `actor` parameter

Most changing endpoints accept `?actor=manual`, `routine` or `automatic`. It only sets who the event log names.
Anything else, or nothing, is logged as `external`.

## Sign-in and API keys

One account per device. Rules: `src/login.rs` and `src/login/rules.rs`; endpoints: `src/api/login.rs`.
[SECURITY.md](../SECURITY.md) describes the security model.

### Who may call what

| Request | Proof |
|---|---|
| `/login` and its files, `GET`/`POST /api/v1/login`, `POST /api/v1/login/setup`, `POST /api/v1/login/forgot`, `POST /api/v1/login/reset`, `GET`/`POST /api/v1/login/screen`, `/login/google/callback`, `/ext/pidash-tv/…`, `/healthz` | None |
| `GET /api/v1/update`, `GET /api/v1/login/setup-code` | None, but only from the device itself |
| `GET /api/v1/login/forgot` | None, but only from PiDash in the browser on the device's own screen |
| Wall display, media files, and the addresses in `SCREEN_READS` and `SCREEN_WRITES` (`src/login/rules.rs`) | Browser, paired screen or key |
| `/api/v1/login…`, `/api/v1/profile…`, `/api/v1/devices…`, `/api/v1/bluetooth…`, `/api/v1/plugins…`, `/api/v1/backup…`, `POST /api/v1/update/…`, `/login/google/calendar` | Signed-in browser only |
| Everything else | Signed-in browser or key |

These need a browser in which the password was entered within the last 15 minutes, otherwise
`403 reauth_required`: confirming a screen, keeping an old key, `/api/v1/backup/…`, connecting and disconnecting
calendars.

The browser that created the account may confirm a screen without that during the first setup, for at most 24 hours.

- **Browsers and screens** hold the cookie `pidash_device` (HttpOnly, SameSite=Strict). It is valid only from the
  address that received it. A browser expires after 90 days without use and after 400 days at the latest, a
  screen after 400 days without use. Fixed addresses in the router avoid pairing again.
- **Keys** are sent as `Authorization: Bearer <key>`, or as the password in `Basic` with any user name.
  `PIDASH_API_TOKEN` works like a key. Keys only work once there is an account.
- **Browser extensions** always need a key. If `PIDASH_EXTENSION_IDS` is set, their ID must be on that list too.
- **Failed attempts:** five wrong passwords or codes per address in 15 minutes, then 429.

### Commands on the device

```
sudo pidash setup-code         # show the code for the first account
sudo pidash login-reset        # remove the account, all browsers, screens, keys, calendar access and hub pairings
sudo pidash key add <name>     # create a key and show it once
sudo pidash key list
sudo pidash key remove <id>
```

The running service picks up changes within two seconds.

### Endpoints

| Endpoint | Body → answer |
|---|---|
| `GET /api/v1/login` | → `{"setup","first_start","signed_in","username","problem"}`. `setup`: there is no account yet; `first_start`: the setup is not finished |
| `POST /api/v1/login` | `{"username","password"}` → 204 with cookie; 403 `wrong_login`, 429 |
| `GET /api/v1/login/setup-code` | → `{"code","url","qr":{"size","path"},"offline":{"reason","wifi","wifi_file"}\|null}`. Valid for 10 minutes; 409 if there is an account. `offline`: the device has no network; `reason` (or `null`) says why the Wi-Fi from `wifi.txt` failed: `connecting`, `incomplete`, `bad_name`, `bad_password`, `wrong_password`, `not_found`, `no_address`, `no_device`, `not_saved` (the drive could not store it), `failed`; `wifi_file`: whether this device reads `wifi.txt` at all |
| `POST /api/v1/login/setup` | `{"code","username","password"}` → 204 with cookie; 400, 403, 409, 429 |
| `POST /api/v1/login/password` | `{"current","new"}` → 204 with cookie; signs out all other browsers, screens stay |
| `POST /api/v1/login/forgot` | → 204; the device's own screen now shows a code for a new password, valid for 10 minutes; 409 if that screen has not been heard of for 30 seconds or there is no account; 429 `forgot_later` if the last code was used up by wrong ones |
| `GET /api/v1/login/forgot` | → `{"code"}`; `null` if nobody asked for one |
| `POST /api/v1/login/reset` | `{"code","password"}` → 204 with cookie; signs out all other browsers, screens and keys stay; 400, 403, 409, 429 |
| `POST /api/v1/login/confirm` | `{"password"}` → 204; satisfies `reauth_required` for 15 minutes |
| `POST /api/v1/login/logout` | → 204 |
| `GET /api/v1/login/clients` | → `{"clients":[{"id","kind","name","created","last_used","current","undecided"}]}`; `kind`: `device`, `screen`, `key` |
| `POST /api/v1/login/clients/{id}` | → 204; keeps a key that was created before the account (`undecided`) |
| `DELETE /api/v1/login/clients/{id}` | → 204 |
| `POST /api/v1/login/screen` | → `{"code","expires"}` with cookie; a six-digit code for a new screen, valid for 10 minutes; 409, 429 `too_many_screens`. Once after the first account, the device's own screen is paired without it |
| `GET /api/v1/login/screen` | → `{"state":"waiting"\|"ok"\|"expired"}` |
| `GET /api/v1/login/screens` | → `{"waiting"}`: number of screens that show a code |
| `POST /api/v1/login/screens` | `{"code","name"}` → 204; pairs the screen; 404, 429 |
| `POST /api/v1/login/screen/frame` | → `{"token"}`; proof for the Sunrise TV frame, which gets no cookie |
| `GET /api/v1/profile` | → `{"username"}` |

Keys created before the account exists stay locked until the owner keeps or removes them.

## Day, settings and system

`/api/today`, `/api/test/…` and `/api/v1/start/{methods,sound,times}` belong to the prayer times: while those are off, they answer 404,
and `events` in `/api/audio` is empty.

| Endpoint | Answer |
|---|---|
| `GET /api/today` | `{"date","weekday","timezone","latitude","longitude","synced","server_epoch","times":{"fajr","sunrise","dhuhr","asr","maghrib","isha"},"next":{"label","time","epoch"}\|null}` |
| `GET /api/settings` | All [settings](configuration.md#settings) |
| `POST /api/settings` | Takes the complete settings object → `saved`; 400 for invalid values. Missing fields are reset to their defaults. To change single fields use `PATCH` |
| `PATCH /api/settings` | Changes only the fields in the object, for example `{"adj_asr":3}` → `saved`; 400 for invalid values. What another device saves at the same moment stays |
| `GET /api/weather` | Current weather, or `{"ok":false}` |
| `GET /api/appointments` | Up to six appointments `[{"date_label","time_label","summary","day","all_day","until"}]`; 503 while a connected calendar has never been loaded |
| `GET /api/audio` | Planned prayer audio `{"server_epoch","ambient","events":[{"epoch","file","label"}],"native_audio"}` |
| `GET /api/time` | `{"t"}`: server time in ms, for synchronizing clocks. `?zone=true` adds `"timezone"` of the place, `?video=true` adds `"video"`: whether the media folder holds a background video for the wall (`bg.mp4`) |
| `POST /api/test/{event}` | Plays a test three seconds later. `event`: `fajr`, `dhuhr`, `asr`, `maghrib`, `isha`, `friday_morning`, `salawat`. `409` from ten minutes before a call until its salawat has ended, and while the correct time is not known: nothing plays then |
| `POST /api/stop` | Stops prayer audio and music → `stopped` |
| `GET /healthz` | 200 or 503. Without proof `ok` or `unhealthy`, otherwise `{"status","db","engine","engine_age_s"}` |
| `GET /api/v1/system` | Version, operating system, address, load, memory, disk, temperature |
| `GET /api/v1/problems` | What is wrong right now `[{"id","level":"error"\|"warn","text","hint"}]`; empty means all is well |
| `GET /api/v1/geocode?q=&zone=` | Places by name, postcode or coordinates (`47.3769, 8.5417`). Those in the country of the time zone `zone` come first; without `zone`, that of the settings counts |
| `GET /api/v1/appearance` | `{"app","screens","accent","rleud"}`: chosen fonts, color of the app (`#rrggbb`, empty = default), and whether the optional font Rleud is installed |
| `POST /api/v1/appearance` | `{"app"?,"screens"?,"accent"?}` → the new state; 400 for an unknown font or color |

### Features

A feature is a [plugin](architecture/plugins.md).

| Endpoint | Description |
|---|---|
| `GET /api/v1/plugins` | `{"plugins":[{"id","on","needs","missing"}],"restarting"}`. `on` is the stored switch. The feature is off anyway while `needs` names another one that is off, or while its package is `missing`. `restarting`: a switch has changed and the restart is still to come |
| `POST /api/v1/plugins/{id}` | `{"on"}` → `{"restarting"}`. The service restarts 1.5 s after the last change; not for a feature that is off either way (`needs`, `missing`). 404 for an unknown feature, 409 close to a prayer and when switching on a feature whose package is `missing`, 503 while the database is not available |

### Backup and update

| Endpoint | Description |
|---|---|
| `GET /api/v1/backup` | State of the daily backups, the copy on a second drive and the last restore |
| `GET /api/v1/backup/download` | Backup file |
| `GET /api/v1/backup/safety-copy` | State before the last restore; 404 if there is none |
| `POST /api/v1/backup/check` | File as body (at most 32 MiB) → its content, without changing anything |
| `POST /api/v1/backup/restore` | File as body → `{"restarting","restored"}`; the service restarts. 409 close to a prayer |
| `GET /api/v1/update` | `{"supported","installed","running","check","last","system_check","system_last","blocked"}` |
| `POST /api/v1/update/check` | → `{"queued":true}`; 409 if one is running, 503 if not available |
| `POST /api/v1/update/install` | As above; also 409 within 20 minutes of a prayer |
| `POST /api/v1/update/system` | Installs the updates of all packages except PiDash and restarts the device if needed. Answers like `install` |

## Audio

The volume endpoints control the speaker of the device, not the browsers: the output PipeWire plays on, or the
Snapcast client `geb-bt` while the Snapcast plugin is on. They answer 503 if that speaker does not respond
([audio](architecture/audio.md)).

| Endpoint | Body → answer |
|---|---|
| `GET /api/v1/status` | → `{"ambient":{"source","shuffle","tracks"},"volume_percent","media_disk":{"avail_bytes","free_percent","total_bytes"}\|null}` |
| `GET /api/v1/volume` | → `{"percent","muted"}` |
| `POST /api/v1/volume` | `{"percent"?,"muted"?}` → `{"percent","muted"}` |
| `POST /api/v1/volume/up`, `/down` | → `{"percent"}`; five points |
| `POST /api/v1/volume/mute` | → `{"muted"}`; toggles |
| `GET /api/v1/ambient` | → `{"source","shuffle","loop","local"}`; `local`: your own `ambient.mp3` exists |
| `POST /api/v1/ambient` | `{"source"?,"shuffle"?}` → `ok`. A source plays at once: `local`, the ID of a playlist or radio station, `favorites`, or `livetv:<id>` |
| `GET /api/v1/audio/nowplaying` | → what is playing, including `source`, `title`, `position`, `duration`, `paused`, `event`, `livetv`, `mecca` |
| `POST /api/v1/audio/transport` | `{"action","position"?,"on"?}` → `ok`. `action`: `play`, `pause`, `next`, `prev`, `stop`, `loop`, `seek` (`position` in seconds) |
| `GET /api/v1/audio/queue` | → `{"items":[{"yt_id","title","duration","queued","queue_index"}],"rev"}` |
| `POST /api/v1/audio/queue` | `{"yt_id","next"?}` → `ok`; 404 if the song is not saved; 409 while a station or Live TV plays (they have no queue). A change of the source empties the queue |
| `DELETE /api/v1/audio/queue` | Clears the queue |
| `DELETE /api/v1/audio/queue/{index}?yt=<id>` | Removes one entry |
| `GET /api/v1/audio/recent?limit=` | Recently played, 30 by default, at most 200 |
| `GET /api/v1/audio/sleep` | → `{"remaining_secs","end_of_track"}` |
| `POST /api/v1/audio/sleep` | `{"minutes":1–720}`, `{"end_of_track":true}` or `{"off":true}`; 409 for `end_of_track` while radio or Live TV is chosen |
| `GET`, `POST /api/v1/audio/normalize` | `{"enabled"}`: equal loudness for all songs (−14 LUFS) |
| `GET /api/v1/radio` | → `[{"id","name","group","favorite"}]`; `group` is `switzerland` or `nineties` |
| `POST /api/v1/radio/{id}/favorite` | `{"favorite"}` |
| `GET /api/v1/bluetooth` | The Bluetooth speaker of the device and how far connecting one is: `{"state","error","found":[{"address","name"}],"speaker":{"address","name","connected","paired"}\|null,"other":{"address","name"}\|null,"by_hand"}`. `state`: `idle`, `searching`, `searched`, `connecting`, `saving` (chosen or being removed, too late to cancel), `connected`, `failed`. `error`: `no_bluetooth`, `no_answer`, `not_saved`, `busy` (the call to prayer came near) or `null`. `paired`: `false` if the pairing was lost, so it has to be connected anew. `other`: a connected speaker while none is chosen. `by_hand`: set in [`audio.conf`](configuration.md#audio), cannot be changed here |
| `POST`, `DELETE /api/v1/bluetooth/search` | Starts and ends the search → 204. It ends by itself after a minute, or 10 s after the last `GET /api/v1/bluetooth`. Starting: 409 also while a call to prayer is playing or near. `DELETE` also cancels a connection in state `connecting` |
| `POST /api/v1/bluetooth/speaker` | `{"address"}` from `found` or `other` → 202, then follow `state`; 400, 404, 409 also while a call to prayer is playing or near |
| `DELETE /api/v1/bluetooth/speaker` | Disconnects and forgets the speaker → 204; 409, 503 |
| `POST /api/v1/bluetooth/test` | Plays three notes → `{"speakers","causes"}` like `GET /api/v1/start/sound`; 409 |
| `GET /api/v1/speakers` | Additional Bluetooth speakers `{"available","speakers":[{"id","mac","name","connected","percent","muted","latency_ms"}]}`; `available` needs [direct output](architecture/audio.md#direct-output) |
| `POST /api/v1/speakers` | `{"mac","name"}` → 201 `{"id"}`; 400, 409 |
| `DELETE /api/v1/speakers/{id}` | → 204 |
| `POST /api/v1/speakers/{id}/volume` | Like `POST /api/v1/volume` |
| `GET /api/v1/audio/sync` | The clients of snapserver `{"baseline":{"<id>":{"latency_ms","ts"}}\|null,"clients":[{"connected","gone_s","host","id","latency_ms","name","own","state"}]}`; `state`: `connected`, `double`, `missing`, `stale`; `own`: a speaker of the device itself; 503 |
| `POST /api/v1/audio/sync` | `{"id","latency_ms"}` sets the latency of a connected client and stores it as the value PiDash keeps for it → `{"id","latency_ms"}`; 400, 404, 409, 503 |
| `DELETE /api/v1/audio/sync/{id}` | Removes a client that is not connected; its stored latency stays → 204; 404, 409 also for a speaker of the device (`own`), 503 |

For `/api/v1/audio/calibrate` and the details of `/api/v1/audio/sync` see
[multiroom-sync.md](architecture/multiroom-sync.md#endpoints); for what PiDash does to the clients on its own,
[Clients of snapserver](architecture/audio.md#clients-of-snapserver). `GET /api/v1/problems` lists clients that
were set up and have been missing for 5 minutes under the id `listeners`. A station or live TV that has failed
for good and has nothing to give way to is listed under the id `source`; see
[A station or live TV that fails for good](architecture/audio.md#a-station-or-live-tv-that-fails-for-good).

## Music library

How downloads work: [media-library.md](media-library.md).

| Endpoint | Body → answer |
|---|---|
| `GET /api/v1/playlists` | → `[{"id","name","url","status","message","track_count","ready_count","bytes","last_sync","shuffle","loop"}]` |
| `POST /api/v1/playlists` | `{"name","url"}` → `{"id"}`. With an empty `url` the playlist is filled by hand. 409 if it exists or there are 50 |
| `DELETE /api/v1/playlists/{id}` | → `deleted`; 404 |
| `POST /api/v1/playlists/reorder` | `{"order":["id",…]}` |
| `POST /api/v1/playlists/{id}/rename` | `{"name"}` |
| `POST /api/v1/playlists/{id}/modes` | `{"shuffle"?,"loop"?}` |
| `POST /api/v1/playlists/{id}/sync` | Reads the YouTube playlist again → `sync started`. Songs that left it are removed, songs added by hand stay |
| `GET /api/v1/playlists/{id}/tracks` | → `[{"yt_id","title","file","bytes","duration","favorite","thumb",…}]`; `dl_error` if the download failed |
| `POST /api/v1/playlists/{id}/add` | `{"url"}`: adds a YouTube video or playlist |
| `POST /api/v1/playlists/{id}/order` | `{"order":["yt_id",…]}` |
| `DELETE /api/v1/playlists/{id}/tracks/{yt_id}` | → `deleted` |
| `POST …/tracks/{yt_id}/favorite` | `{"favorite"}` |
| `POST …/tracks/{yt_id}/play` | Plays this song; 409 if it is not downloaded yet |
| `POST …/tracks/{yt_id}/retry` | Tries a failed download again; 409 if it did not fail |
| `GET /api/v1/favorites` | Favorite songs |
| `POST /api/v1/favorites/{yt_id}/play` | Plays the favorites from this song |
| `GET /api/v1/downloads` | Open downloads, same fields as the [`download` event](#live-events) |
| `GET /api/v1/library` | All playlists with their songs, for searching |
| `GET /api/v1/library/export` | Playlists as a text file |
| `POST /api/v1/library/import` | Text file as body → `{"playlists_created","added","existing","invalid","skipped"}`; `skipped`: further YouTube playlists that nothing can fetch right now; 400, 409, 413 |
| `GET /api/v1/youtube/search?q=` | Search results from YouTube |

## Live TV

| Endpoint | Description |
|---|---|
| `GET /api/v1/livetv` | Saved channels `[{"id","title","url","is_live","station","poster","stored"}]`; `poster`: a preview picture is stored; `stored`: the video is on the disk and plays without YouTube |
| `GET /api/v1/livetv/stations` | Built-in list `[{"id","title","group"}]` |
| `POST /api/v1/livetv` | `{"station"}` from the list or `{"url"}` of a YouTube video → 201; 409 if already added. With `"title"` YouTube is not asked for the name (the video then counts as not live). With `"play": true` it plays at once, and a video that was already added answers 200 |
| `POST /api/v1/livetv/list` | `{"url"}` of a YouTube playlist: adds its videos (at most 200) → `{"added","found"}`. They are fetched to the disk one after the other |
| `DELETE /api/v1/livetv/{id}` | Removes it |
| `POST /api/v1/livetv/{id}/play` | Shows it on the screens |
| `POST /api/v1/livetv/stop` | Stops and selects the previous source, paused |
| `POST /api/v1/livetv/trim` | `{"ms"}`: fine adjustment of picture against sound |
| `GET /livetv/hls/{file}`, `/livetv/mecca/{file}`, `/livetv/poster/{file}` | Video segments and preview pictures |

## Live events

`GET /api/v1/audio/events` is a stream of
[server-sent events](https://developer.mozilla.org/docs/Web/API/Server-sent_events). The contract is documented in
`src/live.rs`.

| Event | Data |
|---|---|
| without a name | Volume state; also sent right after connecting |
| `nowplaying` | Like `GET /api/v1/audio/nowplaying`, on every change |
| `playlists` | Playlists changed; load them again |
| `download` | `{"yt_id","phase","percent","bytes","total_bytes","eta_secs","error"}` |
| `appearance` | Fonts and color, also right after connecting |
| `sunrise` | ID of the opening, or `null` when closed |
| `youtube` | ID of the opening of a video on the screens, or `null` when closed |
| `ping` | After 15 seconds of silence. If it does not arrive either, the connection is dead |

With `?wall=1` a wall display also gets `climate` (climate of its room, or `null`), `appointments` and `weather` (load
again). `&room=<name>` sets the room and overrides the one chosen in the settings.

## Setup

| Endpoint | Description |
|---|---|
| `GET /api/v1/start` | `{"step","steps","paused","have":{"place","sound","calendar","screens","devices"}}` |
| `POST /api/v1/start` | `{"step","paused"?,"heard"?}` → the new state. During the first setup the wall takes the language of the request (setting, cookie or `Accept-Language`) unless one was chosen |
| `POST /api/v1/start/again` | Starts over |
| `GET /api/v1/start/methods` | Calculation methods with angles and corrections |
| `GET /api/v1/start/times?latitude=&longitude=&timezone=` | Today's times for a place, without saving. Optional: `calculation`, `madhab`, `high_latitude` |
| `GET /api/v1/start/locate` | `{"url"}`: page that asks the phone for its position, or `null` |
| `GET /api/v1/start/sound` | Why there is no sound |

Steps are `keys`, `place`, `sound`, `calendar`, `screens`, `devices`, `ready` and `done`.

**Position.** Browsers only reveal it to https pages. The phone therefore visits the
[relay page](google-calendar.md#1-upload-the-relay-page), which rounds the position to three decimals and passes it
back to PiDash behind the `#` of the address, where no server sees it.

## Devices

All devices are optional. The interface only shows what has been set up.

| Endpoint | Description |
|---|---|
| `GET /api/v1/devices` | `{"displays","desk","hue","ikea","speaker","sunrise"}`, each `true` or `false` |
| `POST /api/v1/devices/{ikea\|hue\|sunrise}` | `{}` or `{"address":"192.0.2.10"}` → 204. Starts pairing a hub, or turns Sunrise TV on. The address here is a placeholder: only private IPv4 addresses are accepted |
| `GET /api/v1/devices/pairing` | `{"hub","state","error","left","address"}`; `state`: `idle`, `searching`, `press`, `done`, `failed`, `cancelled` |
| `DELETE /api/v1/devices/pairing` | Cancels |
| `DELETE /api/v1/devices/{ikea\|hue\|sunrise\|desk}` | Removes it here. The hub keeps its own entry |

### Lights

`src/api/lights.rs`, through the service in `packaging/libexec/dirigera-daemon.py`. Without a paired hub lists are
empty; otherwise an unreachable service gives 503. The lamps of a hub that is switched off are missing in the list and
give 404. Groups and motion sensors belong to the IKEA hub.

| Endpoint | Description |
|---|---|
| `GET /api/v1/lights` | State of the groups, for example `{"kitchen":"ON"}` |
| `GET /api/v1/lights/devices` | All lights, plugs, sensors and switches. With `offline: true` the state is the last known one |
| `POST /api/v1/light-devices/{id}` | One of `{"action":"on"\|"off"\|"toggle"}`, `{"level":1–100}`, `{"temp":1000–10000}` (kelvin), `{"hue":0–360,"sat":0–1}` |
| `POST /api/v1/lights/{group}/{action}` | `on`, `off`, `toggle`, `up`, `down` (10 points) → `{"group","state"}`; or `blink` |
| `GET /api/v1/motion` | Motion sensors |

Groups are defined in `~/.config/dirigera/groups.json` of the user `pidash`.

`blink` is a warning signal. The first switching command must succeed before PiDash answers 202, so a caller can rely
on the warning. Parameters: `cycles` (3, at most 60), `on_ms` and `off_ms` (0, at most 5000), and `restore=on` to leave
the light on; otherwise it is off afterwards. `duration_ms` in the answer is the estimated time until the end. If the
group is already blinking, the call waits for the same first command, and the answer is
`{"coalesced":true,"duration_ms","group"}` with the time left, or the same error.

### Climate

| Endpoint | Description |
|---|---|
| `GET /api/v1/climate` | `[{"room","temp_c","humidity"}]` from sensors with a value of the last two hours |
| `GET /api/v1/climate/walls` | `{"rooms","walls":[{"address","name","room","connected","temp_c","humidity"}]}` |
| `PUT /api/v1/climate/walls/{address}` | `{"room"}` or `null` → 204; which room a wall display hangs in |

### Samsung displays

Professional displays with MDC over the network (port 1515). 404 while they are switched off in PiDash.

| Endpoint | Description |
|---|---|
| `GET /api/v1/displays` | Configured displays with `status` or `error`, read live |
| `PUT /api/v1/displays` | Replaces the list `[{"id","name","host","port"?,"display_id"?,"room"?}]` |
| `POST /api/v1/displays/{id}` | `{"action","value"}`. `power`, `mute`, `panel`, `energy_saving`: true or false; `volume`, `brightness`, `backlight`: 0–100; `source`: name of the input |
| `GET /api/v1/displays/alerts` | Open alerts, without contacting the displays |
| `POST /api/v1/displays/search` | Searches the own /24 network, or only `{"host"}` → `[{"host","model","problem"}]`; `problem`: `secured` (requires TLS with a PIN, not supported) or `silent` |

### Standing desk

PiDash does not move a desk. It holds the signals for a routine on another computer that does. While the desk is
switched off in PiDash, all of these answer 404.

| Endpoint | Description |
|---|---|
| `GET /api/v1/automations/desk/trigger` | For the routine, every 5 seconds: `{"pending","skip","pause_s"}`. Reading consumes `pending` and `skip`. Optional parameters `next_s`, `state`, `reason` report its state |
| `POST /api/v1/automations/desk/trigger` | Requests one run; expires after 15 seconds → `{"ok","pending","routine_alive","last_poll_age_s"}` |
| `GET /api/v1/automations/desk/status` | `{"alive","last_poll_age_s","next_in_s","pause_s","reason","skip_pending","state"}` |
| `POST /api/v1/automations/desk/skip` | Skips the next move |
| `POST /api/v1/automations/desk/pause` | `{"hours":1\|2\|4}`, 0 ends the pause |

### YouTube on the screens

Each screen plays the video itself, picture and sound, in YouTube's own embedded player. PiDash fetches nothing for it and
needs no account: it only keeps the screens in step, closes the player one minute before a call to prayer and opens it
again afterwards. A video whose owner does not allow embedding cannot be played this way.

| Endpoint | Description |
|---|---|
| `GET /api/v1/youtube/watch` | `{"open","screens","now","rev","id","title","paused","pos","at","duration","error"}`: `pos` seconds, valid at the time `at`; `error` is the code of YouTube's player if a screen could not play the video. A screen names itself with `?screen=` and is counted while it asks |
| `POST /api/v1/youtube/watch/play` | `{"id","title"?,"duration"?}`: plays the video from its start on all screens → 204; 409 around a call to prayer |
| `POST /api/v1/youtube/watch/control` | `{"action":"pause"}`, `{"action":"resume"}` or `{"action":"seek","pos":seconds}` → 204; 409 while no video is open |
| `POST /api/v1/youtube/watch/close` | Closes the player on all screens → 204 |
| `POST /api/v1/youtube/watch/report` | `{"rev","ended"?,"error"?}`: a screen says that the video ended or could not be played |

### The sound of a YouTube tab

The browser extension in `extensions/youtube/` can send the sound of a YouTube tab as it plays there, in the browser and
with the account of its owner. PiDash plays it like a radio station, on every speaker, and fetches nothing from YouTube
for it. Nothing is stored. One tab at a time; the source is called `tab:<video id>`. The wall displays show the picture
to it in YouTube's embedded player, silent (`"silent": true` in `GET /api/v1/youtube/watch`); a video that may not be
embedded plays without its picture.

| Endpoint | Description |
|---|---|
| `GET /api/v1/youtube/tab` | `{"session","id","title"}`; `session` is `null` while no browser sends |
| `POST /api/v1/youtube/tab` | `{"id","title"?}` → `{"session"}`: the speakers play what this browser sends from now on. The same again with another video keeps the sound running |
| `POST /api/v1/youtube/tab/audio?session=` | Body: sound as signed 16 bit, little endian, 48 kHz, stereo, at most 1 MiB → 204. 409: the session is over, because it was stopped, another source was chosen or nothing arrived for 10 seconds |
| `POST /api/v1/youtube/tab/position` | `{"session","pos","paused"?}`: where the video in the tab is, in seconds → 204. The wall displays show its picture there, silent and held back by the time the sound needs to the speakers; 409 as above |
| `POST /api/v1/youtube/tab/stop` | Ends it → 204; what played before returns, paused |

### Sunrise TV

Each screen plays Sunrise TV itself, with the extension in `extensions/sunrise-tv/`. PiDash keeps them in step, closes
the picture one minute before a call to prayer and opens it again afterwards.

| Endpoint | Description |
|---|---|
| `GET /api/v1/sunrise` | State of the player, its position and the current program |
| `POST /api/v1/sunrise/open`, `/close` | On all screens → 204; opening gives 409 around a call to prayer |
| `GET /api/v1/sunrise/channels` | `[{"id","name","number","now"}]` |
| `GET /api/v1/sunrise/programme?channel=&from=&to=` | Program guide from `from` to `to` (epoch seconds; without `to` 24 hours, at most 25), up to now, at most eight days back |
| `POST /api/v1/sunrise/play` | `{"channel","event"?}`: live, or a program from the start |
| `POST /api/v1/sunrise/control` | `"pause"`, `"play"`, `"start"`, `"live"` or `{"seek":seconds}` |
| `POST /api/v1/sunrise/channels`, `/failed`, `/state` | Reports from the extension |
| `POST /api/v1/sunrise/extension` | `{"version"}` of the extension → `{"update"}`: whether PiDash serves a newer one |

## Calendars

All of these are for the signed-in owner only. Links and tokens are never returned. Setting up Google:
[google-calendar.md](google-calendar.md).

| Endpoint | Description |
|---|---|
| `GET /api/v1/profile/connections` | `{"google","outlook","connections":[{"id","provider","kind","name","problem","reconnect","last_sync","calendars"}]}`; `kind`: `link`, `account` |
| `POST /api/v1/profile/connections` | `{"provider":"google"\|"outlook"\|"apple"\|"other","url"}` → 204; adds an iCal link; 400, 409, 503 |
| `PUT /api/v1/profile/connections/{id}` | `{"off":["id",…]}`: exactly these calendars are off |
| `DELETE /api/v1/profile/connections/{id}` | → `{"revoked"}`; `false` if Google did not confirm the withdrawal |
| `POST /api/v1/profile/outlook` | `{"connection"?}` → `{"state","code","url","expires_in"}`; starts sign-in with a device code |
| `GET`, `DELETE /api/v1/profile/outlook` | Progress, or cancel |
| `GET /login/google/calendar` | Starts sign-in with Google |

Limits and behavior:

- At most 20 connections. Each is fetched every minute, on its own; if one fails, its last appointments remain and
  `problem` names the reason.
- Links must be https, or `webcal://`, which is converted. They must lead to the public internet, also through at
  most three redirects, and the file may have at most 5 MB.
- An iCal file may take at most 5 seconds to evaluate. A repeating appointment with an unreadable or excessive rule is
  left out.
- Of each calendar, the next 50 appointments are kept in memory.
- Outlook accounts need `PIDASH_MICROSOFT_CLIENT_ID`: the ID of your own app registration at Microsoft, as a public
  client with the delegated permission `Calendars.ReadBasic`. Without it, only links work.

## Event log

`GET /api/v1/events?limit=&category=&actor=` returns the newest events, 100 by default and at most 500. Categories:
`light`, `desk`, `display`, `sensor`, `audio`, `ambient`, `settings`, `presence`, `system`. Actors: `manual`, `automatic`,
`routine`, `external`, `system`. An unknown filter is ignored.

`POST /api/v1/events` adds an event from another program:

```json
{ "actor": "routine", "category": "desk", "action": "move", "detail": "up", "result": "ok", "ts": 1767225600 }
```

`actor` must be `routine` or `external`. `detail`, `result` and `ts` are optional. Events are kept for 90 days, at most 20,000 of them; a `ts`
outside that period or more than 5 minutes ahead is replaced by the current time.

## Pages and files

| Path | Content |
|---|---|
| `/` | Wall display. Phones are sent to `/home`; `/?wall` shows it on any device |
| `/home`, `/listen`, `/devices`, `/settings`, `/settings/{prayer\|calendars\|speakers\|screens\|devices\|features\|appearance\|account\|system\|help}` | App |
| `/start`, `/login` | Setup, sign-in |
| `/fonts/…`, `/media/…` | Files from disk |
| `/ext/pidash-tv/…` | Packed extension for Sunrise TV |

Older addresses such as `/house` or `/settings/audio` redirect to the current ones.

`tests/snapshots/routes.txt` lists every route, `tests/snapshots/api_shapes.txt` the shape of the answers. Both are
checked by the tests.

## Versioning

- Within `/api/v1`, endpoints, optional parameters and answer fields may be added. Ignore fields you do not know.
- Removing or renaming something, changing a type or requiring a new parameter needs `/api/v2`.
- The error format is part of the contract.
