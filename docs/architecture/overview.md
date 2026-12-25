# Architecture overview

PiDash is one Rust program that serves a web interface and plays audio. The core is the clock, the
radio and the music library. Every other feature is one of twelve plugins inside that program: prayer
times, Snapcast, YouTube, Live TV, Mecca, Sunrise TV, IKEA, Philips Hue, weather, calendars, Samsung
displays and the desk. Each can be switched off, and the core runs without any of them
([plugins.md](plugins.md)).
Everything that needs other privileges or another lifetime runs in a small process of its own.

The rule behind most decisions: **the call to prayer must not depend on anything optional.** Weather,
calendars, lights, downloads, displays, the database and the sign-in may all fail without stopping it.

## Processes on a device

| Process | Runs as | Purpose |
|---|---|---|
| `pidash.service` | user `pidash` | Web interface, API, scheduler, audio engine. Port 80 through `CAP_NET_BIND_SERVICE` |
| `snapserver.service` | user `snapserver` | Distributes the audio to all speakers and browsers ([Snapcast](https://github.com/badaix/snapcast)) |
| `geb-route`, `geb-snapfeed`, `geb-snapclient`, `geb-unroute` | user units of `pidash` | Connect PipeWire, Snapcast and the speaker, and give the engine back to the speaker when Snapcast stops, see [audio.md](audio.md) |
| `dirigera-daemon` | user unit of `pidash` | Talks to IKEA DIRIGERA and Philips Hue hubs and holds their keys (package `pidash-lights`) |
| `pidash-bt-autoconnect.timer` | root | Reconnects the Bluetooth speaker |
| `pidash-speaker.path` / `.service` | root | Remembers the Bluetooth speaker chosen in the web interface, on request |
| `pidash-update.path` / `.service` | root | Installs updates on request |
| `pidash-update-auto.timer` / `.service` | root | Switch for the security updates of the system, which PiDash asks for in its night; asks itself after three days without that. On in the image only |
| `pidash-plugins.path` / `.service` | root | Starts and stops the units of plugins, restarts PiDash, deletes the keys of the lamp hubs, each on request |
| `pidash-boot-access.service` | root | Takes SSH keys and the account reset from the boot partition at every start, see [install.md](../install.md#ssh). On in the image only |
| `pidash-wifi.service` | root | Reads `wifi.txt` on the boot partition at every start and connects, see [wifi-setup.md](wifi-setup.md). On in the image only |
| `pidash-screen.service` | user `pidash-screen` | Shows the wall display in Chromium, or in Chrome once it is there, on the device's own screen (package `pidash-screen`) |
| `pidash-screen-chrome.timer` / `.service` | user `pidash-screen` | Downloads Google Chrome for that screen and keeps it up to date. Off until the owner [turns it on](../install.md#video-on-the-devices-own-screen) |

Some names do not say PiDash: the units `geb-*`, the Snapcast client `geb-bt`, the PipeWire node `geb-snapfeed`, the
database file `broker.db`, and `dirigera-daemon`, which also serves Philips Hue. They are names kept from earlier versions
so that updates keep working.

The main service never becomes root. To start an update it creates an empty file in `/run/pidash`; the
root unit reacts to it. The file carries no parameters, so package names and versions are decided by
`packaging/libexec/pidash-update.sh` alone. The same holds for the other things only root can do, see
[plugins.md](plugins.md#units-and-helpers-of-a-plugin). One request has a content, the address of the Bluetooth speaker;
`packaging/libexec/pidash-speaker.sh` reads it as the user `pidash` and accepts nothing but an address.

## Start-up

`src/main.rs` runs these steps in order:

1. Handle command-line subcommands (`setup-code`, `login-reset`, `key`), then set up logging and read
   the environment once.
2. Put a restored backup in place, if one is waiting.
3. Read the settings, then open the database.
4. Prepare the music library and the play plan. Choose the output, which is that of a plugin or the
   speaker of the device, and start the audio engine on its own thread.
5. Let every enabled plugin load what it stored (`start`).
6. Start the background tasks and the watchdog, build the router, listen, and report `READY=1` to systemd.

A damaged database is replaced by the newest daily backup that passes the integrity check; the damaged
file is renamed, and the last three of them are kept. If the database cannot be opened for another
reason, PiDash runs with an empty one in memory and restarts once the file is usable again, but not
close to a prayer.

## Supervision

`src/supervisor.rs` distinguishes these tasks:

- **Audio engine**: if it ends for whatever reason, the process exits and systemd restarts it.
- **Lowering of the speaker** during an announcement: only a panic ends the process. A clean end is
  allowed.
- **Health check at start-up**: ends by itself once the clock is right or its time is over. A panic is
  only logged.
- **Edge tasks**: backups, the watch on the output, the tasks of every enabled plugin and so on. They
  restart on their own with a growing delay of 1 to 60 seconds. The rest does not notice.

`src/health.rs` pings the systemd watchdog only while the database answers and the audio engine shows signs
of life. If either hangs, systemd restarts the service. `GET /healthz` reports the same state.

## Requests

Middleware in `src/router.rs`, from the outside in:

1. Request log: method, path and status, never the query or headers.
2. Time limit of 20 seconds.
3. Security headers. No page may be framed, except where a plugin names the site that frames it.
4. Host check: only known names and addresses of the device.
5. Compression, except for streams and media.
6. Redirect of phones from `/` to `/home`.
7. Origin check and sign-in (`csrf_guard` in `src/web.rs`, decided in `src/login/check.rs` with the
   table in `src/login/rules.rs`).
8. Cache headers and the check of the `actor` parameter.

See [SECURITY.md](../../SECURITY.md) for the reasoning and [api.md](../api.md) for the endpoints.

## Modules

| Area | Files in `src/` |
|---|---|
| Start, routes, state | `main.rs`, `router.rs`, `state.rs`, `infra.rs`, `supervisor.rs`, `env_config.rs`, `listener.rs` |
| API handlers | `api/` |
| Clock, place and announcements | `clock.rs`, `clock_trust.rs`, `hhmm.rs`, `places.rs`, `places/` (country, spelling and order of the search), `coordinates.rs`, `calculation.rs`, `announce.rs` |
| Audio | `audio.rs`, `audio/`, `player.rs`, `player/` (sleep timer, measuring loudness), `playback.rs`, `radio.rs`, `output.rs`, `output/` (speaker of the device, lowering for an announcement), `plugins/snapcast/` |
| Music and video | `library.rs`, `library/fetch.rs`, `media.rs`, `media/` (addresses, feeds, the pipeline below Live TV and Mecca), `tools.rs`, `tools/ytgate.rs`, `dl_progress.rs`, `radio_meta.rs`, `plugins/youtube/`, `plugins/livetv/`, `plugins/mecca/` |
| Settings and data | `config.rs`, `db/`, `backup/`, `repair.rs`, `recovery.rs`, `storage.rs`, `files.rs` |
| Access | `login.rs`, `login/` (`rules.rs`: who may call what, `check.rs`: the decision about a request), `web.rs`, `web/hosts.rs`, `request.rs`, `network.rs`, `offline.rs` (what the first screen says without a network), `relay.rs`, `google.rs` |
| Lamp service client, devices | `lights.rs`, `lights/`, `setup.rs`, `bluetooth.rs`, `bluetooth/` (connecting a speaker) |
| Information | `problems.rs`, `sound_check.rs`, `health.rs` |
| Setup, updates, requests to the root helper | `start.rs`, `wall_language.rs` (the wall takes the language of the setup), `update.rs`, `helper.rs` |
| Plugins: contract, and the set of this device | `plugin.rs`, `plugins.rs` ([plugins.md](plugins.md)) |
| Plugins: one module each, most with a folder of the same name | `plugins/calendar.rs`, `desk.rs`, `displays.rs`, `hue.rs`, `ikea.rs`, `livetv.rs`, `mecca.rs`, `prayer.rs`, `snapcast.rs`, `sunrise.rs`, `weather.rs`, `youtube.rs` |
| Web interface | `assets.rs`, `pages.rs`, `appearance.rs`, `i18n.rs`, `live.rs`, `now_playing.rs`, `bus.rs` |
| Helpers | `process.rs`, `linesock.rs`, `backoff.rs`, `error.rs`, `extract.rs`, `panics.rs`, `qr.rs` |

`tests/layering.rs` enforces the boundaries:

- Only `router.rs` uses `api`. Logic that others need belongs outside `api/`.
- `db` uses nothing but itself, `env_config` and `files`.
- Environment variables are read only in `env_config.rs`.
- Handlers take a JSON body through `JsonBody` (`extract.rs`), so a broken one is answered in the
  common error envelope.
- No plugin names another plugin. The core cannot name one: the plugin modules are private to
  `plugins.rs`.
- The lamp service client names no hub; the plugins bring theirs.

## Web interface

`web/` holds plain HTML, CSS and ES modules. There is no build step and no framework; the files are
compiled into the binary. The part of a page that belongs to a plugin stands between
`<!--plugin id-->` and `<!--/plugin-->`; the server leaves it out while the plugin is off.

| Path | Content |
|---|---|
| `web/index.html`, `web/pages/dashboard/` | Wall display (`/`) |
| `web/settings/` | The app: `/home`, `/listen`, `/devices`, `/settings/…` share `app.html` |
| `web/start.html`, `web/pages/start/` | Setup |
| `web/login.html`, `web/pages/login/` | Sign-in, forgotten password and pairing of screens |
| `web/fonts/` | Fonts and the base stylesheet |

Open pages receive changes as server-sent events from `GET /api/v1/audio/events` (`src/live.rs`).

## Related

- [Audio path](audio.md)
- [Multi-room sync](multiroom-sync.md)
- [Wi-Fi setup](wifi-setup.md)
- [Plugin architecture](plugins.md)
