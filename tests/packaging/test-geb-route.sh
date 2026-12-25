#!/bin/sh
# Test for packaging/libexec/geb-route.sh with a fake PipeWire that keeps its ports and links in
# files: where does the sound of the engine go after some rounds of the script, and where after
# `geb-route.sh stop`? At the end: the units of the chain all carry the switch of the plugin.
#
#   sh tests/packaging/test-geb-route.sh        # exit 0 = all passed
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
FAIL=0

sed -e "s#/usr/libexec/pidash/#$HERE/../../packaging/libexec/#" \
    -e "s#/etc/pidash/audio.conf#$T/audio.conf $(id -u)#" \
    -e "s#/var/lib/pidash-speaker/speaker.conf#$T/speaker.conf $(id -u)#" \
    "$HERE/../../packaging/libexec/geb-route.sh" > "$T/run.sh"
mkdir "$T/bin"

# pw-link: -o and -i list the ports, -l the links as PipeWire prints them, -d removes a link,
# two ports create one.
cat > "$T/bin/pw-link" <<EOF
#!/bin/sh
T=$T
EOF
cat >> "$T/bin/pw-link" <<'EOF'
case $1 in
  -o) cat "$T/out" ;;
  -i) [ -e "$T/no-ports" ] || cat "$T/in" ;;
  -l) while read -r port; do
        grep -q "^$port " "$T/links" || continue
        echo "$port"; grep "^$port " "$T/links" | while read -r _ to; do echo "  |-> $to"; done
      done < "$T/out"
      while read -r port; do
        grep -q " $port\$" "$T/links" || continue
        echo "$port"; grep " $port\$" "$T/links" | while read -r from _; do echo "  |<- $from"; done
      done < "$T/in" ;;
  -d) grep -qx "$2 $3" "$T/links" || exit 1
      grep -vx "$2 $3" "$T/links" > "$T/links.new"; mv "$T/links.new" "$T/links" ;;
  *)  grep -qx "$1" "$T/out" && grep -qx "$2" "$T/in" || exit 1
      grep -qx "$1 $2" "$T/links" && exit 1
      echo "$1 $2" >> "$T/links" ;;
esac
EOF
# pw-cli: creating the sink adds its ports; destroying a node removes them and its links. The
# number of a sink is the line of its first port.
cat > "$T/bin/pw-cli" <<EOF
#!/bin/sh
T=$T
EOF
cat >> "$T/bin/pw-cli" <<'EOF'
case $1 in
  create-node)
    echo created >> "$T/log"
    printf 'snapcast:playback_FL\nsnapcast:playback_FR\n' >> "$T/in"
    printf 'snapcast:monitor_FL\nsnapcast:monitor_FR\n' >> "$T/out" ;;
  ls)
    grep -n ':playback_FL$' "$T/in" | while IFS=: read -r id name _; do
      printf '\tid %s, type PipeWire:Interface:Node/3\n \t\tnode.name = "%s"\n' "$id" "$name"
    done ;;
  destroy)
    name=$(sed -n "$2p" "$T/in"); name=${name%%:*}
    [ -n "$name" ] || exit 1
    echo "destroyed $name" >> "$T/log"
    for f in in out links; do grep -v "\(^\| \)$name:" "$T/$f" > "$T/new"; mv "$T/new" "$T/$f"; done ;;
esac
EOF
# wpctl: the default output is the one named in the file `default`.
cat > "$T/bin/wpctl" <<EOF
#!/bin/sh
[ "\$1 \$2" = "inspect @DEFAULT_AUDIO_SINK@" ] || exit 1
printf 'id 40, type PipeWire:Interface:Node\n  * node.description = "Speaker"\n  * node.name = "%s"\n' "\$(cat "$T/default")"
EOF
# sleep: counts the rounds and ends the script after $ROUNDS of them, by a signal no shell reports.
cat > "$T/bin/sleep" <<EOF
#!/bin/sh
n=\$(cat "$T/rounds" 2>/dev/null || echo 0); n=\$((n + 1)); echo "\$n" > "$T/rounds"
# WirePlumber needs a moment for a new default output: default.next becomes it meanwhile.
[ ! -e "$T/default.next" ] || mv "$T/default.next" "$T/default"
[ "\$n" -lt "\$ROUNDS" ] || kill -s PIPE "\$PPID"
EOF
chmod +x "$T/bin/"*

BT=bluez_output.22_22_22_22_22_22.1
MAC=PIDASH_BT_MAC=22:22:22:22:22:22

# world <engine> <sinks...>: the engine, these sinks, no links.
world() {
    : > "$T/links"; : > "$T/log"; rm -f "$T/rounds" "$T/default.next" "$T/no-ports"; echo auto_null > "$T/default"
    printf '%s:output_FL\n%s:output_FR\n' "$1" "$1" > "$T/out"; : > "$T/in"; shift
    for sink in "$@"; do
        printf '%s:playback_FL\n%s:playback_FR\n' "$sink" "$sink" >> "$T/in"
        printf '%s:monitor_FL\n%s:monitor_FR\n' "$sink" "$sink" >> "$T/out"
    done
}
# link <from node> <kind> <to node> <kind>: both channels.
link() { for ch in FL FR; do echo "$1:$2_$ch $3:$4_$ch" >> "$T/links"; done; }
# run <audio.conf> <rounds> [arguments of the script]
run() {
    printf '%s\n' "$1" > "$T/audio.conf"; chmod 0644 "$T/audio.conf"; rounds=$2; shift 2
    # In a shell of its own, which also keeps the note about the ended script to itself.
    ( ROUNDS=$rounds PATH="$T/bin:$PATH" timeout 20 sh "$T/run.sh" "$@" ) >/dev/null 2>&1
}
# check <name> <links, sorted, separated by commas>
check() {
    got=$(sort "$T/links" | tr '\n' ',')
    if [ "$got" = "$2" ]; then printf 'ok   - %s\n' "$1"; else printf 'FAIL - %s (got: %s)\n' "$1" "$got"; FAIL=1; fi
}
ENG=alsa_playback.pidash
TO_SNAP="$ENG:output_FL snapcast:playback_FL,$ENG:output_FR snapcast:playback_FR,"

world $ENG snapcast $BT alsa_output.hdmi
link $ENG output $BT playback
run "$MAC" 1
check "configured speaker: the engine plays into the sink only" "$TO_SNAP"

world $ENG snapcast $BT alsa_output.hdmi
link $ENG output alsa_output.hdmi playback
echo alsa_output.hdmi > "$T/default"
run "$MAC" 1
check "configured speaker, connected: nothing plays twice, whatever the default output is" "$TO_SNAP"

# A speaker with one channel, and another end of the name: geb-snapclient plays there too.
MONO=${BT%.1}.3
world $ENG snapcast alsa_output.hdmi
echo "$MONO:playback_MONO" >> "$T/in"
for ch in FL FR; do echo "$ENG:output_$ch $MONO:playback_MONO" >> "$T/links"; done
echo alsa_output.hdmi > "$T/default"
run "$MAC" 2
check "configured speaker with one channel: nothing plays twice" "$TO_SNAP"

# Its speaker is switched off: a call to prayer from the TV is better than none.
AND_TV="$ENG:output_FL alsa_output.hdmi:playback_FL,$ENG:output_FL snapcast:playback_FL,$ENG:output_FR alsa_output.hdmi:playback_FR,$ENG:output_FR snapcast:playback_FR,"
world $ENG snapcast alsa_output.hdmi
link $ENG output alsa_output.hdmi playback
run "$MAC" 2
check "configured speaker, away: a link to the sound card stays" "$AND_TV"

world $ENG snapcast alsa_output.hdmi
echo alsa_output.hdmi > "$T/default"
run "$MAC" 3
check "configured speaker, away: the engine also plays on the default output, once" "$AND_TV"

world $ENG snapcast
echo snapcast > "$T/default"
run "$MAC" 2
check "configured speaker, away, no other output: the sink only" "$TO_SNAP"

world $ENG snapcast alsa_output.hdmi
link $ENG output alsa_output.hdmi playback
run "" 1
check "nothing configured: every other link of the engine goes" "$TO_SNAP"

world alsa_playback.gebetszeiten snapcast $BT
run "$MAC" 1
check "engine under an older name" \
    "alsa_playback.gebetszeiten:output_FL snapcast:playback_FL,alsa_playback.gebetszeiten:output_FR snapcast:playback_FR,"

world $ENG snapcast $BT
printf 'geb-snapfeed:input_FL\ngeb-snapfeed:input_FR\n' >> "$T/in"
link $BT monitor geb-snapfeed input
run "$MAC" 1
check "the feed records the sink, never the speaker" \
    "${TO_SNAP}snapcast:monitor_FL geb-snapfeed:input_FL,snapcast:monitor_FR geb-snapfeed:input_FR,"

# The sink is there with the first look and used with the second, also after PipeWire lost it.
world $ENG $BT
link $ENG output $BT playback
run "$MAC" 1
[ "$(cat "$T/log")" = created ] || { echo "FAIL - sink not created in the first round: $(cat "$T/log")"; FAIL=1; }
world $ENG $BT
link $ENG output $BT playback
run "$MAC" 5
[ "$(cat "$T/log")" = created ] || { echo "FAIL - sink not created once: $(cat "$T/log")"; FAIL=1; }
check "no sink: created at once, then used" "$TO_SNAP"
grep -q 'create-node .*priority.session=1 ' "$T/run.sh" \
    || { echo "FAIL - the sink could become the default output"; FAIL=1; }
# PipeWire does not answer yet, or knows the sink while its ports are not listed: no second one.
world $ENG
run "" 3
[ ! -s "$T/log" ] || { echo "FAIL - sink created although PipeWire listed no node"; FAIL=1; }
world $ENG snapcast $BT
: > "$T/no-ports"
run "$MAC" 3
[ ! -s "$T/log" ] || { echo "FAIL - a second sink of the same name"; FAIL=1; }

# --- geb-route.sh stop: Snapcast was switched off ---
TO_BT="$ENG:output_FL $BT:playback_FL,$ENG:output_FR $BT:playback_FR,"
# gone <name>: no sink is left.
gone() {
    if grep -q '^snapcast:' "$T/in" "$T/out"; then echo "FAIL - $1: the sink is still there"; FAIL=1; fi
}

world $ENG snapcast $BT alsa_output.hdmi
link $ENG output snapcast playback
echo "$BT" > "$T/default"
run "$MAC" 99 stop
gone "stop"
check "stop: the sink goes and the engine plays on the default output" "$TO_BT"

world $ENG snapcast $BT
link $ENG output snapcast playback
echo snapcast > "$T/default"; echo "$BT" > "$T/default.next"
run "$MAC" 99 stop
check "stop: waits until the default output is a speaker" "$TO_BT"

world $ENG snapcast $BT alsa_output.hdmi
link $ENG output snapcast playback
link $ENG output alsa_output.hdmi playback
echo "$BT" > "$T/default"
run "" 99 stop
gone "stop, already linked"
check "stop: an engine that plays somewhere is left alone" \
    "$ENG:output_FL alsa_output.hdmi:playback_FL,$ENG:output_FR alsa_output.hdmi:playback_FR,"

world $ENG snapcast
link $ENG output snapcast playback
run "" 99 stop
gone "stop without a speaker"
check "stop without a speaker: nothing to link, and it ends" ""
[ "$(cat "$T/rounds")" = 10 ] || { echo "FAIL - looked $(cat "$T/rounds") times for a speaker, not 10"; FAIL=1; }

world $ENG snapcast $BT
: > "$T/out"
echo "$BT" > "$T/default"
run "$MAC" 99 stop
gone "stop without the engine"
[ "$(cat "$T/log")" = "destroyed snapcast" ] || { echo "FAIL - the sink is not removed: $(cat "$T/log")"; FAIL=1; }
check "stop without the engine: only the sinks go" ""

# --- the units ---
U=$HERE/../../packaging/systemd
OFF='ConditionPathExists=!/var/lib/pidash/plugins-off/snapcast'
for unit in user/geb-route.service user/geb-snapfeed.service user/geb-snapclient.service \
    system/snapserver.service.d/50-pidash.conf; do
    if sed -n '/^\[Unit\]/,/^\[Service\]/p' "$U/$unit" | grep -qxF "$OFF"; then
        printf 'ok   - %s does not start while Snapcast is off\n' "$unit"
    else
        printf 'FAIL - %s starts while Snapcast is off\n' "$unit"; FAIL=1
    fi
done
if grep -qx 'OnSuccess=geb-unroute.service' "$U/user/geb-route.service" \
    && grep -qxF 'ConditionPathExists=/var/lib/pidash/plugins-off/snapcast' "$U/user/geb-unroute.service" \
    && grep -qx 'ExecStart=/usr/libexec/pidash/geb-route.sh stop' "$U/user/geb-unroute.service" \
    && ! grep -q '^\[Install\]' "$U/user/geb-unroute.service"; then
    echo "ok   - a stopped geb-route cleans up, and only while Snapcast is off"
else
    echo "FAIL - the way back to the speaker is not wired"; FAIL=1
fi

[ "$FAIL" = 0 ] && echo "all passed"
exit "$FAIL"
