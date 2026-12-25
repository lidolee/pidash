#!/bin/bash
# PiDash helper, root side (pidash-plugins.service). The service itself is unprivileged and
# starts or stops nothing. It can only create empty files, whose content is never read:
#   /run/pidash/plugins-changed   the markers /var/lib/pidash/plugins-off/<id> have changed:
#                                 stop the units of plugins that are off, start the others
#   /run/pidash/restart           restart pidash.service (after a restore or a switch)
#   /var/lib/pidash/forget-hubs   from `pidash login-reset`, which also works while the service
#                                 is stopped: delete the keys of the lamp hubs
# Units, paths and commands are fixed here; a request cannot name any of them.
#
# The request directories and the markers belong to the user pidash and count as hostile:
# whatever is read, tested or deleted there happens as that user, never as root. A link or a
# folder in the place of a request is just a request.
set -u
export LC_ALL=C

REQ=/run/pidash
STATE=/var/lib/pidash
HOME_DIR=/home/pidash
# Belongs to root (RuntimeDirectory of this unit).
OWN=/run/pidash-plugins
WHO=pidash
# pidash.service is restarted at most this often (seconds); a request in between waits.
RESTART_EVERY=5
# Pause after each run: requests that come back at once start this script again and again. Long
# enough that a unit started in every run stays below the start limit of systemd (5 in 10 s).
PAUSE=2

LAMPS=dirigera-daemon.service
# The only place that says which unit belongs to which plugins. One line per unit:
#   <manager> <unit> <plugin id>...
# `user` is the user manager of pidash, `system` the system manager. A unit runs while at
# least one of its plugins is on; it carries `ConditionPathExists=!` for the same markers.
# geb-route comes first: when it has stopped, the engine goes back to the speaker
# (geb-unroute.service, started by systemd and therefore not listed).
UNITS="
user $LAMPS ikea hue
user geb-route.service snapcast
user geb-snapfeed.service snapcast
user geb-snapclient.service snapcast
system snapserver.service snapcast
"

log() { echo "pidash-plugins: $*" >&2; }

uid=$(id -u "$WHO" 2>/dev/null) || { log "no user $WHO"; exit 0; }

# That user can halt its own processes (SIGSTOP) and so hold this script. Hence the limit from
# outside, by root, for everything that runs as it.
as_user() { timeout -k 5 30 setpriv --reuid="$WHO" --regid="$WHO" --init-groups "$@"; }

# ctl <manager> <systemctl arguments>...
ctl() {
    local manager=$1; shift
    case $manager in
        system) timeout -k 5 30 systemctl "$@" ;;
        user) as_user env XDG_RUNTIME_DIR="/run/user/$uid" systemctl --user "$@" ;;
        *) log "unknown manager $manager"; return 1 ;;
    esac
}

# Is the request there? It is removed first, so one that arrives meanwhile counts again.
take() {
    # shellcheck disable=SC2016  # $1 belongs to the inner shell
    as_user sh -c '{ [ -e "$1" ] || [ -L "$1" ]; } && rm -rf -- "$1"' sh "$1" 2>/dev/null
}

# Only what the administrator has left enabled; the unit decides by its markers whether it runs.
# Not waiting: geb-snapfeed is up only once geb-route has made the sink.
start() {
    ctl "$1" is-enabled --quiet "$2" 2>/dev/null || return 0
    ctl "$1" --no-block start "$2" || log "$2 did not start"
}

stop() {
    # Also a unit that is still starting or waits for its next try has to stop.
    case $(ctl "$1" is-active "$2" 2>/dev/null) in '' | inactive | failed | unknown) return 0 ;; esac
    ctl "$1" stop "$2" || log "$2 did not stop"
}

apply_markers() {
    local manager unit ids id on
    while read -r manager unit ids; do
        [ -n "$unit" ] || continue
        on=0
        for id in $ids; do
            as_user test -e "$STATE/plugins-off/$id" || on=1
        done
        if [ "$on" = 1 ]; then start "$manager" "$unit"; else stop "$manager" "$unit"; fi
    done <<<"$UNITS"
}

# The directories stay: pidash.service hides them (InaccessiblePaths), which needs them to exist.
# groups.json stays too, as when a single hub is removed: the owner wrote it by hand, and it holds
# no secret.
forget_hubs() {
    stop user "$LAMPS"
    # shellcheck disable=SC2016  # $1 belongs to the inner shell
    as_user sh -c 'cd -- "$1" 2>/dev/null || exit 0; shift; rm -rf -- "$@" tmp* cert.*' sh \
        "$HOME_DIR/.config/dirigera" token ip cert.sha256
    # shellcheck disable=SC2016
    as_user sh -c 'cd -- "$1" 2>/dev/null || exit 0; shift; rm -rf -- "$@" tmp* cert.*' sh \
        "$HOME_DIR/.config/hue" app.json ip cert.sha256
    start user "$LAMPS"
    log "keys of the lamp hubs deleted"
}

# Seconds since boot: the clock of a Pi jumps when it gets the time from the network.
now() { local up; read -r up _ </proc/uptime; echo "${up%%.*}"; }

# The request stays until the restart: PiDash takes it back if something begins meanwhile that
# must not be cut off.
restart() {
    local last wait
    as_user test -e "$REQ/restart" || as_user test -L "$REQ/restart" || return 0
    last=$(cat "$OWN/restarted" 2>/dev/null)
    case $last in '' | *[!0-9]*) last=-$RESTART_EVERY ;; esac
    wait=$((last + RESTART_EVERY - $(now)))
    if [ "$wait" -gt 0 ] && [ "$wait" -le "$RESTART_EVERY" ]; then sleep "$wait"; fi
    take "$REQ/restart" || return 0
    now >"$OWN/restarted"
    # Not waiting for the start: the next request is due before PiDash is up again.
    timeout -k 5 30 systemctl --no-block restart pidash.service || log "pidash.service not restarted"
}

take "$STATE/forget-hubs" && forget_hubs
# With the markers of the running service; after the restart it asks again with its own.
take "$REQ/plugins-changed" && apply_markers
# Last: the restart empties /run/pidash.
restart
sleep "$PAUSE"
exit 0
