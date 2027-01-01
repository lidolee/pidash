# PiDash RPM for EL 10 (AlmaLinux/Rocky), aarch64 (Raspberry Pi) and x86_64 (PC).
#
#   pidash          the binary (feature `audio`), the system unit, the user units and helpers
#                   of the Snapcast audio chain, tmpfiles, fonts, example configuration
#   pidash-screen   dashboard on the screen attached to the device (kiosk, needs EPEL)
#   pidash-sounds   the calls to prayer (MP3)
#   pidash-lights   daemon for IKEA and Hue lights (only needs python3)
#   pidash-youtube  music from YouTube; no files of its own, brings pidash-ytdlp
#   pidash-ytdlp    yt-dlp and ffprobe, for YouTube, Live TV and the picture from Mecca
#   pidash-ffmpeg   ffmpeg, which plays the radio; required by pidash
#   pidash-release  package source for updates and its signing keys; required by pidash
#
# A file must never move from one package to another without `Conflicts: OLD < VERSION` in the
# package that gets it: otherwise going back to the previous version fails
# (.github/scripts/check-file-moves.sh).
#
# The UI (HTML/CSS/JS/icons/backgrounds/manifest/service worker) is compiled into the binary.
# Only fonts (/fonts) and media (/media) are served from disk, see PIDASH_FONTS and
# PIDASH_MEDIA. Media files are large and belong to the user, so they are NOT packaged.
#
# Secrets (hub keys, iCal URLs) NEVER belong in the RPM; they are set up on the device.

# The release binary is already stripped (Cargo.toml [profile.release] strip=true), so there
# is no debug info, and the automatic -debuginfo/-debugsource packages would fail with an
# empty file list.
%global debug_package %{nil}

# Single source of the sysusers.d definition: %%pre applies it inline (the file is not
# installed yet at that point, and as content of the tarball it could not be read at parse
# time), %%install writes the same text to /usr/lib/sysusers.d/pidash.conf (for image builds).
#   * pidash          NO fixed uid: on the AlmaLinux image for the Pi, uid 1000 already
#                     belongs to `almalinux`; %%post writes the real uid into the drop-in
#                     10-runtime-dir.conf. An existing user is left unchanged.
#   * pidash-snap     group through which snapserver accesses the FIFO
#   * m pidash audio  access to the sound card (rpm's own sysusers emulation does not know
#                     `m`, systemd-sysusers does)
# sysusers creates no home directory, that is done by tmpfiles (pidash-home.conf).
%global pidash_sysusers \
g audio -\
g pidash -\
g pidash-snap -\
u pidash - "PiDash appliance user" /home/pidash /bin/bash\
m pidash audio\
%{nil}

# Fingerprint of the files that matter to snapserver: %%pre stores it, %%posttrans compares it
# and restarts snapserver only after a change.
%global pidash_snapsum sha256sum %{_sysconfdir}/pidash/snapserver.conf %{_unitdir}/snapserver.service.d/50-pidash.conf %{_datadir}/pidash/snapweb/autoplay.js %{_libexecdir}/pidash/pidash-snapweb-root.sh 2>/dev/null | sha256sum | cut -d' ' -f1

# pidash-ytdlp ships yt-dlp as a PyInstaller standalone binary (ELF + appended Python
# archive). brp-strip of rpmbuild modifies ELF binaries (and adds .build-id links): the
# installed file would then differ from the SHA256-verified download, and stripping can damage
# PyInstaller binaries. So turn off stripping and build-id links. The main binary does not get
# any larger, since Cargo has already stripped it.
%global __brp_strip %{nil}
%global __brp_strip_comment_note %{nil}
%global __brp_strip_static_archive %{nil}
%global _build_id_links none

# Handover between the scriptlets of pidash-lights.
%global lights_start %{_localstatedir}/lib/rpm-state/pidash-lights/start

Name:           pidash
Version:        0.20.0
Release:        1%{?dist}
Summary:        Home dashboard with multi-room audio and prayer times

License:        GPL-3.0-only
URL:            https://github.com/lidolee/pidash
Source0:        %{name}-%{version}.tar.gz
# yt-dlp for YouTube, Live TV and Mecca. EPEL 10 has no yt-dlp package, so pidash-ytdlp ships
# the official standalone release (which includes its own Python).
# .github/scripts/third-party-tools.sh downloads and verifies the asset for the architecture; it
# also contains the checksums of Source1-3.
%global ytdlp_version 2026.12.12
Source1:        yt-dlp
# ffmpeg decodes the radio streams, and yt-dlp converts the audio track with it (`-x
# --audio-format mp3`). EL10 itself has no ffmpeg. EPEL 10 has ffmpeg-free, but PiDash must also
# install and update on a device without EPEL, so it brings its own.
# Source: the official yt-dlp/FFmpeg-Builds, recommended by the yt-dlp project for exactly
# this purpose, with a published checksums.sha256.
# ONLY pin month-end builds: the project deletes daily builds after about two weeks, and the
# release build would then fail with a 404.
%global ffmpeg_build autobuild-2026-11-29-21-54
Source2:        ffmpeg
Source3:        ffprobe
Source4:        ffmpeg-LICENSE.txt
# Public signing keys of the package source: the one in use and the next one
# (.github/scripts/signing-keys.sh, docs/release.md).
Source5:        RPM-GPG-KEY-pidash
Source6:        RPM-GPG-KEY-pidash-next
# Number for comparing the builds: autobuild-2026-11-29-21-54 -> 202611292154
%global ffmpeg_number %(echo %{ffmpeg_build} | tr -cd 0-9)

# aarch64 = Raspberry Pi, x86_64 = PC. On x86_64 EL10 requires a CPU of level x86-64-v3 (from
# about 2013), and so does this package. Built natively on each architecture.
ExclusiveArch:  aarch64 x86_64

# --- Build dependencies ---
BuildRequires:  cargo
BuildRequires:  rust
# rodio -> alsa-sys finds ALSA through pkg-config:
BuildRequires:  alsa-lib-devel
BuildRequires:  pkgconf-pkg-config
# rusqlite "bundled" compiles SQLite from C:
BuildRequires:  gcc
# %%systemd_post, %%tmpfiles_create and others:
BuildRequires:  systemd-rpm-macros

# --- Runtime ---
# systemd: systemd-sysusers/-tmpfiles (%%pre/%%post), loginctl and the units.
# shadow-utils: usermod in %%post (fallback for the audio group).
Requires(pre):  systemd
Requires(post): shadow-utils
Requires:       systemd
# The binary links libasound (rodio/ALSA). rpm detects that by itself; listed for clarity.
Requires:       alsa-lib
# Radio must work with this package alone. Tied to the build of ffmpeg and not to the version of
# PiDash: an update of PiDash then only downloads ffmpeg (50 MB) when it has changed.
Requires:       pidash-ffmpeg(build) >= %{ffmpeg_number}
# At least the keys of this version. Going back to an older version keeps the newer keys.
Requires:       pidash-release >= %{version}-%{release}
# Weather, calendars, titles of videos; the updater asks the service through it as well.
Requires:       curl
# zone.tab: the place search prefers places in the country of the time zone.
Requires:       tzdata
# `ip` shows the address of the device.
Requires:       iproute
# `dnf needs-restarting`: the updater asks whether system updates need a restart.
Requires:       dnf-plugins-core
# setpriv: the root helper (pidash-plugins.sh) and the scriptlets touch the files of the user
# pidash only as that user.
Requires:       util-linux
Requires(post): util-linux
Requires(postun): util-linux

# A weak dependency: dnf installs it by default (install_weak_deps=1), a minimal build can
# leave it out. It also makes `dnf upgrade` add the subpackage to an existing installation.
Recommends:     pidash-youtube = %{version}-%{release}
# Live TV and Mecca need yt-dlp also without pidash-youtube. Tied to the version of yt-dlp for
# the same reason as ffmpeg. An installed older one must not stay: YouTube changes, and only a
# current yt-dlp copes with that.
Recommends:     pidash-ytdlp(build) >= %{ytdlp_version}
Conflicts:      pidash-ytdlp(build) < %{ytdlp_version}
Recommends:     pidash-lights = %{version}-%{release}
# Without a version: the sound files hardly ever change, so an update from the web interface
# does not download them every time, and a rollback leaves them alone.
Recommends:     pidash-sounds
# Makes the device reachable as HOSTNAME.local.
Recommends:     avahi

# The subpackage pidash-whatsapp was dropped in 0.6.0 without a successor (hence no Provides).
# Without Obsoletes it would stay installed and block `dnf upgrade`, since it requires exactly
# the old version of pidash.
Obsoletes:      pidash-whatsapp < %{version}-%{release}

# Sound: PipeWire comes from EL10, Snapcast from packaging/rpm/snapcast. Weak, because PiDash
# also runs without speakers; dnf skips what no package source offers.
Recommends:     pipewire
Recommends:     pipewire-pulseaudio
Recommends:     pipewire-utils
Recommends:     wireplumber
Recommends:     snapserver
Recommends:     snapclient
# Not weak: geb-snapclient-run.sh starts snapclient on the ALSA device "pipewire" and without it
# falls back to PulseAudio, where the music is cut about 20 times a minute (measured, see the
# script). Only with snapclient, so that a device without sound needs neither.
Requires:       (pipewire-alsa if snapclient)
# bluetoothctl and bluetoothd: pairing in the web interface, the autoconnect of the Bluetooth speaker
# (pidash-bt-autoconnect.service, which also requires bluetooth.service) and the additional speakers.
Recommends:     bluez

%description
PiDash turns a Raspberry Pi or PC into a home dashboard: calendar, prayer times
with automatic calls to prayer, music and radio in several rooms through
Snapcast, and control of lights and displays. Everything runs in a single
binary with a web interface and an HTTP API (/api/v1).

This package contains the binary, the systemd units, the helpers of the audio
chain, the fonts and an example configuration.

%package screen
Summary:        PiDash on the screen attached to the device (kiosk)
BuildArch:      noarch
Requires:       pidash = %{version}-%{release}
# Both from EPEL. Chromium shows the dashboard and brings all the libraries that Google Chrome
# needs as well. It has no working H.264 decoder: EPEL builds it against noopenh264, a stand-in
# without a decoder. Live TV, Mecca and Sunrise TV therefore need Chrome, which the device
# downloads on request (pidash-screen-chrome.timer).
Requires:       cage
Requires:       chromium
Requires:       pipewire-pulseaudio
Requires:       google-noto-sans-vf-fonts
# Arrows and symbols that Noto Sans does not have.
Requires:       dejavu-sans-fonts
Recommends:     google-noto-color-emoji-fonts
Requires:       curl cpio gnupg2 procps-ng
%description screen
Shows the dashboard full screen on the attached screen after booting, without
login or keyboard. To turn it off: systemctl disable --now pidash-screen.
Live TV, the picture from Mecca and Sunrise TV need Google Chrome on this screen:
systemctl enable --now pidash-screen-chrome.timer downloads it from Google.

%package sounds
Summary:        Calls to prayer for PiDash
BuildArch:      noarch
Requires:       pidash
%description sounds
The calls to prayer as MP3 files. A file of the same name in
/var/lib/pidash/assets takes precedence.

%package lights
Summary:        Control of IKEA DIRIGERA and Philips Hue lights for PiDash
BuildArch:      noarch
Requires:       pidash = %{version}-%{release}
Requires:       python3
%description lights
Background service that connects the lights of IKEA DIRIGERA and Philips Hue to
PiDash through a Unix socket. Hubs are paired in the web interface; without a
hub it simply waits.

%package youtube
Summary:        Music from YouTube for PiDash
# Not noarch, although it has no files: an update that is resumed after a power failure
# (pidash-update.sh) expects every package with the architecture it had before.
Requires:       pidash = %{version}-%{release}
Requires:       pidash-ytdlp(build) >= %{ytdlp_version}
%description youtube
Installs what PiDash needs to download music from YouTube.

%package ytdlp
Summary:        yt-dlp for PiDash
# yt-dlp itself is under the Unlicense, but its standalone release contains GPLv3+ code, which
# makes the whole GPLv3+ (README of yt-dlp, "Licensing"). ffprobe: `ffprobe -L`. The drop-in
# belongs to PiDash.
License:        GPL-3.0-or-later AND GPL-3.0-only
Provides:       pidash-ytdlp(build) = %{ytdlp_version}
# Without a version: it stays when PiDash goes back to an older one.
Requires:       pidash
# yt-dlp needs a JavaScript runtime for YouTube; PiDash hands it /usr/bin/node when it is there
# (src/tools.rs). Without one yt-dlp still runs, with fewer formats.
Recommends:     nodejs
%description ytdlp
yt-dlp (standalone release %{ytdlp_version}, includes its own Python) for music
from YouTube, Live TV and the picture from Mecca, and ffprobe (official
yt-dlp/FFmpeg-Builds, %{ffmpeg_build}), which only yt-dlp and the
downloads need. Without this subpackage PiDash uses yt-dlp from the PATH, if it
exists.

%package ffmpeg
Summary:        ffmpeg for PiDash
# `ffmpeg -L`: version 3 or later. The matching source is attached to every release.
License:        GPL-3.0-or-later
Provides:       pidash-ffmpeg(build) = %{ffmpeg_number}
Provides:       bundled(ffmpeg)
%description ffmpeg
ffmpeg (official yt-dlp/FFmpeg-Builds, %{ffmpeg_build}) in a
directory of its own, where it does not get in the way of an ffmpeg of the
system. PiDash plays the radio with it. Source code: see
%{url}/releases.

%package release
Summary:        Package source and signing keys of PiDash
BuildArch:      noarch
Requires:       system-release >= 10
%description release
The package source from which dnf and the web interface update PiDash, and the
public keys that its packages and metadata are signed with.

%prep
%autosetup -n %{name}-%{version}

%build
# Reproducible Cargo build inside the buildroot, --locked with the committed Cargo.lock. The
# distro toolchain (cargo/rust from AppStream) ignores rust-toolchain.toml, which is a rustup
# feature.
export CARGO_HOME=%{_builddir}/cargo-home
cargo build --release --features audio --locked

%install
# --- Binary ---
install -D -m 0755 target/release/pidash %{buildroot}%{_bindir}/pidash

# --- Fonts (served under /fonts; PIDASH_FONTS points here) ---
mkdir -p %{buildroot}%{_datadir}/pidash/fonts
cp -a web/fonts/. %{buildroot}%{_datadir}/pidash/fonts/

# --- Helpers of the Snapcast audio chain ---
install -D -m 0755 packaging/libexec/geb-route.sh          %{buildroot}%{_libexecdir}/pidash/geb-route.sh
install -D -m 0755 packaging/libexec/geb-snapclient-run.sh %{buildroot}%{_libexecdir}/pidash/geb-snapclient-run.sh

# --- Bluetooth autoconnect (root system service + timer: connects the speaker after a reboot
#     or disconnect; MAC address from /etc/pidash/audio.conf) ---
install -D -m 0755 packaging/libexec/bt-autoconnect.sh %{buildroot}%{_libexecdir}/pidash/bt-autoconnect.sh
# Strict parser for audio.conf, sourced by bt-autoconnect (root) and the geb-* helpers. So it
# belongs to root in /usr/libexec.
install -D -m 0644 packaging/libexec/pidash-audio-conf.sh %{buildroot}%{_libexecdir}/pidash/pidash-audio-conf.sh
install -D -m 0644 packaging/systemd/system/pidash-bt-autoconnect.service %{buildroot}%{_unitdir}/pidash-bt-autoconnect.service
install -D -m 0644 packaging/systemd/system/pidash-bt-autoconnect.timer   %{buildroot}%{_unitdir}/pidash-bt-autoconnect.timer
# Preset: enables the timer on first installation (%%systemd_post), can be overridden.
install -D -m 0644 packaging/systemd/system-preset/80-pidash.preset %{buildroot}%{_presetdir}/80-pidash.preset
# --- Update from the web interface: path unit (request) -> root one-shot service -> script ---
# Packages of the Raspberry Pi after which only a restart helps; dnf does not know them.
%ifarch aarch64
install -D -m 0644 packaging/dnf/needs-restarting.conf %{buildroot}%{_sysconfdir}/dnf/plugins/needs-restarting.d/pidash.conf
%endif
# Port of the web interface, sourced by the updater, the screen and `pidash setup-code`.
install -D -m 0644 packaging/libexec/pidash-port.sh %{buildroot}%{_libexecdir}/pidash/pidash-port.sh
install -D -m 0755 packaging/libexec/pidash-update.sh %{buildroot}%{_libexecdir}/pidash/pidash-update.sh
install -D -m 0644 packaging/systemd/system/pidash-update.path    %{buildroot}%{_unitdir}/pidash-update.path
install -D -m 0644 packaging/systemd/system/pidash-update.service %{buildroot}%{_unitdir}/pidash-update.service
install -D -m 0644 packaging/systemd/system/pidash-update-auto.service %{buildroot}%{_unitdir}/pidash-update-auto.service
install -D -m 0644 packaging/systemd/system/pidash-update-auto.timer   %{buildroot}%{_unitdir}/pidash-update-auto.timer
install -d -m 0755 %{buildroot}%{_localstatedir}/lib/pidash-update
# Root helper of the unprivileged service: units of plugins, restart, keys of the lamp hubs.
install -D -m 0755 packaging/libexec/pidash-plugins.sh %{buildroot}%{_libexecdir}/pidash/pidash-plugins.sh
install -D -m 0644 packaging/systemd/system/pidash-plugins.path    %{buildroot}%{_unitdir}/pidash-plugins.path
install -D -m 0644 packaging/systemd/system/pidash-plugins.service %{buildroot}%{_unitdir}/pidash-plugins.service
# Root helper for the Bluetooth speaker chosen in the web interface.
install -D -m 0755 packaging/libexec/pidash-speaker.sh %{buildroot}%{_libexecdir}/pidash/pidash-speaker.sh
install -D -m 0644 packaging/systemd/system/pidash-speaker.path    %{buildroot}%{_unitdir}/pidash-speaker.path
install -D -m 0644 packaging/systemd/system/pidash-speaker.service %{buildroot}%{_unitdir}/pidash-speaker.service
install -d -m 0755 %{buildroot}%{_localstatedir}/lib/pidash-speaker
# --- Way back into an image without a login: keys and a marker on the boot partition. Enabled
#     by the image (packaging/image/setup.sh), not by the preset. ---
install -D -m 0755 packaging/libexec/pidash-boot-access.sh %{buildroot}%{_libexecdir}/pidash/pidash-boot-access.sh
install -D -m 0644 packaging/systemd/system/pidash-boot-access.service %{buildroot}%{_unitdir}/pidash-boot-access.service
# --- Wi-Fi from wifi.txt on the boot partition, enabled the same way. ---
install -D -m 0755 packaging/libexec/pidash-wifi.sh %{buildroot}%{_libexecdir}/pidash/pidash-wifi.sh
install -D -m 0644 packaging/systemd/system/pidash-wifi.service %{buildroot}%{_unitdir}/pidash-wifi.service
install -D -m 0644 packaging/image/wifi.txt %{buildroot}%{_datadir}/pidash/wifi.txt
# --- Hardware watchdog: takes effect with the `systemctl daemon-reload` in %%post (no reboot).
#     Pi only: the value is made for the bcm2835, and on a PC that also does other things
#     PiDash should not set up a restart of the whole machine. ---
%ifarch aarch64
install -D -m 0644 packaging/systemd/system.conf.d/50-pidash-watchdog.conf %{buildroot}%{_prefix}/lib/systemd/system.conf.d/50-pidash-watchdog.conf
%endif
# audio.conf: owned by root, only parsed as data, shipped without a MAC address.
install -D -m 0644 packaging/config/audio.conf %{buildroot}%{_sysconfdir}/pidash/audio.conf
install -D -m 0644 packaging/avahi/pidash.service %{buildroot}%{_sysconfdir}/avahi/services/pidash.service

# --- Example configuration for snapserver ---
install -D -m 0644 packaging/config/snapserver.conf %{buildroot}%{_datadir}/pidash/examples/snapserver.conf

# --- Active snapserver configuration + drop-in that points snapserver to it (snapserver is
#     deliberately NOT a Requires; the drop-in does nothing as long as there is no
#     snapserver.service). /etc/sysconfig/snapserver stays with the snapserver package. ---
install -D -m 0644 packaging/config/snapserver.conf %{buildroot}%{_sysconfdir}/pidash/snapserver.conf
install -D -m 0644 packaging/systemd/system/snapserver.service.d/50-pidash.conf %{buildroot}%{_unitdir}/snapserver.service.d/50-pidash.conf
# snapweb autostart: autoplay.js + builder for the doc_root /run/pidash-snapweb
install -D -m 0644 packaging/snapweb/autoplay.js %{buildroot}%{_datadir}/pidash/snapweb/autoplay.js
install -D -m 0755 packaging/snapweb/pidash-snapweb-root.sh %{buildroot}%{_libexecdir}/pidash/pidash-snapweb-root.sh

# --- System unit ---
install -D -m 0644 packaging/systemd/system/pidash.service %{buildroot}%{_unitdir}/pidash.service

# Drop-in for the admin: owned by root in /etc, %%config(noreplace), shipped without values.
# rpm keeps an edited file on upgrade.
install -D -m 0644 packaging/systemd/system/pidash.service.d/20-hosts.conf %{buildroot}%{_sysconfdir}/systemd/system/pidash.service.d/20-hosts.conf
install -D -m 0644 packaging/systemd/system/pidash.service.d/20-hosts.conf.example %{buildroot}%{_datadir}/pidash/examples/20-hosts.conf.example
install -D -m 0644 packaging/systemd/system/pidash.service.d/40-backup-copy.conf.example %{buildroot}%{_datadir}/pidash/examples/40-backup-copy.conf.example

# --- User units of the audio chain ---
install -D -m 0644 packaging/systemd/user/geb-route.service      %{buildroot}%{_userunitdir}/geb-route.service
install -D -m 0644 packaging/systemd/user/geb-unroute.service    %{buildroot}%{_userunitdir}/geb-unroute.service
install -D -m 0644 packaging/systemd/user/geb-snapfeed.service   %{buildroot}%{_userunitdir}/geb-snapfeed.service
install -D -m 0644 packaging/systemd/user/geb-snapclient.service %{buildroot}%{_userunitdir}/geb-snapclient.service
# User preset: enables the audio chain on first installation (%%systemd_user_post).
install -D -m 0644 packaging/systemd/user-preset/80-pidash.preset %{buildroot}%{_userpresetdir}/80-pidash.preset

# --- sysusers.d: the same text as in %%pre ---
install -d %{buildroot}%{_sysusersdir}
cat > %{buildroot}%{_sysusersdir}/pidash.conf <<'SYSUSERS_EOF'
%{pidash_sysusers}
SYSUSERS_EOF

# --- tmpfiles: Snapcast FIFO in /run/pidash-snap + home directory of the user pidash ---
install -D -m 0644 packaging/tmpfiles/pidash-snapaudio.conf %{buildroot}%{_tmpfilesdir}/pidash-snapaudio.conf
install -D -m 0644 packaging/tmpfiles/pidash-home.conf      %{buildroot}%{_tmpfilesdir}/pidash-home.conf

# --- WirePlumber setting of the user pidash. That user links it into its home directory itself:
# before every start of WirePlumber (user unit), and once from %%post ---
install -D -m 0644 packaging/wireplumber/50-pidash-headless.conf %{buildroot}%{_datadir}/pidash/wireplumber/50-pidash-headless.conf
install -D -m 0755 packaging/libexec/pidash-headless.sh %{buildroot}%{_libexecdir}/pidash/pidash-headless.sh
install -D -m 0644 packaging/systemd/user/pidash-headless.service %{buildroot}%{_userunitdir}/pidash-headless.service
install -d %{buildroot}%{_userunitdir}/wireplumber.service.wants
ln -s ../pidash-headless.service %{buildroot}%{_userunitdir}/wireplumber.service.wants/pidash-headless.service

# --- Example configuration: the LIVE settings file is /var/lib/pidash/pidash.toml (writable by
#     the service), not in /etc/pidash, which belongs to root. The package only ships the
#     template; %%post migrates an old file. ---
install -D -m 0644 packaging/config/pidash.toml %{buildroot}%{_datadir}/pidash/pidash.toml.example

# --- Data directories (empty; ownership through %%files) ---
# assets/ = custom call to prayer MP3s (PIDASH_ASSETS), media/ = ambient/video
mkdir -p %{buildroot}%{_localstatedir}/lib/pidash/assets
mkdir -p %{buildroot}%{_localstatedir}/lib/pidash/media

# --- Subpackage sounds ---
install -d %{buildroot}%{_datadir}/pidash/assets
install -m 0644 -t %{buildroot}%{_datadir}/pidash/assets packaging/sounds/*.mp3

# --- Subpackage screen ---
install -m 0755 -t %{buildroot}%{_libexecdir}/pidash packaging/screen/*.sh
install -m 0644 -t %{buildroot}%{_unitdir} packaging/screen/*.service packaging/screen/*.timer
install -D -m 0644 packaging/screen/sysusers.conf %{buildroot}%{_sysusersdir}/pidash-screen.conf
install -D -m 0644 packaging/screen/tmpfiles.conf %{buildroot}%{_tmpfilesdir}/pidash-screen.conf
install -D -m 0644 packaging/screen/pulse.conf %{buildroot}%{_datadir}/pipewire/pipewire-pulse.conf.d/50-pidash-screen.conf
for u in pipewire.socket pipewire.service pipewire-pulse.socket pipewire-pulse.service wireplumber.service; do
    install -D -m 0644 packaging/screen/no-own-sound.conf %{buildroot}%{_userunitdir}/$u.d/50-pidash-screen.conf
done
install -D -m 0644 packaging/screen/policy.json %{buildroot}%{_sysconfdir}/opt/chrome/policies/managed/pidash.json
install -D -m 0644 packaging/screen/policy.json %{buildroot}%{_sysconfdir}/chromium/policies/managed/pidash.json

# --- Subpackage lights ---
install -D -m 0644 packaging/systemd/user-preset/80-pidash-lights.preset %{buildroot}%{_userpresetdir}/80-pidash-lights.preset
install -D -m 0755 packaging/libexec/dirigera-daemon.py %{buildroot}%{_libexecdir}/pidash/dirigera-daemon.py
install -D -m 0644 packaging/systemd/user/dirigera-daemon.service %{buildroot}%{_userunitdir}/dirigera-daemon.service

# --- Subpackages ytdlp and ffmpeg ---
# ffmpeg and ffprobe share a directory, since yt-dlp takes one path for both. It is not the one
# where pidash-youtube had all three up to 0.12.0: that way no file moves between the packages.
install -D -m 0755 %{SOURCE1} %{buildroot}%{_libexecdir}/pidash/bin/yt-dlp
install -D -m 0755 %{SOURCE2} %{buildroot}%{_libexecdir}/pidash/bin/ffmpeg
install -D -m 0755 %{SOURCE3} %{buildroot}%{_libexecdir}/pidash/bin/ffprobe
install -D -m 0644 %{SOURCE4} %{buildroot}%{_licensedir}/pidash-ffmpeg/LICENSE.txt
install -D -m 0644 packaging/systemd/system/pidash.service.d/30-ytdlp.conf %{buildroot}%{_unitdir}/pidash.service.d/30-ytdlp.conf

# --- Subpackage release: package source and keys ---
install -D -m 0644 packaging/rpm/pidash.repo %{buildroot}%{_sysconfdir}/yum.repos.d/pidash.repo
install -D -m 0644 %{SOURCE5} %{buildroot}%{_sysconfdir}/pki/rpm-gpg/RPM-GPG-KEY-pidash
install -D -m 0644 %{SOURCE6} %{buildroot}%{_sysconfdir}/pki/rpm-gpg/RPM-GPG-KEY-pidash-next

%pre
# --- User and groups -------------------------------------------------------------------
# Applied inline, because the sysusers file of the package is not there yet in %%pre. The user
# needs a real user session with linger for the PipeWire and Snapcast user services; an
# existing user is left unchanged. Home directory: tmpfiles (pidash-home.conf).
if command -v systemd-sysusers >/dev/null 2>&1; then
systemd-sysusers - <<'SYSUSERS_EOF' || :
%{pidash_sysusers}
SYSUSERS_EOF
fi

st=%{_localstatedir}/lib/rpm-state/pidash
mkdir -p "$st" 2>/dev/null || :
rm -f "$st"/first-install "$st"/*.prev "$st"/snapserver.sum "$st"/headless-new 2>/dev/null || :
# Remember a first installation: only then does %%posttrans restart a running snapserver
# without comparing the configuration.
if [ "$1" -eq 1 ]; then
    : > "$st/first-install" 2>/dev/null || :
fi
# Save local values: older versions shipped audio.conf with a MAC address. On upgrade rpm
# replaces an UNCHANGED %%config(noreplace) file with the new (empty) one, so %%posttrans
# restores the value from this copy and the upgrade does not lose the Bluetooth speaker.
# The old settings file is saved as well, so that it is certain to stay.
for f in %{_sysconfdir}/pidash/audio.conf \
         %{_sysconfdir}/pidash/pidash.toml; do
    if [ -f "$f" ]; then
        cp -p "$f" "$st/$(basename "$f").prev" 2>/dev/null || :
    fi
done
# Fingerprint of the files that matter to snapserver, compared in %%posttrans.
( %{pidash_snapsum} ) > "$st/snapserver.sum" 2>/dev/null || :
# The Bluetooth autoconnect timer was added in 0.2.5. %%systemd_post applies the preset of new
# units only on first installation ($1=1), NOT on upgrade ($1=2), so the timer would stay off
# there. Remember here that the unit is new; %%posttrans then enables and starts it.
if [ ! -e %{_unitdir}/pidash-bt-autoconnect.timer ]; then
    : > "$st/bt-timer-new" 2>/dev/null || :
fi
# The same for the path unit for updates from the web interface.
if [ ! -e %{_unitdir}/pidash-update.path ]; then
    : > "$st/update-path-new" 2>/dev/null || :
fi
# And for the path unit of the root helper (pidash-plugins.sh).
if [ ! -e %{_unitdir}/pidash-plugins.path ]; then
    : > "$st/plugins-path-new" 2>/dev/null || :
fi
# And for the path unit of the speaker helper (pidash-speaker.sh).
if [ ! -e %{_unitdir}/pidash-speaker.path ]; then
    : > "$st/speaker-path-new" 2>/dev/null || :
fi
# And for Wi-Fi from wifi.txt, which only devices made from the image use, see %%posttrans.
if [ ! -e %{_unitdir}/pidash-wifi.service ]; then
    : > "$st/wifi-new" 2>/dev/null || :
fi
# The WirePlumber setting for Bluetooth without a seat came with 0.13.0, and WirePlumber reads
# it only at its start. Remember that it is new; %%posttrans then restarts WirePlumber once.
if [ ! -e /home/pidash/.config/wireplumber/wireplumber.conf.d/50-pidash-headless.conf ]; then
    : > "$st/headless-new" 2>/dev/null || :
fi
# Units of versions before 0.13: stop and disable them as long as their unit files are still
# there.
if [ -e %{_userunitdir}/wa-baileys.service ] \
   && [ -x /usr/lib/systemd/systemd-update-helper ]; then
    /usr/lib/systemd/systemd-update-helper remove-user-units wa-baileys.service >/dev/null 2>&1 || :
fi
if [ -e %{_userunitdir}/cloudflared.service ] \
   && [ -x /usr/lib/systemd/systemd-update-helper ]; then
    /usr/lib/systemd/systemd-update-helper remove-user-units cloudflared.service >/dev/null 2>&1 || :
fi
exit 0

%post
# %%systemd_post applies the preset (80-pidash.preset) on first installation and respects the
# choice of the admin on upgrades.
%systemd_post pidash.service pidash-bt-autoconnect.timer pidash-update.path pidash-plugins.path pidash-speaker.path
# User preset: enables the audio chain (geb-route/-snapfeed/-snapclient) globally on first
# installation only; the units have ConditionUser=pidash.
%systemd_user_post geb-route.service geb-snapfeed.service geb-snapclient.service
# Fallback for the `m` line in sysusers, in case systemd-sysusers was missing in the buildroot
# or image.
usermod -aG audio pidash 2>/dev/null || :
# linger: the user services run without an interactive login.
loginctl enable-linger pidash >/dev/null 2>&1 || :
# Create these right away and not only after a reboot: FIFO in /run/pidash-snap + home.
%tmpfiles_create %{_tmpfilesdir}/pidash-snapaudio.conf %{_tmpfilesdir}/pidash-home.conf
# The WirePlumber setting, now and not only at the next start of WirePlumber. As the user pidash:
# root would follow a link in a home that is not its own.
setpriv --reuid=pidash --regid=pidash --init-groups %{_libexecdir}/pidash/pidash-headless.sh >/dev/null 2>&1 || :

# The settings file moved from /etc/pidash (owned by root) to /var/lib/pidash (writable by the
# service). Migrate it once, ONLY if the target is missing; the old file stays for a rollback
# to an older version. Done in %%post, i.e. before the systemd triggers restart the unit, so
# that the service already starts with the old settings.
cfg_old=%{_sysconfdir}/pidash/pidash.toml
cfg_new=%{_localstatedir}/lib/pidash/pidash.toml
if [ ! -e "$cfg_new" ] && [ -f "$cfg_old" ]; then
    if install -o pidash -g pidash -m 0640 "$cfg_old" "$cfg_new" 2>/dev/null; then
        echo "pidash: migrated $cfg_old to $cfg_new (the old file stays)" >&2
        # The old file used to belong to the service user, who must no longer be able to
        # change it.
        chown root:root "$cfg_old" 2>/dev/null || :
        chmod 0644 "$cfg_old" 2>/dev/null || :
    fi
fi

# XDG_RUNTIME_DIR must point to the REAL uid of the user pidash (ALSA PipeWire plugin ->
# /run/user/<uid>/pipewire-0). On the AlmaLinux image for the Pi, `almalinux` already has uid
# 1000, and a hard-coded /run/user/1000 would silently break the audio. So write the real uid
# into a drop-in (the geb-*.sh helpers use id -u).
# The same drop-in orders the service after the user manager of pidash, so that
# /run/user/<uid>/pipewire-0 exists at boot. The file is %%ghost in the manifest.
uid=$(id -u pidash 2>/dev/null) || uid=""
if [ -n "$uid" ]; then
    install -d -m 0755 %{_sysconfdir}/systemd/system/pidash.service.d
    printf '[Unit]\nAfter=user@%%s.service\nWants=user@%%s.service\n\n[Service]\nEnvironment=XDG_RUNTIME_DIR=/run/user/%%s\n' \
        "$uid" "$uid" "$uid" \
        > %{_sysconfdir}/systemd/system/pidash.service.d/10-runtime-dir.conf
fi
# ONE daemon-reload covers the uid drop-in and the snapserver drop-in (50-pidash.conf); the
# %%systemd macros only reload pidash.service, not snapserver.
systemctl daemon-reload >/dev/null 2>&1 || :
# %%posttrans enables and starts the Bluetooth autoconnect timer (covers the first
# installation AND an upgrade that adds the unit).

%preun
%systemd_preun pidash.service pidash-bt-autoconnect.service pidash-bt-autoconnect.timer pidash-update.path pidash-update.service pidash-plugins.path pidash-plugins.service pidash-boot-access.service pidash-wifi.service
%systemd_preun pidash-speaker.path pidash-speaker.service
%systemd_preun pidash-update-auto.timer pidash-update-auto.service
%systemd_user_preun geb-route.service geb-snapfeed.service geb-snapclient.service

%postun
%systemd_postun_with_restart pidash.service
# Restart user units on upgrade (systemd-update-helper mark-restart-user-units), so that
# changes to the unit files or the scripts they start (geb-route.sh, geb-snapfeed/pw-record)
# take effect right away. Otherwise the old process would keep running until the next reboot.
# The guard in the macro ($1>=1) limits this to upgrades.
%systemd_user_postun_with_restart geb-route.service geb-snapfeed.service geb-snapclient.service
%systemd_postun pidash-bt-autoconnect.service pidash-bt-autoconnect.timer
# WITHOUT a restart: pidash-update.service may be the one running this very upgrade.
%systemd_postun pidash-update.path pidash-update.service
# Only the path unit, for a changed list of requests. The helper itself runs for a moment only.
%systemd_postun_with_restart pidash-plugins.path
%systemd_postun pidash-plugins.service
%systemd_postun_with_restart pidash-speaker.path
%systemd_postun pidash-speaker.service
# On final removal rpm deletes the %%ghost drop-in 10-runtime-dir.conf itself; systemd then has
# to reload.
if [ $1 -eq 0 ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
    # The link of pidash-headless.sh would point to nothing. Removed as the user pidash, like it
    # was made.
    setpriv --reuid=pidash --regid=pidash --init-groups \
        rm -f /home/pidash/.config/wireplumber/wireplumber.conf.d/50-pidash-headless.conf >/dev/null 2>&1 || :
    # The user stays, because its data does, but nothing of it has to start at boot any more.
    # Without a running logind only the marker can go.
    loginctl disable-linger pidash >/dev/null 2>&1 || rm -f %{_localstatedir}/lib/systemd/linger/pidash || :
fi

%posttrans
st=%{_localstatedir}/lib/rpm-state/pidash
# --- Restore local values, see %%pre ---
# audio.conf: the old file had a MAC address, the new one (replaced because unchanged) has not.
if [ -f "$st/audio.conf.prev" ] \
   && grep -Eq '^PIDASH_BT_MAC=[^[:space:]]+' "$st/audio.conf.prev" \
   && ! grep -Eq '^PIDASH_BT_MAC=[^[:space:]]+' %{_sysconfdir}/pidash/audio.conf 2>/dev/null; then
    install -m 0644 -o root -g root "$st/audio.conf.prev" %{_sysconfdir}/pidash/audio.conf \
        && echo "pidash: kept PIDASH_BT_MAC from the previous audio.conf" >&2 || :
fi
# Keep the old settings file even if rpm has removed it on upgrade (it is no longer in the
# payload).
if [ ! -e %{_sysconfdir}/pidash/pidash.toml ] && [ -f "$st/pidash.toml.prev" ]; then
    install -m 0644 -o root -g root "$st/pidash.toml.prev" %{_sysconfdir}/pidash/pidash.toml 2>/dev/null || :
fi

# A kept snapserver.conf (edited by the admin, %%config(noreplace)) may still point to the old
# FIFO in /tmp. Change it to the new path, otherwise the feed would write to
# /run/pidash-snap/fifo while snapserver reads /tmp/geb-snapfifo.
snapconf=%{_sysconfdir}/pidash/snapserver.conf
if [ -f "$snapconf" ] && grep -q 'pipe:///tmp/geb-snapfifo' "$snapconf"; then
    sed -i 's#pipe:///tmp/geb-snapfifo#pipe:///run/pidash-snap/fifo#' "$snapconf" \
        && echo "pidash: changed the FIFO path in $snapconf to /run/pidash-snap/fifo" >&2 || :
fi

# Restart snapserver ONLY on first installation or after a configuration change (a restart
# throws all multi-room clients out of sync). Compares the fingerprint from %%pre with the
# current one (snapserver.conf, drop-in, autoplay.js, snapweb builder). If snapserver is not
# running, try-restart does nothing.
newsum=$( %{pidash_snapsum} ) || newsum=""
oldsum=$(cat "$st/snapserver.sum" 2>/dev/null) || oldsum=""
if [ -e "$st/first-install" ] || [ "$newsum" != "$oldsum" ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
    systemctl try-restart snapserver.service >/dev/null 2>&1 || :
    # Remove the old, now unused FIFO from /tmp.
    [ -p /tmp/geb-snapfifo ] && rm -f /tmp/geb-snapfifo 2>/dev/null || :
fi

# Enable (according to 80-pidash.preset) and start a newly added Bluetooth autoconnect timer
# without a reboot, also on upgrade (marker from %%pre). On later upgrades the unit already
# exists, there is no marker, and the choice of the admin stays.
if [ -e "$st/bt-timer-new" ]; then
    systemctl preset pidash-bt-autoconnect.timer >/dev/null 2>&1 || :
    systemctl start  pidash-bt-autoconnect.timer >/dev/null 2>&1 || :
fi
if [ -e "$st/update-path-new" ]; then
    systemctl preset pidash-update.path >/dev/null 2>&1 || :
    systemctl start  pidash-update.path >/dev/null 2>&1 || :
fi
# The same for the helper. Until it runs, PiDash restarts by exiting, as before.
if [ -e "$st/plugins-path-new" ]; then
    systemctl preset pidash-plugins.path >/dev/null 2>&1 || :
    systemctl start  pidash-plugins.path >/dev/null 2>&1 || :
fi
if [ -e "$st/speaker-path-new" ]; then
    systemctl preset pidash-speaker.path >/dev/null 2>&1 || :
    systemctl start  pidash-speaker.path >/dev/null 2>&1 || :
fi
# New images enable pidash-wifi themselves; a device made from an older one gets it here. Its sign
# is that the other helper for the boot partition is enabled, which no preset does. The next
# start is early enough. Without the marker, the choice of the admin stays.
if [ -e "$st/wifi-new" ] && systemctl is-enabled --quiet pidash-boot-access.service 2>/dev/null; then
    systemctl enable pidash-wifi.service >/dev/null 2>&1 || :
fi
# A running WirePlumber of the user pidash has not read the new setting yet (marker from %%pre).
# The speakers are gone for a moment; the audio chain finds them again by itself.
if [ -e "$st/headless-new" ] && [ -d /run/systemd/system ]; then
    timeout 20 systemctl --user -M pidash@ try-restart wireplumber.service >/dev/null 2>&1 || :
fi
rm -f "$st"/first-install "$st"/*.prev "$st"/snapserver.sum "$st"/bt-timer-new "$st"/update-path-new "$st"/plugins-path-new "$st"/speaker-path-new "$st"/wifi-new "$st"/headless-new 2>/dev/null || :

%post screen
%systemd_post pidash-screen.service pidash-screen-chrome.timer
%tmpfiles_create %{_tmpfilesdir}/pidash-screen.conf

%preun screen
%systemd_preun pidash-screen.service pidash-screen-chrome.timer

%postun screen
%systemd_postun_with_restart pidash-screen.service

%post lights
%systemd_user_post dirigera-daemon.service
if [ $1 -eq 1 ]; then install -D /dev/null %{lights_start} || :; fi
exit 0

%preun lights
%systemd_user_preun dirigera-daemon.service

%posttrans lights
# systemd only starts newly enabled user units at the next login or reboot.
if [ -e %{lights_start} ]; then
    rm -f %{lights_start}
    if [ -d /run/systemd/system ]; then
        timeout 20 systemctl --user -M pidash@ daemon-reload >/dev/null 2>&1 || :
        timeout 20 systemctl --user -M pidash@ restart dirigera-daemon.service \
            || echo "pidash-lights: the lights service will only start after the next reboot" >&2
    fi
fi
exit 0

# Restart the user units of the subpackage on upgrade as well (same reason as above).
%postun lights
%systemd_user_postun_with_restart dirigera-daemon.service

%post ytdlp
# The drop-in sets PIDASH_YTDLP to the bundled binary, and PiDash looks for it at the start. Only
# marked for a restart: systemd does that once at the end of the transaction, in which the main
# package may be updated as well.
if [ $1 -eq 1 ]; then %{_prefix}/lib/systemd/systemd-update-helper mark-restart-system-units pidash.service || :; fi

%postun ytdlp
if [ $1 -eq 0 ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
    systemctl try-restart pidash.service >/dev/null 2>&1 || :
fi

%files
%doc README.md
# hls.js (live TV, embedded in the binary): Apache-2.0, license notice of the npm package.
%license LICENSE
%license web/vendor/hls.js-LICENSE
# Fonts (also embedded): SIL Open Font License, whose text must be included.
%license web/fonts/*-OFL.txt
%{_bindir}/pidash
%dir %{_datadir}/pidash
%{_datadir}/pidash/fonts
# Example configuration: template for /var/lib/pidash/pidash.toml
%{_datadir}/pidash/pidash.toml.example
%dir %{_datadir}/pidash/examples
%{_datadir}/pidash/examples/snapserver.conf
%{_datadir}/pidash/examples/20-hosts.conf.example
%{_datadir}/pidash/examples/40-backup-copy.conf.example
%dir %{_libexecdir}/pidash
%{_libexecdir}/pidash/geb-route.sh
%{_libexecdir}/pidash/geb-snapclient-run.sh
%{_libexecdir}/pidash/bt-autoconnect.sh
%{_libexecdir}/pidash/pidash-audio-conf.sh
%{_libexecdir}/pidash/pidash-snapweb-root.sh
%dir %{_datadir}/pidash/snapweb
%{_datadir}/pidash/snapweb/autoplay.js
%{_unitdir}/pidash.service
%{_unitdir}/pidash-bt-autoconnect.service
%{_unitdir}/pidash-bt-autoconnect.timer
%{_libexecdir}/pidash/pidash-port.sh
%{_libexecdir}/pidash/pidash-update.sh
%{_unitdir}/pidash-update.path
%{_unitdir}/pidash-update.service
%{_unitdir}/pidash-update-auto.service
%{_unitdir}/pidash-update-auto.timer
%ifarch aarch64
%dir %{_sysconfdir}/dnf/plugins/needs-restarting.d
%config(noreplace) %{_sysconfdir}/dnf/plugins/needs-restarting.d/pidash.conf
%endif
%{_libexecdir}/pidash/pidash-plugins.sh
%{_unitdir}/pidash-plugins.path
%{_unitdir}/pidash-plugins.service
%{_libexecdir}/pidash/pidash-speaker.sh
%{_unitdir}/pidash-speaker.path
%{_unitdir}/pidash-speaker.service
%dir %attr(0755,root,root) %{_localstatedir}/lib/pidash-speaker
%{_libexecdir}/pidash/pidash-boot-access.sh
%{_unitdir}/pidash-boot-access.service
%{_libexecdir}/pidash/pidash-wifi.sh
%{_unitdir}/pidash-wifi.service
%{_datadir}/pidash/wifi.txt
%dir %attr(0755,root,root) %{_localstatedir}/lib/pidash-update
%ifarch aarch64
%dir %{_prefix}/lib/systemd/system.conf.d
%{_prefix}/lib/systemd/system.conf.d/50-pidash-watchdog.conf
%endif
%{_presetdir}/80-pidash.preset
%{_userpresetdir}/80-pidash.preset
%{_sysusersdir}/pidash.conf
%dir %{_unitdir}/snapserver.service.d
%{_unitdir}/snapserver.service.d/50-pidash.conf
# Drop-in for allowed hosts: owned by root (NOT pidash), so that the settings page, which runs
# as pidash, cannot move this security boundary.
%dir %{_sysconfdir}/systemd/system/pidash.service.d
%config(noreplace) %{_sysconfdir}/systemd/system/pidash.service.d/20-hosts.conf
# Created by %%post (real uid of the user pidash, ordering after its user manager). Not in the
# payload, but in the manifest, so that rpm deletes it on removal.
%ghost %{_sysconfdir}/systemd/system/pidash.service.d/10-runtime-dir.conf
%{_userunitdir}/geb-route.service
%{_userunitdir}/geb-unroute.service
%{_userunitdir}/geb-snapfeed.service
%{_userunitdir}/geb-snapclient.service
%{_userunitdir}/pidash-headless.service
# The directory with its one link, which starts pidash-headless.service with WirePlumber.
%{_userunitdir}/wireplumber.service.wants/
%{_tmpfilesdir}/pidash-snapaudio.conf
%{_tmpfilesdir}/pidash-home.conf
%dir %{_datadir}/pidash/wireplumber
%{_datadir}/pidash/wireplumber/50-pidash-headless.conf
%{_libexecdir}/pidash/pidash-headless.sh
# /etc/pidash belongs to root: root scripts (bt-autoconnect) read here, and the process running
# as pidash, which is exposed to the network, must not create or replace anything in it.
%dir %attr(0755,root,root) %{_sysconfdir}/pidash
# Former location of the settings file, no longer in the payload (now in /var/lib/pidash).
# %%ghost keeps it in the manifest, so that rpm does NOT remove an existing file on upgrade.
%ghost %config(noreplace) %attr(0644,root,root) %{_sysconfdir}/pidash/pidash.toml
%config(noreplace) %attr(0644,root,root) %{_sysconfdir}/pidash/audio.conf
%dir %{_sysconfdir}/avahi
%dir %{_sysconfdir}/avahi/services
%config(noreplace) %{_sysconfdir}/avahi/services/pidash.service
%config(noreplace) %attr(0644,root,root) %{_sysconfdir}/pidash/snapserver.conf
%dir %attr(0750,pidash,pidash) %{_localstatedir}/lib/pidash
%dir %attr(0750,pidash,pidash) %{_localstatedir}/lib/pidash/assets
%dir %attr(0750,pidash,pidash) %{_localstatedir}/lib/pidash/media

%files screen
%{_libexecdir}/pidash/pidash-screen.sh
%{_libexecdir}/pidash/pidash-screen-chrome.sh
%{_unitdir}/pidash-screen.service
%{_unitdir}/pidash-screen-chrome.service
%{_unitdir}/pidash-screen-chrome.timer
%{_sysusersdir}/pidash-screen.conf
%{_tmpfilesdir}/pidash-screen.conf
%{_datadir}/pipewire/pipewire-pulse.conf.d/50-pidash-screen.conf
%dir %{_userunitdir}/pipewire.socket.d
%dir %{_userunitdir}/pipewire.service.d
%dir %{_userunitdir}/pipewire-pulse.socket.d
%dir %{_userunitdir}/pipewire-pulse.service.d
%dir %{_userunitdir}/wireplumber.service.d
%{_userunitdir}/*.d/50-pidash-screen.conf
# Google Chrome does not come as a package, so nobody else owns its directories.
%dir %{_sysconfdir}/opt/chrome
%dir %{_sysconfdir}/opt/chrome/policies
%dir %{_sysconfdir}/opt/chrome/policies/managed
%config(noreplace) %{_sysconfdir}/opt/chrome/policies/managed/pidash.json
# Chromium's own package does not list all of these.
%dir %{_sysconfdir}/chromium
%dir %{_sysconfdir}/chromium/policies
%dir %{_sysconfdir}/chromium/policies/managed
%config(noreplace) %{_sysconfdir}/chromium/policies/managed/pidash.json

%files sounds
%{_datadir}/pidash/assets/

%files lights
%{_libexecdir}/pidash/dirigera-daemon.py
%{_userpresetdir}/80-pidash-lights.preset
%{_userunitdir}/dirigera-daemon.service

%files youtube

%files ytdlp
%dir %{_libexecdir}/pidash
%dir %{_libexecdir}/pidash/bin
%{_libexecdir}/pidash/bin/yt-dlp
%{_libexecdir}/pidash/bin/ffprobe
%dir %{_unitdir}/pidash.service.d
%{_unitdir}/pidash.service.d/30-ytdlp.conf

%files ffmpeg
%dir %{_licensedir}/pidash-ffmpeg
%license %{_licensedir}/pidash-ffmpeg/LICENSE.txt
%dir %{_libexecdir}/pidash
%dir %{_libexecdir}/pidash/bin
%{_libexecdir}/pidash/bin/ffmpeg

%files release
# An existing file stays: a device may use a source of its own under this name.
%config(noreplace) %{_sysconfdir}/yum.repos.d/pidash.repo
%{_sysconfdir}/pki/rpm-gpg/RPM-GPG-KEY-pidash
%{_sysconfdir}/pki/rpm-gpg/RPM-GPG-KEY-pidash-next

%changelog
* Fri Jan 01 2027 PiDash maintainers <noreply@github.com> - 0.20.0-1
- The browser extension can play the sound of a YouTube tab on the speakers, live and without a download.
- A normal video from YouTube is kept on the disk when it first plays and plays from there afterwards.
- yt-dlp 2026.12.12, with the Node.js of the system as its JavaScript runtime.

* Fri Jan 01 2027 PiDash maintainers <noreply@github.com> - 0.19.1-1
- The tab "YouTube" plays a pasted link to a video at once, also while YouTube refuses the searches of the device.

* Fri Jan 01 2027 PiDash maintainers <noreply@github.com> - 0.19.0-1
- A video from YouTube plays on every screen in YouTube's own player, without an account and without yt-dlp.
- The player has a tab "YouTube" with its own search and a remote control.

* Tue Dec 29 2026 PiDash maintainers <noreply@github.com> - 0.18.1-1
- A station or Live TV that cannot be played is reported; after ten minutes PiDash returns to the previous source.
- Reading a YouTube playlist again keeps the songs added by hand.
- The picture from Mecca keeps trying during a call to prayer.

* Mon Dec 28 2026 PiDash maintainers <noreply@github.com> - 0.18.0-1
- PiDash keeps the delays of the Snapcast clients and sets them again; a browser player next to a native one is muted.
- Clients that stopped playing along are reported; a source change empties the queue.
- Source, pause and position survive a restart and a power cut.

* Mon Dec 28 2026 PiDash maintainers <noreply@github.com> - 0.17.2-1
- snapclient plays through the ALSA device of PipeWire: the cuts in the music (about 20 a minute) did not occur in 14 minutes.
- The audio units read /etc/pidash/audio.conf and the chosen speaker again (ignored since 0.11.0).
- pipewire-alsa is required with snapclient; the app reloads by itself after an update.

* Mon Dec 28 2026 PiDash maintainers <noreply@github.com> - 0.17.1-1
- Sources always play at full level; the volume always means the speaker, also while Sunrise TV is open.

* Sat Dec 26 2026 PiDash maintainers <noreply@github.com> - 0.17.0-1
- Calendars are connected only in the app; the file calendars.txt is no longer read.

* Sat Dec 26 2026 PiDash maintainers <noreply@github.com> - 0.16.0-1
- Italian is removed: PiDash speaks English and German.

* Sat Dec 26 2026 PiDash maintainers <noreply@github.com> - 0.15.0-1
- Player: the live picture of Live TV in the app, in step with the speakers.
- Speaker switched off: volume and mute of PiDash also act on the TV or sound card that stands in.
- Test sound of a call to prayer: refused with the reason while the correct time is not known.

* Fri Dec 25 2026 PiDash maintainers <noreply@github.com> - 0.14.0-1
- Italian, in the app, the setup and on the wall displays.
- Bluetooth: connect a speaker in the browser instead of a terminal.
- Wi-Fi without a cable, through the file wifi.txt on the card.
- A forgotten password can be replaced with a code that only the device's own screen shows.
- Call to prayer: nothing cuts it off any more, and prayer times are right in more places.

* Fri Dec 25 2026 PiDash maintainers <noreply@github.com> - 0.13.4-1
- Bluetooth: a speaker with a microphone no longer connects as a telephone headset, which was silent.
- Radio: 74 Swiss stations, in groups that open one at a time.
- Displays in portrait: channel and volume stand below the Live TV picture.

* Fri Dec 25 2026 PiDash maintainers <noreply@github.com> - 0.13.3-1
- IKEA lamps: changing the color works again.
- A setting that the lamp hub refuses is no longer reported as "offline".

* Fri Dec 25 2026 PiDash maintainers <noreply@github.com> - 0.13.2-1
- Devices: a tab for each kind you have.
- Player: playlists, radio, Live TV and the songs played last are tabs.
- Home: the favorites stand two side by side.

* Fri Dec 25 2026 PiDash maintainers <noreply@github.com> - 0.13.1-1
- Player: the large player comes first on its page, the volume is in the header.
- Appearance: a color of your choice, and the fonts Onest, Geist and Figtree.
- Sunrise TV: the browser extension updates itself and says why a wall is missing
  instead of showing an empty window.
- Next prayer: right on nights when Maghrib or Isha is after midnight.
- Lamps: a hub that is gone no longer takes the lamps of the other along.
- Many smaller corrections, see CHANGELOG.md.

* Thu Dec 24 2026 PiDash maintainers <noreply@github.com> - 0.13.0-1
- First public release.
- Weather, calendars, lamps, displays, desk and prayer times can be switched off.
- Signed package source: updates of PiDash and of the system from the web interface.
- Radio works with the main package alone (new package pidash-ffmpeg).
- yt-dlp has a package of its own, pidash-ytdlp: Live TV and Mecca do not need
  pidash-youtube.
- Restarts of the service are fast every time (pidash-plugins.path).
- Bluetooth speakers appear without anyone signed in on the device.
- The Raspberry Pi image takes SSH keys and an account reset from files on its
  boot partition (pidash-boot-access.service).

* Thu Dec 24 2026 PiDash maintainers <noreply@github.com> - 0.12.0-1
- Last version before the first public release.
