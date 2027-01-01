# Plugin architecture

Every feature beyond clock, radio and local music is a plugin with a switch under Settings → Features.
There are twelve: calendar, desk, displays, Philips Hue, IKEA, Live TV, Mecca, prayer times, Snapcast,
Sunrise TV, weather and YouTube (`all()` in `src/plugins.rs`, one module each in `src/plugins/`). This
page describes the contract between them and the core, what each needs on the device, and the rules.

## Goals

- A feature lives in one place and can be switched off without touching the rest.
- The core runs without any plugin and without any attached device.
- A faulty plugin never stops another one, least of all the call to prayer.
- Switching a plugin off deletes nothing: its settings and data are there when it is switched on again.
- One binary, no build step for the web interface, no new runtime.

## Decision

Plugins are modules inside the one binary, behind one small Rust trait. Only
`plugins.rs` knows the list; the modules are private to it. In a page, the parts of a plugin stand
between two marks, and the server leaves them out when the plugin is off.

| Alternative | Why not |
|---|---|
| One crate per plugin | Gives no boundary that the private modules do not give already. Can follow later, mostly mechanically |
| One process per plugin | A protocol, a unit and version skew for each. Kept for the lamp service, which holds its own secrets |
| WebAssembly | Features need child processes, raw sockets and the database: nearly every call would be a host call |
| Dynamic libraries | No stable Rust ABI, and a crash takes the whole program down |

## Core and plugins

| Core, always on | Plugin with a switch |
|---|---|
| Clock, place and time zone | **Prayer times**: calculation, call to prayer, Friday program |
| Audio engine with one local output, radio, music library | **Snapcast**: the same sound in several rooms and in browsers |
| Announcements: pause, play a sound, resume | **YouTube**: search, adding, downloading, a video on the screens |
| Media sources and tools (yt-dlp, ffmpeg) with their rate limit | **Live TV** |
| Lamp service client, shared by the lamp plugins | **Mecca**: live picture with the call to prayer |
| Sign-in, backup, updates, problems | **Sunrise TV** |
| Setup, appearance, history | **IKEA**: lights, motion, climate |
| | **Philips Hue**: lights |
| | **Weather**, **Calendar**, **Samsung displays**, **Standing desk** |

The core must be useful alone: no plugin enabled, no wall display, no Stream Deck, no speaker, no hub.
It then plays music and radio and shows the clock.

Prayer times are a plugin like any other. What the audio engine, the updater and the wall need from them
is a general service of the core:

| Service | How it works |
|---|---|
| Announcements (`announce.rs`) | The engine asks every plugin for its list every two seconds, in its own thread, and plays it with priority. It does not know why |
| Restart, update, restore | They ask every plugin until when it must not be interrupted (`busy_until`) |
| Time zone | It belongs to the place in the core. The wall reads it from `/api/today`, without prayer times from `/api/time?zone=true` |
| Clock check (`clock_trust.rs`) | Announcements wait until the time is certain. Without a plugin that announces, music does not wait |

The settings of the prayer times stay fields of `pidash.toml` in the core, and so does the table of calculation
methods (`calculation.rs`) that validates them: an older version must still read the file.

The remaining couplings are resolved the same way:

- **Snapcast.** The engine writes to an output it is given. Without the plugin that is the speaker of the
  device; with it, the Snapcast server, which also feeds that speaker. The plugin owns the server, the
  clients, their delay settings and the listening browser.
- **YouTube and Live TV.** The core offers one interface for a media source: a name, a stream, an end.
  Radio is the built-in source. Downloaded music belongs to the core library and always stays playable.
- **YouTube** (`src/plugins/youtube/`) is the search and the one that fetches tracks: the listing, the
  download, the worker with its queue, and the check of playlist addresses in a restored backup. Playlists,
  tracks and the import of a playlist file stay in the core and ask `Plugins::fetcher(url)`. With YouTube
  off, or without yt-dlp on the device, a new address is a 400, a sync and a retry are a 409, and an
  imported file keeps its playlists and songs: they are fetched once the plugin is on again, and a
  playlist that came with its address and has no song yet is synced once at that start. Radio, the
  library, playlists, favorites and the queue do not notice. The progress of a download
  (`dl_progress.rs`, `/api/v1/downloads`) stays in the core, because the track list shows it.
- **The sound of a tab** (`src/plugins/youtube/tab.rs`) is the third part of the YouTube plugin and its
  source for the engine (`tab:<video id>`): the browser extension sends the sound of a YouTube tab as it
  plays in the browser, and the plugin hands it to the engine in chunks, as live TV does with its
  pipeline. No tool is started and nothing is stored. A session ends when it is stopped, when another
  source is chosen or when the browser is silent for ten seconds.
- **A video on the screens** (`src/plugins/youtube/watch.rs`) is the second part of the YouTube plugin and
  uses none of the above: every wall display plays the video itself in YouTube's embedded player
  (`web/pages/dashboard/youtube.js`), and the plugin keeps one shared state of video, pause and position,
  as Sunrise TV does. It starts no yt-dlp and fetches nothing. Only one picture shows at a time:
  opening it ends what another plugin shows (`Plugins::stop_showing`), and Sunrise TV does the same.
- **IKEA and Philips Hue** share the lamp service process and its client in the core (`src/lights.rs`), and
  with them the lamp list, its addresses and its place on the pages: a room can hold lamps of both. Each
  plugin brings its hub (`lamp_hub`) and the address that pairs and removes it; IKEA also owns motion,
  the light groups and the climate. The service only talks to hubs whose plugin is enabled, see below.

## Contract

The trait in `src/plugin.rs`, with the comments shortened. The hooks are in the order of the code;
at start-up the registry calls `start`, then `routes`, then `tasks`.

```rust
pub(crate) trait Plugin: std::any::Any + Send + Sync + 'static {
    // ---------- Which one it is, and whether it can run ----------

    /// Stable: stored in the database and written in the pages. Never reused.
    fn id(&self) -> &'static str;
    /// Id of the plugin without which this one is off too.
    fn needs(&self) -> Option<&'static str> { None }
    /// Its package is not installed: off whatever its switch says. Asked once at start. Looks, starts nothing.
    fn unavailable(&self, tools: &Tools) -> bool { false }

    // ---------- Its life ----------

    /// Loads what is stored. Before the first request and before every hook that gets the state.
    fn start(self: Arc<Self>, state: &Arc<AppState>) {}
    /// Who may call them is decided in `login/rules.rs`.
    fn routes(self: Arc<Self>, state: &Arc<AppState>) -> Router<Arc<AppState>> { Router::new() }
    /// Endless tasks, restarted with backoff.
    fn tasks(self: Arc<Self>, state: &Arc<AppState>) -> Vec<Task> { Vec::new() }
    /// Ends what it plays or shows and stores that: sleep timer, and before it is switched off.
    fn stop(self: Arc<Self>, state: &Arc<AppState>) {}

    // ---------- For the owner: setup, problems, backup ----------

    /// Is something set up? For the step of the setup that has the name of the plugin.
    fn set_up(&self, state: &AppState) -> bool { false }
    /// Something the owner should know about, in the plugin's own words.
    fn problem(&self, state: &AppState) -> Option<Problem> { None }
    /// Tables that belong in the backup, and private keys that must never be in it.
    fn backup(&self) -> Backup { Backup::default() }
    /// Removes from a restored backup what the plugin would never have stored. Also while it is off.
    fn check_restored(&self, copy: &rusqlite::Connection) -> rusqlite::Result<usize> { Ok(0) }
    /// Erases personal files: the account was removed or replaced. Also while the plugin is off.
    fn forget_owner(self: Arc<Self>, at: Forget) -> std::io::Result<()> { Ok(()) }

    // ---------- On the screens and in the pages ----------

    /// Has someone put its picture on the screens?
    fn showing(&self, state: &AppState) -> bool { false }
    /// One event for every wall display that has just connected.
    fn greeting(&self, state: &AppState) -> Option<(&'static str, String)> { None }
    /// What this one wall display shows, unlike the others: name of the event and its source.
    /// Asked when the display connects and dropped when it is gone.
    fn on_wall(&self, state: &AppState, wall: &Wall) -> Option<(&'static str, Box<dyn OnWall>)> { None }
    /// The site that may show this address in a frame (`Content-Security-Policy`). All else refuses frames.
    fn framed_by(&self, path: &str, query: Option<&str>) -> Option<HeaderValue> { None }
    /// The key of its part of "now playing". It stays in the answer, as `null`, while the plugin is off.
    fn now_playing_key(&self) -> Option<&'static str> { None }
    /// Its part of "now playing" as finished JSON, or `None` for `null`. Needs `now_playing_key`: a test
    /// fails for a plugin that has the one without the other.
    fn now_playing(&self, state: &AppState, now_ms: i64) -> Part { None }

    // ---------- What it plays at set times ----------

    /// Every sound file that `announcements` may name.
    fn sounds(&self) -> &'static [Sound] { &[] }
    /// What to announce yesterday, today and tomorrow. Asked by the engine thread: compute only.
    fn announcements(&self, s: &Settings, now: DateTime<Utc>) -> Vec<Announcement> { Vec::new() }
    /// An announcement has started, was played or failed.
    fn announced(&self, state: &AppState, record: &Record) {}
    /// What will keep an announcement from being heard, and which ones were missed.
    fn report(&self, state: &AppState, now: DateTime<Utc>) -> Report { Report::default() }
    /// A named time of the day that others may follow. `None` for a name it does not know.
    fn time_of(&self, s: &Settings, date: NaiveDate, name: &str) -> Option<DateTime<Tz>> { None }
    /// Why a restart or an update must wait, and until when.
    fn busy_until(&self, state: &AppState, now: DateTime<Utc>, margin: i64) -> Option<String> { None }
    /// Does it play on this Bluetooth speaker, besides the chosen one? Then it stays paired.
    fn uses_speaker(&self, state: &AppState, address: &str) -> bool { false }

    // ---------- What it lends to the core: sources, sound, lamps ----------

    /// A source of the player with sound of its own (`media.rs`).
    fn media_source(&self) -> Option<Arc<dyn MediaSource>> { None }
    /// Where the sound goes instead of the device's own speaker (`output.rs`).
    fn output(&self) -> Option<Arc<dyn Output>> { None }
    /// Fetches tracks from an address into the library (`library/fetch.rs`).
    fn fetcher(&self) -> Option<Arc<dyn TrackFetcher>> { None }
    /// The hub that the lamp service may talk to while the plugin is on.
    fn lamp_hub(&self) -> Option<Hub> { None }
}
```

### What the core offers a plugin for media and sound

| Module | What it is |
|---|---|
| `tools.rs` | `Tools`: `ffmpeg()`, `ffprobe()` and `curl()` belong to the core. `ytdlp(purpose)` is the only way to start yt-dlp and passes its rate limit (`tools/ytgate.rs`); `has_ytdlp()` says whether it is installed |
| `media/link.rs` | Checks and takes apart the addresses of videos and lists |
| `media/feed.rs` | `Feed`: PCM from a pipeline to the engine, with the anchor that the video follows. `Feeds` is the list of all of them with the prefix of their sources |
| `media.rs` | `MediaSource`: `prefix`, `feed`, `knows`, `title`, `resumes`, `selected`. A source of the player is called `<prefix><id>` |
| `library/fetch.rs` | `TrackFetcher`: `accepts`, `sync`, `add`, `retry`, `wake`, `picture`. The picture of a song is an address at the fetcher; without one the track lists carry an empty `thumb` and the pages show their neutral cover, so the core reaches for no host outside the device (`tests/layering.rs`). Without one that accepts an address the answer is a 400 (`Plugins::fetcher`); a sync or a retry without any is a 409 (`Plugins::fetching`) |
| `media/pipeline.rs` | `Pipeline`: yt-dlp resolves a source, ffmpeg writes the picture as HLS into a directory and hands the sound to a `Feed`. It restarts, backs off and serves the files (`serve_hls`). Its owner says what is wanted (`Want`) and may do something alongside (`Alongside`: `selected`, `round`, `picture`) |
| `playback.rs` | `start_feed(state, source)` selects a source with a feed and remembers what played before; `stop_feed(state, only)` returns to it. The sleep timer and Sunrise TV stop through these and name no plugin |
| `now_playing.rs` | The now-playing answer. `part(&dto)` turns the part of a plugin into JSON with its fields in their order; `push(state)` sends the answer to the pages when a plugin's part has changed |
| `announce.rs` | `FAJR`, `SALAWAT`, `FRIDAY_MORNING`: the names of times and announcements that a plugin other than the one announcing them may follow |
| `output.rs` | `Output`: `opener`, `level`, `level_now`, `set_level`, `connected`, `listeners`, `delay_ms`, `more`, `owed` (a level the speaker still has to get), `unreachable` (what the owner is told while it does not answer), `watch`. The engine, the volume routes and the problem checks talk to `AppState.output` only |

`media_source`, `output` and `fetcher` get no state, because the audio engine asks before the state exists.
The engine is started with the feeds and with the way to open its device; it reads neither from a plugin itself.

### A source with a feed

A normal video from YouTube is kept on the device (`src/media/pipeline/store.rs`): a second ffmpeg copies
the resolved streams into `videos/<id>.mp4` of the media folder, and from then on the pipeline starts from
that file without yt-dlp. The copy starts when the video first plays, or earlier by the worker of Live TV
(`src/plugins/livetv/keep.rs`), which fetches the saved videos one after the other and counts as a download
for the gate: while YouTube refuses the device it waits. Live streams are never kept, and a file nobody
played for half a year is removed.

**Live TV** (`src/plugins/livetv/`) owns the saved videos, the stations, the program guide, the preview
pictures, its routes and one pipeline. Its sources are called `livetv:<id>`. The plan and the engine
choose a feed by that prefix (`AmbientPlan.feeds`, `Handles::feed`) and know no name. The pipeline asks
`AppState.output.delay_ms()` for the delay the browsers apply to the picture; it knows no speaker.

**Mecca** (`src/plugins/mecca/`) owns a second pipeline without sound: a picture during a call to
prayer and on Friday mornings. It needs the prayer plugin (`needs`) and yt-dlp (`unavailable`), and it
learns of a call from the core alone: `AppState.live` says which announcement plays, `Plugins::time_of`
answers `FAJR`, and the names of `announce.rs` say which announcements carry no picture. It asks
`Plugins::media_source` and `Plugins::showing` whether another picture is on the wall.

The now-playing answer keeps the keys `livetv` and `mecca`. Each plugin fills its own and pushes the
answer when its part changes; with the plugin off the key is `null`, as it was while nothing played.

The stored source may name a plugin that is off when the device starts. Then the player goes back to
what played before the source with the feed (`livetv_prev_source`), otherwise to `local`, and stays
paused: a device must not start playing something else on its own. Switching a plugin off while its
source plays stops it the same way (`stop`). The saved videos stay in the database.

In the pages the parts are marked `<!--plugin livetv-->` and `<!--plugin mecca-->`. The player script
of the wall (`/livetv.js`) has no mark: both plugins show their picture with it.

### Off for three reasons

A plugin is off when its switch is off, when `unavailable` says that its package is missing, or when the
plugin named by `needs` is off. Missing means: no yt-dlp for YouTube and Mecca, not both of `snapserver` and
`snapclient` for Snapcast, no lamp service (package `pidash-lights`, with python3) for IKEA and Hue. The stored switch stays as it is in all three cases. `GET /api/v1/plugins`
tells them apart with `on`, `missing` and `needs`; `POST /api/v1/plugins/{id}` answers 409 instead of
switching on a plugin that is `missing`. Nothing here installs a package. A switch that changes nothing
that runs, because the plugin is off either way, is stored without a restart.

### What each plugin needs on the device

Five plugins have `unavailable`, one has `needs`. For them the row under Settings → Features shows a
fixed line and its switch cannot be moved; a missing package comes before a missing plugin. The others
start without their package and say what is wrong where the owner uses them. `unavailable` is asked
once at start, so a package installed later counts after `systemctl restart pidash`. The package names are
those of `packaging/rpm/pidash.spec`; the main package only recommends them, so a minimal installation
can leave each of them out.

| Plugin (`id`) | Needs on the device | Hook | Without it |
|---|---|---|---|
| Prayer times (`prayer`) | `pidash-sounds` for the recordings, or your own files in `/var/lib/pidash/assets` | none | The times are shown. The list of problems says “… will not be heard: its sound is missing or damaged.” |
| Snapcast (`snapcast`) | The programs `snapserver` and `snapclient` in the same directory of the search path (packages of the same names). The audio chain also uses PipeWire | `unavailable` | “Not installed on this device”. The sound plays on the speaker of the device |
| YouTube (`youtube`) | yt-dlp: `pidash-ytdlp`, which `pidash-youtube` brings; otherwise `yt-dlp` on the search path or `PIDASH_YTDLP` | `unavailable` | “Not installed on this device” |
| Mecca (`mecca`) | yt-dlp as above, and the plugin `prayer` | `unavailable`, `needs` | “Not installed on this device”. With yt-dlp but with prayer times off: `Turn on “Prayer Times” first` |
| Live TV (`livetv`) | yt-dlp for videos from YouTube. Stations of the built-in list play from the broadcaster without it | none | Adding a video answers 503 with `yt-dlp: …` and the reason |
| IKEA (`ikea`), Philips Hue (`hue`) | `pidash-lights`: the lamp service `dirigera-daemon`, which needs `python3` | `unavailable` | “Not installed on this device”. With the package, while the service does not answer, pairing a hub answers 503 “Lights are offline” |
| Sunrise TV (`sunrise`) | No package. Each wall display needs the browser extension from `extensions/sunrise-tv` and an account | none | The row says “Not set up yet” while nothing of it is stored (`setup.rs`) |
| Weather, Calendar, Samsung displays, Desk | No package | none | |

The picture of Live TV, Mecca and Sunrise TV on the device's own screen also needs `pidash-screen` with
Google Chrome, see [install.md](../install.md#video-on-the-devices-own-screen). Other screens use their
own browser.

The registry keeps the plugins that are off, for two hooks that also concern them:

- `forget_owner` runs in the service when the account is replaced, and offline from `pidash login-reset`,
  which is a process of its own. It may run twice. One plugin that fails does not stop the others.
- `backup` is fixed and needs no running plugin. The general patterns for secrets in
  `backup/bundle.rs` stay as a second safety net. Files next to the database are listed there, not here.

The plugin holds its own state; `AppState` stays the core. `routes` and `tasks` do not read stored data.

### Before `start`

`start` comes before every hook that gets the state. The hooks without it may be asked earlier, because
the engine runs before the state exists, and some of them while the plugin is off: `sounds`,
`announcements`, `time_of`, `media_source`, `output`, `fetcher`, `lamp_hub`, `framed_by`, `needs`,
`unavailable`, `now_playing_key`, `backup`, `check_restored` and `forget_owner`. They answer from what is fixed or handed in,
never from what `start` loaded. A test holds the two lists together and checks that `main.rs` and the
engine ask nothing else before `start`.

### A panic stays inside the plugin

Every hook runs behind one guard in the registry. A panic is logged once per plugin and hook, and the
default of the hook stands in: no route, no task, no problem, not busy, nothing to announce. Two hooks
differ on purpose:

- `check_restored`: a plugin that cannot check refuses the whole file. Unchecked rows from outside are
  worse than no restore.
- `backup`: not guarded. Without the list of a plugin its private keys would leave the device, so the
  backup fails instead.

After a panic in `announcements` the engine asks again two seconds later. A panic in `busy_until` does not
hold off a restart.

### Hooks that look alike

- `problem` and `report` both end in the list of problems. `problem` is one finished entry of any plugin.
  `report` belongs to a plugin that announces: the core combines its parts with what it knows about the
  sound (`unheard` is the sentence added to a problem with the speakers, `causes` come before those
  problems, `missed` after them). A plugin without announcements never needs `report`.
- `greeting` and `on_wall` both reach a wall display that has just connected. `greeting` is one event,
  the same for every display, sent once. `on_wall` is a source for this one display, by address and room,
  and is asked for changes while the display stays connected.
- `time_of` answers by name. The only name in use is `announce::FAJR` of the prayer times, which Mecca
  follows; a plugin answers `None` for every name it does not know. A test of the prayer plugin holds
  the names of `announce.rs` and its own together.

A hook is added when a present feature cannot work without it, not before.

The devices of a plugin are fields of `setup.rs`, named like the plugin. That is what `GET /api/v1/devices` and
`data-need` in the pages go by; for a plugin that is off the answer is `false`, while the stored value stays.

## Rules

1. **Switch.** Stored in the `kv` table under `plugins` and applied by restarting the service. The
   switch is refused while a plugin reports `busy_until`, like a restore and an update; what begins
   after the switch still delays the restart. Switching off closes the routes of the plugin at once
   (404), then stores the switch, and only then the plugin gets `stop`: a switch that could not be
   stored changes nothing, and nothing opens again what `stop` has ended. Switching on again before
   the restart opens the routes again. Several switches in a row share one restart, and
   `GET /api/v1/plugins` answers `restarting: true` without waiting for it. State outside the service (a window on a wall display, a
   running systemd unit) does not disappear by itself: the plugin says how it ends.
2. **Default.** A missing entry means on. Switching off keeps all data; deleting is a separate action.
3. **Enabled and configured** are two questions. A lamp hub can be enabled but not paired yet.
4. **Boundaries.** No plugin names another plugin. Core names no plugin: the
   compiler enforces that, a test enforces the first part.
5. **Access.** `login/rules.rs` keeps the one reviewed table of who may call what. A route it does not name is
   for the owner and for API keys; screens, the owner alone and a recent password check need an entry
   there. `tests/snapshots/plugin_access.txt` lists every plugin route with who may call it, and a test
   compares it: a new route needs a new reviewed line. A plugin can not add a route that works without
   signing in, because the open addresses are a list in `login/rules.rs`; the one of a plugin on it is the
   return from Google.
6. **Pages.** The enabled set is fixed at start-up. It is part of the built HTML and of the interface
   revision, so open walls reload by themselves. Scripts, styles and texts are the same for everyone;
   the page starts only the modules of enabled plugins. A part of a page between `<!--plugin id-->` and
   `<!--/plugin-->` disappears with the plugin; one that starts with `<!--without id-->` stands in for it,
   such as another title.
   What depends on several plugins at once is decided in `web/settings/js/plugins.js`: `ADDABLE`, the
   devices someone can add by hand, and `STEPS`, the steps the setup has. Without a plugin that
   offers a device, the way to the devices page, its button and the step of the setup are left out
   (`Setup::can_add` in `src/setup.rs` is the same rule for `src/start.rs`).
7. **Sources.** If the selected audio source belongs to a disabled feature, start-up falls back to the
   previous one, paused. The engine is paused from its first plan for that, so nothing else is heard in
   between. Silence is never the result of a switch.
8. **Addresses.** Existing `/api/v1` routes stay. Database changes only add. Where a plugin serves a
   path with one method only, another method gets 405 (`POST /api/v1/devices/desk`).
9. **Backup.** A backup carries the switches. Secrets of a plugin must be on the list of private keys
   that backups leave out.
10. **Dependencies.** Mecca follows the call to prayer: with prayer times off it is off too, and the
    settings say so. No other feature depends on a plugin. A YouTube hit is played with picture through
    Live TV: with Live TV off the search shows no such button, and adding the hit to a playlist stays.
11. **Packages.** A separate RPM needs a reason: hardware, license, size, or a process with its own secrets.
12. **No feature carries the core.** Whatever the core needs belongs to the main package or its
    dependencies, never to the package of a plugin. Radio plays without the YouTube package.

## Layers

Dependencies point downwards only. What two parts need lies below both, never in one of them.

| Layer | Contains |
|---|---|
| Plugins | The features with a switch |
| Shared services | Media source interface, yt-dlp with its rate limit, lamp service client, announcements |
| Core | Audio engine, local speaker, radio, library, clock and place, sign-in, settings, updates |
| Base tools | ffmpeg (`pidash-ffmpeg`), curl, SQLite (compiled in): part of the main package or its hard dependencies |

`tests/layering.rs` holds the rule:

| Rule | How it is held |
|---|---|
| The core names no plugin | The plugin modules are private to `plugins.rs`, so the compiler refuses it |
| No plugin names another | `no_plugin_names_another` |
| The lamp service client names no hub | `the_lamp_client_names_no_hub` |
| ffmpeg is a base tool | It has a package of its own, `pidash-ffmpeg`, which `pidash` requires. Radio plays without any optional package |
| yt-dlp belongs to no single feature | It has a package of its own, `pidash-ytdlp`, which `pidash` recommends and `pidash-youtube` requires. Live TV and Mecca work without `pidash-youtube` |
| The engine, updates and problems do not know the prayer schedule | They ask `announcements`, `report` and `busy_until` of every plugin |

## Units and helpers of a plugin

Snapcast and the lamp service run as systemd units of their own. PiDash runs unprivileged and starts or
stops nothing itself:

- At each start, once the output has its level, PiDash writes one empty marker
  `/var/lib/pidash/plugins-off/<id>` per plugin that is off and touches `/run/pidash/plugins-changed`. While
  it runs on the temporary database (the file could not be opened) it does neither, but reads the markers: what was switched off stays off. If
  they cannot be read either, every plugin is off.
- A root path unit (`pidash-plugins.path`) reacts to that file. Its script
  (`packaging/libexec/pidash-plugins.sh`) takes no parameters and maps fixed ids to fixed units: the
  table `UNITS` there is the only place to extend, and a test compares it with the units.
- The units carry `ConditionPathExists=!` for their marker, so they also stay off after a reboot. The lamp
  service runs while IKEA or Philips Hue is on.
- Nothing is enabled or disabled: what the administrator chose survives. A unit the administrator has
  disabled is not started either.

The same helper serves two more requests, again empty files with fixed names:

| File | What the helper does | Asked by |
|---|---|---|
| `/run/pidash/restart` | `systemctl restart pidash.service`, at most every 5 s | A restore, a switch, the database being usable again |
| `/var/lib/pidash/forget-hubs` | Stops the lamp service, deletes the keys and addresses of the hubs, starts it again. The groups in `groups.json` stay | `pidash login-reset`, which also runs while the service is stopped, hence next to the database |

- **Restart.** After an exit with an error systemd waits longer each time, up to a minute, and a healthy
  run does not reset that; after `systemctl restart` it does not wait. If the helper does not come within
  10 s (a package without it), PiDash takes the request back and exits with an error as before. The helper
  takes the request only when it restarts; if something begins until then that must not be cut off
  (`busy_until`), PiDash takes it back and asks again afterwards. A switch is one restart: PiDash
  asks for it, and the new process writes the markers and asks for the units.
- **Keys of the lamp hubs.** PiDash cannot reach them (`InaccessiblePaths=`), and the lamp service
  must not keep them for the next owner. Only `pidash login-reset` deletes them: creating the first account
  does not, so a device whose lamps were paired before it had an account keeps them. The directories stay,
  because hiding them needs them. The command waits until the helper has the request. Without an answer
  within 15 s it takes it back and reports an error, so that no request is left for the hubs of the next owner.
- **Hostile requests.** The request directories and the markers belong to the user `pidash`, whose
  service is exposed to the network. The helper never reads a file there, and it tests and deletes
  only as that user: root has no `CAP_DAC_OVERRIDE` in this unit, the file system is read-only, and
  there is no network. A link or a folder in the place of a request is just a request. A flood starts
  the script every 2 s at most and never reaches the start limit of the unit. That user can also halt its
  own processes, so root ends each command after 30 s and systemd the whole run after 150 s.

Without Snapcast the core plays on the speaker of the device by itself: it chooses the output, sets the
volume and lowers it for an announcement (`output/local.rs`, `output/duck.rs`). The units of Snapcast are
`geb-route`, `geb-snapfeed`, `geb-snapclient` and `snapserver`; stopping them must not leave silence, so
`geb-route.service` starts `geb-unroute.service` when it has stopped, which gives the engine back to the
speaker while the marker exists. How the level crosses a switch is in [audio.md](audio.md#switching).

### Which hubs the lamp service talks to

PiDash puts the enabled hubs in front of every command: `hubs ikea,hue devices`. The service talks to no
other hub, and to none before the first command. Nothing has to be repeated after a restart of either side.
The two packages can differ for a while during an update:

| Service | PiDash | What happens |
|---|---|---|
| older | newer | It does not know `hubs`, so PiDash repeats the bare command. PiDash hides the devices of a disabled hub itself, but the service still talks to that hub until it restarts |
| newer | older | A bare command means every hub |

With both off PiDash never connects to the service.

## Third-party plugins

There are none. Other programs can use `/api/v1` with an API key. If the need arises, a
third-party plugin is a service of its own, with its own user, that returns data which PiDash renders.
It never runs inside the PiDash process and never delivers scripts to the page.

## Tests that keep it this way

- **Core alone:** every plugin off, no display, no speaker, no hub. The program starts, reports healthy,
  plays music, and every page opens without an error.
- **One off at a time:** everything else behaves as before.
- **Everything on:** the routes, who may call the route of a plugin, and the shape of the answers are
  compared with the snapshots in `tests/snapshots/`.
- **Boundaries:** `tests/layering.rs`, see [Layers](#layers).

The tests of the repository cannot hear. A change to the audio path (announcements, a media source, an
output) needs a listening test on a device before a release.
