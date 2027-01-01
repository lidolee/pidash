# Security

## Reporting a vulnerability

Please report it privately through GitHub: open the [Security tab](https://github.com/lidolee/pidash/security) of the repository and choose
**Report a vulnerability**. Do not open a public issue.

Describe the version, the steps to reproduce it and what an attacker gains. Please do not test on devices that are not yours.

Fixes are made for the latest release.

## Security model

PiDash is built for a **home network**. It assumes that the router keeps the internet out and that most devices in the network are
harmless, but not that every one of them is.

**Do not make PiDash reachable from the internet**, neither by a port forwarding nor through a tunnel or public proxy. For access away from home, use
a VPN into your home network.

### What is protected

- **Sign-in.** There is one account per device. Without it, only the sign-in page with its files, the packed extension for
  Sunrise TV and a health check answer; two more addresses answer the device itself ([list](docs/api.md#who-may-call-what)).
  The password is stored as an Argon2id hash.
- **First account.** It requires a code that only the device itself shows. Nobody else in the network can take over a new device.
- **Guessing.** After five wrong passwords or codes within 15 minutes an address is blocked. Other addresses are not affected.
  Attempts at API keys are not limited: a key from `pidash key add` has 256 random bits. If you set `PIDASH_API_TOKEN` yourself,
  [make it as strong](docs/configuration.md#access).
- **Sessions.** Cookies are `HttpOnly` and `SameSite=Strict` and are valid only from the address that received them. PiDash stores only
  hashes of cookies and keys.
- **A forgotten password** is replaced with a code that only the device's own screen shows ([below](#a-forgotten-password)).
- **Wall displays** are paired with a code and may only display. The screen connected to the device is paired without one, once,
  within ten minutes after the first account was created. The one exception is what the Sunrise TV extension reports.
- **API keys** can control PiDash, but not create keys, pair devices, install updates, or read the calendar connections or a backup. They are
  created on the device; the signed-in owner can also remove them in the settings.
- **Sensitive actions**, such as downloading a backup, require the password again if it was entered more than 15 minutes ago.
- **Other websites** cannot send commands: PiDash checks origin and host name, which also stops DNS rebinding. Requests that come through
  Cloudflare are rejected.
- **Hub keys** for IKEA and Hue are held by a separate process, and the API never returns them. The same applies to calendar links and tokens.
- **Updates** are installed by a separate root service that accepts no parameters from the web service. Packages and package source are
  signed, and the device checks both.

The web service runs as its own user with a read-only system and a filter for system calls. This makes an attack harder, but it is not a full
barrier: the service reaches the user session it needs for audio and could start other programs of the same user there.

### What is not protected

- **Traffic can be read.** PiDash uses plain http, because browsers do not accept certificates for home addresses without extra effort.
  Anyone who can record the traffic in your network sees password, cookies and keys. Use a password that you use nowhere else, protect the Wi-Fi
  with WPA2 or WPA3, and put guests in a guest network.
- **Snapcast has no sign-in.** Anyone in the network can listen on ports 1704 and 1780 and change the volume. Port 1780 also takes
  Snapcast's control commands, and Snapcast 0.35 cannot switch that off or ask for a password. With `Stream.AddStream` anyone in the
  network can make the Snapcast server play any file its user `snapserver` may read, and so read that file by listening, and can make
  it open a port on the device or connect to another address. This reaches files that every user of the device may read. It does not
  reach PiDash's data in `/var/lib/pidash`, the home directories, or the Wi-Fi password on the image, which only root may read. If you
  do not trust everyone in your network, close ports 1704 and 1780 in the firewall; sound then plays on the device itself only.
- **A proxy on the device itself** makes every request look local. It must send `X-Forwarded-For`. If it passes on neither that nor the
  original `Host`, PiDash takes every visitor for the device's own screen: anyone in the network can then read the code for the first
  account and, at any time later, the one for a [forgotten password](#a-forgotten-password), and take over the account.
- **Access to the device.** Whoever is root on it, or holds its drive, has all data. Nothing is encrypted there.
- **The boot partition of the Raspberry Pi image.** At every start the device takes SSH keys for `root` from a file
  `authorized_keys` on it and removes the account if there is a file `reset-login` (`pidash-boot-access.service`). This is
  how an owner who is locked out gets back in, and it gives away nothing new: whoever can write that partition holds
  the drive. The files are parsed, never executed, and only the type and the key of a line are kept. To turn it off:
  `systemctl disable pidash-boot-access`.
- **The Wi-Fi password.** The owner writes it into `wifi.txt` on the same partition. The device moves it into a file only
  `root` may read (`pidash-wifi.service`) and puts an empty `wifi.txt` in its place; only if the drive cannot store it does the
  password stay there. This hides it from the next person who
  opens that drive on a computer, not from someone who examines it: nothing on the drive is encrypted, and deleted text can
  be recovered.
- **Backup files** contain the history and the settings, among them your place, but no calendar links or tokens. Files made by
  older versions may contain calendar links, and anyone with such a link can read the calendar.

### A forgotten password

"Forgot your password?" on the sign-in page makes the device show an eight-digit code on its own screen. Whoever enters it sets a
new password. All browsers are then signed out; screens, API keys and calendars stay. This is what others could try:

- **A guest who cannot see the screen** gains nothing. Only a page of PiDash in the browser on the device itself gets the
  code: the connection must come from the device, address `localhost`, and carry no sign of a proxy or of another website.
  Paired screens elsewhere, phones and API keys do not get it, and neither do programs on the device that merely fetch an address.
  This does not hold behind a proxy on the device that hides where a request comes from; see
  [What is not protected](#what-is-not-protected).
- **Guessing** is limited to five codes per address in 15 minutes and to ten wrong ones in total. After that the code is gone, and
  there is a new one only when its ten minutes are over. Somebody who guesses without a pause hits once in about 70,000 days, with
  the code on the wall all that time.
- **A guest who can see the screen and is in your network can take over the account**, just as somebody in front of a new device can
  create the first one. This is the price for getting back in without a terminal. You would notice: your own phone is
  signed out, and the event log names the address that asked and the one that set the password. You get back in the same way. To rule
  it out, put guests in a guest network that does not reach PiDash, or do without the screen on the device
  (`systemctl disable --now pidash-screen`): then nobody gets a code.
- **A nuisance** remains: anyone in the network can make the code appear, or use it up with wrong guesses so that you wait ten
  minutes. Asking changes nothing by itself: your password stays valid until the code is used. The code is a line of its own in
  the banner of the wall and hides no warning. `sudo pidash login-reset` always works.

### SELinux

PiDash brings **no SELinux policy module**, and neither its packages nor the image change the SELinux mode. AlmaLinux and Rocky
Linux run SELinux in enforcing mode with the targeted policy. That policy has no rules for PiDash, so its services run
unconfined: the web service, the audio units, the lamp service, the updater, the root helper and the browser on the device's own
screen. SELinux still confines the services of the system that it knows, but it adds no barrier around PiDash.

What limits the web service is therefore only what is described above: its own user and the settings of its systemd unit
(`packaging/systemd/system/pidash.service`). In one place SELinux even stands in the way of that sandbox: the unit cannot hide
the session bus of its user, which is the gap named above.

This follows from the spec and the image scripts. Not yet tested on the image: which domain each process really has (`ps -eZ`).

### Whom an update trusts

An update of PiDash is as trustworthy as two things: the signing key and the GitHub account of the project.

- **Signing key.** Packages and the metadata of the package source are signed with one key. Devices check both
  (`gpgcheck=1`, `repo_gpgcheck=1` in `/etc/yum.repos.d/pidash.repo`) against the two public keys in `/etc/pki/rpm-gpg/`: the
  one in use and the next one. The private keys are with the maintainer, offline. The one in use is also a secret of the
  GitHub environment `signing`, protected by a passphrase that is a second secret there. A signature is only made for a tag
  `v*` and waits for the approval of the maintainer.
- **GitHub account.** The packages are files of the releases on GitHub, the metadata and the list for Raspberry Pi Imager are on
  the project page, and the workflow that signs runs there. Whoever controls the account of the maintainer can tag, approve
  and so publish a correctly signed release. Published releases cannot be changed afterwards.
- **The first installation** has no key yet. `pidash-release.rpm` and the image come over https from GitHub; dnf shows the
  two keys and asks before it uses them. A downloaded image can be checked as described in
  [release.md](docs/release.md#checking-a-download).
- **No device installs PiDash by itself.** PiDash looks for a new version once a day and shows it; the owner starts the
  installation. The same goes for Snapcast, which comes from the package source of PiDash. A bad release therefore reaches
  only devices whose owner installs it, and a version that does not start is
  [taken back](docs/troubleshooting.md#an-update-failed) by the device.
- **Security updates of the system install themselves** on a device set up from the image, and elsewhere if the owner turns
  that on ([install.md](docs/install.md#system)): what AlmaLinux or Rocky Linux marks as closing a security hole, and every
  update from the source `raspberrypi` (kernel and firmware of the Raspberry Pi), which marks none. No other source is
  treated like that, so a mirror that leaves its marks out makes nothing install itself. PiDash is asked first, so that
  no prayer is disturbed, but it cannot hold these updates back: the timer of the system steps in after three days, and
  once they are overdue, or when the timer asks, a "no" that lasts four hours no longer counts.
- **Other programs.** ffmpeg and yt-dlp are finished files of their projects, pinned by checksum when the packages are built.
  System updates come from the package sources of AlmaLinux or Rocky Linux with their keys. Google Chrome for the device's
  own screen is downloaded from Google only on request and installed only with a valid signature by Google's key.

The details and the way to change the key are in [release.md](docs/release.md).

### Ports

| Port | Reachable from | Purpose |
|---|---|---|
| 80 | Home network | Interface and API |
| 1704, 1780 | Home network | Snapcast audio, without sign-in |
| 1705 | Device only | Snapcast control |
| 5353/udp | Home network | Name `pidash.local` (avahi) |

### Connections to the internet

PiDash sends no usage data. It contacts the following services, most of them only if you use the feature:

| Service | For |
|---|---|
| Open-Meteo | Weather and search for places; receives the coordinates |
| YouTube | Music, search, Live TV, live picture from Mecca. A video played on the screens is loaded by each screen itself, in YouTube's own player |
| Google, Microsoft or the server of an iCal link | Connected calendars |
| Radio stations and TV channels | The station you play |
| Relay page | "Use my location" in the setup and connecting a Google account, see below |
| Sunrise TV | Program guide, if turned on |
| GitHub | Search for new versions of PiDash and Snapcast once a day, and their download |
| The package sources of the system | Search for system updates, and their download |
| Google | Download of Chrome for the device's own screen, only if you turn it on |

### The relay page

Browsers give the location only to pages served over https, and Google sends a browser back only to a public https address.
PiDash in a home network is neither. For these two things the browser of your phone or computer therefore passes through a
small page on the internet, the relay page. Its source is the folder `relay/` of the repository.

- **Which page.** Unless you say otherwise it is `https://pidash-connect.pages.dev/`, a copy of `relay/` that the maintainer
  of PiDash runs at Cloudflare Pages. If the device has a Google client file (`/etc/pidash/google.json`), PiDash uses the
  first https redirect URI in that file instead, for both purposes. Connecting a Google account always needs such a file, so
  it goes through the page that the file names; [google-calendar.md](docs/google-calendar.md) describes how to upload your
  own copy.
- **"Use my location".** When you choose it in the setup, the device first fetches the page to see whether it offers this,
  and sends nothing along. Then your browser opens the page. It asks whether to send the location to the address of your
  PiDash, asks the browser for the location, rounds it to three decimals (about 100 m) and sends you back to PiDash. The
  address of your PiDash and the location travel behind the `#` of the addresses, which browsers do not send to a server.
- **Google.** What PiDash hands to the page is also behind the `#`. Google's answer is not: Google sends the browser back
  to the page with a one-time code and the address or name of your PiDash in your home network in the query, so the server
  of the page receives both. The code alone gives no access: Google only accepts it together with the client secret, which
  stays on the device, and with a proof that the device and the page compute for the address of the device.
- **What its server sees.** Like every web server, the IP address and the browser of whoever loads the page, including the
  device's check. The page itself sends nothing to its server and loads nothing from elsewhere. For Google it remembers,
  in the browser, the addresses of the devices you confirmed, so that it asks only once; for the location it asks every time.
- **What you trust.** Whoever can change the page could change what it does with your location or with Google's answer.
  If you do not want to rely on a page that someone else runs, upload your own copy and name it in `google.json`, or
  enter your place by hand: the setup does not need the location of the phone.

## If something was lost

- Password forgotten: [set a new one](docs/install.md#forgot-the-password) with the code on the device's own screen.
- A phone lost, or no screen on the device: `sudo pidash login-reset` removes the account, all sessions, all keys, the
  connected calendars and the pairing with IKEA and Philips Hue hubs
  ([full list](docs/troubleshooting.md#passing-the-device-on)). Without a way to sign in on the Raspberry Pi image: see [SSH](docs/install.md#ssh).
- A single key: `sudo pidash key remove <id>`, or in the settings.
