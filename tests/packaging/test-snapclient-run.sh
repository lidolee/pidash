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
    -e "s#^ALSA_PIPEWIRE=.*#ALSA_PIPEWIRE=$T/alsa#" -e "s#/usr/bin/snapclient#snapclient#" "$HERE/../../packaging/libexec/geb-snapclient-run.sh" > "$T/run.sh"
mkdir "$T/bin"
printf '#!/bin/sh\ncat "%s/nodes"\n' "$T" > "$T/bin/pw-cli"
# shellcheck disable=SC2016  # $1 to $3 belong to the generated script
printf '#!/bin/sh\n[ "$1" = inspect ] && echo "node.name = \\"alsa_output.hdmi\\""\n[ "$1" = set-volume ] && echo "$2 $3" > "%s/volume"\n[ "$1" = set-mute ] && echo "$2 $3" > "%s/mute"\n' "$T" "$T" > "$T/bin/wpctl"
# sleep: counts; the engine leaves the speaker during the third. The pause of the watch over the
# running client (2) is not a wait for anything and does not count.
# shellcheck disable=SC2016  # the count belongs to the generated script
printf '#!/bin/sh\n[ "$1" = 2 ] && exit 0\necho . >> "%s/slept"\n[ "$(wc -l < "%s/slept")" -lt 3 ] || rm -f "%s/engine"\n' "$T" "$T" "$T" > "$T/bin/sleep"
# pw-link -l: the engine plays on the speaker named in the file `engine`, if there is one.
cat > "$T/bin/pw-link" <<EOF
#!/bin/sh
[ -e "$T/engine" ] || exit 0
printf 'alsa_playback.pidash:output_FL\n  |-> %s:playback_FL\n' "\$(cat "$T/engine")"
EOF
# snapclient: how it was started.
# shellcheck disable=SC2016  # the variables belong to the generated script
printf '#!/bin/sh\necho "$*|${PIPEWIRE_NODE:-}|${PIPEWIRE_PROPS:-}"\n' > "$T/bin/snapclient"
chmod +x "$T/bin/"*
touch "$T/alsa"

node() { printf '\tid %s, type PipeWire:Interface:Node/3\n \t\tnode.name = "%s"\n' "$1" "$2"; }
{ node 40 alsa_output.hdmi; node 51 bluez_output.11_11_11_11_11_11.1; node 52 bluez_output.22_22_22_22_22_22.1; } > "$T/nodes"

# check <name> <audio.conf> <output> <node ID>
check() {
    printf '%s\n' "$2" > "$T/audio.conf"; chmod 0644 "$T/audio.conf"
    # The node only by its variable, and no other output while the speaker is away.
    out="--player alsa --soundcard pipewire" env="$3|{ node.dont-fallback=true node.linger=true }"
    [ -e "$T/alsa" ] || { out="--player pulse --soundcard $3"; env="|"; }
    want="$out --hostID geb-bt --mixer software tcp://127.0.0.1:1704|$env"
    # The speaker may have been muted while PiDash played on it itself: under Snapcast nothing
    # else would ever unmute its node.
    echo "$4 1" > "$T/mute"
    got=$(PATH="$T/bin:$PATH" timeout 10 sh "$T/run.sh" 2>"$T/err")
    # Through PulseAudio the music is cut again and again: that must be in the journal.
    warned=$(grep -c '^geb-snapclient: warning: .*pipewire-alsa.*PulseAudio' "$T/err")
    if [ -e "$T/alsa" ]; then quiet=0; else quiet=1; fi
    if [ "$got" = "$want" ] && [ "$warned" = "$quiet" ] && [ "$(cat "$T/volume")" = "$4 0.80" ] && [ "$(cat "$T/mute")" = "$4 0" ]; then
        printf 'ok   - %s\n' "$1"
    else
        printf 'FAIL - %s (got: %s, volume %s, mute %s, warnings %s)\n' "$1" "$got" "$(cat "$T/volume")" "$(cat "$T/mute")" "$warned"; FAIL=1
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

rm "$T/alsa"
check "without pipewire-alsa: through PulseAudio, with a warning" "" alsa_output.hdmi 40
touch "$T/alsa"

# Right after Snapcast was switched on, the engine still plays on the speaker itself.
{ node 40 alsa_output.hdmi; node 52 bluez_output.22_22_22_22_22_22.1; } > "$T/nodes"
rm -f "$T/slept" "$T/volume"; echo bluez_output.22_22_22_22_22_22.1 > "$T/engine"
check "waits until the engine has left the speaker" "$SECOND" bluez_output.22_22_22_22_22_22.1 52
[ "$(wc -l < "$T/slept")" = 3 ] || { echo "FAIL - waited $(wc -l < "$T/slept") times, not 3"; FAIL=1; }
rm -f "$T/slept" "$T/volume"; echo alsa_output.hdmi > "$T/engine"
check "an engine on another output is no reason to wait" "$SECOND" bluez_output.22_22_22_22_22_22.1 52
[ ! -e "$T/slept" ] || { echo "FAIL - waited for nothing"; FAIL=1; }

# The client runs only while its output exists: PiDash reads "geb-bt is connected" as "the speaker
# is there". A client that stays: it ends when the node goes away, and the script fails so that
# systemd starts it again.
printf '#!/bin/sh\necho $$ > "%s/client"\nexec /bin/sleep 30\n' "$T" > "$T/bin/snapclient"
{ node 40 alsa_output.hdmi; node 52 bluez_output.22_22_22_22_22_22.1; } > "$T/nodes"
rm -f "$T/engine" "$T/client"; echo "$SECOND" > "$T/audio.conf"
PATH="$T/bin:$PATH" timeout 20 sh "$T/run.sh" > /dev/null 2> "$T/err" &
RUN=$!
i=0; while [ ! -s "$T/client" ] && [ "$i" -lt 100 ]; do /bin/sleep 0.1; i=$((i + 1)); done
CLIENT=$(cat "$T/client" 2>/dev/null)
/bin/sleep 0.3
if [ -n "$CLIENT" ] && kill -0 "$CLIENT" 2>/dev/null && kill -0 "$RUN" 2>/dev/null; then
    echo "ok   - the client keeps running while its output is there"
else
    echo "FAIL - the client ended although its output is there"; FAIL=1
fi
node 40 alsa_output.hdmi > "$T/nodes"
wait "$RUN"; code=$?
if [ "$code" = 1 ] && ! kill -0 "$CLIENT" 2>/dev/null && grep -q '^geb-snapclient: output bluez_output.22_22_22_22_22_22.1 is gone' "$T/err"; then
    echo "ok   - the output goes away: the client is stopped and the script fails"
else
    echo "FAIL - output gone: exit $code, client $(kill -0 "$CLIENT" 2>/dev/null && echo alive || echo gone)"; FAIL=1
    kill "$CLIENT" 2>/dev/null
fi
# A stop from systemd ends the client too and is no failure.
{ node 40 alsa_output.hdmi; node 52 bluez_output.22_22_22_22_22_22.1; } > "$T/nodes"; rm -f "$T/client"
PATH="$T/bin:$PATH" timeout 20 sh "$T/run.sh" > /dev/null 2>&1 &
RUN=$!
i=0; while [ ! -s "$T/client" ] && [ "$i" -lt 100 ]; do /bin/sleep 0.1; i=$((i + 1)); done
CLIENT=$(cat "$T/client" 2>/dev/null)
# timeout passes the signal on to the script.
kill -TERM "$RUN"; wait "$RUN"; code=$?
/bin/sleep 0.2
if [ -n "$CLIENT" ] && ! kill -0 "$CLIENT" 2>/dev/null; then
    echo "ok   - a stop ends the client"
else
    echo "FAIL - after a stop the client is still running (exit $code)"; FAIL=1; kill "$CLIENT" 2>/dev/null
fi

[ "$FAIL" = 0 ] && echo "all passed"
exit "$FAIL"
