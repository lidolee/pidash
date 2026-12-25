#!/bin/sh
# Connects the Bluetooth speaker if it is not connected (any more): the one set by hand in
# audio.conf, else the one chosen in the web interface. Runs as a root system service on a timer
# (at boot and every 30 s), because `bluetoothctl connect` needs access to bluez over D-Bus.
# Does nothing if the speaker is already connected.
#
# The configuration is NOT sourced but strictly parsed as data, see pidash-audio-conf.sh, so
# write access to the file does not lead to code running as root.
set -u

CONF=/etc/pidash/audio.conf
# The library belongs to root in /usr/libexec (not writable by the service).
# shellcheck source=pidash-audio-conf.sh
. /usr/libexec/pidash/pidash-audio-conf.sh

pidash_load_audio_conf "$CONF" || true
pidash_load_speaker /var/lib/pidash-speaker/speaker.conf
MAC="${PIDASH_BT_MAC:-}"

if [ -z "$MAC" ]; then
    # Normal without a Bluetooth speaker; no message, since the timer fires every 30 s.
    exit 0
fi

# Already connected? Then stop here, without a log line every 30 s.
if bluetoothctl info "$MAC" 2>/dev/null | grep -q "Connected: yes"; then
    exit 0
fi

echo "<5>bt-autoconnect: $MAC not connected, trying to connect"
# trust lets bluez reconnect on its own, connect does it right away.
bluetoothctl trust "$MAC"   >/dev/null 2>&1 || true
bluetoothctl connect "$MAC" >/dev/null 2>&1 || true
exit 0
