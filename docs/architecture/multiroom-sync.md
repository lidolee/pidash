# Multi-room sync

Snapcast plays all clients in sync, provided it knows how long each one takes to turn data into sound. A
Bluetooth speaker takes longer than a browser. PiDash offers a test signal to measure the difference and an
API to set the correction per client.

Recording and evaluating the signal is not part of PiDash. You need a microphone and a program that can find
the signal in a recording by cross-correlation.

## Test signal

`POST /api/v1/audio/calibrate` plays the signal once on all clients (`src/audio/calibration.rs`):

| Property | Value |
|---|---|
| Bursts | 8 chirps from 1 to 5 kHz, 6 ms each, Hann window |
| Start times | 0, 73, 191, 269, 419, 523, 601 and 757 ms |
| Format | 48 kHz, mono |
| Level | Amplitude 0.4 (−8 dBFS), independent of the volume setting |
| Length | 0.813 s |

The uneven start times give one clear peak in the correlation. Music is muted while the signal plays.

PiDash refuses with 409 if a prayer, a Friday event or a test event is less than ten minutes away.

## Correction

A client with a positive latency plays **earlier** by that many milliseconds: it shortens its buffer,
which is 1000 ms unless `buffer` in `snapserver.conf` says otherwise. From the measured arrival times follows for each client *i*:

```
new_i = current_i + (arrival_i − earliest arrival)
```

The client that arrives first keeps its value; the others are moved forward. PiDash accepts 0 up
to the buffer minus 200 ms, so that enough buffer remains; with the usual buffer that is 0 to 800 ms.

## Procedure

1. Put the microphone at the same distance from the speakers, or measure one after the other at the same
   distance.
2. Start recording and call `POST /api/v1/audio/calibrate`.
3. Determine the arrival time per client and calculate the new values. `GET /api/v1/audio/sync` shows the
   current ones.
4. Set each value with `POST /api/v1/audio/sync`.
5. Measure again to check.

A key for the calls is created with `sudo pidash key add <name>`:

```sh
curl -X POST -H "Authorization: Bearer $KEY" http://pidash.local/api/v1/audio/calibrate
curl -H "Authorization: Bearer $KEY" http://pidash.local/api/v1/audio/sync
curl -X POST -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"id":"geb-bt","latency_ms":140}' http://pidash.local/api/v1/audio/sync
```

## Endpoints

| Endpoint | Success | Errors |
|---|---|---|
| `POST /api/v1/audio/calibrate` | 202 `{"duration_s":0.813,"status":"calibration click started"}` | 409 too close to an event |
| `GET /api/v1/audio/sync` | 200 `{"baseline":{"<id>":{"latency_ms","ts"}}\|null,"clients":[{"connected","gone_s","host","id","latency_ms","name","own","state"}]}` | 503 snapserver not reachable |
| `POST /api/v1/audio/sync` `{"id","latency_ms"}` | 200 `{"id","latency_ms"}` | 400 outside the limits above, 404 unknown client, 409 not connected, 503 |
| `DELETE /api/v1/audio/sync/{id}` | 204 | 404 unknown client, 409 connected or a speaker of the device, 503 |

`state` is `connected`, `double` (a Snapweb client that PiDash mutes because a native client plays on the same
machine), `missing` (not connected, and nothing plays in its place) or `stale` (a Snapweb client that is not
connected while its machine plays through another client). `gone_s` is the number of seconds since snapserver
last saw a client that is not connected, otherwise `null`. `own` is `true` for the speakers PiDash plays
through itself (`geb-bt` and the further speakers of the device). See
[Clients of snapserver](audio.md#clients-of-snapserver).

After a 503 from `POST` the value may already be stored; PiDash then sets it as soon as snapserver answers.
`DELETE` removes a client that is not connected from snapserver. Its stored latency stays, and is set again
if the client ever returns. A speaker of the device (`own`) cannot be removed.

`duration_s` is the length in seconds. The answer also has it as `dauer_s`; that name is deprecated.

## Where the values live

- snapserver stores the latency of each client in `/var/lib/snapserver/server.json`.
- PiDash stores the value set through the API in its database (key `sync_baseline`, called baseline). That
  one counts: if a connected client has another latency in snapserver, for example after snapserver lost its
  state, PiDash sets the stored value again within seconds. A client that never got a value through the API
  keeps whatever snapserver has.

Settings → Speakers shows both. It does not show whether the clients play in time: that is only known after a
measurement as described above.

PiDash talks to snapserver over JSON-RPC on `127.0.0.1:1705` with `Server.GetStatus`, `Client.SetLatency`,
`Client.SetVolume` and `Server.DeleteClient` (`src/plugins/snapcast/snapctl.rs`, `care.rs`).
