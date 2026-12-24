#!/bin/bash
# Test for the part of packaging/image/setup.sh that hides /boot from everybody but root: the
# partition is FAT, has no owners, and holds user-data with the Wi-Fi password.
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
exit $FAIL
