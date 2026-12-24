# Installing PiDash

PiDash runs on one device in your home network. It needs no domain, no cloud account and no change to your router.

There are two ways:

- **[Raspberry Pi image](#raspberry-pi)**: a complete system with a wall display. Write it, plug it in, done.
- **[Packages](#existing-almalinux-or-rocky-linux-10)** for a computer that already runs AlmaLinux 10 or Rocky Linux 10.

## Raspberry Pi

### What you need

- **Raspberry Pi 5**. The image also contains everything for a Raspberry Pi 4, but we have not tested it there, so Raspberry Pi
  Imager offers it for the Pi 5 only; for a Pi 4, download the file as described in step 1. It does
  not start on a Raspberry Pi 3, Zero or older: [AlmaLinux 10 dropped them](https://github.com/AlmaLinux/raspberry-pi).
- **Power supply:** the [27 W USB-C supply](https://www.raspberrypi.com/documentation/computers/raspberry-pi.html) for the Pi 5, 15 W for
  the Pi 4.
- **Storage:** an SSD (M.2 HAT+ or USB) if you download a lot of music or watch video every day. Otherwise a microSD card of 32 GB or
  more is enough.
- **A screen** with a cable for **micro-HDMI**, on the port next to the power connector. Without a screen, use
  [`pidash setup-code`](#create-your-account).
- **A speaker:** Bluetooth, HDMI, USB or a sound card. The Pi 5 has no headphone jack; the Pi 4 has one.
- **Network cable**, or [Wi-Fi](#wi-fi).
- **Battery for the clock** (optional, Pi 5): the
  [rechargeable RTC battery](https://www.raspberrypi.com/documentation/computers/raspberry-pi.html) of Raspberry Pi.

> **After a power cut without internet there is no call to prayer** until the device has the right time again. Only a charged battery on the
> clock connector of the Pi 5 helps: the Pi does not know the time otherwise, and PiDash does not call at a wrong time. The image
> charges this battery. Do not connect one that cannot be recharged.

### 1. Write the image

In [Raspberry Pi Imager](https://www.raspberrypi.com/software/):

1. Choose your device.
2. Open **App Options → Content Repository → Use custom URL** and enter `https://lidolee.github.io/pidash/os_list.json`. PiDash then appears
   among the operating systems. Or download `pidash-pi-VERSION.img.xz` from the
   [releases page](https://github.com/lidolee/pidash/releases) and choose **Use custom**.
3. Choose the SSD or card. **Everything on it will be erased.**
4. Skip the settings that Imager offers. They do not apply to this image.

The system has no password and shows the dashboard instead of a login. Pairing a Bluetooth speaker and a few other things
need a terminal on the device, so now is a good moment to put your [SSH key](#ssh) on the drive. You can also do it later.

### 2. Start

Connect network, screen and power. The first start takes a few minutes and includes one restart. Then the screen shows
a QR code and a setup code. Continue with [Create your account](#create-your-account).

If the Pi does not start from an SSD, remove any card: by default it
[looks at the card first](https://www.raspberrypi.com/documentation/computers/raspberry-pi.html), then at NVMe, then at USB.

### Wi-Fi

After writing the image, open the file `user-data` on the small partition of the drive. Remove the `#` in front of the last
lines and enter name and password of your network. The file is only read at the very first start.

### SSH

The system has no password, so nobody can sign in, neither over the network nor at the device. To allow it for yourself,
connect the drive to another computer and copy your public key (for example `~/.ssh/id_ed25519.pub`) to the small partition
under the name `authorized_keys`. One key per line; a line starts with its type, such as `ssh-ed25519 AAAA…`. At its next
start the device adds the keys to those of `root`, deletes the file and notes in `pidash-access.txt` next to it what it
did. Then sign in with `ssh root@pidash.local`.

This works at every start, also on a device that has been running for months: switch it off, take the drive out, put
the file on it. An empty file named `reset-login` on the same partition removes the account, like
[`pidash login-reset`](#create-your-account). Whoever can do this holds the drive and could read and change everything on
it anyway; see [SECURITY.md](../SECURITY.md).

### Good to know

- To protect the card, logs, temporary files and the browser cache are kept in memory. After a restart, old logs are gone.
- [Live TV and similar pages](#video-on-the-devices-own-screen) need one more step on the device's own screen.

## Existing AlmaLinux or Rocky Linux 10

PiDash supports aarch64 and x86_64. On x86_64 the processor must support x86-64-v3 (Intel since Haswell, AMD since Zen; many Atom and
Celeron models do not).

The first package adds the package source and its two signing keys. dnf shows both keys and asks before it uses them:

```sh
sudo hostnamectl set-hostname pidash
sudo dnf install https://lidolee.github.io/pidash/pidash-release.rpm
sudo dnf install pidash snapserver snapclient avahi
sudo systemctl enable --now pidash snapserver avahi-daemon
```

This is enough for prayer times, radio and calendars. EPEL is not needed.

### Signing keys

Every package and the package source are signed with one of two keys. When dnf asks, compare what it shows with these fingerprints:

| Key | Fingerprint |
|---|---|
| In use | `D54EC69847EF442EACB513FCECDA76C90C22C12A` |
| Next | `1DE213C1CB2FCE848655AA3975039BD4A6EF71FC` |

dnf does not check the signature of the first package, because it comes as a file and brings the keys itself. To check it, and the
image, against what this project's own build produced, use the [GitHub CLI](https://cli.github.com):

```sh
curl -LO https://lidolee.github.io/pidash/pidash-release.rpm
gh attestation verify pidash-release.rpm --repo lidolee/pidash
sudo dnf install ./pidash-release.rpm

gh attestation verify pidash-pi-1.2.3.img.xz --repo lidolee/pidash
```

Optional packages:

| Package | For |
|---|---|
| `pidash-sounds` | Recordings of the call to prayer |
| `pidash-youtube` | Music from YouTube. Brings `pidash-ytdlp` |
| `pidash-ytdlp` | yt-dlp, also for the picture from Mecca and for Live TV stations on YouTube |
| `pidash-lights` | IKEA DIRIGERA and Philips Hue |
| `pidash-screen` | Wall display on this device's own screen |

dnf installs the first four together with `pidash`, because `pidash` recommends them. To leave them out, add
`--setopt=install_weak_deps=False` and name the ones you want.

`pidash-screen` needs packages from EPEL:

```sh
sudo dnf install epel-release
sudo dnf install --enablerepo=crb pidash-screen
```

On a Raspberry Pi with the plain AlmaLinux image, also append the content of `packaging/image/config.txt` to
`/boot/config.txt`. Otherwise the graphics driver does not load.

If a firewall is running:

```sh
sudo firewall-cmd --permanent --add-service={http,mdns} --add-port={1704,1780}/tcp
sudo firewall-cmd --reload
```

Do **not** open anything on your router. See [SECURITY.md](../SECURITY.md).

## Open PiDash

Try these addresses in a browser on the same network:

1. `http://pidash.local/`
2. `http://pidash/`, or with the domain of your router
3. the IP address, which your router shows in its device list

If the browser shows `unknown host`, add the name you used to
[`PIDASH_ALLOWED_HOSTS`](configuration.md#environment-variables).

A second device in the same network becomes `pidash-2.local`. Better give it a name of its own:
`sudo hostnamectl set-hostname pidash-office`.

## Create your account

You choose a user name and a password and enter the setup code. Only the device itself shows this code, so that nobody
else on your network can take it over first:

- on its own screen, or
- in a terminal on the device: `sudo pidash setup-code`

The code is valid for ten minutes; then a new one appears. The password travels through your network unencrypted, so use
one that you use nowhere else.

A guide then asks for your place, plays a test sound and offers calendars, screens and devices. You can skip each step,
continue on another phone, and open the guide again under **Settings → Help**.

Forgot the password? `sudo pidash login-reset` on the device removes the account, all paired screens, keys and connected
calendars. Then create a new account. Settings and music remain. On the Raspberry Pi image this also works
[without signing in](#ssh).

## Add things

**Bluetooth speaker.** The image has everything for it. On a system you installed yourself, first
[install the Bluetooth service](troubleshooting.md#bluetooth-on-a-system-you-installed-yourself). Then pair the speaker once in a
terminal on the device (on the Raspberry Pi image: over [SSH](#ssh)) with `bluetoothctl`:

```
scan on
pair 02:00:00:00:00:01
trust 02:00:00:00:00:01
```

Enter its address as `PIDASH_BT_MAC=` in `/etc/pidash/audio.conf` and restart the device.

**Your own call to prayer.** Copy `adhan.mp3`, `adhan_fajr.mp3`, `friday_morning.mp3` or `salawat.mp3` to
`/var/lib/pidash/assets/`. If a file is damaged, PiDash plays the supplied recording and shows a notice.

**More screens.** Open PiDash in the browser of a tablet or computer, choose to use it as a screen, and confirm its code
under **Settings → Screens**. It also plays sound. If it stands in the same room as the speaker, see
[multi-room sync](architecture/multiroom-sync.md).

**Lights.** Under **Devices**, choose **Add device**.

**Calendars.** Under **Settings → Calendars**, with an iCal link from Google, Outlook, Apple or others. To connect a Google
account instead of a link, see [google-calendar.md](google-calendar.md).

**No screen on the device?** `sudo systemctl disable --now pidash-screen`.

### Video on the device's own screen

Live TV, the live picture from Mecca and Sunrise TV need Google Chrome there. The Chromium from EPEL cannot decode H.264 video and has
no copy protection. This command lets the device download Chrome from Google and keep it up to date. By running it you accept
Google's terms:

```sh
sudo systemctl enable --now pidash-screen-chrome.timer
sudo systemctl restart pidash-screen        # when the download is finished
```

Other screens use their own browser and do not need this.

## Updates

PiDash looks for new versions once a day but never installs a new version of itself without you. You find both kinds under
**Settings → Update and backup**.

### PiDash

An update from the interface does not start close to a prayer. If PiDash does not run properly afterwards, the previous version
is restored automatically.

If the interface says that there is no package source, install `pidash-release` as described
[above](#existing-almalinux-or-rocky-linux-10).

If you once wrote `/etc/yum.repos.d/pidash.repo` yourself, it stays as it is and does not know new signing keys. To use the one of PiDash:

```sh
sudo mv /etc/yum.repos.d/pidash.repo.rpmnew /etc/yum.repos.d/pidash.repo
```

### System

These are the updates of AlmaLinux: kernel, libraries, programs. If they need a restart, the device restarts by itself, but not close to
a prayer. **There is no automatic way back.** Save a backup first.

**Security updates install themselves** on a device set up from the image. PiDash asks for them once a night, between 02:00 and 05:00
in the time zone of its settings, at a moment when nothing plays and no prayer is near. The device then installs the updates that
AlmaLinux marks as closing security holes, and every update of the kernel and firmware of the Raspberry Pi: their source does not mark
which updates close security holes. Nothing else is installed. It waits for up to four hours until PiDash says that nothing is in the
way, and restarts afterwards if the update needs it. PiDash itself and Snapcast are never updated this way. If such updates wait for
more than a week, the page says so.

If PiDash has not got them in for three days, because it does not run or something plays every night, a timer of the system does it
instead, at some time between 02:30 and 04:00 UTC. It still waits for a prayer to pass, but not for music to end. PiDash cannot hold
these updates back for good: when the timer asks, or once they wait for more than a week, they are installed after the four hours
even if PiDash still says that something is in the way.

```sh
sudo systemctl disable --now pidash-update-auto.timer   # turn it off
sudo systemctl enable --now pidash-update-auto.timer    # turn it on, also on a system you installed yourself
```

In a terminal, `sudo dnf upgrade` installs both kinds, without the check and the way back for PiDash. To return to an earlier version of
PiDash by hand: `sudo dnf downgrade pidash`. The last versions stay available.

## If something does not work

| Problem | What to do |
|---|---|
| Something is wrong | PiDash lists known problems with advice behind the status at the top of the page |
| No sound | The test sound in the setup guide explains what is missing |
| Page does not open | Use the IP address. Is the phone in the guest network? |
| No way to sign in on the Raspberry Pi image | Put your key on the drive as [`authorized_keys`](#ssh). If `ssh` still refuses, read `pidash-access.txt` on the same partition |
| Password forgotten and no terminal | Put an empty file `reset-login` on the same partition and start the device |
| Bluetooth speaker does not show up | It must be paired and trusted (`bluetoothctl devices Paired`), and its address must be in `/etc/pidash/audio.conf`. Then restart the device |
| Look deeper | `sudo journalctl -u pidash -b` and `curl http://localhost/healthz` |
| An update failed, a backup is to be restored, the device gets a new owner, logs for a report | [When something goes wrong](troubleshooting.md) |

If that does not help, open an [issue](https://github.com/lidolee/pidash/issues). Remove addresses, names and calendar links from
logs first.

## Building the image

On an aarch64 computer, as root, with the packages of PiDash and Snapcast in one folder:

```sh
sudo packaging/image/image.sh RPM_FOLDER [SSH_KEY.pub]
```

`SSH_KEY.pub` allows access over SSH as `root`. Later versions come from the source in the package `pidash-release`.
The image enables `pidash-boot-access.service`, which takes keys and the account reset from the boot partition
([SSH](#ssh)); a package installation does not.

The script downloads the AlmaLinux image for Raspberry Pi, checks its checksum and creates `pidash-pi-VERSION.img.xz`.

To offer the image in Raspberry Pi Imager, set `PIDASH_IMAGE_URL` to the https address of a folder on your web server while building.
Then upload the image, `os_list.json` and `icon-192.png` there and enter the address of `os_list.json` in Imager under **App
Options → Content Repository → Use custom URL**.
