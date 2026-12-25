#!/bin/bash
# Test for packaging/libexec/pidash-plugins.sh with a fake systemctl: which units does it stop
# and start for which markers, and what can a hostile request directory make it do?
#
#   bash tests/packaging/test-plugins-helper.sh        # exit 0 = all passed
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
FAIL=0
REQ=$T/run; STATE=$T/state; CONF=$T/home/.config; CALLS=$T/calls

# The same script with its places moved, and in its map only the lamp service and one more unit of
# each manager. That the real map fits the units is checked in tests/packaging_spec.rs.
sed -e "/ snapcast\$/d" -e "s#^REQ=.*#REQ=$REQ#" -e "s#^STATE=.*#STATE=$STATE#" -e "s#^HOME_DIR=.*#HOME_DIR=$T/home#" \
    -e "s#^OWN=.*#OWN=$T/own#" -e "s#^WHO=.*#WHO=$(id -un)#" -e "s#^PAUSE=.*#PAUSE=0#" \
    -e "s#^user \$LAMPS ikea hue\$#&\nsystem sound.service multiroom\nuser extra.service multiroom other#" \
    "$HERE/../../packaging/libexec/pidash-plugins.sh" > "$T/helper.sh"
grep -q '^system sound.service multiroom$' "$T/helper.sh" || { echo "FAIL - the map was not extended"; exit 1; }

mkdir -p "$T/bin" "$T/own" "$T/active" "$T/disabled"
# setpriv: only root can change the user. The options are checked, the command runs as it is.
cat > "$T/bin/setpriv" <<FAKE
#!/bin/bash
[ "\$1 \$2 \$3" = "--reuid=$(id -un) --regid=$(id -un) --init-groups" ] || { echo "setpriv \$*" >> "$CALLS"; exit 1; }
shift 3; exec "\$@"
FAKE
# systemctl: notes each call with its manager and keeps which units are running.
cat > "$T/bin/systemctl" <<FAKE
#!/bin/bash
manager=system
[ "\$1" = --user ] && { manager=user; shift; [ "\$XDG_RUNTIME_DIR" = "/run/user/$(id -u)" ] || manager=user-without-runtime-dir; }
case "\$1 \$2" in
    "is-enabled --quiet") [ ! -e "$T/disabled/\$3" ]; exit ;;
esac
case \$1 in
    is-active) if [ -e "$T/active/\$2" ]; then s=\$(cat "$T/active/\$2"); echo "\${s:-active}"; else echo inactive; fi; exit ;;
    --no-block) [ "\$2" != start ] || shift ;;
esac
echo "\$manager \$*" >> "$CALLS"
case \$1 in
    start) : > "$T/active/\$2" ;;
    stop) rm -f "$T/active/\$2" ;;
esac
FAKE
# shellcheck disable=SC2016  # $1 belongs to the generated script
printf '#!/bin/sh\necho "sleep $1" >> "%s"\n[ ! -e "%s" ] || rm -f "%s"\n' "$CALLS" "$T/withdraw" "$REQ/restart" > "$T/bin/sleep"
chmod +x "$T/bin/"*

# Everything as after the start of PiDash with all plugins on and all units running.
fresh() {
    rm -rf "$REQ" "$STATE" "${T:?}/home" "$T/own/restarted"
    mkdir -p "$REQ" "$STATE/plugins-off" "$CONF/dirigera" "$CONF/hue"
    rm -f "$T/disabled/"*
    : > "$T/active/dirigera-daemon.service"; : > "$T/active/sound.service"; : > "$T/active/extra.service"
}
off() { for id; do : > "$STATE/plugins-off/$id"; done; }
ask() { for r; do : > "$REQ/$r"; done; }
# What `pidash login-reset` leaves next to the database.
reset() { : > "$STATE/forget-hubs"; }
run() { : > "$CALLS"; PATH="$T/bin:$PATH" timeout 20 bash "$T/helper.sh" 2> "$T/log"; }
# is <name> <expected calls, separated by "; ">: without the pause that ends every run
is() {
    got=$(paste -sd';' "$CALLS" | sed -e 's/;/; /g' -e 's/\(; \)\?sleep 0$//')
    if [ "$got" = "$2" ]; then printf 'ok   - %s\n' "$1"; else printf 'FAIL - %s\n       got:  %s\n       want: %s\n' "$1" "$got" "$2"; FAIL=1; fi
}
# holds <name> <command>...
holds() {
    local name=$1; shift
    if "$@"; then printf 'ok   - %s\n' "$name"; else printf 'FAIL - %s\n' "$name"; FAIL=1; fi
}
ALL_ON="user start dirigera-daemon.service; system start sound.service; user start extra.service"

fresh; run
is "no request: nothing happens" ""

fresh; ask plugins-changed; run
is "everything on: every unit is started" "$ALL_ON"
holds "the request is gone" test ! -e "$REQ/plugins-changed"

fresh; off ikea; ask plugins-changed; run
is "the lamp service runs while one of its two plugins is on" "$ALL_ON"

fresh; off ikea hue; ask plugins-changed; run
is "both off: the lamp service stops" "user stop dirigera-daemon.service; system start sound.service; user start extra.service"
ask plugins-changed; run
is "a second time: it is not stopped again" "system start sound.service; user start extra.service"
rm "$STATE/plugins-off/hue"; ask plugins-changed; run
is "one on again: it starts" "$ALL_ON"
ask plugins-changed; run
is "a second time: starting again is harmless" "$ALL_ON"

fresh; off ikea hue; echo activating > "$T/active/dirigera-daemon.service"; ask plugins-changed; run
is "a unit that is still starting stops too" "user stop dirigera-daemon.service; system start sound.service; user start extra.service"

fresh; off multiroom; ask plugins-changed; run
is "a system unit stops, a unit with another plugin stays" "user start dirigera-daemon.service; system stop sound.service; user start extra.service"
off other; ask plugins-changed; run
is "and that one stops with its last plugin" "user start dirigera-daemon.service; user stop extra.service"
rm "$STATE/plugins-off/"*; ask plugins-changed; run
is "both come back" "$ALL_ON"

fresh; rm "$T/active/"*; : > "$T/disabled/dirigera-daemon.service"; ask plugins-changed; run
is "a unit the administrator disabled is not started" "system start sound.service; user start extra.service"

fresh; off unknown ../../etc 'a b'; ask plugins-changed; run
is "markers of unknown plugins change nothing" "$ALL_ON"

fresh; ln -s "$T/bin" "$STATE/plugins-off/ikea"; ln -s /nonexistent "$STATE/plugins-off/hue"; ask plugins-changed; run
is "a marker that points nowhere is no marker, as for the unit itself" "$ALL_ON"

fresh; ask restart; run
is "restart" "system --no-block restart pidash.service"
holds "the request is gone" test ! -e "$REQ/restart"
ask restart; run
got=$(cat "$CALLS")
case $got in
    "sleep "[1-5]$'\n'"system --no-block restart pidash.service"$'\n'"sleep 0") echo "ok   - a second restart at once waits first" ;;
    *) echo "FAIL - a second restart at once waits first (got: $got)"; FAIL=1 ;;
esac
: > "$T/withdraw"; ask restart; run; rm "$T/withdraw"
holds "taken back by PiDash meanwhile: no restart" test "$(grep -c 'restart pidash' "$CALLS")" = 0
echo 0 > "$T/own/restarted"; ask restart; run
is "a later one does not wait" "system --no-block restart pidash.service"
echo "nonsense 99999999999" > "$T/own/restarted"; ask restart; run
is "an unreadable time does not hold it up" "system --no-block restart pidash.service"

keys() {
    for f in token ip cert.sha256 groups.json tmpab12 cert.77.88 notes; do echo secret > "$CONF/dirigera/$f"; done
    for f in app.json ip cert.sha256 tmpcd34 cert.99.11 notes; do echo secret > "$CONF/hue/$f"; done
}
FORGET="user stop dirigera-daemon.service; user start dirigera-daemon.service"
fresh; keys; reset; run
is "forget the hubs: the lamp service is stopped and started again" "$FORGET"
holds "the keys are gone, the groups of the owner stay" test "$(cd "$CONF" && echo */*)" = "dirigera/groups.json dirigera/notes hue/notes"
reset; run
is "a second time" "$FORGET"
holds "the directories stay" test -d "$CONF/dirigera" -a -d "$CONF/hue"

fresh; keys; off ikea hue; rm "$T/active/dirigera-daemon.service"; reset; run
is "forget the hubs while both plugins are off" "user start dirigera-daemon.service"
holds "the keys are gone" test "$(cd "$CONF" && echo */*)" = "dirigera/groups.json dirigera/notes hue/notes"
holds "the request is gone" test ! -e "$STATE/forget-hubs"

fresh; keys; ask forget-hubs; run
is "the service itself cannot have the keys deleted" ""
holds "all keys are left" test -e "$CONF/dirigera/token" -a -e "$CONF/hue/app.json"

fresh; rm -rf "${T:?}/home"; reset; run
is "no directories: nothing to delete" "$FORGET"

fresh; ask restart plugins-changed; reset; run
is "all at once: the keys first, the restart last" "$FORGET; $ALL_ON; system --no-block restart pidash.service"

# Hostile: the directories belong to a service that may have been taken over.
fresh; keys; mkdir "$T/victim"; echo keep > "$T/victim/file"
rm "$CONF/dirigera/token"; ln -s "$T/victim/file" "$CONF/dirigera/token"
mkdir "$CONF/hue/tmpdir"; ln -s "$T/victim" "$CONF/hue/tmpdir/link"; ln -s "$T/victim" "$CONF/hue/cert.link"
ln -s "$T/victim/file" "$STATE/forget-hubs"; run
is "a link as request is a request" "$FORGET"
holds "links are deleted, what they point to stays" test "$(cat "$T/victim/file")" = keep -a ! -L "$CONF/dirigera/token" -a ! -e "$CONF/hue/tmpdir" -a ! -L "$CONF/hue/cert.link"

fresh; mkdir -p "$REQ/restart/deep"; ln -s "$T/victim" "$REQ/restart/deep/link"; ln -s /nonexistent "$REQ/plugins-changed"; run
is "a folder and a dangling link as requests" "$ALL_ON; system --no-block restart pidash.service"
holds "both are gone, the target of the link stays" test ! -e "$REQ/restart" -a ! -L "$REQ/plugins-changed" -a "$(cat "$T/victim/file")" = keep

fresh
# shellcheck disable=SC2016  # the names are meant literally
for name in 'restart;reboot' '$(reboot)' '`reboot`' '-rf' 'restart ' 'restart.service' 'Restart' $'restart\nreboot' 'stop sshd.service' '..restart'; do
    echo 'systemctl reboot; $(reboot)' > "$REQ/$name"
done
run
is "other file names are no requests" ""
holds "and they are left alone" test "$(find "$REQ" -type f -printf x)" = xxxxxxxxxx

fresh
# shellcheck disable=SC2016
echo 'reboot; $(systemctl stop sshd.service) `reboot`' > "$REQ/restart"; run
is "the content of a request is never read" "system --no-block restart pidash.service"

fresh; rmdir "$REQ"; ln -s "$T/victim" "$REQ"; : > "$T/victim/restart"; run
is "no request directory, but a link to another one: served as that user, with the fixed command" "system --no-block restart pidash.service"
rm "$REQ"

holds "nothing to complain about" test ! -s "$T/log"

[ "$FAIL" = 0 ] && echo "all passed"
exit "$FAIL"
