# PiDash

[![CI](https://github.com/lidolee/pidash/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/lidolee/pidash/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/lidolee/pidash)](https://github.com/lidolee/pidash/releases/latest)
[![Documentation](https://img.shields.io/badge/docs-lidolee.github.io-0b6b52)](https://lidolee.github.io/pidash/)
[![License: GPL-3.0](https://img.shields.io/github/license/lidolee/pidash)](LICENSE)

Prayer times, appointments and music for the home: a wall display and a sound system on a Raspberry Pi 5.

PiDash calculates the prayer times on the device, plays the call to prayer on your speakers (Bluetooth, USB or the TV), and in between plays your
music. You control it from the browser of any phone or computer in your home network. It needs no cloud account.

![The PiDash wall display: date, clock and weather on top, the song that is playing and the volume, below them the six prayer times of the day and the upcoming appointments](docs/images/wall-display.png)

## Features

Everything is optional; the core is clock, radio, local music. Around it PiDash has sign-in, backup and updates. Each of the
following is a plugin inside the same program, with a switch under **Settings → Features**:

| Plugin | What it does |
|---|---|
| Prayer times | Calculates the times on the device and plays the call to prayer, with your own recordings if you like; Friday program |
| Snapcast | The same sound [in sync](https://github.com/badaix/snapcast) on several speakers and in the browsers of the wall displays |
| YouTube | Search, and playlists that are downloaded to the device |
| Live TV | Television stations and YouTube videos on the wall displays, with the sound on your speakers |
| Mecca | The live picture from Mecca during a call to prayer and on Friday mornings; needs the prayer times |
| Sunrise TV | Swiss television with your own subscription, in step on several wall displays |
| IKEA | Lights, motion sensors and climate through a DIRIGERA hub |
| Philips Hue | Lights through a Hue bridge |
| Weather | Forecast for your place on the wall displays |
| Calendar | Appointments from Google, Outlook, Apple and other iCal sources, read-only |
| Samsung displays | Switch them on and off over the network |
| Desk | Shows, skips and pauses the next move of a standing desk that a routine on a PC controls |

Some plugins need an optional package or a device; [the table in the plugin architecture](docs/architecture/plugins.md#what-each-plugin-needs-on-the-device)
says which.

The interface speaks English, German and Italian. An [HTTP API](docs/api.md) with keys serves other programs, for example a Stream Deck.

<p>
  <img src="docs/images/app-home.png" width="300" alt="The web app on a phone, start page: next prayer, the song that is playing with its controls, favorites and playlists">
  &nbsp;
  <img src="docs/images/app-listen.png" width="300" alt="The web app on a phone, player: what is playing, below it the search and tabs for playlists, radio, Live TV and the songs played last">
</p>

The wall display also fits a screen that hangs upright: [the same display in portrait](docs/images/wall-portrait.png).

## Install

**Raspberry Pi 5:** write the ready-made image to an SSD or card with [Raspberry Pi Imager](https://www.raspberrypi.com/software/), enter
your Wi-Fi in the file `wifi.txt` on it or connect a network cable, connect screen and power, and scan the QR code that appears.
Imager finds the image through the custom content repository `https://lidolee.github.io/pidash/os_list.json`, or takes it as a
file from the [releases page](https://github.com/lidolee/pidash/releases).

**AlmaLinux or Rocky Linux 10:**

```sh
sudo hostnamectl set-hostname pidash    # optional: the device then answers at http://pidash.local/
sudo dnf install https://lidolee.github.io/pidash/pidash-release.rpm
sudo dnf install pidash snapserver snapclient avahi
sudo systemctl enable --now pidash snapserver avahi-daemon
```

If a firewall is running, open it for the home network, and nothing on your router:

```sh
sudo firewall-cmd --permanent --add-service={http,mdns} --add-port={1704,1780}/tcp
sudo firewall-cmd --reload
```

Then open `http://pidash.local/` in a browser on the same network, or `http://` and the IP address of the device, and
create your account with the code that `sudo pidash setup-code` shows.

The [installation guide](https://lidolee.github.io/pidash/install.html) lists what you need and explains each step.

**To try it on your computer**, without audio (needs [Rust](https://rustup.rs)):

```sh
git clone https://github.com/lidolee/pidash.git
cd pidash
./scripts/dev.sh        # http://localhost:8080
```

## Documentation

**<https://lidolee.github.io/pidash/>**, with search. The same pages are in [docs/](docs/index.md).

- [Installation](docs/install.md) · [Configuration](docs/configuration.md) · [Security](SECURITY.md)
- [Architecture](docs/architecture/overview.md) · [HTTP API](docs/api.md) · [Development](docs/development.md)
- [Changelog](CHANGELOG.md)

PiDash is made for the home network. It has a sign-in, but it speaks plain http: do not make it reachable from the internet.

## Contributing

Bug reports, translations and code are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md). Please report vulnerabilities
[privately](SECURITY.md#reporting-a-vulnerability).

## License

[GPL-3.0](LICENSE). PiDash also contains work of others under their own licenses: ffmpeg and yt-dlp (their source code is attached to each
[release](https://github.com/lidolee/pidash/releases)), [hls.js](https://github.com/video-dev/hls.js) (Apache-2.0) and fonts under the SIL
Open Font License, whose texts are next to the fonts in [`web/fonts/`](web/fonts).
