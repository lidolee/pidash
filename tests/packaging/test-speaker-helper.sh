#!/bin/bash
# Test for packaging/libexec/pidash-speaker.sh with a fake systemctl: what does it write and
# restart for which request, and what can a hostile request make it do? And does the choice reach
# the script that connects the speaker, without ever winning over audio.conf?
#
#   bash tests/packaging/test-speaker-helper.sh        # exit 0 = all passed
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
LIB=$HERE/../../packaging/libexec
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
FAIL=0
REQ=$T/run/speaker; CHOSEN=$T/state/speaker.conf; CALLS=$T/calls
A=22:22:22:22:22:22; B=AA:BB:CC:DD:EE:FF
RESTART="--user --no-block try-restart geb-route.service geb-snapclient.service"

sed -e "s#^REQ=.*#REQ=$REQ#" -e "s#^CHOSEN=.*#CHOSEN=$CHOSEN#" -e "s#^WHO=.*#WHO=$(id -un)#" \
    -e "s#/usr/libexec/pidash/#$LIB/#" -e "s#pidash_load_speaker \"\$CHOSEN\"#& $(id -u)#" \
    -e "s#timeout -k 5 30#timeout -k 1 2#" "$LIB/pidash-speaker.sh" > "$T/helper.sh"
sed -e "s#/usr/libexec/pidash/#$LIB/#" -e "s#^CONF=.*#CONF=$T/audio.conf#" \
    -e "s#pidash_load_audio_conf \"\$CONF\"#& $(id -u)#" \
    -e "s#/var/lib/pidash-speaker/speaker.conf#$CHOSEN $(id -u)#" "$LIB/bt-autoconnect.sh" > "$T/connect.sh"

mkdir -p "$T/bin" "$T/run" "$T/state"
# setpriv: only root can change the user. The options are checked, the command runs as it is.
cat > "$T/bin/setpriv" <<FAKE
#!/bin/bash
[ "\$1 \$2 \$3" = "--reuid=$(id -un) --regid=$(id -un) --init-groups" ] || { echo "setpriv \$*" >> "$CALLS"; exit 1; }
shift 3; exec "\$@"
FAKE
for program in systemctl bluetoothctl; do printf '#!/bin/sh\necho "$*" >> "%s"\n' "$CALLS" > "$T/bin/$program"; done
printf '#!/bin/sh\n' > "$T/bin/sleep"
# sync: notes what is safe on the drive, and what is chosen at that moment.
# shellcheck disable=SC2016 # The shell that runs the written script expands these.
printf '#!/bin/sh\necho "${1##*/} $(cat "%s" 2>/dev/null)" >> "%s"\n' "$CHOSEN" "$T/synced" > "$T/bin/sync"
chmod +x "$T/bin/"*

run() { : > "$CALLS"; PATH="$T/bin:$PATH" timeout 20 bash "$T/helper.sh" 2> "$T/log"; }
ask() { printf '%b' "$1" > "$REQ"; run; }
# is <name> <wanted> <got>
is() {
    if [ "$2" = "$3" ]; then printf 'ok   - %s\n' "$1"; else printf 'FAIL - %s\n       got:  %s\n       want: %s\n' "$1" "$3" "$2"; FAIL=1; fi
}
chosen() { cat "$CHOSEN" 2>/dev/null; }

run
is "no request: nothing is written, nothing restarted" "|" "$(chosen)|$(cat "$CALLS")"
ask "$A"
is "an address is stored and the audio chain restarted" "PIDASH_BT_MAC=$A|$RESTART" "$(chosen)|$(cat "$CALLS")"
is "everyone may read it, only the owner may write it" 644 "$(stat -c %a "$CHOSEN")"
is "the request is gone, and so is the draft" "$CHOSEN" "$(find "$T/run" "$T/state" -type f)"
is "a power cut: the draft is safe before it counts, then the folder" "speaker.conf.new |state PIDASH_BT_MAC=$A" "$(paste -sd'|' "$T/synced")"
ask "$A\n"
is "the same speaker again: the sound is not interrupted" "PIDASH_BT_MAC=$A|" "$(chosen)|$(cat "$CALLS")"
ask "aa:bb:cc:dd:ee:ff"
is "another speaker, in upper case" "PIDASH_BT_MAC=$B|$RESTART" "$(chosen)|$(cat "$CALLS")"

# What a taken over service could leave there.
# shellcheck disable=SC2016 # The text itself is the bad value; nothing may run it.
for bad in "$A:77" "$A;reboot" "$A\nPIDASH_OUTPUT=direct" "PIDASH_OUTPUT=direct" "22:22:22:22:22" '$(reboot)' ' ' '-n' '../../etc/shadow' '22-22-22-22-22-22' 'zz:22:22:22:22:22' ":::::::::::::::::"; do
    ask "$bad"
    is "refused: $bad" "PIDASH_BT_MAC=$B||gone" "$(chosen)|$(cat "$CALLS")|$([ -e "$REQ" ] || echo gone)"
done
echo "$A" > "$T/secret"; chmod 000 "$T/secret"; ln -s "$T/secret" "$REQ"; run
is "a link to a file that the user may not read" "PIDASH_BT_MAC=$B||gone" "$(chosen)|$(cat "$CALLS")|$([ -L "$REQ" ] || echo gone)"
ln -s /nonexistent "$REQ"; run
is "a link to nowhere" "PIDASH_BT_MAC=$B||gone" "$(chosen)|$(cat "$CALLS")|$([ -L "$REQ" ] || echo gone)"
mkdir -p "$REQ/x"; run
is "a folder" "PIDASH_BT_MAC=$B||gone" "$(chosen)|$(cat "$CALLS")|$([ -e "$REQ" ] || echo gone)"
mkfifo "$REQ"; run
is "a pipe that never answers does not hold the helper" "PIDASH_BT_MAC=$B||gone" "$(chosen)|$(cat "$CALLS")|$([ -p "$REQ" ] || echo gone)"

# Which speaker is connected?
connect() { printf '%s\n' "$1" > "$T/audio.conf"; chmod 0644 "$T/audio.conf"; : > "$CALLS"; PATH="$T/bin:$PATH" sh "$T/connect.sh" >/dev/null 2>&1; tail -n 1 "$CALLS"; }
is "the chosen speaker is connected" "connect $B" "$(connect 'PIDASH_BT_MAC=')"
is "the address set by hand wins" "connect $A" "$(connect "PIDASH_BT_MAC=$A")"
chmod 0666 "$CHOSEN"
is "a file that others may write does not count" "" "$(connect '')"
chmod 0644 "$CHOSEN"

: > "$T/synced"; ask ""
is "a forgotten speaker does not come back after a power cut" "state " "$(cat "$T/synced")"
is "an empty request forgets the speaker" "|$RESTART|gone" "$(chosen)|$(cat "$CALLS")|$([ -e "$CHOSEN" ] || echo gone)"
is "then nothing is connected" "" "$(connect '')"
is "the address set by hand stays" "connect $A" "$(connect "PIDASH_BT_MAC=$A")"

[ "$FAIL" -eq 0 ] && echo "all passed"
exit "$FAIL"
