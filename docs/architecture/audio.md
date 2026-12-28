# Audio path

PiDash plays music and the call to prayer on a speaker connected to the device and, in sync, in the
browsers of wall displays on the home network. [Snapcast](https://github.com/badaix/snapcast) does the
distribution.

```
PiDash audio engine (rodio, src/audio/)
  → ALSA default = PipeWire
  → null sink "snapcast"               kept connected by geb-route
  → geb-snapfeed (pw-record)           48 kHz, stereo, 16 bit
  → /run/pidash-snap/fifo
  → snapserver, stream "default"
      ├→ geb-snapclient                Bluetooth speaker or sound card
      └→ Snapweb on port 1780          hidden frame in the wall display
```

The engine mixes music and prayer audio itself. Source files may have any sample rate; everything after
the FIFO is 48 kHz. The sample format is set explicitly in `packaging/config/snapserver.conf` because it has
to match what `geb-snapfeed` writes.

`geb-route` creates the sink as soon as PipeWire answers and has none, also after a restart of PipeWire, and
with `priority.session=1`, so that it never becomes the default output while the device has a real one.

All of this runs in the user session of `pidash`, which lingers and never has a seat. WirePlumber starts its
Bluetooth monitor only on an active seat, so `packaging/wireplumber/50-pidash-headless.conf` turns that off. The
user `pidash` links the file into `~pidash/.config/wireplumber/wireplumber.conf.d/` itself (`pidash-headless.service`):
for this user alone, not for a desktop on the same machine.

## Local speaker

`geb-snapclient` runs `packaging/libexec/geb-snapclient-run.sh`. Where it plays depends on `/etc/pidash/audio.conf`:

- **With a speaker of this device:** only on that Bluetooth speaker. It is `PIDASH_BT_MAC` in the file, else the one
  chosen in the web interface. While it is not connected, the script waits for it and takes no other output; the
  engine then plays on one directly, see [below](#while-the-speaker-is-away).
- **Without one:** on any connected Bluetooth speaker. If there is none after about ten seconds, on the sound card
  (jack or HDMI).
- **Without one and with `PIDASH_OUTPUT=direct`:** only on the sound card. PiDash itself serves the Bluetooth
  speakers then, see [More Bluetooth speakers](#more-bluetooth-speakers).

In Snapcast this client is called `geb-bt`. Its volume is the one the interface and `/api/v1/volume` control.
`pidash-bt-autoconnect.timer` reconnects the speaker of this device: 20 seconds after boot and then every
30 seconds, if it is not connected.

### While the speaker is away

While the chosen speaker is not connected, `geb-route` also links the engine to the default output of PipeWire, usually
HDMI or a sound card: a call to prayer from the TV is better than none. This sound does not pass through Snapcast. It is
ahead of the browsers by the buffer of Snapcast. So that the volume of PiDash and the level of a call to prayer act on it
all the same, `src/plugins/snapcast/standin.rs` gives that output the loudness and the mute of `geb-bt`, which snapserver
keeps for a client that is not connected too: within three seconds after it has taken over, and at once when the level
changes. Within a few seconds after the speaker has come back, `geb-route` removes the link, so that nothing plays twice.
The output then gets the level back that it had before (`src/output/lent.rs`, kv `output_lent`), and not earlier, so that it
is never louder meanwhile. If Snapcast is switched off while an output stands in, the local speaker gives that level back at
its start. Without another output the device itself is silent; the wall displays play on. With
[direct output](#direct-output) there is no such link.

### Connecting a speaker

`src/bluetooth.rs` searches, pairs, trusts and connects. The unprivileged service asks BlueZ for that over D-Bus
(`busctl`, and `bluetoothctl` for the search), which every user of the device may do; no agent is registered, so BlueZ
pairs without a PIN. The search ends after a minute, when the page is left, or ten seconds after a page last asked. Only a
speaker that this search has heard, or that is connected already, can be chosen.

Until the speaker is chosen, connecting can be cancelled: closing the dialog does that. Cancelled or failed, it leaves
things as they were (`src/bluetooth/pairing.rs`): a device that this attempt has paired is forgotten again, and the former
speaker stays. A paired speaker that does not answer loses its keys only if it can be heard waiting to be paired. The
former speaker is forgotten when a new one has taken its place, unless it is also an
[additional speaker](#direct-output).

What the scripts of root read must not be written by the service. It therefore leaves the address in `/run/pidash/speaker`;
`packaging/libexec/pidash-speaker.sh` (`pidash-speaker.path`) checks it, writes `/var/lib/pidash-speaker/speaker.conf` and
starts `geb-route` and `geb-snapclient` again. The file has the format of `audio.conf`, whose `PIDASH_BT_MAC` wins.
`src/bluetooth/choice.rs` waits until the address is there; without that the page reports a failure. Searching,
connecting, removing and the test sound (`src/audio/chime.rs`) are refused from 90 seconds before a call to prayer until its
end. A connection that is still being made by then is given up, before it touches the sound.

### Volume

During a call to prayer `src/output/duck.rs` sets the speaker to 70 % and unmutes it, and afterwards restores the
previous volume, once snapserver has played the last of the sound. The previous value is stored first, so a
restart in between does not lose it. If someone changes the volume meanwhile, their choice stays.

In Snapcast a speaker is also silent while its group is muted, for example in the Snapcast app. PiDash shows that as muted.
When it unmutes the speaker, it unmutes the group too and mutes the other speakers of the group one by one, so that they stay
as they were.

`snapclient` plays through the ALSA device `pipewire` (package `pipewire-alsa`, which the package requires together with
`snapclient`), pinned to the node of the speaker by `PIPEWIRE_NODE`. `node.dont-fallback` keeps the sound off every other
output while the speaker is away. Without the ALSA device it plays through PulseAudio and logs a warning
(`journalctl --user-unit geb-snapclient`, as the user `pidash`).

Why not PulseAudio (`--player pulse`), as before 0.17.2:

- **Measured.** With `--player pulse`, `snapclient` re-synced about 20 times a minute on each of three machines: this device
  on its Bluetooth speaker and two x86 screens on USB docks. Every re-sync is a cut in the music. It was therefore not caused
  by Bluetooth. With `--player alsa --soundcard pipewire` no re-sync occurred in 14 minutes on the device, and none in the
  first minutes after the change on the two screens (before: about 20 a minute). Nothing longer has been measured.
- **From the sources.** `pipewire-pulse` reports the time of a stream in steps of one quantum (PipeWire,
  `module-protocol-pulse/pulse-server.c`, timing info), `libpulse` interpolates between those steps, and `snapclient` syncs
  hard once the median of 100 measurements is off by more than 5 ms (Snapcast v0.35.0, `client/stream.cpp`).

The user units of the chain cannot reach `/var/lib/pidash` (`InaccessiblePaths=`). In a unit of a user that takes a user
namespace in which only `pidash` has a number; files of root, such as `/etc/pidash/audio.conf`, show there with the owner
65534 (`user_namespaces(7)`). `packaging/libexec/pidash-audio-conf.sh` therefore compares the owner as the process sees it
(`pidash_visible_uid`); `tests/packaging/test-unit-sandbox.sh` proves it in a real service.

The script sets the node of the speaker to 0.80 and unmutes it before it starts `snapclient`: from then on
level and mute are those of `geb-bt` in snapserver, and nothing else touches the node. The same holds for the
nodes of further speakers (`src/plugins/snapcast/speakers.rs`).

## Without Snapcast

Everything above belongs to the feature Snapcast (`src/plugins/snapcast.rs`). Switched off, or without the
programs `snapserver` and `snapclient` on the device, the chain does not exist: `geb-route`, `geb-snapfeed`, `geb-snapclient`
and `snapserver` carry `ConditionPathExists=!/var/lib/pidash/plugins-off/snapcast`, and `PIDASH_OUTPUT` is
ignored. The engine then plays on PipeWire's default output, and the core looks after the speaker itself
(`src/output/local.rs`):

- With a speaker of this device (see above) that Bluetooth speaker is the speaker; PiDash makes it the default output when it
  appears (`wpctl set-default`). Without the setting it is whatever WirePlumber plays on by default, where a
  connected Bluetooth speaker wins over the sound card.
- The level is the volume of that node (`wpctl get-volume`, `set-volume`, `set-mute`) in percent. PiDash stores
  it (kv `local_level`) and sets it again on every speaker that appears, because PipeWire does not reliably keep
  it. A level changed on the speaker itself is taken over within two seconds.
- The 70 % of a call to prayer are never stored as that level. A speaker that appears while a call has the
  speaker at 70 % gets the 70 %, unmuted, unless the user chose another level during that call: then theirs.
  One that appears at any other time gets the stored level, before anyone reads its level (a call that
  begins without a speaker then raises it like any other). A call is one that the engine of this run
  plays: what a power cut left stored never gives a speaker the 70 % at the next start. So a
  speaker that drops during a call, or a restart in the middle of one, ends at what the user had set, whoever
  gets to the speaker first.
- At start-up the engine waits at most two seconds for the speaker to get its level. If PipeWire hangs, the
  engine starts without it, so that a call to prayer is on time, and the speaker gets its level as soon as
  PipeWire answers.
- `/api/v1/volume`, the volume in the pages and the lowering for a call to prayer work as with Snapcast. There
  is no delay to follow for video (`delay_ms` 0), and no check for snapserver.

### Switching

The level means something different on each way: behind snapserver the node of the speaker stands at 0.80
and snapclient scales the samples (`--mixer software`: factor (10^(p/100) − 1) / 9); without it the node
itself carries the level, and PipeWire's volume is the cube root of the factor on the samples. So that a
switch is not heard, the plugin converts at the hand-over (`loudness` in `src/plugins/snapcast.rs`):
35 % in Snapcast is 41 % on the node, 70 % is 61 %, 100 % is 80 %. A call to prayer at 70 % is about 3.5 dB
louder without Snapcast than with it.

- **To the local speaker.** Whenever the plugin sees the level of `geb-bt`, it stores the converted level for
  the local speaker (kv `local_level`), so the hand-over also works when snapserver is down at the switch or
  the package of Snapcast was removed. The 70 % of a running call are not stored. As long as `geb-bt` has
  never been seen and no level is known, the local speaker would start muted at 41 % (35 % in Snapcast):
  never louder than before, where it would otherwise take the 0.80 that the script left on the node, the
  loudest Snapcast can be.
- **To Snapcast.** Coming on, the plugin sets `geb-bt` to the loudness the local speaker had as soon as
  snapserver answers, or when `geb-bt` connects for the first time. That level may be muted, so it waits
  while a call to prayer has the speaker and follows within a second after the call. A call that began
  before `geb-bt` got that level returns to it itself, not to the level snapserver had.
  The script unmutes the node that the local output may have muted.

When the chain stops because Snapcast was switched off, `geb-unroute.service` (started by `OnSuccess=` of
`geb-route.service`, only while the marker exists) runs `geb-route.sh stop`: it removes the `snapcast` sink and
links the engine to the default output, because WirePlumber does not link an engine again whose links were
removed by hand. When it is switched on, `geb-snapclient-run.sh` waits with its fixed volume until the engine
no longer plays on the speaker directly.

## Browsers

The wall display loads Snapweb, the web player of Snapcast, in a hidden frame straight from
`http://<device>:1780/` (`web/pages/dashboard/snapaudio.js`). It waits until snapserver answers.

- **Automatic start.** Snapweb only starts after a click on its play button. `pidash-snapweb-root.sh` therefore
  builds `/run/pidash-snapweb` at every start of snapserver: links to the unchanged Snapweb files plus a copy of
  `index.html` that loads `autoplay.js`, which clicks the button. The script looks for the icon of
  Snapweb 0.9.3; check it when updating Snapweb. If the button does not appear, it logs a warning in the
  browser console after 15 seconds.
- **Permission to play.** The browser must allow sound without a click, in Chromium with
  `--autoplay-policy=no-user-gesture-required`. Otherwise sound starts with the first click or key press.
- **No sound on the device itself.** A page opened as `localhost` stays silent, because `geb-snapclient`
  already plays there.
- **Native clients.** If the screens run their own `snapclient`, set `native_audio = true` in the
  [settings](../configuration.md#settings). Then no browser loads the frame. Reload open pages afterwards. A
  page that cannot read the setting asks again and stays silent until it has an answer: only the answer
  `native_audio = false` loads the frame. See [below](#machines-with-their-own-snapclient) for how to start
  that `snapclient`.

### Machines with their own snapclient

Start it with the ALSA device of PipeWire, which the package `pipewire-alsa` provides:

```
snapclient --player alsa --soundcard pipewire tcp://<device>:1704
```

Not with `--player pulse`: on PipeWire that re-synced about 20 times a minute on the two screens it was measured on,
each time a cut in the music, and on the same screens not at all in the first minutes with the line above. The
reason is given under [Volume](#volume). To play on one output only, set `PIPEWIRE_NODE` to the name of its node, as
`packaging/libexec/geb-snapclient-run.sh` does.

## Clients of snapserver

snapserver keeps a list of every client that ever connected, with its latency, volume and the time it last
saw it. PiDash looks at this list every 10 seconds, and at once when snapserver reports that a client came,
went or was changed (`src/plugins/snapcast/care.rs`). What snapserver has is read anew at every look, so a
restart of PiDash or snapserver, a power cut and a reconnect are handled the same way. The only thing PiDash
keeps between two looks is for how long it has itself seen a client in a state; that is in memory, so every
wait below starts anew when PiDash restarts.

Some clients are *set up*: they have a stored latency, a name of their own in snapserver (`config.name`), or
they are a further speaker of the device. A phone that once opened Snapweb is not.

- **Latency.** The latency measured for a client ([multiroom-sync.md](multiroom-sync.md)) is stored in the
  database of PiDash, key `sync_baseline`. Whenever a connected client has another value in snapserver, PiDash
  sets the stored one again with `Client.SetLatency`. A client without a stored value is left alone, and so is
  a stored value that no longer fits into the buffer of snapserver. Setting a latency through the API stores
  it first and then sets it. A stored latency is never deleted with its client.
- **Twice on one machine.** If a native `snapclient` and a Snapweb client (host name `Snapweb client`) are
  connected from the same address, that machine would play twice. PiDash mutes the Snapweb client with
  `Client.SetVolume` and remembers its id (key `snapcast_muted_doubles`). Once the native client has not been
  connected for 10 seconds without a break, it unmutes the ones it remembers; a native client that drops for a
  moment changes nothing. A Snapweb client that somebody else muted is never unmuted and never counts as muted
  by PiDash, with or without a native client next to it.
- **Gone.** A client that is not connected is *missing* if it is a native client, or a Snapweb client on a
  machine where nothing else plays. A missing client that is set up is listed by the app after 5 minutes as
  the problem `listeners` (“Not playing along: …”). The 5 minutes count from when PiDash first saw it
  missing, so after a restart the device has that long to come back. `geb-bt` is not part of it: the problem
  `speaker` reports the speaker of the device. Settings → Speakers lists a missing client as not connected,
  with a button that removes it from snapserver after a confirmation (`Server.DeleteClient`). The speakers of
  the device have no such button.
- **Old browser clients.** A Snapweb client that is not set up is deleted with `Server.DeleteClient` once
  snapserver has not seen it for 7 days and PiDash has itself seen it not connected for 7 days without a
  break, as long as the clock of the device is trusted. A browser that lost its storage comes back under a new
  id, so the old ones would otherwise pile up. The time of snapserver alone is not enough: after the device
  was off for a week, every client that has not come back yet looks that old.

Each of these steps is written to the history (`restore-latency`, `mute-double`, `unmute-double`,
`delete-client`).

PiDash does not measure whether the clients play in time. Settings → Speakers therefore only says whether a
client is connected and whether its latency is the stored one.

## Direct output

With `PIDASH_OUTPUT=direct` in `/etc/pidash/audio.conf`, PiDash writes to the FIFO itself
(`src/plugins/snapcast/fifo.rs`) and snapserver sets the pace. `geb-route` and `geb-snapfeed` then do not start, since
two writers would only produce noise. The default is `pipewire`. Restart the device after a change.

### More Bluetooth speakers

Direct output is required for more than one speaker. PiDash then starts one `snapclient` per additional
speaker (at most 6), named `geb-bt-<address>`, reconnects it when needed and applies the same volume during a
call to prayer (`src/plugins/snapcast/speakers.rs`). Pair each speaker with `bluetoothctl` first, then add it with
`POST /api/v1/speakers`. How many speakers an adapter can really serve depends on the adapter.

## A station or live TV that fails for good

A station whose address is dead or whose stream keeps breaking off is called again after 1, 2, 4, 8, 16 and 32
seconds, then once a minute (`src/audio/radio.rs`); 10 seconds of sound start the row anew. With the first wait of
a full minute, the seventh failure in a row, the station has failed for good: about a minute after a dead address,
about three minutes if every attempt first hangs for 15 to 20 seconds. Live TV says the same of itself once its fast attempts are used
up (`halted`, `src/media/pipeline/supervisor.rs`). Both keep trying slowly.

As soon as the selected source has failed for good, it is silent and `GET /api/v1/problems` lists it under the id
`source`, until sound arrives again or something else is chosen; not while the music is paused, and not during an
announcement, when something is heard. The source stays selected and keeps trying: after a restart of the router
it comes back by itself.

Only once it has failed for good for 10 minutes without a break does it give way (`src/playback/fallback.rs`,
which looks every 2 seconds). That is twice the longest slow interval of live TV, 5 minutes, and about ten calls of
a station. Sound, a pause, another source and an announcement each start the 10 minutes anew, so nothing changes
right after a call to prayer. Then what played before is selected again, as by a click: the queue is emptied and
the list starts anew. For live TV that is the source it returns to on stop; for a station, the playlist, the
favorites or the local file that played when it was chosen (kv `radio_prev_source`), and only if a file of it
exists. A playlist that was deleted since is replaced by the local file. Live TV can lead back to a station and
that station, after 10 minutes of its own, to files; never further and never in circles. A source chosen by hand
in the same moment stays: the change is stored only while the failed source is still the stored one.

If nothing can take over, the source stays selected and silent, and the problem stays.

## Prayer sounds

The package `pidash-sounds` installs recordings in `/usr/share/pidash/assets`. Your own files in
`/var/lib/pidash/assets` take precedence: `adhan.mp3`, `adhan_fajr.mp3`, `friday_morning.mp3` and `salawat.mp3`.
The engine measures how long each file really is, because the length an MP3 file states is often inexact or missing.

### Which sound wins

Two sounds never play at the same time. `src/audio/lineup.rs` puts them in order:

1. **A call to prayer** starts on time and is never cut off. Only if another call is still playing does it wait
   and follow five seconds after that one.
2. **The salawat** plays five seconds after its call. If the next call is due before it would end, it is left out.
3. **The Friday sound** gives way: if any part of it would meet a call or the salawat, it plays five seconds after
   them instead.
4. **A test** gives way to all of them. It ends as soon as one begins and does not come back.

The music fades out over the ten seconds before a sound and fades in after the last one. The five seconds
between two sounds are silent and belong to the announcement (`NowPlaying::announcing`): nothing else starts
in them, and Stop ends the call together with its salawat, but not a call or a Friday sound of its own.

New settings only move what is still to come (`src/audio/begun.rs`): a sound that has begun keeps its time and plays to
its end, and the same prayer is not announced again at its new time. Only a Friday sound still gives way: if a call is
moved into it, it plays again after that call. Stop also holds after a restart; the engine only notes it, and a task
stores it (kv `announcement_stopped`, `src/audio/stopped.rs`).

If the clock stops being trustworthy during a call, the sound still plays to its end. No other one starts then.

## Network

| Port | Bound to | Purpose |
|---|---|---|
| 1704 | all addresses | Audio stream for `snapclient` |
| 1780 | all addresses | Snapweb, stream and control for browsers |
| 1705 | 127.0.0.1 | Control by PiDash |

Snapcast has no sign-in here: anyone on the home network can listen on 1704 and 1780 and change the volume.
See [SECURITY.md](../../SECURITY.md).

## Files

| Purpose | Place |
|---|---|
| Audio engine | `src/audio.rs`, `src/audio/` |
| Order of the prayer sounds | `src/audio/lineup.rs` |
| What has begun or was stopped | `src/audio/begun.rs`, `src/audio/stopped.rs` |
| Output, lowering for a call to prayer | `src/output.rs`, `src/output/duck.rs` |
| Speaker of the device without Snapcast | `src/output/local.rs`, `src/output/pipewire.rs` |
| Snapcast: control, further speakers, FIFO, sync routes | `src/plugins/snapcast.rs`, `src/plugins/snapcast/` |
| snapserver configuration | `packaging/config/snapserver.conf`, `packaging/systemd/system/snapserver.service.d/50-pidash.conf` |
| Helper scripts | `packaging/libexec/`, `packaging/snapweb/` |
| User units | `packaging/systemd/user/` |

To correct different delays between speakers, see [multiroom-sync.md](multiroom-sync.md).
