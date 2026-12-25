#!/usr/bin/env bash
# Runs INSIDE the Raspberry Pi image while it is being built (image.sh, chroot).
set -euo pipefail

r=/tmp/rpms
# The image of AlmaLinux is weeks old, and a new device is on the network before its first
# update: bring the system up to date now, kernel and firmware included. image.sh has mounted
# the partition of the firmware at /boot, where the package of the kernel puts its files.
dnf -y upgrade --setopt=install_weak_deps=False

# >>> boot-kernel (tests/packaging/test-image-setup.sh runs these lines)
# The firmware starts kernel8.img with initramfs8. The package of the kernel copies both from
# the files that carry its version, and builds the initramfs, in a scriptlet; when that fails,
# dnf goes on, and the image would start the old kernel without its modules, or not at all.
boot="${PIDASH_BOOT:-/boot}"
modules="${PIDASH_MODULES:-/lib/modules}"
stop() { echo "setup.sh: $boot: $*" >&2; exit 1; }
k="$(find "$boot" -maxdepth 1 -name 'kernel-*.img' | sed 's:.*/kernel-::; s:\.img$::' | sort -V | tail -n1)"
[ -n "$k" ] || stop "no kernel-VERSION.img"
[ -d "$modules/$k" ] || stop "kernel $k has no modules in $modules"
[ -s "$boot/initramfs-$k.img" ] || stop "no initramfs was built for kernel $k"
cmp -s "$boot/kernel-$k.img" "$boot/kernel8.img" || stop "kernel8.img is not kernel $k"
cmp -s "$boot/initramfs-$k.img" "$boot/initramfs8" || stop "initramfs8 does not belong to kernel $k"
cmp -s "$boot/config-kernel-$k.inc" "$boot/config-kernel.inc" || stop "config-kernel.inc does not belong to kernel $k"
[ -s "$boot/config.txt" ] || stop "no config.txt"
grep -q -E '(^| )root=[^ ]' "$boot/cmdline.txt" 2>/dev/null || stop "cmdline.txt names no root"
echo "setup.sh: $boot starts kernel $k"
# <<< boot-kernel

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
# The AlmaLinux image opens the port of cockpit, which is not installed.
firewall-offline-cmd --remove-service=cockpit
rm -f /etc/firewalld/zones/*.old

# Spare the card: keep logs in memory only. rsyslog and auditd would write them to /var/log;
# without auditd, SELinux messages go to the journal. Without /var/log/journal that stays in
# memory anyway.
systemctl disable rsyslog auditd
# Looks every hour whether the lists of the package sources are due, and writes them to the card.
# pidash-update loads them itself when it looks for updates.
systemctl disable dnf-makecache.timer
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

echo pidash >/etc/hostname
dnf clean all
rm -rf /var/cache/dnf /var/log/dnf* /var/log/hawkey.log
# For image.sh: what this image is made of.
rpm -qa | sort >/tmp/packages.txt

# >>> no-password (tests/packaging/test-image-setup.sh runs these lines)
# The AlmaLinux image locks root, but behind the lock stands the hash of a password that
# everybody knows, and whatever unlocks the account brings it back. `*` is no hash: nothing is
# left to unlock. sshd takes a key for such an account with and without PAM; for a `!` it does
# so only as long as UsePAM is on. After the last package, because useradd in a package writes
# the copies `shadow-` and so on again, with the old hash in them.
etc="${PIDASH_ETC:-/etc}"
new="$(awk -F: -v OFS=: '$1 == "root" { $2 = "*" } { print }' "$etc/shadow")"
printf '%s\n' "$new" >"$etc/shadow"
rm -f "$etc/shadow-" "$etc/gshadow-" "$etc/passwd-" "$etc/group-"
# Nobody else either: a hash would be a password nobody here chose, and an empty field lets
# everybody in.
grep -q '^root:\*:' "$etc/shadow" || { echo "setup.sh: $etc/shadow has no root" >&2; exit 1; }
open="$({ awk -F: '$2 !~ /^[!*]+$/ { print $1 }' "$etc/shadow"; awk -F: '$2 != "x" { print $1 }' "$etc/passwd"; } | tr '\n' ' ')"
[ -z "$open" ] || { echo "setup.sh: accounts with a password or without the need for one: $open" >&2; exit 1; }
# <<< no-password

# >>> leftovers (tests/packaging/test-image-setup.sh runs these lines)
# The answers the installer of AlmaLinux was given. /var/lib/dnf/history.sqlite is also from
# then, but stays: dnf keeps there which packages were asked for and which only came along, and
# without it never removes one that nothing needs any more.
root="${PIDASH_ROOT:-}"
rm -f "$root/root/anaconda-ks.cfg" "$root/root/original-ks.cfg"
# <<< leftovers
