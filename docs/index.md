# PiDash documentation

PiDash shows prayer times and appointments on a wall display and plays the call to prayer and music in the home. It runs on one device in
your home network.

![The PiDash wall display: date, clock and weather on top, the song that is playing and the volume, below them the six prayer times of the day and the upcoming appointments](images/wall-display.png)

## Using PiDash

- [Installation](install.md): Raspberry Pi image, packages, first steps, updates
- [Configuration](configuration.md): settings, audio, environment variables, backup
- [Connecting Google Calendar](google-calendar.md)
- [When something goes wrong](troubleshooting.md): failed updates, restoring a backup, a new owner, logs
- [Security](../SECURITY.md): what is protected, and what is not

## Developing PiDash

- [Development](development.md): build, tests, conventions, packages
- [Contributing](../CONTRIBUTING.md)
- [HTTP API](api.md)
- [Translations](i18n.md)
- [Design guide](design.md)
- [Releases](release.md): signing keys, one-time setup, each version

## How it works

- [Architecture overview](architecture/overview.md): processes, start-up, modules
- [Audio path](architecture/audio.md)
- [Multi-room sync](architecture/multiroom-sync.md)
- [Wi-Fi setup](architecture/wifi-setup.md)
- [Media library](media-library.md)
- [Plugin architecture](architecture/plugins.md): the contract, what each plugin needs, the rules
