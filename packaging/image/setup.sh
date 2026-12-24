#!/usr/bin/env bash
# Runs INSIDE the Raspberry Pi image while it is being built (image.sh, chroot).
set -euo pipefail

r=/tmp/rpms
dnf -y install --setopt=install_weak_deps=False epel-release
# Swap to compressed memory instead of the card.
dnf -y install --setopt=install_weak_deps=False --enablerepo=crb \
  avahi bluez pipewire pipewire-alsa pipewire-pulseaudio pipewire-utils wireplumber alsa-utils \
  mesa-dri-drivers google-noto-color-emoji-fonts zram-generator zram-generator-defaults \
  $r/snapserver-[0-9]*.aarch64.rpm $r/snapclient-[0-9]*.aarch64.rpm \
  $r/pidash-[0-9]*.aarch64.rpm $r/pidash-release-*.noarch.rpm \
  $r/pidash-ffmpeg-*.aarch64.rpm $r/pidash-youtube-*.aarch64.rpm $r/pidash-ytdlp-*.aarch64.rpm \
  $r/pidash-lights-*.noarch.rpm $r/pidash-sounds-*.noarch.rpm $r/pidash-screen-*.noarch.rpm
sed -i '\#^/swapfile#d' /etc/fstab
rm -f /swapfile

systemctl enable pidash snapserver avahi-daemon bluetooth pidash-screen pidash-boot-access
# Security updates of the system by themselves, without anybody asking (docs/install.md, "Updates").
systemctl enable pidash-update-auto.timer
systemctl disable snapclient
# logind is not running during the build; this is what `loginctl enable-linger` creates.
install -d /var/lib/systemd/linger
touch /var/lib/systemd/linger/pidash
firewall-offline-cmd --add-service=http --add-service=mdns
firewall-offline-cmd --add-port=1704/tcp --add-port=1780/tcp

# Spare the card: keep logs in memory only. rsyslog and auditd would write them to /var/log;
# without auditd, SELinux messages go to the journal. Without /var/log/journal that stays in
# memory anyway.
systemctl disable rsyslog auditd
install -d /etc/systemd/journald.conf.d
printf '[Journal]\nStorage=volatile\nRuntimeMaxUse=64M\n' >/etc/systemd/journald.conf.d/50-pidash.conf

# yt-dlp unpacks 88 MB into /tmp at every start: into memory instead of the card. zram takes
# what is too much; the limit is half of the memory.
systemctl enable tmp.mount

# >>> boot-private (tests/packaging/test-image-setup.sh runs these lines)
# /boot is FAT: it has no owners, so by default every user can read it, also user-data with the
# Wi-Fi password. Only root needs it (cloud-init, firmware and kernel updates).
fstab="${PIDASH_FSTAB:-/etc/fstab}"
new="$(awk '$2 == "/boot" && $3 == "vfat" { gsub(/,?[fd]?umask=[0-9]+/, "", $4); $4 = $4 ",umask=0077"; sub(/^,/, "", $4) } { print }' "$fstab")"
printf '%s\n' "$new" >"$fstab"
awk '$2 == "/boot" && $3 == "vfat" && $4 ~ /umask=0077/ { found = 1 } END { exit !found }' "$fstab" \
  || { echo "setup.sh: $fstab has no FAT /boot, cannot hide it from other users" >&2; exit 1; }
# <<< boot-private

passwd -l root
echo pidash >/etc/hostname
dnf clean all
rm -rf /var/cache/dnf /var/log/dnf* /var/log/hawkey.log
