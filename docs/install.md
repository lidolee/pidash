# Installing PiDash

PiDash runs on a small computer, the Raspberry Pi, and shows itself on your TV or monitor. You set it up once, with a computer and
your phone. It needs no cloud account and no change to your router.

Already have a computer with AlmaLinux 10 or Rocky Linux 10? Then use the [packages](#existing-almalinux-or-rocky-linux-10).

## Raspberry Pi

### What you need

- **Raspberry Pi 5** with its **27 W power supply**
- **Memory card** (microSD), 32 GB or larger, and a way to put it into your computer
- **TV or monitor** and a cable from **micro-HDMI** to HDMI
- **Network cable** to your router, or the name and password of your **Wi-Fi**
- **Speaker**: that of the TV, or one with USB or Bluetooth

### 1. Write the image

This puts PiDash on the memory card. **Everything else on the card is erased.**

1. Install [Raspberry Pi Imager](https://www.raspberrypi.com/software/) on your computer, put the card in and open Imager.
2. Choose **App Options**. Next to **Content Repository**, choose **Edit**, then **Use custom URL**, and enter

   ```
   https://lidolee.github.io/pidash/os_list.json
   ```

   Choose **Apply & Restart**.
3. Choose **Raspberry Pi 5** if Imager asks for the device, then **PiDash**, then your card.
4. If Imager offers further settings, skip them. Start writing and wait until Imager says that it is finished.

### 2. Enter your Wi-Fi

With a network cable, skip this step.

1. Take the card out of the computer and put it in again. A small drive appears, usually called **CIDATA**. If Windows offers to
   format a drive, choose **Cancel**.
2. Open the file **wifi.txt** on it.
3. Write the name of your Wi-Fi behind `Name:` and its password behind `Password:`, exactly as you type them on your phone:

   ```
   Name: Casa Rossi
   Password: your Wi-Fi password
   ```

4. Save the file and eject the drive.

### 3. Switch on

1. Put the card into the Raspberry Pi.
2. Connect the screen, in the socket next to the power, and the network cable if you use one.
3. Connect the power last. The first start takes a few minutes, and the screen goes dark once in between.

The screen then shows a QR code. If it says that PiDash is not on your network yet, it also says why and what to do.

### 4. Continue on your phone

1. Connect the phone to the same Wi-Fi or router. Guest Wi-Fi does not work.
2. Scan the QR code with the camera of the phone and open the page.
3. Choose a user name and a password of at least 10 characters. PiDash then guides you through the rest: your place, a test sound,
   calendars and devices.

That is all. From now on, open PiDash on your phone with `http://pidash.local/` and save it as a bookmark. Sign in there once more, with
the user name and password you have just chosen: to the browser it is another address than the one in the QR code. If the page does not
open, your phone does not know such names. Then use the address of the QR code, for example `http://192.168.1.20/`, as your bookmark; it
stays in the history of the browser. The signed-in page also shows it under **Settings → Help**, as **IP address**.

### Wi-Fi

`wifi.txt` works at every start, also years later: for a new router or a new password, switch PiDash off, put the card into a
computer and fill in the file again. If the file is not there, PiDash puts an empty one there at its next start.

PiDash then removes the password from the file and writes at its top how it went. If the new Wi-Fi does not work, PiDash returns to the one
before, as long as that is still there. If it has no network for five minutes, the wall display says so too, with the reason:

| At the top of `wifi.txt` | What to do |
|---|---|
| Connected | Nothing. The page is at `http://pidash.local/` |
| Please fill in both lines | The name or the password was missing |
| This name is too long, A Wi-Fi password has 8 to 63 characters | Compare it with what your phone or router shows |
| The password is wrong | Fill in both lines again; capital and small letters matter |
| PiDash cannot find it | Check the name. Is the router on, and near? A hidden network does not work |
| It does not let PiDash in | Restart the router, then PiDash |
| Connecting did not work | Fill in both lines again and check the password; put PiDash closer to the router |
| This device has no working Wi-Fi | Use a network cable |
| PiDash cannot store the Wi-Fi | The card or SSD is full or damaged. Name and password stay in the file, and the next start tries again. If the message stays, write the image to a new card |

Networks without a password and networks that ask for a user name do not work this way. If a password really begins and ends with
quotation marks, write them twice.

## Raspberry Pi: more ways and details

Nothing here is needed for a normal installation.

### Other hardware

- **SSD** (M.2 HAT+ or USB) instead of a card, if you download a lot of music or watch video every day. Choose it in Imager instead of
  the card. If the Pi does not start from it, remove any card: by default it
  [looks at the card first](https://www.raspberrypi.com/documentation/computers/raspberry-pi.html), then at NVMe, then at USB.
- **Raspberry Pi 4** (15 W supply): Imager offers PiDash for the Pi 5 only, but the image also contains the drivers for a Pi 4.
  [Download it as a file](#the-image-as-a-file). It does not start on a Raspberry Pi 3, Zero or older:
  [AlmaLinux 10 dropped them](https://github.com/AlmaLinux/raspberry-pi).
- **No screen:** create the account with [`pidash setup-code`](#create-your-account).
- **Sound card or headphones:** the Pi 5 has no headphone jack; the Pi 4 has one.
- **Battery for the clock** (Pi 5): the
  [rechargeable RTC battery](https://www.raspberrypi.com/documentation/computers/raspberry-pi.html) of Raspberry Pi. The image charges
  it, so do not connect one that cannot be recharged.

> **After a power cut without internet there is no call to prayer** until the device has the right time again. Only a charged battery on the
> clock connector of the Pi 5 helps: the Pi does not know the time otherwise, and PiDash does not call at a wrong time.

### The image as a file

Instead of entering the address in Imager, download `pidash-pi-VERSION.img.xz` from the
[releases page](https://github.com/lidolee/pidash/releases) and choose **Use custom** among the operating systems. To get the usual
systems of Imager back after using the address, choose **Raspberry Pi (default)** under **Content Repository**.

### SSH

You need a terminal to connect a Google account, to read logs, and for a Bluetooth speaker that asks for a PIN; not for prayer times,
music, other speakers, calendars by link, screens or lights.

The system has no password, so nobody can sign in, neither over the network nor at the device. To allow it for yourself,
connect the drive to another computer and copy your public key (for example `~/.ssh/id_ed25519.pub`) to the small partition
under the name `authorized_keys`; `authorized_keys.txt` also counts, because some editors add that ending. One key per
line; a line starts with its type, such as `ssh-ed25519 AAAA…`. At its next start the device adds the keys to those of
`root`, deletes the file and notes in `pidash-access.txt` next to it what it did. Then sign in with
`ssh root@pidash.local`.

This works at every start, also on a device that has been running for months: switch it off, take the drive out, put
the file on it. An empty file named `reset-login` (or `reset-login.txt`) on the same partition removes the account, like
[`pidash login-reset`](#create-your-account). Whoever can do this holds the drive and could read and change everything on
it anyway; see [SECURITY.md](../SECURITY.md).

### Good to know

- Logs and temporary files are kept in memory, to spare the drive. After a restart, old logs are gone.
- The cache of the browser on the screen is kept in memory when the system runs from an SD card (a drive the system
  calls `/dev/mmcblk…`), and on the drive when it runs from an SSD.
- `README.txt` on the small partition of the drive says in short what the files there are for.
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

The screen connected to the device then changes to the dashboard by itself, in the language in which you created the
account. You can change that language under **Settings → Appearance**.

The setup then asks for your place, plays a test sound and offers calendars, more screens and devices. You can skip each step,
continue on another phone, and open the setup again under **Settings → Help**.

### Forgot the password?

1. On the sign-in page, choose **Forgot your password?**
2. The screen connected to the device shows a code at the top, for ten minutes. No other screen shows it.
3. Enter the code and a new password. PiDash then also tells you your user name.

If the code no longer works, choose **Show a code again**. After ten wrong entries, by anyone, there is no new one until the ten
minutes are over.

All other phones and computers must sign in again. Screens, API keys, calendars and settings stay as they are.

**No screen connected to the device?** If it has the screen software (the Raspberry Pi image has it), connect a TV or monitor,
restart the device and start again at step 1. Otherwise use `sudo pidash login-reset` on the device. It removes the account,
all paired screens, API keys and connected calendars, and the pairing with IKEA and Philips Hue hubs. Then create a new
account and pair the hubs again. Settings and music remain; the full list is under
[Passing the device on](troubleshooting.md#passing-the-device-on). On the Raspberry Pi image this also works
[without signing in](#ssh).

Whoever can read that screen and is in your network can set a new password; see
[SECURITY.md](../SECURITY.md#a-forgotten-password).

## Add things

**Bluetooth speaker.** In the setup on the page with the test sound, or later under **Settings → Speakers**:

1. Tap **Connect speaker**.
2. Hold the Bluetooth button on the speaker until a light blinks, then tap **Search**.
3. Tap the name of your speaker. After up to a minute it plays three notes, and from then on it is the speaker of PiDash.

PiDash connects the speaker again whenever it is not connected, at start and every 30 seconds. **Remove** on the same
page disconnects and forgets it. A device has one such speaker; a new one takes the place of the old one. If you tapped
the wrong name, tap **Cancel**: nothing changes. A speaker that you once paired in a terminal is shown by its name; tap
**Choose this speaker** to have PiDash connect it again by itself.

If the speaker is not found or does not answer, it is often still connected to a phone: switch Bluetooth off there and
try again. On a system you installed yourself, first [install the Bluetooth
service](troubleshooting.md#bluetooth-on-a-system-you-installed-yourself).

While the speaker is on, the device plays on it alone. While it is off, the device plays on its other output, such as the TV,
so that a call to prayer is not lost; it is only heard if that TV is switched on. The volume in PiDash acts on this sound
too, together with the volume of the TV itself.
PiDash still reports the missing speaker.

A speaker that asks for a PIN cannot be connected this way. It can be paired in a terminal with `bluetoothctl` and entered
in [`audio.conf`](configuration.md#audio). An address in that file always wins, and the page then only shows it.

**YouTube from your computer.** A browser extension sends the video you are watching to a playlist: see
[its guide](../extensions/youtube/README.md).

**Your own call to prayer.** Copy `adhan.mp3`, `adhan_fajr.mp3`, `friday_morning.mp3` or `salawat.mp3` to
`/var/lib/pidash/assets/`. If a file is damaged, PiDash plays the supplied recording and shows a notice.

**More screens.** Open PiDash in the browser of a tablet or computer, choose to use it as a screen, and confirm its code
under **Settings → Screens**. It also plays sound. If it stands in the same room as the speaker, see
[multi-room sync](architecture/multiroom-sync.md).

**Lights and other devices.** Under **Settings**, choose **Add device**. Once you have one, that row is called **Manage devices**, and
**Devices** appears in the menu.

**Calendars.** Under **Settings → Calendars**, with an iCal link from Google, Outlook, Apple or others. To connect a Google
account instead of a link, see [google-calendar.md](google-calendar.md).

**No screen on the device?** `sudo systemctl disable --now pidash-screen`.

### Features

Every feature beyond clock, radio and your own music has a switch under **Settings → Features**. PiDash restarts briefly
when you switch something; settings and data of a feature that is off stay.

Some rows show a line and a switch that cannot be moved:

- **“Not installed on this device”**: the feature needs a package that this device lacks. The image has all of them; on a
  system you installed yourself this happens if you left out the recommended packages. Install the package, then run
  `sudo systemctl restart pidash`, because PiDash looks for it only when it starts:

  | Feature | Install |
  |---|---|
  | Snapcast | `sudo dnf install snapserver snapclient` (both are needed), then `sudo systemctl enable --now snapserver` |
  | YouTube | `sudo dnf install pidash-youtube` |
  | Mecca | `sudo dnf install pidash-ytdlp` |
  | IKEA, Philips Hue | `sudo dnf install pidash-lights` |

- **“Turn on “Prayer Times” first”**: the live picture from Mecca follows the call to prayer.

Other features start without their package and say what is missing where you use them: the call to prayer needs
`pidash-sounds` or [your own recordings](#add-things), videos from YouTube in Live TV need `pidash-ytdlp`, and the picture
on the device's own screen needs [`pidash-screen` and Chrome](#video-on-the-devices-own-screen).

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

If the interface says that this device does not get updates yet, install `pidash-release` as described
[above](#existing-almalinux-or-rocky-linux-10).

If you once wrote `/etc/yum.repos.d/pidash.repo` yourself, it stays as it is and does not know new signing keys. To use the one of PiDash:

```sh
sudo mv /etc/yum.repos.d/pidash.repo.rpmnew /etc/yum.repos.d/pidash.repo
```

### System

These are the updates of AlmaLinux: kernel, libraries, programs. If they need a restart, the device restarts by itself, but not close to
a prayer. **They cannot be rolled back automatically.** Save a backup first.

**Security updates install themselves** on a device set up from the image. PiDash asks for them once a night, between 02:00 and 05:00
in the time zone of its settings, at a moment when nothing plays and no prayer is near. The device then installs the updates that
AlmaLinux marks as closing security holes, and every update of the kernel and firmware of the Raspberry Pi: their source does not mark
which updates close security holes. Nothing else is installed. It waits for up to four hours until PiDash says that nothing is in the
way, and restarts afterwards if the update needs it. PiDash itself and Snapcast are never updated this way. If such updates wait for
more than a week, the page says so.

If PiDash has not got them in for three days, because it does not run or something plays every night, a timer of the system does it
instead, at some time between 02:30 and 04:00 UTC. A device that was off then catches up within 90 minutes after its next start, so it may
restart during the day. It still waits for a prayer to pass, but not for music to end. PiDash cannot hold
these updates back for good: when the timer asks, or once they wait for more than a week, they are installed after the four hours
even if PiDash still says that something is in the way.

```sh
sudo systemctl disable --now pidash-update-auto.timer   # turn it off
sudo systemctl enable --now pidash-update-auto.timer    # turn it on, also on a system you installed yourself
```

In a terminal, `sudo dnf upgrade` installs both kinds, without the check and the rollback for PiDash. To return to an earlier version of
PiDash by hand: `sudo dnf downgrade pidash`. The last versions stay available.

## If something does not work

| Problem | What to do |
|---|---|
| Something is wrong | PiDash lists known problems with advice behind the status at the top of the page |
| No sound | The test sound in the setup explains what is missing |
| The screen says that PiDash is not on your network | Follow what it says. For a new router or a new password, fill in [`wifi.txt`](#wi-fi) again |
| Page does not open | Is the phone in the guest network? If not, use the IP address: a new device shows it on its screen, and your router in its device list |
| No way to sign in on the Raspberry Pi image | Put your key on the drive as [`authorized_keys`](#ssh). If `ssh` still refuses, read `pidash-access.txt` on the same partition |
| Password forgotten | [Set a new one](#forgot-the-password) with the code on the device's own screen |
| Password forgotten, no screen and no terminal | Put an empty file `reset-login` on the same partition and start the device |
| Bluetooth speaker does not show up | Hold its Bluetooth button until a light blinks, switch Bluetooth off on phones it knows, then **Settings → Speakers → Connect speaker**. If that does not help: `sudo journalctl -u pidash -u pidash-speaker -b` |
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
([SSH](#ssh)), and `pidash-wifi.service`, which reads [`wifi.txt`](#wi-fi) there; a package installation enables neither.

The script downloads the AlmaLinux image for Raspberry Pi, checks its checksum and creates `pidash-pi-VERSION.img.xz`.
It installs the updates of AlmaLinux of that day, kernel and firmware included, so two builds of the same version on
different days differ in them; `pidash-pi-VERSION.packages.txt` next to the image and the output of the script list every
package with its version. A release carries this file next to its image.

If the updates bring a new kernel, its package builds the initramfs during the build. The script stops unless that
initramfs belongs to the kernel, can be unpacked, has every driver for SD card, USB and NVMe that the kernel does not
have built in, and has at least half the size and half the kernel modules of the one in the AlmaLinux image.

With signed packages, the script expects `pidash-repository.tar.gz` of the same release in the folder and stops without it:
from it the device learns the list of versions it starts from, and refuses older ones. With unsigned packages and no such
file the script goes on, says `REHEARSAL`, and the image accepts any signed list: fine for trying, not for handing out.

`root` has no password in the image, not even a locked one, and no other account has one. A keyboard on the device or a
cable on the serial port still reaches a login prompt, but there is no password that it would accept.

To offer the image in Raspberry Pi Imager, set `PIDASH_IMAGE_URL` to the https address of a folder on your web server while building.
Then upload the image, `os_list.json` and `icon-192.png` there and enter the address of `os_list.json` in Imager as in
[step 1](#1-write-the-image).
