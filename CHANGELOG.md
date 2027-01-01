# Changelog

What changes for the people who use PiDash, newest version first. The packages carry the same entries in short
(`%changelog` in `packaging/rpm/pidash.spec`).

## 0.20.0

### Added

- **The sound of a YouTube tab on the speakers.** The browser extension (`extensions/youtube/`, version 1.2.0) has a new
  button "Play on the speakers now". The video keeps playing in your browser, with your own account, and the extension
  sends its sound to PiDash as it plays: it comes out of every speaker, like a radio station. PiDash fetches nothing from
  YouTube for it, so a "bot check" of YouTube does not stop it, and nothing is stored on the device. The wall displays
  show the picture to it, silent and in step with the speakers; a video whose owner does not allow embedding plays
  without its picture.
- What to know: the computer and the tab must stay open while it plays, and the tab itself is silent meanwhile. One tab
  at a time. It ends when you stop it, choose another source in PiDash or close the tab.
- **Videos from YouTube are kept on the device.** A saved video of Live TV that is not a live stream is fetched to the
  disk, and from then on it plays from there: at once, without asking YouTube, also while YouTube refuses the device
  ("bot check") or the internet is down. PiDash fetches the saved videos one after the other in the background; when
  YouTube refuses, it waits and tries again by itself. A video that is played before it was fetched is copied while it
  plays. The list says which videos are on the device.
- **A hit of the search on the "YouTube" tab plays through PiDash itself**: picture on the wall displays, sound on the
  speakers, and the video is added to Live TV and kept. The link to a playlist, pasted into the search field, adds all
  its videos (at most 200). A pasted link to one video still plays in YouTube's own player on the displays.
- A video nobody played for half a year is removed from the disk (it stays in the list and is fetched again when it is
  played). Removing a video from the list removes its file. The files are in the folder `videos` of the media folder.
- `POST /api/v1/livetv` takes `title` (then YouTube is not asked for the name) and `play`; new `POST /api/v1/livetv/list`
  for a playlist; the list has `stored`.

### Changed

- yt-dlp 2026.12.12 (was 2026.10.26), and PiDash hands it the Node.js of the system as its JavaScript runtime. Without
  one yt-dlp warned that formats from YouTube may be missing.

## 0.19.1

### Added

- **A pasted YouTube link plays at once.** Paste the address of a video into the field of the tab "YouTube" and it plays
  on the wall displays without any search. This also works while YouTube refuses the searches of the device for some
  hours ("bot check"); the tab says so next to that error.

## 0.19.0

### Added

- **A video from YouTube on every screen, in YouTube's own player.** The new tab "YouTube" of the player searches for a
  video and plays it on all wall displays, with picture and sound. Each display loads the video itself from YouTube;
  PiDash downloads nothing for it, and it needs no account, no cookies and no browser extension. Pause, 30 seconds back
  or forward and stop work from the app, and the displays stay together. The player closes one minute before a call to
  prayer and continues afterwards, as Sunrise TV does.
- What to know: the sound of such a video comes from the display that shows it, not from the speakers of PiDash. A
  display that may not start sound by itself plays silently until somebody taps it; the device's own screen may. A video
  whose owner does not allow embedding cannot be played this way, and the tab says so.
- Sunrise TV and a video from YouTube no longer show at the same time: opening one closes the other.

## 0.18.1

### Added

- **A station or Live TV that cannot be played is reported** as a problem as soon as PiDash is down to its slow attempts.
  After ten minutes without a break in that state PiDash returns to what played before: from Live TV to the station or
  playlist, from a station to the playlist. Shorter outages, a restart of the router for example, heal by themselves as
  before. Nothing is switched while paused or during a call to prayer.

### Fixed

- **Reading a YouTube playlist again keeps the songs added by hand.** It used to remove every song that is not in the
  playlist on YouTube. Songs from before this version all count as added by hand and are never removed by it. A song that
  slid behind the limit of 100 on YouTube is no longer removed either.
- **The picture from Mecca keeps trying during a call to prayer**, once a minute after the quick attempts, instead of
  waiting 15 minutes and missing the call.

## 0.18.0

### Added

- **PiDash looks after the players of Snapcast.** The delay set for a speaker or screen is kept by PiDash and set again
  whenever snapserver has lost it. PiDash does not measure whether the devices play in time; Settings → Speakers therefore
  says "delay set" where it used to say "in sync".
- **A screen with its own player no longer plays twice.** While a native `snapclient` is connected from a machine, the
  browser player of the same machine is muted, and unmuted again 10 seconds after the native one is gone.
- **Speakers and screens that stopped playing along are reported** as a problem after five minutes and listed as "not
  connected". This counts for players with a delay or a name of their own. They can be removed in Settings → Speakers; the
  speakers of the device itself cannot.
- Browser players that nobody set up and that were away for a week are removed from snapserver.
- API: `GET /api/v1/audio/sync` adds `state`, `gone_s` and `own`; new `DELETE /api/v1/audio/sync/{id}`.

### Changed

- **Choosing another playlist or station empties the queue.** A queued song used to play later in the middle of another
  playlist. Queueing while a station or Live TV plays is refused with a message.

### Fixed

- After a restart while paused, the remembered song survives shuffle and reordering, "Next" skips it, and the player shows it
  right away.
- A power cut during a queued song continues with the playlist song that would have followed.
- "End of this song" no longer swallows the next Play. A new playlist without repeat starts as soon as its first song has
  arrived.
- A repaired song plays at once instead of after up to 10 minutes.
- Restarts and updates keep the position. Source, pause and the speaker level around a call to prayer are written to the disk
  at once, so a power cut right after does not bring back the old state.

## 0.17.2

### Changed

- **The app reloads by itself after an update.** It used to show a notice with a button. The notice now appears only while you are
  typing, a dialog is open or a command is running, and the app reloads as soon as that is done.

### Fixed

- While the first speaker is away, its Snapcast client now stops and starts again when the
  speaker is back. Through ALSA it kept running, so PiDash took an absent speaker for a present
  one and set its fixed volume only once.
- **Stuttering music with Snapcast:** `snapclient` cut into the music about 20 times a minute. That was measured on the device
  with its Bluetooth speaker and on two screens with their own `snapclient` on USB docks, so it was not Bluetooth: it was playing
  through PulseAudio (`--player pulse`). PiDash now starts `snapclient` on the ALSA device of PipeWire. With that the cuts did
  not occur in 14 minutes on the device. Other machines need the same change, see
  [audio](docs/architecture/audio.md#machines-with-their-own-snapclient).
- **The chosen Bluetooth speaker was ignored since 0.11.0:** `geb-route`, `geb-snapclient` and `geb-snapfeed` did not trust
  `/etc/pidash/audio.conf` and the speaker chosen in the web interface ("is not trusted" in the journal), because their sandbox
  shows files of root under another owner. `geb-snapclient` therefore took the first Bluetooth speaker it found and, without
  one after ten seconds, the sound card, and `PIDASH_OUTPUT=direct` did not stop `geb-route` and `geb-snapfeed`. The files are
  read again, and the sandbox stays.
- **The package `pipewire-alsa` is now required** whenever `snapclient` is installed. Without it PiDash still plays through
  PulseAudio and says so in the journal.
- **Double sound on a screen with its own `snapclient` after a power cut:** with `native_audio = true`, the wall display started
  its browser sound when the device did not answer yet. It now asks until the device answers and stays silent until then.

## 0.17.1

### Changed

- **Sources always play at full level.** You set the volume where the sound comes out: on the speaker and on the screens.
  Sunrise TV no longer has a volume of its own, and a level stored for it no longer counts. `POST /api/v1/sunrise/control` no longer
  takes `volume`. New installations start with `volume_percent = 100` instead of 80; a value of your own stays.

### Fixed

- **The volume always means the speaker.** While Sunrise TV was open, the slider in the app and the number on the wall display showed
  the volume of Sunrise TV (usually 100 %) and did not follow a knob or key that moves the speaker.

## 0.17.0

### Removed

- **Calendars from a file:** PiDash no longer reads `calendars.txt`. Calendars are connected only in the app, under
  Settings → Calendars. A calendar that came from the file disappears with this update: add it in the app. The file itself stays on
  the device and contains secret links, so delete it: `sudo rm /var/lib/pidash/calendars.txt`. The variable `PIDASH_CALENDARS` has
  no effect any more.
- **Calendar links in backups:** a backup file no longer contains the links from `calendars.txt`, and restoring an older backup
  no longer brings them back.

## 0.16.0

### Removed

- **Italian:** PiDash speaks English and German again, in the app, the setup, on the wall displays and in the browser extension for
  YouTube. A device that was set to Italian uses the language of your browser in the app and English on the wall displays.

## 0.15.0

### New

- **Live picture in the player:** while a station or a YouTube link of Live TV plays, the player in the app shows its picture, on Home
  and larger under Listen, in step with the sound of your speakers. The picture itself is silent. It is loaded only while you can see
  the player. Sunrise TV has no picture there: each screen plays it itself, with its own sign-in.

### Changed

- **Speaker switched off:** while the TV or sound card of the device plays in place of your Bluetooth speaker, the volume and the mute of
  PiDash act on it too, and so does the volume of the call to prayer. Afterwards it gets back the volume it had before.

### Corrected

- **Test sound of a call to prayer:** while PiDash does not know the correct time it plays nothing. The test buttons under
  Settings → Prayer now say so instead of looking as if they played.

## 0.14.0

### New

- **Italian:** the app, the setup, the wall displays and the browser extension for YouTube also speak Italian.
- **Bluetooth speaker:** connect it in the browser, in the setup or under Settings → Speakers. You no longer need a terminal for that.
- **Wi-Fi without a cable:** on a device made from the image, write name and password of your Wi-Fi into the file `wifi.txt` on the small
  drive of the card. This also works later, for a new router. If the new Wi-Fi does not work, PiDash returns to the one before. While
  there is no network, the screen says why and what to do. Devices made from an older image get this with the update.
- **Forgot your password?** The sign-in page lets you choose a new one with a code that only the screen connected to the device shows.
  Paired screens, calendars and settings stay.
- **Setup:** the screen connected to the device becomes a wall display by itself and takes over your language. Your place is found by postcode, in
  several languages and with small spelling mistakes, and mistakes in a field are explained in plain words.

### Changed

- **Speaker switched off:** while your chosen Bluetooth speaker is off, music and the call to prayer also play on the TV or sound card of the
  device, if it has one. As soon as the speaker is back, only the speaker plays.
- **Call to prayer:** another prayer sound no longer cuts it off, and a restart or an update waits until the salawat after it is over. A test
  sound is refused shortly before a call.
- **Player:** a song that you tap plays before those waiting in the queue, and music goes on while its playlist is being updated.
- **On the phone:** settings are larger and easier to tap. The app can be used with the keyboard alone, and a page that could not be loaded
  says so and lets you try again instead of looking empty.

### Corrected

- **Prayer times:** corrected for places where the sun does not rise or set on some days, and for places far from the middle of
  their time zone.
- **Calendars:** events that last several days end on the right day, and more kinds of repeating events are shown.
- **Sleep timer:** it survives a start at which the clock is not right yet, for example after a power cut.
- **Volume:** fast taps all count.
- **Radio:** the title of a song disappears when the song is over, and a saved station stays when it leaves the list.
- **Sunrise TV:** the program stays complete after a restart and on the days when the clocks change.
- **Displays:** they always come back on after PiDash has restarted them to repair the picture.
- **Backup:** a backup without calendars is restored completely.
- **Security:** the log warns about a `PIDASH_API_TOKEN` that is short enough to be guessed, and `sudo pidash …` no longer works on the data
  as root.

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
