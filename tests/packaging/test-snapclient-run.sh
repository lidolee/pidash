#!/bin/sh
# Test for packaging/libexec/geb-snapclient-run.sh with a fake PipeWire: which output does the
# first speaker (geb-bt) get?
#
#   sh tests/packaging/test-snapclient-run.sh        # exit 0 = all passed
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
FAIL=0

sed -e "s#/usr/libexec/pidash/#$HERE/../../packaging/libexec/#" \
    -e "s#/etc/pidash/audio.conf#$T/audio.conf $(id -u)#" \
    -e "s#/var/lib/pidash-speaker/speaker.conf#$T/speaker.conf $(id -u)#" \
    -e "s#/usr/bin/snapclient#echo#" "$HERE/../../packaging/libexec/geb-snapclient-run.sh" > "$T/run.sh"
mkdir "$T/bin"
printf '#!/bin/sh\ncat "%s/nodes"\n' "$T" > "$T/bin/pw-cli"
# shellcheck disable=SC2016  # $1 to $3 belong to the generated script
printf '#!/bin/sh\n[ "$1" = inspect ] && echo "node.name = \\"alsa_output.hdmi\\""\n[ "$1" = set-volume ] && echo "$2 $3" > "%s/volume"\n[ "$1" = set-mute ] && echo "$2 $3" > "%s/mute"\n' "$T" "$T" > "$T/bin/wpctl"
# sleep: counts; the engine leaves the speaker during the third.
# shellcheck disable=SC2016  # the count belongs to the generated script
printf '#!/bin/sh\necho . >> "%s/slept"\n[ "$(wc -l < "%s/slept")" -lt 3 ] || rm -f "%s/engine"\n' "$T" "$T" "$T" > "$T/bin/sleep"
# pw-link -l: the engine plays on the speaker named in the file `engine`, if there is one.
cat > "$T/bin/pw-link" <<EOF
#!/bin/sh
[ -e "$T/engine" ] || exit 0
printf 'alsa_playback.pidash:output_FL\n  |-> %s:playback_FL\n' "\$(cat "$T/engine")"
EOF
chmod +x "$T/bin/"*

node() { printf '\tid %s, type PipeWire:Interface:Node/3\n \t\tnode.name = "%s"\n' "$1" "$2"; }
{ node 40 alsa_output.hdmi; node 51 bluez_output.11_11_11_11_11_11.1; node 52 bluez_output.22_22_22_22_22_22.1; } > "$T/nodes"

# check <name> <audio.conf> <output> <node ID>
check() {
    printf '%s\n' "$2" > "$T/audio.conf"; chmod 0644 "$T/audio.conf"
    want="--player pulse --soundcard $3 --hostID geb-bt --mixer software tcp://127.0.0.1:1704"
    # The speaker may have been muted while PiDash played on it itself: under Snapcast nothing
    # else would ever unmute its node.
    echo "$4 1" > "$T/mute"
    got=$(PATH="$T/bin:$PATH" timeout 10 sh "$T/run.sh" 2>/dev/null)
    if [ "$got" = "$want" ] && [ "$(cat "$T/volume")" = "$4 0.80" ] && [ "$(cat "$T/mute")" = "$4 0" ]; then
        printf 'ok   - %s\n' "$1"
    else
        printf 'FAIL - %s (got: %s, volume %s, mute %s)\n' "$1" "$got" "$(cat "$T/volume")" "$(cat "$T/mute")"; FAIL=1
    fi
}
SECOND=PIDASH_BT_MAC=22:22:22:22:22:22
check "configured speaker" "$SECOND" bluez_output.22_22_22_22_22_22.1 52
check "nothing configured: the first Bluetooth speaker" "" bluez_output.11_11_11_11_11_11.1 51
check "direct: configured speaker" "$SECOND
PIDASH_OUTPUT=direct" bluez_output.22_22_22_22_22_22.1 52
check "direct, nothing configured: sound card, Bluetooth belongs to PiDash" "PIDASH_OUTPUT=direct" alsa_output.hdmi 40
# Chosen in the web interface: like the address in audio.conf, which wins.
echo "$SECOND" > "$T/speaker.conf"; chmod 0644 "$T/speaker.conf"
check "chosen speaker" "PIDASH_BT_MAC=" bluez_output.22_22_22_22_22_22.1 52
check "set by hand and chosen: the one set by hand" PIDASH_BT_MAC=11:11:11:11:11:11 bluez_output.11_11_11_11_11_11.1 51
rm "$T/speaker.conf"
node 40 alsa_output.hdmi > "$T/nodes"
check "no Bluetooth: sound card" "" alsa_output.hdmi 40

# Right after Snapcast was switched on, the engine still plays on the speaker itself.
{ node 40 alsa_output.hdmi; node 52 bluez_output.22_22_22_22_22_22.1; } > "$T/nodes"
rm -f "$T/slept" "$T/volume"; echo bluez_output.22_22_22_22_22_22.1 > "$T/engine"
check "waits until the engine has left the speaker" "$SECOND" bluez_output.22_22_22_22_22_22.1 52
[ "$(wc -l < "$T/slept")" = 3 ] || { echo "FAIL - waited $(wc -l < "$T/slept") times, not 3"; FAIL=1; }
rm -f "$T/slept" "$T/volume"; echo alsa_output.hdmi > "$T/engine"
check "an engine on another output is no reason to wait" "$SECOND" bluez_output.22_22_22_22_22_22.1 52
[ ! -e "$T/slept" ] || { echo "FAIL - waited for nothing"; FAIL=1; }

[ "$FAIL" = 0 ] && echo "all passed"
exit "$FAIL"
