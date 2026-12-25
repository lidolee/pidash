#!/bin/sh
# Keeps the audio engine linked to the "snapcast" sink AND the Snapcast feed (snapcast monitor
# -> pw-record) on the right source. Finds the engine node by its name
# (alsa_playback.<binary name>), including the names of older versions. Creates the sink as
# soon as PipeWire answers and has none, also after a restart of PipeWire, which loses it.
#
# The speaker of this device ($SPEAKER, the start of the name of its node) is derived from
# PIDASH_BT_MAC in /etc/pidash/audio.conf, else from the speaker chosen in the web interface
# (strictly parsed, never sourced, see pidash-audio-conf.sh).
#
# While that speaker is away, the engine also plays on the default output, such as the TV: a call
# to prayer heard there is better than none. In every other case the sink is its only output,
# because geb-snapclient already plays on the speaker or the sound card, and both together echo.
#
# `geb-route.sh stop` undoes it, for the moment Snapcast is switched off (geb-unroute.service):
# the sink goes, and the engine plays on the speaker again.
XDG_RUNTIME_DIR="/run/user/$(id -u)"
export XDG_RUNTIME_DIR
# shellcheck source=pidash-audio-conf.sh
. /usr/libexec/pidash/pidash-audio-conf.sh
pidash_load_audio_conf /etc/pidash/audio.conf || true
pidash_load_speaker /var/lib/pidash-speaker/speaker.conf
SPEAKER=""
[ -n "${PIDASH_BT_MAC:-}" ] && SPEAKER=$(pidash_bt_node_prefix "$PIDASH_BT_MAC")
SNK=snapcast; REC=geb-snapfeed

# Targets of an output other than the Snapcast sink (sound card, Bluetooth).
direct_links() {
  pw-link -l 2>/dev/null | awk -v out="$1" -v sink="$SNK:" '
    /^[^ ]/ { hit = ($0 == out); next }
    hit && $1 == "|->" && index($2, sink) != 1 { print $2 }'
}

# Find the engine node (current or older name)
engine() {
  ENG=""
  for cand in alsa_playback.pidash alsa_playback.brokerdash alsa_playback.gebetszeiten; do
    if pw-link -o 2>/dev/null | grep -q "^${cand}:output_FL$"; then ENG=$cand; break; fi
  done
}

# Finds the node of the speaker, empty while it is away. As in geb-snapclient-run.sh, whatever the
# end of its name and its channels are.
speaker() {
  BT=""
  [ -z "$SPEAKER" ] || BT=$(pw-link -i 2>/dev/null | sed -n "s/^\(${SPEAKER}[^:]*\):playback_.*/\1/p" | head -1)
}

# Links the engine to the output WirePlumber plays on by default, unless it plays on one already.
# WirePlumber does not do that by itself: it still counts the engine as linked to the output it
# once chose, although this script has removed that link. Returns 1 if there is no such output.
to_default_output() {
  OUT=$(wpctl inspect @DEFAULT_AUDIO_SINK@ 2>/dev/null | sed -n 's/.*node\.name = "\(.*\)".*/\1/p' | head -1)
  # auto_null: WirePlumber's stand-in while there is no speaker at all.
  case $OUT in ''|"$SNK"|auto_null) return 1 ;; esac
  pw-link -i 2>/dev/null | grep -q "^${OUT}:playback_FL$" || return 1
  for CH in FL FR; do
    [ -n "$(direct_links "${ENG}:output_${CH}")" ] \
      || pw-link "${ENG}:output_${CH}" "${OUT}:playback_${CH}" 2>/dev/null
  done
}

# Number of every node with this name.
nodes_named() {
  pw-cli ls Node 2>/dev/null | awk -v n="$1" '
    /^[[:space:]]*id [0-9]+,/ { id = $2; sub(",", "", id) }
    index($0, "node.name = \"" n "\"") { print id }'
}

if [ "${1:-}" = stop ]; then
  for id in $(nodes_named "$SNK"); do pw-cli destroy "$id" >/dev/null 2>&1; done
  # The default output changes a moment after the sink is gone, hence several looks.
  tries=0
  while [ "$tries" -lt 10 ]; do
    tries=$((tries + 1))
    engine
    [ -n "$ENG" ] || exit 0
    to_default_output && exit 0
    sleep 1
  done
  exit 0
fi

while true; do
  engine
  speaker
  if pw-link -i 2>/dev/null | grep -q "^${SNK}:playback_FL$"; then
    if [ -n "$ENG" ]; then
      for CH in FL FR; do
        pw-link -l 2>/dev/null | grep -A1 "^${ENG}:output_${CH}$" | grep -q "${SNK}:playback_${CH}" \
          || pw-link ${ENG}:output_${CH} ${SNK}:playback_${CH} 2>/dev/null
      done
      if [ -n "$SPEAKER" ] && [ -z "$BT" ]; then
        to_default_output
      else
        for CH in FL FR; do
          direct_links "${ENG}:output_${CH}" | while read -r port; do
            pw-link -d "${ENG}:output_${CH}" "$port" 2>/dev/null
          done
        done
      fi
    fi
    # Enforce the feed: snapcast monitor -> pw-record (geb-snapfeed). After a Bluetooth
    # reconnect WirePlumber otherwise moves the capture link to the Bluetooth monitor
    # (bluez_output:monitor), which causes feedback, loses the engine audio and leaves the
    # stream "idle". So restore a missing snapcast monitor link and remove every link from
    # the Bluetooth monitor to pw-record. Does nothing until geb-snapfeed (the capture node)
    # exists.
    if pw-link -i 2>/dev/null | grep -q "^${REC}:input_FL$"; then
      for CH in FL FR; do
        pw-link -l 2>/dev/null | grep -A1 "^${SNK}:monitor_${CH}$" | grep -q "${REC}:input_${CH}" \
          || pw-link ${SNK}:monitor_${CH} ${REC}:input_${CH} 2>/dev/null
        [ -n "$BT" ] && pw-link -d "${BT}:monitor_${CH}" "${REC}:input_${CH}" 2>/dev/null
      done
    fi
  elif nodes=$(pw-cli ls Node 2>/dev/null) && [ -n "$nodes" ] \
    && ! printf '%s\n' "$nodes" | grep -qF "node.name = \"${SNK}\""; then
    # Only when PipeWire has answered with its nodes and none has this name: a second sink
    # would be a duplicate that the feed and the links cannot tell apart. priority.session=1:
    # never the default output while the device has a real one.
    pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=${SNK} node.description=Snapcast media.class=Audio/Sink priority.session=1 object.linger=true audio.position=[FL,FR] }" >/dev/null 2>&1
    # The ports follow within a moment; then link without the long pause.
    sleep 1
    continue
  fi
  sleep 3
done
