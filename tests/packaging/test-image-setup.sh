#!/bin/bash
# Test for the part of packaging/image/setup.sh that hides /boot from everybody but root: the
# partition is FAT, has no owners, and holds user-data with the Wi-Fi password. And for the part
# of image.sh that tells a new device which list of versions it starts from.
#
#   bash tests/packaging/test-image-setup.sh        # exit 0 = all passed
set -u
cd "$(dirname "$0")/../.." || exit 1
T=$(mktemp -d) || exit 1
trap 'rm -rf "${T:?}"' EXIT
FAIL=0
check() { if [ "$2" = "$3" ]; then echo "ok   - $1"; else echo "FAIL - $1 (expected '$2', got '$3')"; FAIL=1; fi; }
# The lines between the two marks, with the file of the test.
sed -n '/^# >>> boot-private/,/^# <<< boot-private/p' packaging/image/setup.sh >"$T/part.sh"
run() { PIDASH_FSTAB=$T/fstab bash -euo pipefail "$T/part.sh" 2>/dev/null; echo $?; }
boot() { awk '$2 == "/boot" { print $4 }' "$T/fstab"; }

printf '%s\n' 'UUID=1 / ext4 defaults,noatime 0 0' 'UUID=2 /boot vfat defaults,noatime 0 0' >"$T/fstab"
check "the part exists" yes "$([ -s "$T/part.sh" ] && echo yes)"
check "/boot: only root" "0 defaults,noatime,umask=0077" "$(run) $(boot)"
check "the other lines stay" "UUID=1 / ext4 defaults,noatime 0 0" "$(head -n1 "$T/fstab")"
check "twice changes nothing" "0 defaults,noatime,umask=0077" "$(run) $(boot)"
printf '%s\n' 'UUID=2 /boot vfat defaults,umask=0022 0 0' >"$T/fstab"
check "an open umask is replaced" "0 defaults,umask=0077" "$(run) $(boot)"
printf '%s\n' 'UUID=1 / ext4 defaults 0 0' >"$T/fstab"
check "no FAT /boot: the build stops instead of leaving it open" 1 "$(run)"

# A new device refuses lists of versions older than the one of its release (pidash-update.sh
# compares with /var/lib/pidash-update/revision).
sed -n '/^# >>> first-revision/,/^# <<< first-revision/p' packaging/image/image.sh >"$T/rev.sh"
check "the part of image.sh exists" yes "$([ -s "$T/rev.sh" ] && echo yes)"
release() { # <content of repomd.xml>: the files of a release, with the signed package source
    rm -rf "${T:?}/rpms" "${T:?}/root" "${T:?}/el10"; mkdir -p "$T/rpms" "$T/root" "$T/el10/aarch64/repodata"
    printf '%s\n' "$1" >"$T/el10/aarch64/repodata/repomd.xml"
    tar czf "$T/rpms/pidash-repository.tar.gz" -C "$T" el10
}
seed() { rpms=$T/rpms m=$T/root bash -euo pipefail "$T/rev.sh" 2>/dev/null; echo $?; }
seeded() { cat "$T/root/var/lib/pidash-update/revision" 2>/dev/null; }
release '<repomd><revision>1766600000</revision></repomd>'
check "release: the device starts from the list of its release" "0 1766600000 644" "$(seed) $(seeded) $(stat -c %a "$T/root/var/lib/pidash-update/revision")"
# shellcheck disable=SC2016  # the command substitution is the hostile content
release '<repomd><revision>$(touch x)</revision></repomd>'
check "a list without a number: the build stops" "1 " "$(seed) $(seeded)"
release '<repomd/>'; rm "$T/rpms/pidash-repository.tar.gz"
check "rehearsal without a signed list: nothing is set" "0 " "$(seed) $(seeded)"
exit $FAIL
