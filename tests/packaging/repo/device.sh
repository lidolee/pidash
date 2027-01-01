#!/bin/bash
# Runs on the test device (test-repo.sh): one scenario from the installation on.
#   fresh                 as in docs/install.md, broken version, GitHub not reachable
#   keys                  with yt-dlp but without YouTube; change of the signing key
#   old-with-youtube, old-without-youtube
#                         from the older version by its own updater, first to a broken version.
#                         The older version is called 0.12.0 here whatever it is (test-repo.sh);
#                         what it lacked is read from its packages
#   snapcast              its units follow the switch, with fake audio tools (repo/fake-audio.sh)
#   snapcast-reboot       the same device after a reboot while Snapcast is off; at the end the
#                         real WirePlumber of the user pidash, for Bluetooth without a seat
set -u
export LC_ALL=C
scenario=$1; FAIL=0; U=/var/lib/pidash-update
check() { if [ "$2" = "$3" ]; then echo "ok   - $1"; else echo "FAIL - $1 (expected '$2', got '$3')"; FAIL=1; fi; }
get() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$U/$1.json" "$2" 2>/dev/null; }
version() { rpm -q --qf '%{VERSION}' "$1" 2>/dev/null | grep -v 'not installed'; }
# The yt-dlp release inside the installed pidash-ytdlp ("" without the package).
ytdlp_build() { rpm -q --provides pidash-ytdlp 2>/dev/null | sed -n 's/^pidash-ytdlp(build) = //p'; }
publish() { ln -sfn "/w/out/site/$1" /run/site; }
github() { # on|off
    if [ "$1" = off ]; then systemctl stop github; return; fi
    systemd-run -q --unit=github python3 -I /w/new/tests/packaging/repo/github.py
    for _ in $(seq 50); do curl -ksS -o /dev/null https://github.com/ 2>/dev/null && break; sleep 0.1; done
}
# As the service does it: an empty file, everything else is up to the root unit.
request() {
    # The updater asks the sources at most every two minutes; the test does not wait for that.
    rm -f "$U/checked"
    : >"/run/pidash/update-$1"
    for _ in $(seq 400); do sleep 0.5; [ ! -e "/run/pidash/update-$1" ] && [ "$(get state state)" = idle ] && return; done
    echo "FAIL - $1 did not finish"; journalctl -u pidash-update --no-pager | tail -40; FAIL=1
}
# With the ffmpeg the service would start, as its user and with its arguments.
radio() {
    local dir f n
    dir=$(systemctl show -P Environment pidash.service | tr ' ' '\n' | sed -n 's/^PIDASH_FFMPEG=//p')
    for f in a.mp3 a.aac; do
        n=$(systemd-run -q --pipe --wait -p User=pidash "${dir:+$dir/}ffmpeg" -hide_banner -loglevel error -reconnect 1 -reconnect_streamed 1 \
            -reconnect_delay_max 5 -rw_timeout 15000000 -i "http://127.0.0.1:8099/$f" -f f32le -ar 48000 -ac 2 - 2>/dev/null | wc -c)
        check "$1: radio plays $f" yes "$([ "${n:-0}" -gt 800000 ] && echo yes || echo "no, $n bytes")"
    done
}
# What the updater handles; the others stay when it goes back (ALL_NAMES in pidash-update.sh).
handled() { rpm -qa 'pidash*' | grep -v -e -release- -e -ffmpeg- -e -ytdlp- | sort; }
# The variable in the environment of the running program, not only in the unit.
running_env() { tr '\0' '\n' <"/proc/$(systemctl show -P MainPID pidash)/environ" | sed -n "s/^$1=//p"; }
starts() { journalctl -u pidash.service --no-pager | grep -c 'Started pidash.service'; }
# <count>: the program restarts itself (repo/pidash-standin.py). Sets SLOWEST (seconds until it
# answers again) and EXITS (how often systemd had to start it after an exit).
restart_itself() {
    local pid t before
    SLOWEST=0; before=$(systemctl show -P NRestarts pidash)
    for _ in $(seq "$1"); do
        pid=$(systemctl show -P MainPID pidash); t=$(date +%s)
        kill -USR1 "$pid"
        for _ in $(seq 600); do
            [ "$(systemctl show -P MainPID pidash)" != "$pid" ] && curl -fsS -o /dev/null http://127.0.0.1/healthz 2>/dev/null && break
            sleep 0.1
        done
        t=$(($(date +%s) - t)); [ "$t" -gt "$SLOWEST" ] && SLOWEST=$t
    done
    # systemctl restart resets the counter.
    EXITS=$(systemctl show -P NRestarts pidash); [ "$1" = 1 ] && EXITS=$((EXITS - before))
}
helper_works() {
    check "$1: root helper enabled and waiting" "enabled active" "$(systemctl is-enabled pidash-plugins.path) $(systemctl is-active pidash-plugins.path)"
    restart_itself 6
    check "$1: six restarts, each within 9 s" yes "$([ "$SLOWEST" -le 9 ] && echo yes || echo "no, $SLOWEST s")"
    check "$1: none of them by an exit" "0 active" "$EXITS $(systemctl is-active pidash)"
}

# Bluetooth speakers need this setting of WirePlumber, for the user pidash and nobody else.
HEADLESS=/home/pidash/.config/wireplumber/wireplumber.conf.d/50-pidash-headless.conf
headless() {
    check "$1: WirePlumber setting linked into the home of pidash" /usr/share/pidash/wireplumber/50-pidash-headless.conf "$(readlink $HEADLESS)"
    check "$1: the user pidash can read it" "pidash 2" \
        "$(stat -c %U "$(dirname $HEADLESS)") $(setpriv --reuid=pidash --regid=pidash --init-groups grep -c -e 'monitor.bluez.seat-monitoring = disabled' -e 'support.logind = disabled' $HEADLESS)"
    check "$1: no setting for other users" "" "$(grep -rls seat-monitoring /etc/wireplumber /usr/share/wireplumber/wireplumber.conf.d 2>/dev/null)"
}
# Restarts the real WirePlumber of the user pidash and says what it logs about its Bluetooth
# monitor: `monitor` once that offers itself to BlueZ, `seat <state>` while it waits for a seat.
bluez_monitor() {
    local since; since=$(date '+%F %T')
    as_pidash systemctl --user restart wireplumber; sleep 5
    journalctl --no-pager -o cat --since "$since" "_UID=$(id -u pidash)" \
        | sed -n -e 's/.*bluez5: Registering DBus media endpoint.*/monitor/p' -e 's/.*bluez.lua.*Seat state changed: \([a-z]*\).*/seat \1/p' | sort -u | xargs
}

# --- Snapcast
CHAIN=(geb-route geb-snapfeed geb-snapclient)
as_pidash() { setpriv --reuid=pidash --regid=pidash --init-groups env XDG_RUNTIME_DIR="/run/user/$(id -u pidash)" "$@"; }
# <systemctl arguments>...: the answers for the four units in one line
chain() { { as_pidash systemctl --user "$@" "${CHAIN[@]}"; systemctl "$@" snapserver; } | xargs; }
# <name> <states>: within 20 s
chain_is() {
    for _ in $(seq 20); do [ "$(chain is-active)" = "$2" ] && break; sleep 1; done
    check "$1" "$2" "$(chain is-active)"
    [ "$(chain is-active)" = "$2" ] || { as_pidash systemctl --user status --no-pager 'geb-*'; journalctl -b -u pidash-plugins --no-pager; } | tail -60
}
# on|off: what PiDash does at its start (Plugins::mark_units).
switch_snapcast() {
    as_pidash mkdir -p /var/lib/pidash/plugins-off
    if [ "$1" = off ]; then as_pidash touch /var/lib/pidash/plugins-off/snapcast
    else as_pidash rm -f /var/lib/pidash/plugins-off/snapcast; fi
    as_pidash touch /run/pidash/plugins-changed
}
engine_plays_on() { pw-link -l | awk '/^[^ ]/ { h = ($0 == "alsa_playback.pidash:output_FL"); next } h { sub(/:.*/, "", $2); print $2 }' | xargs; }
# <name> <node>: within 20 s
engine_is_on() {
    for _ in $(seq 20); do [ "$(engine_plays_on)" = "$2" ] && break; sleep 1; done
    check "$1" "$2" "$(engine_plays_on)"
}
ON="active active active active"; OFF="inactive inactive inactive inactive"

for _ in $(seq 100); do systemctl is-system-running 2>/dev/null | grep -qE 'running|degraded' && break; sleep 0.2; done
cp /w/out/tls.crt /etc/pki/ca-trust/source/anchors/; update-ca-trust
[ "$scenario" = snapcast-reboot ] || mkdir -p /run/pidash
# The updater watches a new version for 60 x 3 s before it gives up. A broken one answers wrongly
# from the start, so here 60 x 1 s are enough.
mkdir -p /run/quick /etc/systemd/system/pidash-update.service.d
# shellcheck disable=SC2016  # belongs to the inner script
printf '#!/bin/sh\n[ "$1" != 3 ] || set -- 1\nexec /usr/bin/sleep "$@"\n' >/run/quick/sleep; chmod +x /run/quick/sleep
printf '[Service]\nEnvironment=PATH=/run/quick:/usr/sbin:/usr/bin\n' >/etc/systemd/system/pidash-update.service.d/quick.conf
systemctl daemon-reload
systemd-run -q --unit=radio python3 -I -m http.server -b 127.0.0.1 -d /w/out/radio 8099
echo install_weak_deps=False >>/etc/dnf/dnf.conf
github on
rel=https://github.com/lidolee/pidash/releases/download

case $scenario in
snapcast)
    # Lingering user managers need logind, which the image leaves out.
    systemctl unmask systemd-logind.service 2>/dev/null; systemctl start systemd-logind
    bash /w/new/tests/packaging/repo/fake-audio.sh
    publish 0.13.0
    dnf -q -y install $rel/v0.13.0/pidash-release-0.13.0-1.el10.noarch.rpm >/dev/null 2>&1
    dnf -q -y install pidash >/tmp/log 2>&1 || tail /tmp/log
    systemctl start "user@$(id -u pidash)" pidash-plugins.path; systemctl enable -q --now pidash snapserver
    for _ in $(seq 50); do [ -e /run/fake-audio/sink ] && break; sleep 0.1; done
    since=$(($(date +%s) - $(date +%s -d "$(as_pidash systemctl --user show -P ExecMainStartTimestamp geb-route)")))
    check "Snapcast on: the sink is there within 5 s of the start of geb-route" yes "$([ -e /run/fake-audio/sink ] && [ "$since" -le 5 ] && echo yes || echo "no, $since s")"
    chain_is "Snapcast on: all four units run" "$ON"
    engine_is_on "the engine plays into Snapcast" snapcast
    headless "snapcast"
    switch_snapcast off
    chain_is "off: all four units stop" "$OFF"
    engine_is_on "off: the engine plays on the speaker again" alsa_output.card
    check "off: the stop path has run and removed the sink" "yes gone" \
        "$([ -n "$(as_pidash systemctl --user show -P ExecMainExitTimestamp geb-unroute)" ] && echo yes) $([ -e /run/fake-audio/sink ] || echo gone)"
    check "off: nothing is disabled" "enabled enabled enabled enabled" "$(chain is-enabled)"
    switch_snapcast on
    chain_is "on: all four units start again" "$ON"
    engine_is_on "on: the engine plays into Snapcast" snapcast
    switch_snapcast off; chain_is "off again" "$OFF"
    engine_is_on "off again: speaker" alsa_output.card
    # The feed waits for the sink, which does not come while PipeWire does not answer.
    : >/run/fake-audio/down
    switch_snapcast on
    for _ in $(seq 100); do [ "$(as_pidash systemctl --user is-active geb-snapfeed)" = activating ] && break; sleep 0.1; done
    check "on: the feed waits for the sink" activating "$(as_pidash systemctl --user is-active geb-snapfeed)"
    # systemd calls a unit "failed" that is stopped in its ExecStartPre.
    switch_snapcast off; chain_is "off while the chain is still starting" "inactive failed inactive inactive"
    rm /run/fake-audio/down
    # The user pidash halts the first command that the helper runs as it.
    # shellcheck disable=SC2016  # belongs to the inner shell
    as_pidash timeout 60 bash -c 'until pkill -STOP -u "$(id -u)" -x systemctl; do :; done' & halt=$!
    sleep 3; t=$(date +%s)
    switch_snapcast on; wait $halt
    check "a command of the helper was halted" 0 $?
    for _ in $(seq 100); do sleep 1; [ "$(systemctl is-active pidash-plugins.service)" = inactive ] && break; done
    t=$(($(date +%s) - t))
    check "it is ended after 30 s and the helper goes on" yes "$([ $t -ge 25 ] && [ $t -le 80 ] && echo yes || echo "no, $t s")"
    switch_snapcast on; chain_is "the next request is served" "$ON"
    switch_snapcast off; chain_is "off before the reboot" "$OFF" ;;
snapcast-reboot)
    for _ in $(seq 60); do systemctl is-active -q "user@$(id -u pidash)" && systemctl is-active -q pidash && break; sleep 1; done
    check "reboot: the user manager runs" active "$(systemctl is-active "user@$(id -u pidash)")"
    sleep 15
    check "reboot while off: none of the units starts" "$OFF" "$(chain is-active)"
    check "reboot while off: because of the condition" "no no no no" "$(chain show -P ConditionResult)"
    t=$(date +%s); switch_snapcast on
    for _ in $(seq 100); do [ -e /run/fake-audio/sink ] && break; sleep 0.1; done
    t=$(($(date +%s) - t))
    check "on after the reboot: the sink is there within 5 s" yes "$([ -e /run/fake-audio/sink ] && [ $t -le 5 ] && echo yes || echo "no, $t s")"
    chain_is "on after the reboot: all four start" "$ON"
    headless "reboot"

    # The real WirePlumber for the lingering user pidash, who has no seat.
    dnf -q -y install pipewire wireplumber >/tmp/log 2>&1 || tail /tmp/log
    mkdir -p /run/systemd/user/wireplumber.service.d
    printf '[Service]\nEnvironment=WIREPLUMBER_DEBUG=I\n' >/run/systemd/user/wireplumber.service.d/debug.conf
    as_pidash systemctl --user daemon-reload
    check "the user pidash has no seat" "" "$(loginctl show-user pidash -P Sessions | xargs -r -n1 loginctl show-session -P Seat | xargs)"
    check "WirePlumber starts its Bluetooth monitor without a seat" monitor "$(bluez_monitor)"
    # The user pidash links the setting before every start of WirePlumber. Without that, and
    # without the setting:
    as_pidash systemctl --user mask --runtime -q pidash-headless.service
    rm $HEADLESS
    # What it logs about the seat depends on timing and log level; what counts is that no monitor comes.
    check "without the setting no Bluetooth monitor comes" no "$(case " $(bluez_monitor) " in *" monitor "*) echo yes ;; *) echo no ;; esac)"
    as_pidash systemctl --user unmask --runtime -q pidash-headless.service
    check "the next start of WirePlumber has the setting again" monitor "$(bluez_monitor)"
    headless "put back before WirePlumber starts"
    check "put back by the user pidash" pidash "$(stat -c %U $HEADLESS)" ;;
fresh)
    publish 0.13.0
    # What docs/install.md says.
    dnf -q -y install $rel/v0.13.0/pidash-release-0.13.0-1.el10.noarch.rpm >/dev/null 2>&1
    dnf -q -y install pidash >/tmp/log 2>&1 || tail /tmp/log
    systemctl start pidash pidash-update.path
    check "no EPEL, no pidash-youtube" "" "$(rpm -q epel-release pidash-youtube pidash-ytdlp | grep -v 'not installed')"
    check "ffmpeg came along" 0.13.0 "$(version pidash-ffmpeg)"
    check "service runs" active "$(systemctl is-active pidash)"
    radio "fresh installation"
    helper_works "fresh installation"
    headless "fresh installation"
    # The port as systemd reports it: from a drop-in of the administrator, and without one.
    # shellcheck source=../../../packaging/libexec/pidash-port.sh
    port() { systemctl daemon-reload; . /usr/libexec/pidash/pidash-port.sh; pidash_port; }
    mkdir -p /etc/systemd/system/pidash.service.d
    printf '[Service]\nEnvironment="PORT=8080" PIDASH_ALLOWED_HOSTS=a.example\n' >/etc/systemd/system/pidash.service.d/90-port.conf
    check "the port of a drop-in" 8080 "$(port)"
    rm /etc/systemd/system/pidash.service.d/90-port.conf
    check "the usual port" 80 "$(port)"
    # The home belongs to the user of the service. A link there must not lead root out of it when
    # the package is installed again or removed (the scriptlets of the real package).
    mkdir /etc/victim; mv /home/pidash/.config /home/pidash/.config.own
    as_pidash ln -s /etc/victim /home/pidash/.config
    dnf -q -y reinstall pidash >/tmp/log 2>&1 || tail /tmp/log
    check "a link in the home to a place of root: the package creates nothing there" "" "$(find /etc/victim -mindepth 1 -printf '%p ')"
    rm /home/pidash/.config; mv /home/pidash/.config.own /home/pidash/.config; rmdir /etc/victim
    rm $HEADLESS; dnf -q -y reinstall pidash >/tmp/log 2>&1 || tail /tmp/log
    headless "installed again"
    for _ in $(seq 100); do curl -fsS -o /dev/null http://127.0.0.1/healthz 2>/dev/null && break; sleep 0.1; done
    check "the way in through the boot partition is not enabled by the package" disabled "$(systemctl is-enabled pidash-boot-access.service)"
    check "Wi-Fi from the boot partition is not enabled by the package" disabled "$(systemctl is-enabled pidash-wifi.service)"
    asked() { journalctl -u github --no-pager | grep -c 'asked for the list of packages'; }
    before=$(asked)
    request check; check "check: up to date" current "$(get check result)"
    after=$(asked); per_run=$((after - before))
    check "check: asks the package source" yes "$([ "$per_run" -ge 1 ] && echo yes)"
    check "check: system updates counted" yes "$([[ $(get system-check result) =~ ^(current|available)$ ]] && echo yes)"

    # The service may ask as often as it likes; that must not switch the updater off.
    timeout 30 sudo -u pidash sh -c 'while :; do : >/run/pidash/update-check; sleep 0.05; done'
    for _ in $(seq 40); do sleep 0.5; [ ! -e /run/pidash/update-check ] && [ "$(get state state)" = idle ] && break; done
    check "flood of requests: the updater still waits for the next one" "active success" \
        "$(systemctl show -P ActiveState pidash-update.path) $(systemctl show -P Result pidash-update.service)"
    check "flood of requests: the updater ran again and again" yes \
        "$([ "$(journalctl -u pidash-update --since -40s --no-pager | grep -c 'the result stays')" -ge 3 ] && echo yes)"
    check "flood of requests: the sources were asked once at most" yes \
        "$([ $(($(asked) - after)) -le "$per_run" ] && echo yes || echo "no, $(($(asked) - after)) times")"

    # Security updates by themselves. The timer is the switch; its own request is a file of root
    # and must be served while PiDash is down. PiDash got them in "just now", so the timer leaves
    # them to it: nothing is installed and the device does not restart.
    served() { # <text in the journal>: the updater has answered the request of the timer with it
        systemctl start pidash-update-auto.service
        for _ in $(seq 40); do sleep 0.5; [ ! -e $U/auto ] && [ "$(get state state)" = idle ] && break; done
        journalctl -u pidash-update --since -25s --no-pager | grep -c "$1"
    }
    check "auto: off after an installation by hand" disabled "$(systemctl is-enabled pidash-update-auto.timer)"
    check "auto: units are valid" "" "$(systemd-analyze verify --man=no pidash-update-auto.timer pidash-update-auto.service 2>&1 | grep -i pidash-update-auto)"
    check "auto: turned off: the updater does nothing" 1 "$(served 'by themselves are turned off')"
    systemctl enable -q pidash-update-auto.timer; date +%s >$U/auto-ok
    systemctl stop pidash; rm -rf /run/pidash
    check "auto: PiDash is down: the request of the timer is served all the same" "1 gone" \
        "$(served 'the timer leaves them to it') $([ -e $U/auto ] || echo gone)"
    mkdir -p /run/pidash; systemctl start pidash
    for _ in $(seq 100); do curl -fsS -o /dev/null http://127.0.0.1/healthz 2>/dev/null && break; sleep 0.1; done
    check "auto: the security updates are counted" yes "$([[ $(get system-check security) =~ ^[0-9]+$ ]] && echo yes)"

    publish 0.14.0; request check
    check "check: new version" "available 0.14.0-1.el10" "$(get check result) $(get check available)"
    request install
    check "broken version: rolled back" "rolled_back 0.13.0 active" "$(get last result) $(version pidash) $(systemctl is-active pidash)"
    check "rollback keeps the newer keys" 0.14.0 "$(version pidash-release)"
    check "unchanged ffmpeg not downloaded again" 0.13.0 "$(version pidash-ffmpeg)"
    radio "after the rollback"

    github off; request check
    check "GitHub not reachable: an error, not 'no source'" error "$(get check result)"
    request install; check "GitHub not reachable: nothing changes" "failed 0.13.0" "$(get last result) $(version pidash)"
    dnf -q -y --setopt=retries=1 --setopt=timeout=5 upgrade --exclude='pidash*' tzdata >/dev/null 2>&1
    check "GitHub not reachable: system updates still work" 0 $? ;;
keys)
    publish 0.13.0
    dnf -q -y install $rel/v0.13.0/pidash-release-0.13.0-1.el10.noarch.rpm >/dev/null 2>&1
    dnf -q -y install pidash >/tmp/log 2>&1 || tail /tmp/log
    systemctl start pidash pidash-update.path
    check "without pidash-ytdlp: yt-dlp from the PATH" "" "$(running_env PIDASH_YTDLP)"
    # Live TV and Mecca on a device without YouTube.
    dnf -q -y install pidash-ytdlp >/tmp/log 2>&1 || tail /tmp/log
    check "pidash-ytdlp needs no pidash-youtube" "0.13.0 " "$(version pidash-ytdlp) $(version pidash-youtube)"
    check "the running service knows it at once" /usr/libexec/pidash/bin/yt-dlp "$(running_env PIDASH_YTDLP)"
    check "and can start it" stand-in "$(systemd-run -q --pipe --wait -p User=pidash "$(running_env PIDASH_YTDLP)")"
    check "ffmpeg and ffprobe are next to it" yes "$(cd "$(running_env PIDASH_FFMPEG)" && [ -x ffmpeg ] && [ -x ffprobe ] && echo yes)"
    before=$(starts)

    publish 0.15.0; request install
    check "key changed: update" "ok 0.15.0" "$(get last result) $(version pidash)"
    check "newer yt-dlp came along, still without pidash-youtube" "0.15.0 " "$(version pidash-ytdlp) $(version pidash-youtube)"
    check "one restart for all of it" 1 "$(($(starts) - before))"
    check "key changed: signed with the new one" yes "$(rpm -q --qf '%{RSAHEADER:pgpsig}' pidash | grep -qi "$(gpg --show-keys --with-colons /etc/pki/rpm-gpg/RPM-GPG-KEY-pidash 2>/dev/null | awk -F: '$1=="pub"{print $5}')" && echo yes)"
    publish 0.16.0; request install
    check "update after the change of key" "ok 0.16.0" "$(get last result) $(version pidash)"
    check "unchanged yt-dlp not downloaded again" 0.15.0 "$(version pidash-ytdlp)"
    # Key a has left the key files with 0.15.0. Whoever holds it must not get anything accepted.
    check "retired key: no longer known to rpm" "" "$(rpm -qa 'gpg-pubkey*' --qf '%{SUMMARY}\n' | grep 'test a')"
    publish 0.14.0; request check
    check "retired key: metadata signed with it is refused" error "$(get check result)"
    dnf -q -y downgrade pidash-0.14.0 >/dev/null 2>&1
    check "retired key: packages signed with it are refused" 0.16.0 "$(version pidash)"
    publish 0.16.0; request check
    check "retired key: the keys in use still work" current "$(get check result)"
    # Signed with the key in use, but older than what the device has seen: somebody holds back 0.16.0.
    publish 0.15.0; request check
    check "older list of versions: an error, not 'up to date'" error "$(get check result)"
    publish 0.16.0; request check
    check "older list of versions: the newest one is taken again" current "$(get check result)"
    dnf -q -y downgrade pidash-0.15.0 >/tmp/log 2>&1; check "dnf downgrade by hand" 0.15.0 "$(version pidash)"
    dnf -q -y remove pidash-ytdlp >/dev/null 2>&1
    check "pidash-ytdlp removed: back to the PATH" "active " "$(systemctl is-active pidash) $(running_env PIDASH_YTDLP)"

    sed -i 's/^gpgkey=.*/gpgkey=file:\/\/\/w\/out\/a.pub/;/^ .*next$/d' /etc/yum.repos.d/pidash.repo
    rm -rf /var/cache/dnf/pidash*; rpm -qa 'gpg-pubkey*' | xargs -r rpm -e
    request check; check "metadata signed with an unknown key: refused" error "$(get check result)" ;;
old-*)
    # Installed by hand from files, with a package source written by hand.
    publish 0.12.0
    # shellcheck disable=SC2016
    printf '[pidash]\nname=PiDash\nbaseurl=https://lidolee.github.io/pidash/el10/$basearch/\ngpgcheck=1\ngpgkey=file:///w/out/a.pub\n' >/etc/yum.repos.d/pidash.repo
    cp /etc/yum.repos.d/pidash.repo /tmp/own.repo
    set -- pidash pidash-lights; [ "$scenario" = old-with-youtube ] && set -- "$@" pidash-youtube
    dnf -q -y install "$@" >/tmp/log 2>&1 || tail /tmp/log
    systemctl start pidash pidash-update.path
    before=$(handled)
    # The real 0.12.0 had neither the WirePlumber setting nor a package for yt-dlp. A newer
    # version to update from has both, and must then have set them up itself.
    if rpm -ql pidash | grep -qxF /usr/share/pidash/wireplumber/50-pidash-headless.conf; then headless "0.12.0"
    else check "0.12.0: a home without the WirePlumber setting" "yes no" "$([ -d /home/pidash ] && echo yes) $([ -e $HEADLESS ] && echo yes || echo no)"; fi
    old_ytdlp=$(version pidash-ytdlp)
    old_build=$(ytdlp_build)
    # As the image does it. If the older version does not know wifi.txt yet, the update enables that.
    wifi_after=disabled
    if systemctl enable -q pidash-boot-access.service 2>/dev/null; then
        [ -e /usr/lib/systemd/system/pidash-wifi.service ] || wifi_after=enabled
    fi
    [ "$scenario" = old-with-youtube ] && radio "0.12.0"
    publish 0.12.9; request install
    check "broken version: rolled back by the old updater" "rolled_back 0.12.0 active" "$(get last result) $(version pidash) $(systemctl is-active pidash)"
    check "all old packages are back" "$before" "$(handled)"
    [ "$scenario" = old-with-youtube ] && radio "after the rollback"
    # An old version has no helper: its unit is gone, and an exit is enough, as ever.
    has_helper=$(rpm -ql pidash | grep -c pidash-plugins.sh)
    check "after the rollback: the helper goes with its version" "$has_helper" "$(find /usr/libexec/pidash -name pidash-plugins.sh | wc -l)"
    restart_itself 1
    check "after the rollback: the service still restarts itself" "active $((1 - has_helper))" "$(systemctl is-active pidash) $EXITS"
    before=$(starts)
    publish 0.13.0; request install
    check "update by the old updater" "ok 0.13.0" "$(get last result) $(version pidash)"
    check "one restart for all of it" 1 "$(($(starts) - before))"
    helper_works "after the update"
    headless "after the update"
    check "after the update: Wi-Fi from the boot partition, on a device made from the image" $wifi_after "$(systemctl is-enabled pidash-wifi.service)"
    check "ffmpeg came along" yes "$([ -n "$(version pidash-ffmpeg)" ] && echo yes)"
    check "own package source stays" "$(cat /tmp/own.repo)" "$(cat /etc/yum.repos.d/pidash.repo)"
    radio "after the update"
    if [ "$scenario" = old-with-youtube ]; then
        if [ -z "$old_ytdlp" ]; then
            check "yt-dlp came along with the broken version and stayed" "0.12.9 /usr/libexec/pidash/bin/yt-dlp" "$(version pidash-ytdlp) $(running_env PIDASH_YTDLP)"
        elif [ "$old_build" = "$(ytdlp_build)" ]; then
            check "yt-dlp of the older version is unchanged and was not downloaded again" "$old_ytdlp /usr/libexec/pidash/bin/yt-dlp" "$(version pidash-ytdlp) $(running_env PIDASH_YTDLP)"
        else
            # This version brings a newer yt-dlp than the older one had: then it must come along.
            newest=$(printf '%s\n' "$old_build" "$(ytdlp_build)" | sort -V | tail -n 1)
            check "a newer yt-dlp came along with the update" "$(ytdlp_build) /usr/libexec/pidash/bin/yt-dlp" "$newest $(running_env PIDASH_YTDLP)"
        fi
        dnf -q -y remove pidash-youtube >/dev/null 2>&1
        check "pidash-youtube removed" "" "$(version pidash-youtube)"
        check "service runs" active "$(systemctl is-active pidash)"
        radio "without pidash-youtube"
    fi
    # The own source names only the first key (docs/install.md, "Updates").
    publish 0.15.0; request install
    check "own source, new key: refused, nothing changes" "failed 0.13.0" "$(get last result) $(version pidash)"
    mv /etc/yum.repos.d/pidash.repo.rpmnew /etc/yum.repos.d/pidash.repo
    request install
    check "source of the package, new key" "ok 0.15.0" "$(get last result) $(version pidash)" ;;
esac
[ $FAIL -eq 0 ] || { echo "--- log"; journalctl -u pidash-update --no-pager | tail -60; }
if journalctl -b --no-pager | grep -q 'Too many open files'; then echo "HOST OUT OF INOTIFY INSTANCES (fs.inotify.max_user_instances)"; fi
exit $FAIL
