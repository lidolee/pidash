# Configuration

Almost everything is set in the browser under **Settings**. The files below are for the rest: values that must not
be changeable from the network, and automated installations.

| File | Content | Owner |
|---|---|---|
| `/var/lib/pidash/pidash.toml` | [Settings](#settings) from the interface | PiDash |
| `/etc/pidash/audio.conf` | [Speaker and audio output](#audio) | root |
| `/etc/systemd/system/pidash.service.d/*.conf` | [Environment variables](#environment-variables) | root |
| `/var/lib/pidash/calendars.txt` | [Calendar links](#calendar-links), optional | PiDash |
| `/etc/pidash/snapserver.conf` | Snapcast | root |
| `/etc/pidash/google.json` | [Google Calendar](google-calendar.md), optional | root |

## Settings

PiDash writes this file itself. If you edit it by hand, restart the service afterwards:

```sh
sudo systemctl restart pidash
```

PiDash keeps the last good version as `pidash.toml.good`. A damaged file is saved as `pidash.toml.bak` and replaced by that
version, or by the defaults if there is none. `/usr/share/pidash/pidash.toml.example` is a template.

| Key | Default | Meaning |
|---|---|---|
| `language` | `""` | Language of the app: `en`, `de`, `it`, or empty for the language chosen on the sign-in page |
| `screen_language` | `"en"` | Language of the wall displays: `en`, `de` or `it`. The first setup of a new device sets it to its own language |
| `place` | `""` | Name shown for the place |
| `latitude`, `longitude`, `timezone` | see below | Place for prayer times and weather |
| `calculation` | `""` | Calculation method; empty for the angles below |
| `fajr_angle`, `isha_angle` | `16.2` | Angles of the sun, 0 to 30 degrees |
| `madhab` | `"shafi"` | Asr: `shafi` or `hanafi` |
| `high_latitude` | `false` | Adjusts Fajr and Isha where the summer night is too short for the angles |
| `adj_fajr`, `adj_sunrise`, `adj_dhuhr`, `adj_asr`, `adj_maghrib`, `adj_isha` | `0`, `-1`, `3`, `3`, `2`, `0` | Corrections in minutes, −180 to 180 |
| `enable_fajr`, `enable_dhuhr`, `enable_asr`, `enable_maghrib`, `enable_isha` | `true` | Play the call to prayer |
| `enable_salawat` | `true` | Play salawat after the call to prayer |
| `enable_friday_morning`, `friday_morning_time` | `true`, `"06:00"` | Recording on Friday morning |
| `enable_friday_after_dhuhr`, `friday_after_dhuhr_minutes`, `friday_after_dhuhr_playlist` | `true`, `60`, `"nasheed"` | Switch to a playlist after Dhuhr on Fridays; minutes 0 to 720 |
| `show_mecca_live`, `mecca_url`, `mecca_friday_until` | `true`, a YouTube channel, `"16:00"` | Silent live picture from Mecca during the call to prayer and on Fridays |
| `volume_percent` | `80` | Volume of PiDash's own output |
| `native_audio` | `false` | Browsers stay silent because the screens run their own `snapclient`, see [audio](architecture/audio.md#browsers) |

A new device starts without a place: coordinates 0/0, time zone UTC and `high_latitude` on. The setup asks for the
place.

**The default calculation is made for Switzerland.** Until you choose another one, every device calculates with PiDash's
own method, wherever it stands: the sun 16.2° below the horizon for Fajr and for Isha, Asr by the earlier rule (`shafi`),
and the corrections of the table above: sunrise 1 minute earlier, Dhuhr and Asr 3 minutes later, Maghrib 2 minutes later,
Fajr and Isha unchanged. Angle and minutes were chosen to match prayer tables used in Switzerland. They are not the
method of any authority, and PiDash does not pick a method by country.

If you live elsewhere, or follow another table, choose your method under **Settings → Prayer Times → Fajr and Isha
calculation**, or in the setup with **Change** next to the calculation. A method brings its own angles and corrections and
replaces those above; "Your own angles" lets you enter them yourself. Compare the result with the table of your mosque.
The available methods and their sources are in `src/calculation.rs`.

## Audio

`/etc/pidash/audio.conf` accepts two keys, without quotes or spaces. Restart the device after a change.

| Key | Meaning |
|---|---|
| `PIDASH_BT_MAC=02:00:00:00:00:01` | Bluetooth speaker to connect and reconnect. Normally not needed: **Settings → Speakers → Connect speaker** does it. An address here wins over the one chosen there. With neither, PiDash uses any connected Bluetooth speaker, or the sound card |
| `PIDASH_OUTPUT=pipewire` | Audio path: `pipewire` (default) or `direct`, see [audio](architecture/audio.md#direct-output) |

The file must belong to root, because scripts running as root read it.

## Environment variables

Put them in a drop-in that belongs to root. A commented example is `/usr/share/pidash/examples/20-hosts.conf.example`:

```ini
# /etc/systemd/system/pidash.service.d/20-hosts.conf
[Service]
Environment=PIDASH_ALLOWED_HOSTS=dashboard.home.arpa
```

```sh
sudo systemctl daemon-reload && sudo systemctl restart pidash
```

### Access

| Variable | Meaning |
|---|---|
| `PIDASH_ALLOWED_HOSTS` | Additional host names under which PiDash may be opened, separated by commas. IP addresses, `localhost` and the device's own name always work |
| `PIDASH_API_TOKEN` | Works like an [API key](api.md#sign-in-and-api-keys). A key from `pidash key add` is better: it can be removed on its own. Wrong attempts are not limited, so use at least 32 random characters: `openssl rand -hex 32` |
| `PIDASH_EXTENSION_IDS` | Only these browser extensions may use an API key, separated by commas. Without the variable, any extension with a key; set but empty, none |
| `PIDASH_GOOGLE_CLIENT` | Client file for [Google Calendar](google-calendar.md). Default `/etc/pidash/google.json` |
| `PIDASH_MICROSOFT_CLIENT_ID` | App ID for signing in to Outlook calendars |

### Backup

| Variable | Meaning |
|---|---|
| `PIDASH_BACKUP_DIR` | Daily database backups. Default `/var/lib/pidash/backup` |
| `PIDASH_BACKUP_COPY_DIR` | Also store a complete backup file on a second drive every day. Off by default; example in `40-backup-copy.conf.example` |

### Paths and development

The package sets these where they differ from the built-in value.

| Variable | Built-in value | Meaning |
|---|---|---|
| `PORT` | `80` | Port of the web server, see [another port](#another-port) |
| `PIDASH_CONFIG` | `/boot/firmware/pidash.toml` | Settings file; the package uses `/var/lib/pidash/pidash.toml` |
| `PIDASH_DB` | `data/broker.db` | Database; the package uses `/var/lib/pidash/broker.db` |
| `PIDASH_MEDIA` | `web/media` | Music library and background video |
| `PIDASH_ASSETS` | `assets` | Your own prayer sounds |
| `PIDASH_FONTS` | `web/fonts` | Fonts |
| `PIDASH_CALENDARS` | `calendars.txt` | Calendar links |
| `PIDASH_YTDLP` | `yt-dlp` | Program for YouTube |
| `PIDASH_FFMPEG` | empty | Folder with ffmpeg and ffprobe; empty for the search path. The package uses `/usr/libexec/pidash/bin` |
| `PIDASH_SNAPSERVER_CONF` | `/etc/pidash/snapserver.conf` | Where PiDash reads the settings of snapserver |
| `PIDASH_UPDATE_DIR` | `/var/lib/pidash-update` | State of the updates |
| `PIDASH_DEV_STATIC` | empty | Read the interface from this folder instead of the binary |
| `RUST_LOG` | `info` | Log level, for example `pidash=debug` |

#### Another port

Set `PORT` with `Environment=` in the drop-in, not in a file that `EnvironmentFile=` names: the updater, the browser on the
device's own screen and `sudo pidash setup-code` read it from the unit. Two things keep port 80, and
their files belong to root:

- The device announces itself in the network with port 80. Change `<port>` in `/etc/avahi/services/pidash.service`.
- The browser on the device's own screen takes the extension for Sunrise TV from port 80. Change `update_url` in
  `/etc/opt/chrome/policies/managed/pidash.json` for Chrome and in `/etc/chromium/policies/managed/pidash.json` for
  Chromium, which the screen uses as long as Chrome is not there.

On a device with its own screen, the browser keeps the old address until it starts again. Restart it after PiDash:

```sh
sudo systemctl restart pidash-screen
```

## Calendar links

Calendars are normally connected under Settings → Calendars. For automated installations, `calendars.txt` takes one iCal
address per line. These links are secret: anyone who knows one can read the calendar.

## Data and backup

Everything that belongs to a device is in `/var/lib/pidash`:

| Path | Content |
|---|---|
| `broker.db` | Playlists, history, account, paired screens, state |
| `pidash.toml` | Settings |
| `calendar-accounts.json` | Calendar links and access, readable only by PiDash |
| `media/` | Downloaded music |
| `assets/` | Your own prayer sounds |
| `backup/` | Daily copies of the database |

PiDash copies the database every day, as soon as the clock is right, and keeps the seven newest. They are on the same
drive, so they help against a damaged file, not against a failed card. For that, download a backup under Settings →
Update and backup, or set `PIDASH_BACKUP_COPY_DIR`.

A backup file contains settings, playlists, favorites, history and the links from `calendars.txt`. It does not contain the account, paired
screens, keys, connected calendars or the music itself; the songs are downloaded again. Because of the history and
the calendar links, store it safely.
