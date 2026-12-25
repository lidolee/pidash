#!/bin/bash
# PiDash helper, root side (pidash-speaker.service): remembers which Bluetooth speaker was chosen
# in the web interface. The service itself pairs the speaker, but it is unprivileged and must not
# write what the root script bt-autoconnect.sh reads. So it leaves a request:
#   /run/pidash/speaker   the address AA:BB:CC:DD:EE:FF, or nothing to forget the speaker
# The address goes into a file that belongs to root, and the parts of the audio chain that look
# at it only when they start are started again.
#
# The request belongs to the user pidash and counts as hostile: it is read and deleted as that
# user, and only something that looks exactly like an address gets any further.
set -u
export LC_ALL=C

REQ=/run/pidash/speaker
# Belongs to root (StateDirectory of this unit), readable for everyone.
CHOSEN=/var/lib/pidash-speaker/speaker.conf
WHO=pidash
# Pause after each run: requests that come back at once start this script again and again.
PAUSE=2
# shellcheck source=pidash-audio-conf.sh
. /usr/libexec/pidash/pidash-audio-conf.sh

log() { echo "pidash-speaker: $*" >&2; }

uid=$(id -u "$WHO" 2>/dev/null) || { log "no user $WHO"; exit 0; }

# With a limit from outside: that user could put a pipe there that never answers.
as_user() { timeout -k 5 30 setpriv --reuid="$WHO" --regid="$WHO" --init-groups "$@"; }

# Prints the request and deletes it, also one that cannot be read. Some bytes more than an
# address has, so that a longer text does not pass for one.
take() {
    local code
    as_user head -c 24 -- "$REQ" 2>/dev/null | tr -d '\0'
    code=${PIPESTATUS[0]}
    as_user rm -rf -- "$REQ"
    return "$code"
}

# In one step: nobody ever reads half a file. It is on the drive for good when this returns: an
# owner who has heard the speaker play may pull the plug.
store() {
    if [ -z "$1" ]; then
        rm -f "$CHOSEN"
    else
        printf 'PIDASH_BT_MAC=%s\n' "$1" >"$CHOSEN.new" && chmod 0644 "$CHOSEN.new" && sync "$CHOSEN.new" \
            && mv -f "$CHOSEN.new" "$CHOSEN"
    fi && sync "${CHOSEN%/*}"
}

# Not waiting: geb-snapclient waits for its speaker. What does not run (Snapcast is switched off,
# or the engine writes into the FIFO itself) stays off.
restart_chain() {
    as_user env XDG_RUNTIME_DIR="/run/user/$uid" \
        systemctl --user --no-block try-restart geb-route.service geb-snapclient.service \
        || log "the audio chain was not restarted"
}

apply() {
    local wanted
    if ! wanted=$(take); then log "request not readable, ignored"; return; fi
    case $wanted in
        *[!0-9A-Fa-f:]*) log "not a Bluetooth address, ignored"; return ;;
    esac
    if [ -n "$wanted" ] && ! pidash_valid_mac "$wanted"; then log "not a Bluetooth address, ignored"; return; fi
    wanted=$(printf '%s' "$wanted" | tr a-f A-F)
    PIDASH_BT_MAC='' PIDASH_OUTPUT=pipewire
    pidash_load_speaker "$CHOSEN"
    [ "$wanted" != "$PIDASH_BT_MAC" ] || return
    store "$wanted" || { log "could not write $CHOSEN"; return; }
    log "speaker: ${wanted:-none}"
    restart_chain
}

if as_user test -e "$REQ" || as_user test -L "$REQ"; then apply; fi
sleep "$PAUSE"
exit 0
