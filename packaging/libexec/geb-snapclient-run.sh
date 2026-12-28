#!/bin/sh
# Snapcast client -> speaker of this device: Bluetooth, otherwise cable/HDMI. Looks up the
# current Bluetooth node name (survives reconnects) and sets a fixed hardware volume.
#
# If PIDASH_BT_MAC is set in /etc/pidash/audio.conf or a speaker was chosen in the web interface
# (strictly parsed, never sourced, see pidash-audio-conf.sh), it uses exactly the node of that device, otherwise the first
# bluez_output node, and without one the sound card: a device without a Bluetooth speaker
# would otherwise stay silent at the call to prayer.
#
# With PIDASH_OUTPUT=direct PiDash starts additional Bluetooth speakers itself
# (src/plugins/snapcast/speakers.rs). Without PIDASH_BT_MAC this service then only takes the sound card,
# otherwise two clients would play on one speaker.
XDG_RUNTIME_DIR="/run/user/$(id -u)"
export XDG_RUNTIME_DIR
# shellcheck source=pidash-audio-conf.sh
. /usr/libexec/pidash/pidash-audio-conf.sh
pidash_load_audio_conf /etc/pidash/audio.conf || true
pidash_load_speaker /var/lib/pidash-speaker/speaker.conf

# The ALSA device "pipewire", from the package pipewire-alsa.
ALSA_PIPEWIRE=/etc/alsa/conf.d/50-pipewire.conf

PATTERN="bluez_output[^\"]*"
[ -n "${PIDASH_BT_MAC:-}" ] && PATTERN="$(pidash_bt_node_prefix "$PIDASH_BT_MAC")[^\"]*"

# Sound card: the default output if it is one, otherwise the first.
wired() {
  wpctl inspect @DEFAULT_AUDIO_SINK@ 2>/dev/null | grep -oE 'alsa_output[^"]*' | head -1 | grep . \
    || pw-cli ls Node 2>/dev/null | grep -oE 'alsa_output[^"]*' | head -1
}

# Wait for the output and get its current node name
tries=0
[ -z "${PIDASH_BT_MAC:-}" ] && [ "$PIDASH_OUTPUT" = direct ] && { PATTERN='^$'; tries=10; }
while true; do
  BT=$(pw-cli ls Node 2>/dev/null | grep -oE "$PATTERN" | head -1)
  # If a speaker is configured, wait only for that one. Otherwise give Bluetooth a head start
  # of 10 s, then take the sound card.
  if [ -z "$BT" ] && [ -z "${PIDASH_BT_MAC:-}" ] && [ "$tries" -ge 10 ]; then BT=$(wired); fi
  [ -n "$BT" ] && break
  tries=$((tries + 1))
  if [ -z "${PIDASH_BT_MAC:-}" ] && [ "$tries" -gt 10 ]; then sleep 10; else sleep 1; fi
done
# Right after Snapcast was switched on, the engine still plays on this speaker itself, at the
# level the listener has chosen there, until geb-route.sh has moved it to the sink a few
# seconds later. The fixed volume below would be a jump in loudness for that time, and this
# client an echo. So wait for the engine to leave, but not forever.
engine_here() {
  pw-link -l 2>/dev/null | awk -v to="$BT:" '
    /^[^ ]/ { hit = ($0 ~ /^alsa_playback\.(pidash|brokerdash|gebetszeiten):output_/); next }
    hit && $1 == "|->" && index($2, to) == 1 { found = 1 }
    END { exit !found }'
}
waited=0
while [ "$waited" -lt 15 ] && engine_here; do sleep 1; waited=$((waited + 1)); done
# Fixed hardware volume of 0.80 (WirePlumber does not keep it across a reboot).
# Node ID from `pw-cli ls Node`: header line "id <N>, type ...Node/3", below it
# "node.name = "<name>"". wpctl accepts the PipeWire object ID directly.
BTID=$(pw-cli ls Node 2>/dev/null | awk -v n="$BT" '
  /^[[:space:]]*id [0-9]+,/ { id = $2; sub(",", "", id) }
  index($0, "node.name = \"" n "\"") { print id; exit }')
[ -n "$BTID" ] && wpctl set-volume "$BTID" 0.80 2>/dev/null
# Not muted: from here on the level and the mute are those of the client in snapserver. Without
# Snapcast PiDash mutes this node itself (src/output/local.rs), and nothing else would undo that.
[ -n "$BTID" ] && wpctl set-mute "$BTID" 0 2>/dev/null
# Server as a URL (tcp://<host>:1704), since upstream has deprecated --host. The URL must be
# the LAST argument ("snapclient [options...] [url]").
#
# Through the ALSA device of PipeWire, not through PulseAudio. Measured with --player pulse on
# three machines (this device on a Bluetooth speaker, two x86 screens on USB docks): snapclient
# re-synced about 20 times a minute, each one a cut in the music. With --player alsa
# --soundcard pipewire that did not occur in 14 minutes on this device, nor in the first minutes
# on the two screens. So it is the way of playing, not Bluetooth.
# From the sources: pipewire-pulse reports the time of a stream in steps of one quantum (PipeWire,
# module-protocol-pulse/pulse-server.c, timing info), libpulse interpolates between them, and
# snapclient syncs hard once the median of 100 measurements is off by more than 5 ms (Snapcast
# v0.35.0, client/stream.cpp).
# dont-fallback, linger: while the speaker is away, wait for it instead of playing on another
# output, which would echo or feed back into Snapcast.
if [ -e "$ALSA_PIPEWIRE" ]; then
  PIPEWIRE_NODE="$BT"
  PIPEWIRE_PROPS='{ node.dont-fallback=true node.linger=true }'
  export PIPEWIRE_NODE PIPEWIRE_PROPS
  set -- --player alsa --soundcard pipewire
else
  # The package requires pipewire-alsa whenever snapclient is installed (pidash.spec).
  echo "geb-snapclient: warning: $ALSA_PIPEWIRE is missing (package pipewire-alsa), playing through PulseAudio: expect cuts in the music" >&2
  set -- --player pulse --soundcard "$BT"
fi
# The client runs only while its output exists: PiDash takes "geb-bt is connected to snapserver"
# as "the speaker is there" (src/plugins/snapcast/snapctl.rs, bt_connected), and the volume above
# is set once per start. Measured on the device: through ALSA snapclient keeps running, and stays
# connected, while the Bluetooth speaker is away. So watch the node and end the client when it
# has been missing twice in a row; systemd starts this script again, which waits for the output.
present() { pw-cli ls Node 2>/dev/null | grep -qF "node.name = \"$BT\""; }
/usr/bin/snapclient "$@" --hostID geb-bt --mixer software tcp://127.0.0.1:1704 &
CLIENT=$!
stop_client() { kill "$CLIENT" 2>/dev/null; wait "$CLIENT" 2>/dev/null; }
trap 'stop_client; exit 0' TERM INT
missing=0
while kill -0 "$CLIENT" 2>/dev/null; do
  if present; then missing=0; else missing=$((missing + 1)); fi
  if [ "$missing" -ge 2 ]; then
    echo "geb-snapclient: output $BT is gone, stopping the client" >&2
    stop_client
    exit 1
  fi
  # In the background, so that a signal ends the wait at once.
  sleep 2 &
  wait $!
done
wait "$CLIENT"
