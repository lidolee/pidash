#!/bin/bash
# Fake PipeWire and Snapcast programs for the units of the Snapcast chain (device.sh snapcast).
# The state is a few files in /run/fake-audio: is the sink there, and what is the engine linked to?
# While the file `down` is there, PipeWire does not answer: no nodes, no new sink.
set -eu
d=/run/fake-audio
cat >/etc/tmpfiles.d/fake-audio.conf <<E
d $d 0777 - - -
f $d/links 0666 - - - alsa_playback.pidash:output_FL alsa_output.card:playback_FL\nalsa_playback.pidash:output_FR alsa_output.card:playback_FR\n
E
systemd-tmpfiles --create /etc/tmpfiles.d/fake-audio.conf
put() { rm -f "/usr/bin/$1"; { echo '#!/bin/bash'; echo "cd $d"; cat; } >"/usr/bin/$1"; chmod 755 "/usr/bin/$1"; }
put pw-cli <<'E'
[ ! -e down ] || exit 1
case "$1 ${2:-}" in
  "ls Node")
    printf '\tid 30, type PipeWire:Interface:Node/3\n \t\tnode.name = "alsa_output.card"\n'
    [ ! -e sink ] || printf '\tid 42, type PipeWire:Interface:Node/3\n \t\tnode.name = "snapcast"\n' ;;
  "create-node adapter") : >sink ;;
  "destroy 42") rm -f sink; grep -v snapcast: links >links.new; cat links.new >links ;;
esac
E
put pw-link <<'E'
both() { echo "$1_FL"; echo "$1_FR"; }
case $1 in
  -o) both alsa_playback.pidash:output; [ ! -e sink ] || both snapcast:monitor ;;
  -i) both alsa_output.card:playback; [ ! -e sink ] || both snapcast:playback ;;
  -l) awk '!seen[$1]++ { order[++n] = $1 } { to[$1] = to[$1] "  |-> " $2 "\n" }
        END { for (i = 1; i <= n; i++) printf "%s\n%s", order[i], to[order[i]] }' links ;;
  -d) grep -vxF "$2 $3" links >links.new || :; cat links.new >links ;;
  *) echo "$1 $2" >>links ;;
esac
E
put wpctl <<'E'
[ "$1" != inspect ] || echo '  * node.name = "alsa_output.card"'
E
for p in pw-record snapclient snapserver; do put $p <<<'exec sleep infinity'; done
# As in the package of Snapcast.
cp /w/new/packaging/rpm/snapcast/snapserver.service /usr/lib/systemd/system/
id snapserver >/dev/null 2>&1 || useradd -r -d /var/lib/snapserver -m snapserver
mkdir -p /usr/share/snapweb; echo '<html><head></head></html>' >/usr/share/snapweb/index.html
