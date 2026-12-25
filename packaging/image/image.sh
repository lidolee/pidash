#!/usr/bin/env bash
# Builds the ready-made image for the Raspberry Pi 4/5 with a screen: write it to a card or
# SSD, switch on, done (docs/install.md). Run as root on an aarch64 machine:
#
#   packaging/image/image.sh RPM-DIRECTORY [SSH-KEY.pub]
#
# RPM-DIRECTORY: the RPMs of PiDash and Snapcast; pidash-release among them is where the device
# gets later versions from. With pidash-repository.tar.gz of the release next to them, the device
# knows the list of versions it starts from; signed packages without it stop the build, unsigned
# ones make a rehearsal. Nothing is uploaded.
# PIDASH_IMAGE_URL, PIDASH_ICON_URL: web directory the image will be placed in, and an icon;
# creates the list for the Raspberry Pi Imager as well (imager.sh).
#
# Based on the AlmaLinux image for the Pi, with the updates of the day of the build; the packages
# are listed in pidash-pi-VERSION.packages.txt next to the image.
set -euo pipefail
rpms="$(realpath "${1:?image.sh RPM-DIRECTORY [SSH-KEY.pub]}")"
key="${2:+$(cat "$2")}"
here="$(cd "$(dirname "$0")" && pwd)"

base=AlmaLinux-10-RaspberryPi-gpt-10.3-20261117.aarch64.raw.xz
sum=3b124b75e807c2d74d0c0a90cc29d681922d453763fc1e2141706ccd4a97a27e
[ -f "$base" ] || curl -fL --retry 5 -o "$base" "https://repo.almalinux.org/almalinux/10/raspberrypi/images/$base"
echo "$sum  $base" | sha256sum -c -

shopt -s nullglob
main=("$rpms"/pidash-[0-9]*.aarch64.rpm)
[ ${#main[@]} -eq 1 ] || { echo "image.sh: expected exactly one pidash RPM for aarch64 in $rpms" >&2; exit 1; }
v="$(basename "${main[0]}")"; v="${v#pidash-}"; out="pidash-pi-${v%%-*}.img"

xz -dkc -T0 "$base" >"$out"
truncate -s +4G "$out"
echo ', +' | sfdisk -q -N 2 "$out"
loop="$(losetup -Pf --show "$out")"
m="$(mktemp -d)"
trap 'umount -R "$m" 2>/dev/null; losetup -d "$loop"; rmdir "$m"' EXIT
e2fsck -fp "${loop}p2" || [ $? -le 1 ]
resize2fs "${loop}p2"
mount "${loop}p2" "$m"
mount "${loop}p1" "$m/boot"
for d in dev proc sys; do mount --bind "/$d" "$m/$d"; done
mount -t tmpfs tmpfs "$m/run"
mount -t tmpfs tmpfs "$m/tmp"
mkdir "$m/tmp/rpms"
mount --bind "$rpms" "$m/tmp/rpms"
# In the image resolv.conf is a link into /run or missing; NetworkManager rewrites it.
rm -f "$m/etc/resolv.conf"
cp -L /etc/resolv.conf "$m/etc/resolv.conf"

cp "$here/setup.sh" "$m/tmp/setup.sh"
chroot "$m" bash /tmp/setup.sh
cp "$m/tmp/packages.txt" "${out%.img}.packages.txt"
echo "image.sh: $(wc -l <"${out%.img}.packages.txt") packages in the image:"
cat "${out%.img}.packages.txt"
# The packages of a release are signed, those of a rehearsal are not.
signed="$(chroot "$m" rpm -q --qf '%|DSAHEADER?{signed}:{%|RSAHEADER?{signed}:{%|SIGGPG?{signed}:{%|SIGPGP?{signed}:{unsigned}|}|}|}|\n' pidash)"
# Every device makes its own machine ID at its first start. The AlmaLinux image comes with an
# empty file, but a package installed above may have filled it (systemd does when it is
# updated), and then all devices would share one. Empty and not "uninitialized": that would
# apply the presets at the first start and undo what setup.sh has enabled (machine-id(5)).
: >"$m/etc/machine-id"
rm -f "$m/var/lib/dbus/machine-id" "$m/var/lib/systemd/random-seed"

# >>> first-revision (tests/packaging/test-image-setup.sh runs these lines)
# A device refuses a list of versions older than one it has seen (pidash-update.sh). A new one
# has seen none, and would take any old list with a valid signature. So it starts from the
# list of its own release, which lies next to the packages once they are signed. Not from the
# time of this build: that is later than the list of the release, which would then be refused.
# A release without its list stops here; a rehearsal goes on and says what it lacks.
case "$signed" in
  signed|unsigned) ;;
  *) echo "image.sh: cannot tell whether the package pidash is signed: '$signed'" >&2; exit 1 ;;
esac
if [ -f "$rpms/pidash-repository.tar.gz" ]; then
  rev="$(tar xzOf "$rpms/pidash-repository.tar.gz" el10/aarch64/repodata/repomd.xml \
    | sed -n 's:.*<revision>\([0-9]\{1,12\}\)</revision>.*:\1:p' | head -n1)"
  [ -n "$rev" ] || { echo "image.sh: the list of versions in pidash-repository.tar.gz has no revision" >&2; exit 1; }
  install -d -m 0755 "$m/var/lib/pidash-update"
  (umask 022; echo "$rev" >"$m/var/lib/pidash-update/revision")
  [ "$(cat "$m/var/lib/pidash-update/revision")" = "$rev" ] \
    || { echo "image.sh: /var/lib/pidash-update/revision could not be written" >&2; exit 1; }
  echo "image.sh: the device starts from the list of versions $rev"
elif [ "$signed" = signed ]; then
  echo "image.sh: the packages are signed, but pidash-repository.tar.gz of the release is not in $rpms:" \
    "the device would accept any old list of versions. Put the file next to the packages." >&2
  exit 1
else
  echo "image.sh: REHEARSAL: the packages are not signed and there is no pidash-repository.tar.gz," \
    "so /var/lib/pidash-update/revision is not written and the device accepts any list of versions." \
    "Not an image to hand out."
fi
# <<< first-revision

cp "$here/user-data" "$m/boot/user-data"
cp "$here/wifi.txt" "$m/boot/wifi.txt"
# In place of the one of AlmaLinux, which names an account this image does not have.
cp "$here/README.txt" "$m/boot/README.txt"
cat "$here/config.txt" >>"$m/boot/config.txt"
if [ -n "$key" ]; then
  install -d -m 700 "$m/root/.ssh"
  (umask 077; printf '%s\n' "$key" >"$m/root/.ssh/authorized_keys")
fi

: >"$m/etc/resolv.conf"
# SELinux relabels on first boot, since the build does not know the labels.
touch "$m/.autorelabel"
fstrim "$m" || :
umount -R "$m"
losetup -d "$loop"
rmdir "$m"
trap - EXIT
"$here/imager.sh" "$out" "${v%%-*}" "${PIDASH_IMAGE_URL:-}" ${PIDASH_ICON_URL:+"$PIDASH_ICON_URL"}
sha256sum "$out.xz"
