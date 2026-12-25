# Changelog

What changes for the people who use PiDash, newest version first. The packages carry the same entries in short
(`%changelog` in `packaging/rpm/pidash.spec`).

## 0.13.4

- **Bluetooth:** a speaker with a microphone could connect as a telephone headset; music and the call to prayer were then silent. PiDash now connects speakers for music only. On a device that is already running this applies after a restart.
- **Radio:** 74 Swiss stations. The stations are in the groups Switzerland and 90s, and one group is open at a time.
- **Displays in portrait:** channel and volume stand below the Live TV picture, as in landscape.
- **App:** larger navigation in the header, without the line below the logo.

## 0.13.3

- **IKEA lamps:** the color and saturation sliders failed with "Lights are offline", because the hub only takes both values together. They work again.
- **Lamps:** if the hub refuses a setting, PiDash says so instead of calling the lamps offline.

## 0.13.2

- **Devices:** a tab for each kind you have: lamps, plugs, sensors, remotes, desk and displays.
- **Player:** playlists, radio, Live TV and the songs played last are tabs below the player.
- **Home:** the favorites stand two side by side.

## 0.13.1

### New

- **Player:** the large player comes first on its page, and the volume is in the header, in percent.
- **Appearance:** choose the color of the app. The fonts Onest, Geist and Figtree are new, and the fonts are listed one
  below the other.
- **Manage devices** lists the displays too.

### Corrected

- **Prayer times:** the next prayer and the bar that leads to it are right on nights when Maghrib or Isha is after midnight.
- **Sunrise TV:** the browser extension updates itself, and its window says why there is no wall instead of staying blank.
  PiDash reports an outdated extension on a screen as a problem.
- **Lamps:** an IKEA hub or Hue bridge that is gone no longer takes the lamps of the other along.
- **Calendars:** an alarm no longer renames or shortens its event, and a series that ends on a bare date is shown.
- **Weather** also works at places outside the area of the Swiss weather model.
- **Player:** the sleep timer, a station that is gone and a pause during a call to prayer show on every open page.
- **Playlists:** a database error no longer blocks the listing of playlists for a minute.
- **Sign-in:** a refused API key is told why.
- **Problems** are checked again as soon as the settings change, and storage that can only be read is one of them.
- Clearer messages when a display, a lamp or a video does not work, and corrections to the layout on the phone.

## 0.13.0

The first public version.

PiDash turns a Raspberry Pi 5, or a computer with AlmaLinux or Rocky Linux 10, into a wall display and a sound system
for the home. It calculates the prayer times on the device, plays the call to prayer on your speakers, and plays your
music in between. You control it from the browser of any phone or computer in your home network. It needs no cloud
account.

### What it does

- **Clock, radio and your own music** are the core. Everything else is a feature with a switch under
  Settings → Features; what is off starts nothing and keeps its settings and data.
- **Prayer times:** calculated on the device, with a choice of calculation methods, the call to prayer with the supplied
  recordings or your own, and a Friday program.
- **Sound in several rooms:** the same sound in sync on several speakers and in the browsers of the wall displays, through
  Snapcast. Bluetooth, HDMI, USB and sound cards work as speakers.
- **YouTube:** search, and playlists that are downloaded to the device.
- **Live TV:** television stations and YouTube videos on the wall displays, with the sound on your speakers; the live
  picture from Mecca during a call to prayer and on Friday mornings; Sunrise TV with your own subscription.
- **Home:** IKEA lights, motion sensors and climate through a DIRIGERA hub, Philips Hue lights, Samsung displays that
  switch on and off, and the next move of a standing desk.
- **Weather and calendars:** the forecast for your place, and appointments from Google, Outlook, Apple and other iCal
  sources, read-only.
- **Wall displays:** the device's own screen and any tablet or computer you pair, in landscape or portrait.
- **English and German** in the whole interface.
- **An HTTP API** with keys for other programs, for example a Stream Deck.

### Installing and keeping it up to date

- A ready-made image for the Raspberry Pi 5, offered through Raspberry Pi Imager, and packages for AlmaLinux 10 and Rocky
  Linux 10 on aarch64 and x86_64.
- A setup that starts with a code only the device shows, then asks for your place, plays a test sound and offers
  calendars, screens and devices.
- Signed packages from a signed package source. PiDash looks for a new version once a day and installs it when you say
  so; a version that does not run properly is rolled back by the device.
- Security updates of the system install themselves on a device set up from the image.
- Backup and restore of settings, playlists and history from the interface.
- On the image, an owner who is locked out gets back in with a file on the boot partition: an SSH key, or a reset of
  the account.

### Good to know

- PiDash is made for the home network and speaks plain http. Do not make it reachable from the internet; see
  [SECURITY.md](SECURITY.md).
- The default calculation of the prayer times is tuned to tables used in Switzerland. Elsewhere, choose your method in
  the settings; see [configuration](docs/configuration.md#settings).
- The image is tested on the Raspberry Pi 5. It also contains what a Raspberry Pi 4 needs, but was not tested there.
