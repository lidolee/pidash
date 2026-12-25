# When something goes wrong

Start in the interface: PiDash lists known problems with advice behind the status at the top of the page. This page is for what
the interface cannot solve. The commands run in a terminal on the device, as root: over [SSH](install.md#ssh) on the image, with
`sudo -i` on a system you installed yourself.

Steps marked "Not yet tested on the image" follow from the scripts and the manuals of the programs.

## An update failed

Updates are installed by `pidash-update.service`, a root service of its own. It writes what it does to
`/var/lib/pidash-update`, and the interface shows these files under **Settings → Update and backup**:

| File | Content |
|---|---|
| `state.json` | What runs now: `checking`, `downloading`, `installing`, `verifying`, `rolling_back`, `system_before`, `system_installing`, `system_waiting`, `restarting` or `idle`. `system_before`: security updates are downloaded and wait, for up to four hours, until no prayer is near. `system_waiting`: updates are installed and the restart waits, for up to three hours, until no prayer is near |
| `check.json` | Result of the last search: `available`, `current`, `no_repo` or `error`, with the installed and the offered version |
| `last.json` | Result of the last update of PiDash: `ok`, `failed`, `rolled_back` or `rollback_failed`, with both versions and a sentence |
| `system-check.json` | Number of waiting system updates, and whether a restart of the device is due |
| `system-last.json` | Result of the last system update: `ok`, `failed`, `interrupted` or `restart` |
| `pending` | Exists only while PiDash is being installed. If the power fails then, the service finds the file at the next start and finishes or undoes the update by itself. Do not delete it |
| `rpms/` | The packages of the installed version, kept for a rollback. Readable by root only |

```sh
cat /var/lib/pidash-update/*.json
journalctl -b -u pidash-update
```

### What the result means

| `last.json` | What happened | What to do |
|---|---|---|
| `failed` | The update was not installed. Every sentence but one says that nothing was changed; "The update was interrupted" means that the power failed and the service could not read what it had started | Read the sentence. Most causes pass: no internet, a prayer is near. Then start the update again |
| `rolled_back` | The new version was installed, did not run properly or did not install completely, and the previous version is running again | Nothing is broken. Collect the [logs](#collecting-logs) before the next restart and open an issue. Starting the update again installs the same version again |
| `rollback_failed` | The new version did not work, and going back failed too. The state of the device is unclear, so the service has kept every package in `rpms/` | See below |

System updates cannot be rolled back. `failed` and `interrupted` mean: start them again. `restart` means: restart the device
when it suits you.

### After `rollback_failed`

1. Look at what is installed. The four names are the packages an update replaces; those that are installed must all have the
   same version:

   ```sh
   rpm -q pidash pidash-screen pidash-lights pidash-youtube
   ```

2. Look whether PiDash runs. The second command is the check of the updater itself: it waits for up to two minutes and
   answers `0` when PiDash was healthy five times in a row.

   ```sh
   systemctl status pidash
   /usr/libexec/pidash/pidash-update.sh health; echo $?
   ```

3. If the versions are the same and PiDash is healthy, nothing more is needed. The next update starts from this state.
4. Otherwise install one version by hand. `rpms/` holds the files of the previous and of the new version, named
   `NAME-VERSION-RELEASE.ARCH.rpm`. Choose one version and install all of its files together. This is the last step the
   updater itself tries:

   ```sh
   ls /var/lib/pidash-update/rpms
   rpm -U --oldpackage --replacepkgs /var/lib/pidash-update/rpms/pidash*-0.13.0-1.el10.*.rpm
   systemctl restart pidash
   ```

   Replace `0.13.0-1.el10` with the version and release from the list. Not yet tested on the image by hand; the updater
   runs the same command with the same files (`rollback` in `packaging/libexec/pidash-update.sh`).
5. If rpm refuses, keep its output and the [logs](#collecting-logs) and open an issue. Your data in `/var/lib/pidash` is not
   touched by any of this. The last resort is a [new card with your backup](#restoring-a-backup-onto-a-new-card).

### The interface says that the update service did not answer

The service is started by `pidash-update.path`. Look whether it is active, and start it:

```sh
systemctl status pidash-update.path
systemctl enable --now pidash-update.path
```

## Restoring a backup onto a new card

A backup file is made under **Settings → Update and backup → Download backup**, and every day by itself if
[`PIDASH_BACKUP_COPY_DIR`](configuration.md#backup) is set. Its name ends in `.pidash-backup`. The daily copies of the database
in `/var/lib/pidash/backup` are not backup files: the interface does not accept them.

1. [Write the image](install.md#raspberry-pi) to the new card, start the device and [create an account](install.md#create-your-account).
   The account is new: a backup contains none.
2. If the backup comes from a newer version than the image, [update PiDash](install.md#updates) first. Otherwise the file is refused
   with "This backup was made by a newer PiDash version."
3. Open **Settings → Update and backup → Restore from file …** and choose the file. PiDash asks for the password again if you
   entered it more than 15 minutes ago, checks the file and shows what it contains.
4. Confirm. PiDash restarts and uses the restored data. It refuses while a call to prayer is near, like an update; try
   again afterwards.

What comes back, and what you set up again:

| Comes back | Set up again |
|---|---|
| Settings, including the place and the prayer times | Account, paired screens and API keys |
| Playlists, favorites, history | Connected Google and Outlook calendars |
| Calendar links | IKEA and Philips Hue hubs: pair them again |
| Which features are switched on | Bluetooth speaker: connect it again under **Settings → Speakers** |
| | Your own prayer sounds in `/var/lib/pidash/assets` |
| | What you changed outside PiDash: Wi-Fi, SSH key, drop-ins such as `20-hosts.conf`, Chrome for the device's own screen |

The music files are not in the backup. With the YouTube feature on, the songs of the playlists are downloaded again by
themselves; that takes a while.

The page keeps a copy of the state before the restore: **Download state before last restore**.

## Passing the device on

`sudo pidash login-reset` is made for a [forgotten password](install.md#forgot-the-password) on a device without a screen,
not for a new owner. It removes:

- the account, and with it all signed-in browsers, paired screens and API keys,
- the connected calendar accounts,
- the keys and addresses of the IKEA and Philips Hue hubs. Pair them again afterwards.

It keeps everything else, and that is personal too: the settings with your place, the playlists, the music, the history, the
calendar links in `calendars.txt`, the lamp groups in `groups.json`, the daily copies of the database, the Wi-Fi password, the Bluetooth pairing and SSH keys.

So before you give the device away, **write the image again** ([step 1 of the installation](install.md#1-write-the-image)).
The image is smaller than the drive, so writing it does not overwrite everything that was stored there, and PiDash encrypts
nothing. If the old data must not be recoverable, erase the whole drive first or keep it.

Also remove the device where it was connected: in the Google or Microsoft account, in the apps of IKEA and Philips Hue, and
from the list of your router.

## Collecting logs

On the image, logs are kept in memory only, to spare the card, and at most 64 MB of them
(`/etc/systemd/journald.conf.d/50-pidash.conf`). **After a restart of the device they are gone**, so collect them before you
restart. A system you installed yourself keeps logs the way it is set up.

This writes everything that helps with a report into one file:

```sh
{
  rpm -qa 'pidash*' 'snap*' | sort
  getenforce
  systemctl --failed --no-pager
  curl -sS --max-time 10 http://localhost/healthz; echo
  cat /var/lib/pidash-update/*.json
  ls -l /var/lib/pidash-update /var/lib/pidash-update/rpms /var/lib/pidash/plugins-off
  journalctl -b --no-pager -u pidash -u pidash-update -u pidash-plugins -u snapserver \
    -u pidash-screen -u pidash-bt-autoconnect -u pidash-speaker -u pidash-wifi -u pidash-boot-access
  journalctl -b --no-pager _SYSTEMD_USER_UNIT=geb-route.service _SYSTEMD_USER_UNIT=geb-unroute.service \
    _SYSTEMD_USER_UNIT=geb-snapfeed.service _SYSTEMD_USER_UNIT=geb-snapclient.service \
    _SYSTEMD_USER_UNIT=dirigera-daemon.service
  journalctl -b --no-pager -g 'avc:.*denied'
} >/tmp/pidash-report.txt 2>&1
```

| Part | What it shows |
|---|---|
| `rpm -qa` | The versions of all packages of PiDash and of Snapcast |
| `/var/lib/pidash-update` | The [state of the updater](#an-update-failed) |
| `/var/lib/pidash/plugins-off` | One empty file for every feature that is off |
| `-u pidash …` | The service, the updater, the root helper that starts and stops units, Snapcast, the browser on the device's own screen, the choice and the reconnect of the Bluetooth speaker, and what was read from the boot partition |
| `_SYSTEMD_USER_UNIT=…` | The units of the user `pidash`: the audio chain of Snapcast and the lamp service |
| `-g 'avc:.*denied'` | What SELinux refused. The image runs without `auditd`, so these messages are in the journal. Where `auditd` runs, use `ausearch -m AVC -ts boot` instead |

To look at the units of the user `pidash` directly: `systemctl --user -M pidash@ status 'geb-*' dirigera-daemon`.

Not yet tested on the image.

**Read the file before you send it.** PiDash logs the method, path and status of a request, never its query or headers, but
other lines can contain names of your network, addresses of devices and titles of what you played. Remove what you do not
want to publish, and never post calendar links.

To keep logs across restarts while you look for a fault (not yet tested on the image):

```sh
rm /etc/systemd/journald.conf.d/50-pidash.conf
mkdir -p /var/log/journal
systemctl restart systemd-journald
```

## Memory

There is no measured minimum yet. The image keeps this in memory instead of on the card:

| What | Where | How much |
|---|---|---|
| Logs | `/run/log/journal` | At most 64 MB |
| `/tmp`, also the private one of the service | `tmp.mount` | yt-dlp unpacks itself there at every start, 88 MB according to the build script of the image. The limit is the one of systemd, half of the memory |
| Picture of Live TV and Mecca | `/run/pidash/livetv` | The segments of about the last 30 seconds |
| Cache of the browser on the device's own screen | `/run/pidash-screen/cache` | At most 100 MB, and only when the system is on an SD card |
| Swap | zram | Compressed memory instead of a file on the card |

With packages on your own system only the two lines below `/run` apply; `/tmp`, logs and swap are as your system has them.

## Bluetooth on a system you installed yourself

`pidash` recommends the Bluetooth service `bluez`, so dnf installs it by default. The image also starts it; on your own system
you do. The first line is only needed if you left out the recommended packages:

```sh
dnf install bluez
systemctl enable --now bluetooth
systemctl start pidash-bt-autoconnect.timer
```

`bluez` comes from BaseOS and brings `bluetoothctl`. The timer that reconnects the speaker only starts when
`bluetooth.service` exists, hence the last line; after the next restart of the device it starts by itself. For the sound the image has nothing but PipeWire, which
`pidash` recommends and dnf therefore installs by default. Then pair the speaker as described under
[Add things](install.md#add-things).

Not yet tested on a computer with a Bluetooth adapter.
