#!/bin/sh
# Keeps the audio engine linked to the "snapcast" sink AND the Snapcast feed (snapcast monitor
# -> pw-record) on the right source. Finds the engine node by its name
# (alsa_playback.<binary name>), including the names of older versions. Creates the sink as
# soon as PipeWire answers and has none, also after a restart of PipeWire, which loses it.
#
# The Bluetooth node ($BT) is derived from PIDASH_BT_MAC in /etc/pidash/audio.conf (strictly
# parsed, never sourced, see pidash-audio-conf.sh). Without a MAC address $BT stays empty and
# only the active removal of Bluetooth links is skipped.
#
# `geb-route.sh stop` undoes it, for the moment Snapcast is switched off (geb-unroute.service):
# the sink goes, and the engine plays on the speaker again.
XDG_RUNTIME_DIR="/run/user/$(id -u)"
export XDG_RUNTIME_DIR
# shellcheck source=pidash-audio-conf.sh
. /usr/libexec/pidash/pidash-audio-conf.sh
pidash_load_audio_conf /etc/pidash/audio.conf || true
BT=""
[ -n "${PIDASH_BT_MAC:-}" ] && BT="$(pidash_bt_node_prefix "$PIDASH_BT_MAC").1"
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

# Number of every node with this name.
nodes_named() {
  pw-cli ls Node 2>/dev/null | awk -v n="$1" '
    /^[[:space:]]*id [0-9]+,/ { id = $2; sub(",", "", id) }
    index($0, "node.name = \"" n "\"") { print id }'
}

if [ "${1:-}" = stop ]; then
  for id in $(nodes_named "$SNK"); do pw-cli destroy "$id" >/dev/null 2>&1; done
  # WirePlumber still counts the engine as linked to the speaker it once chose, because the
  # links removed above were its own: it does not link again by itself. So link to the output
  # WirePlumber plays on by default, which is where the engine would be without Snapcast. That
  # output changes a moment after the sink is gone, hence several looks.
  tries=0
  while [ "$tries" -lt 10 ]; do
    tries=$((tries + 1))
    engine
    [ -n "$ENG" ] || exit 0
    OUT=$(wpctl inspect @DEFAULT_AUDIO_SINK@ 2>/dev/null | sed -n 's/.*node\.name = "\(.*\)".*/\1/p' | head -1)
    # auto_null: WirePlumber's stand-in while there is no speaker at all.
    if [ -n "$OUT" ] && [ "$OUT" != "$SNK" ] && [ "$OUT" != auto_null ] \
      && pw-link -i 2>/dev/null | grep -q "^${OUT}:playback_FL$"; then
      for CH in FL FR; do
        [ -n "$(pw-link -l 2>/dev/null | awk -v out="${ENG}:output_${CH}" '
          /^[^ ]/ { hit = ($0 == out); next }
          hit && $1 == "|->" { print $2 }')" ] \
          || pw-link "${ENG}:output_${CH}" "${OUT}:playback_${CH}" 2>/dev/null
      done
      exit 0
    fi
    sleep 1
  done
  exit 0
fi

while true; do
  engine
  if pw-link -i 2>/dev/null | grep -q "^${SNK}:playback_FL$"; then
    if [ -n "$ENG" ]; then
      for CH in FL FR; do
        pw-link -l 2>/dev/null | grep -A1 "^${ENG}:output_${CH}$" | grep -q "${SNK}:playback_${CH}" \
          || pw-link ${ENG}:output_${CH} ${SNK}:playback_${CH} 2>/dev/null
        [ -n "$BT" ] && pw-link -d "${ENG}:output_${CH}" "${BT}:playback_${CH}" 2>/dev/null
        # Without a configured Bluetooth speaker WirePlumber also links the engine directly to
        # the sound card. geb-snapclient already plays there, and both together echo.
        [ -n "$BT" ] || direct_links "${ENG}:output_${CH}" | while read -r port; do
          pw-link -d "${ENG}:output_${CH}" "$port" 2>/dev/null
        done
      done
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
