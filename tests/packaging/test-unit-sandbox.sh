#!/bin/sh
# The units of the audio chain read /etc/pidash/audio.conf, which belongs to root, inside the
# sandbox their unit file sets up. The other tests pass the expected owner by hand and never
# see that sandbox; this one starts a real service of the user manager with the settings of
# each unit (systemd-run --user) and asks the library there.
#
# Skipped without a user manager (containers), and as root, where the sandbox maps root.
#
#   sh tests/packaging/test-unit-sandbox.sh        # exit 0 = all passed or skipped
set -u
export LC_ALL=C

HERE=$(cd "$(dirname "$0")" && pwd)
LIB="$HERE/../../packaging/libexec/pidash-audio-conf.sh"
UNITS="$HERE/../../packaging/systemd/user"
# Every unit whose commands read the file.
READERS="geb-route geb-snapclient geb-snapfeed geb-unroute"
# The settings of a unit that change what its processes see of the file system and of users.
SANDBOX='^(InaccessiblePaths|ReadOnlyPaths|ReadWritePaths|ExecPaths|NoExecPaths|TemporaryFileSystem|BindPaths|BindReadOnlyPaths|Protect[A-Za-z]+|Private[A-Za-z]+)='
FAIL=0

ok()   { printf 'ok   - %s\n' "$1"; }
fail() { printf 'FAIL - %s\n' "$1"; FAIL=1; }
check() { if [ "$2" = "$3" ]; then ok "$1"; else fail "$1 (expected '$2', got '$3')"; fi; }

# in_unit <unit file> <shell code>: runs the code as a service with the sandbox of that unit.
in_unit() {
    _unit=$1; shift
    set -- sh -c "$1"
    while IFS= read -r _line; do set -- -p "$_line" "$@"; done <<EOF
$(grep -E "$SANDBOX" "$_unit")
EOF
    systemd-run --user --quiet --wait --pipe --collect "$@" 2>&1
}

[ "$(id -u)" != 0 ] || { echo "skip - running as root"; exit 0; }
[ "$(systemd-run --user --quiet --wait --pipe --collect echo up 2>/dev/null)" = up ] \
    || { echo "skip - no user manager to start a service in"; exit 0; }

# shellcheck source=../../packaging/libexec/pidash-audio-conf.sh
. "$LIB"
# A file of root as audio.conf is one: regular, not writable by group or others.
ROOTFILE=
for f in /etc/passwd /etc/hostname /etc/fstab /etc/shells; do
    if pidash_conf_trusted "$f" 0; then ROOTFILE=$f; break; fi
done
[ -n "$ROOTFILE" ] || { echo "skip - no file of root to read"; exit 0; }

T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
printf 'PIDASH_BT_MAC=11:22:33:44:55:66\n' > "$T/mine.conf"; chmod 0644 "$T/mine.conf"
mkdir "$T/hidden"; echo secret > "$T/hidden/file"

for name in $READERS; do
    unit="$UNITS/$name.service"
    check "$name: keeps the state of PiDash out of reach" "InaccessiblePaths=-/var/lib/pidash" \
        "$(grep '^InaccessiblePaths=' "$unit")"
    check "$name: a file of root is trusted in its sandbox, and read" "0 0" \
        "$(in_unit "$unit" ". '$LIB'; pidash_conf_trusted '$ROOTFILE'; t=\$?; pidash_load_audio_conf '$ROOTFILE' 2>/dev/null; echo \$t \$?")"
    check "$name: a file of the user of the service is not" "1 mac=" \
        "$(in_unit "$unit" ". '$LIB'; pidash_load_audio_conf '$T/mine.conf' 2>/dev/null; echo \$? mac=\$PIDASH_BT_MAC")"
done

# The same setting on a folder that exists here: the sandbox is real, not skipped.
sed "s#^InaccessiblePaths=.*#InaccessiblePaths=$T/hidden#" "$UNITS/geb-snapclient.service" > "$T/probe.service"
check "the hidden folder cannot be read" "hidden" \
    "$(in_unit "$T/probe.service" "cat '$T/hidden/file' 2>/dev/null || echo hidden")"

exit $FAIL
