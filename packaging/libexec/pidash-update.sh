#!/bin/bash
# PiDash update, root side (pidash-update.service). The service itself is unprivileged and
# can only create one of three empty files:
#   update-check    check whether there is a new version of PiDash or of system packages
#   update-install  install the new version of PiDash
#   update-system   install the updates of all other packages
#   update-auto     install those of them that close security holes, as soon as nothing is in
#                   the way. PiDash asks in its night, when nothing plays. The same request as
#                   /var/lib/pidash-update/auto comes from pidash-update-auto.timer, for a device
#                   on which PiDash does not ask or never lets them in. Both do nothing while that
#                   timer is disabled.
# Their content is never read. Only this script decides which packages and versions to use,
# from the package sources already configured and with their signature check.
#
# Steps: set the old RPMs aside -> download the new ones -> ask whether a prayer is near ->
# install -> check /healthz -> otherwise roll back. `pending` exists during the installation;
# if it is still there at the start, the power failed.
#
# System packages have no way back: dnf cannot reliably undo a whole system update, and the
# repositories only keep the latest packages. So they are a request of their own.
#
#   GET /api/v1/update shows the JSON files written here (src/update.rs).
set -u
export LC_ALL=C

# Only the tests (tests/packaging/test-update.sh) set these variables.
REQ=${PIDASH_UPDATE_REQUESTS:-/run/pidash}
DIR=${PIDASH_UPDATE_DIR:-/var/lib/pidash-update}
CACHE=${PIDASH_UPDATE_DNF_CACHE:-/var/cache/dnf}
KEYS=${PIDASH_UPDATE_KEYS:-/etc/pki/rpm-gpg}
RPMS=$DIR/rpms
# What an update replaces and a rollback restores. Not pidash-release: a rollback must not take
# back the signing keys. Not pidash-ffmpeg, pidash-ytdlp and pidash-sounds: they have versions of
# their own, and every version of PiDash works with a newer one.
ALL_NAMES=(pidash pidash-screen pidash-lights pidash-youtube)
NOT_PIDASH=(--exclude='pidash*')

log() { echo "pidash-update: $*" >&2; }

# Harmless characters only: the text ends up in JSON and in the web interface.
clean() { printf '%s' "$1" | tr -cd 'A-Za-z0-9 .,:~+^_()?-' | cut -c1-300; }

# put <file> <key> <value>...: JSON object with a timestamp, replaced atomically
put() {
    local file=$1 out
    out="{\"at\":$(date +%s)"
    shift
    while [ $# -ge 2 ]; do
        out+=",\"$1\":\"$(clean "$2")\""
        shift 2
    done
    printf '%s}\n' "$out" >"$DIR/$file.tmp" && sync "$DIR/$file.tmp" \
        && mv -f "$DIR/$file.tmp" "$DIR/$file"
}
state() { log "state: $1"; put state.json state "$1"; }

evr() { rpm -q --qf '%{VERSION}-%{RELEASE}\n' pidash 2>/dev/null | tail -n1; }
# Installed packages as name-version-release.arch, sorted (rpm -q reports missing packages on
# stdout, so ask for each package separately).
installed() {
    local n v
    for n in "${ALL_NAMES[@]}"; do
        v=$(rpm -q --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n' "$n" 2>/dev/null) && echo "$v"
    done | sort
}
sorted() { printf '%s\n' "$@" | sort; }
started_at() { systemctl show -P ActiveEnterTimestampMonotonic pidash.service; }

# Newest version from the dnf output "<version>-<release> <arch>", without source packages.
newest() { awk 'NF == 2 && $2 != "src" { v = $1 } END { print v }'; }

# PiDash comes from the source `pidash` (package pidash-release). dnf skips it while it cannot
# be reached, so that it never stops `dnf upgrade`; here that would look like "no update", so
# make it an error. ONLY: the check needs no other source.
# A device whose source has another name asks all of them.
STRICT=() ONLY=()
find_source() {
    dnf -q repolist --enabled 2>/dev/null | grep -q '^pidash[[:space:]]' || return 0
    STRICT=(--setopt=pidash.skip_if_unavailable=0)
    ONLY=(--repo=pidash "${STRICT[@]}")
}

# Imported signing keys as "<version>-<release> <checksum of the whole key>", with the arguments
# of rpm for another database. rpm names a key gpg-pubkey-<end of its id>-<time of creation>.
imported_keys() {
    local id
    rpm "$@" -qa 'gpg-pubkey*' --qf '%{VERSION}-%{RELEASE}\n' 2>/dev/null | sort -u | while read -r id; do
        echo "$id $(rpm "$@" -q --qf '[%{PUBKEYS}]' "gpg-pubkey-$id" 2>/dev/null | sha256sum | cut -d' ' -f1)"
    done
}

# Only the two keys in the files of pidash-release sign PiDash. rpm and dnf keep every key they
# ever imported, so a key that left the files would stay trusted for good: whoever holds a
# retired key could sign packages and metadata for this device. Remove it from the database of
# rpm, and make dnf read the keys of the source again from the files (it keeps its own copies
# in <cache>/pidash-*/pubring). Touches only keys of PiDash: named so, or once in the files.
prune_keys() {
    local files=("$KEYS/RPM-GPG-KEY-pidash" "$KEYS/RPM-GPG-KEY-pidash-next") tmp want id sum name
    [ -s "${files[0]}" ] && [ -s "${files[1]}" ] || return 0
    tmp=$(mktemp -d) || return 0
    rpmkeys --dbpath "$tmp" --import "${files[@]}" 2>/dev/null
    want=$(imported_keys --dbpath "$tmp")
    rm -rf "${tmp:?}"
    # Without both keys something is wrong with the files; then remove nothing.
    [ "$(grep -c . <<<"$want")" -eq 2 ] || { log "signing keys: cannot read both key files, nothing removed"; return 0; }
    while read -r id sum; do
        grep -qxF "$id $sum" <<<"$want" && continue
        name=$(rpm -q --qf '%{SUMMARY}' "gpg-pubkey-$id" 2>/dev/null)
        if [[ ${name,,} == pidash* ]] || grep -qsxF "$id $sum" "$DIR/keys.seen"; then
            rpm -e --allmatches "gpg-pubkey-$id" >&2 && log "signing keys: removed the retired key $id ($(clean "$name"))"
        fi
    done < <(imported_keys)
    if [ "$want" != "$(cat "$DIR/keys" 2>/dev/null)" ]; then
        rm -rf "${CACHE:?}"/pidash-*/pubring
        { cat "$DIR/keys.seen" 2>/dev/null; echo "$want"; } | sort -u >"$DIR/keys.tmp" && mv -f "$DIR/keys.tmp" "$DIR/keys.seen"
        echo "$want" >"$DIR/keys.tmp" && mv -f "$DIR/keys.tmp" "$DIR/keys"
    fi
}

# When the list of versions just downloaded was made: createrepo_c writes that time into
# repomd.xml as <revision>, and the file is signed. Of the newest copy in the cache of dnf.
revision() {
    local f
    f=$(find "$CACHE"/pidash-*/repodata -maxdepth 1 -name repomd.xml -printf '%T@ %p\n' 2>/dev/null | sort -rn | head -n1 | cut -d' ' -f2-)
    [ -n "$f" ] && sed -n 's:.*<revision>\([0-9]\{1,12\}\)</revision>.*:\1:p' "$f" | head -n1
}
# A list older than this may mean that somebody holds back the newer ones (26 weeks).
LIST_OLD=$((26 * 7 * 86400))

# Sets AVAILABLE (empty = no update) and writes check.json.
check() {
    local have repo err rc rev seen old=no
    AVAILABLE=
    have=$(evr)
    err=$(mktemp) || return 1
    # -y: accept the signing key of the metadata, which is a file of pidash-release. Without it
    # dnf asks, and nobody is here to answer.
    repo=$(timeout 600 dnf -q -y "${ONLY[@]}" --refresh repoquery --available --latest-limit=1 \
        --qf '%{version}-%{release} %{arch}\n' pidash 2>"$err")
    rc=$?
    cat "$err" >&2
    grep -Eq 'Ignoring repositories|Failed to download' "$err" && rc=1
    rm -f "${err:?}"
    if [ $rc -ne 0 ]; then
        put check.json result error installed "$have" available "" \
            message "PiDash could not look for updates. Is the internet connection working?"
        return 1
    fi
    # An old list with a valid signature would hide every newer version and look like "up to
    # date". The source of PiDash never goes back, so a list older than one seen before is an
    # error. /var/lib/pidash-update/revision holds the newest; delete it to start over.
    if [ ${#STRICT[@]} -gt 0 ] && rev=$(revision) && [ -n "$rev" ]; then
        seen=$(cat "$DIR/revision" 2>/dev/null)
        [[ $seen =~ ^[0-9]{1,12}$ ]] || seen=0
        if [ "$rev" -lt "$seen" ]; then
            log "the list of versions is from $rev, older than the one seen before ($seen)"
            put check.json result error installed "$have" available "" \
                message "The list of versions is older than the one before. It is not used."
            return 1
        fi
        echo "$rev" >"$DIR/revision.tmp" && mv -f "$DIR/revision.tmp" "$DIR/revision"
        [ $(($(date +%s) - rev)) -gt $LIST_OLD ] && old=yes
    fi
    if [ -z "$(newest <<<"$repo")" ]; then
        put check.json result no_repo installed "$have" available "" \
            message "This device does not get updates for PiDash yet."
        return 0
    fi
    # -C: the same metadata, just downloaded.
    if ! repo=$(timeout 600 dnf -q -y -C "${ONLY[@]}" repoquery --upgrades --latest-limit=1 \
        --qf '%{version}-%{release} %{arch}\n' pidash); then
        put check.json result error installed "$have" available "" \
            message "The search for updates ended with an error."
        return 1
    fi
    AVAILABLE=$(newest <<<"$repo")
    if [ -n "$AVAILABLE" ]; then
        put check.json result available installed "$have" available "$AVAILABLE" message "" \
            list_at "${rev:-}" list_old $old
    else
        put check.json result current installed "$have" available "" message "" \
            list_at "${rev:-}" list_old $old
    fi
}

# Is the RPM complete and signed with a key this device trusts? rpm prints failed parts in upper
# case ("DIGESTS signatures NOT OK", or "digests SIGNATURES NOT OK" for a missing key) and
# leaves "signatures" out for a file that has none. A rollback installs these files without
# dnf checking them again, so check here.
intact() {
    local out have
    [ -f "$1" ] || return 1
    out=$(rpmkeys --checksig "$1" 2>/dev/null)
    grep -q ': digests signatures OK$' <<<"$out" && return 0
    # Signed with a key that left the key files since (a device that went back from the release
    # that changed the key). Still good if it is, bit for bit, the package that is installed:
    # the digest of the header, which also covers the content.
    grep -q ': digests SIGNATURES NOT OK$' <<<"$out" || return 1
    have=$(rpm -q --qf '%{SHA256HEADER}' "$(basename "$1" .rpm)" 2>/dev/null) || return 1
    [[ $have =~ ^[0-9a-f]{64}$ ]] || return 1
    [ "$have" = "$(rpm -qp --nosignature --qf '%{SHA256HEADER}' "$1" 2>/dev/null)" ]
}

# Stores the RPMs $@ in $RPMS for a rollback.
keep_old() {
    local p missing=()
    mkdir -p "$RPMS" && chmod 0700 "$RPMS" || return 1
    for p in "$@"; do
        intact "$RPMS/$p.rpm" && continue
        rm -f "${RPMS:?}/${p:?}.rpm"
        missing+=("$p")
    done
    [ ${#missing[@]} -eq 0 ] && return 0
    # Not directly to $RPMS: after the next successful transaction dnf deletes everything it
    # has downloaded itself, which would be exactly the files needed for the rollback.
    timeout 1800 dnf -y "${STRICT[@]}" reinstall --downloadonly --downloaddir="$RPMS/new" -- "${missing[@]}" >&2 || return 1
    for p in "${missing[@]}"; do
        intact "$RPMS/new/$p.rpm" && mv -f "$RPMS/new/$p.rpm" "$RPMS/" || return 1
    done
    sync "$RPMS"
}

# Copies the new RPMs from the dnf cache: they are needed to roll back the NEXT update in case
# the package source only offers the latest version by then.
keep_new() {
    local p f
    for p in "$@"; do
        f=$(find "$CACHE" -type f -name "$p.*.rpm" -print -quit 2>/dev/null)
        [ -n "$f" ] && cp -f "$f" "$RPMS/"
    done
    return 0
}
# Keeps only the RPMs of the installed packages, also after a failed update. Otherwise a copy
# of every version that did not work would remain.
tidy() {
    local f now
    rm -rf "${RPMS:?}/new"
    now=$(installed)
    # Without an answer from rpm keep everything for the rollback.
    [ -n "$now" ] || return 0
    for f in "$RPMS"/*.rpm; do
        grep -qxF "$(basename "$f" .rpm)" <<<"$now" || rm -f "${f:?}"
    done
}

# shellcheck source=pidash-port.sh
. "$(dirname "$0")/pidash-port.sh"
# <path> [<curl options>]: asks the running service. The port is looked up each time: an update
# reloads the units, and with that a port the owner has changed takes effect.
ask() { local path=$1; shift; curl -fsS --max-time 10 "$@" "http://127.0.0.1:$(pidash_port)$path" 2>/dev/null; }

# No prayer near? Only the running service knows; no answer means no.
free() { ask /api/v1/update | grep -q '"blocked":null'; }

# Waits until no prayer is near, for at most $1 minutes. If PiDash does not run, there is
# nothing to disturb. $2: state to show meanwhile.
wait_until_free() {
    local i
    for ((i = 0; i < $1; i++)); do
        # Again each time: the web interface ignores a state that is an hour old.
        [ -z "${2:-}" ] || state "$2"
        if ! healthy 8 || free; then return 0; fi
        sleep 60
    done
    return 1
}

# Healthy five times in a row without the service restarting in between.
healthy() {
    local good=0 pid last="" i
    for ((i = 0; i < ${1:-60}; i++)); do
        pid=$(systemctl show -P MainPID pidash.service)
        if [ "$pid" = "$last" ] && [ "${pid:-0}" != 0 ] \
            && ask /healthz -o /dev/null; then
            good=$((good + 1))
            [ $good -ge 5 ] && return 0
        else
            good=0
        fi
        last=$pid
        sleep 3
    done
    return 1
}

# The packages restart the service themselves; if that did not work, do it here.
restart_unless_done() { # <start time before>
    if [ "$(started_at)" = "$1" ] || ! systemctl -q is-active pidash.service; then
        systemctl reset-failed pidash.service 2>/dev/null
        systemctl restart pidash.service
    fi
}

finish() { # <result> <from> <to> <text>
    log "$1: $4"
    put last.json result "$1" from "$2" to "$3" message "$4"
    rm -f "${DIR:?}/pending"
    # If the state is unclear, every package may still be needed.
    [ "$1" = rollback_failed ] || tidy
    sync "$DIR"
}

# Back to the packages $@ (files in $RPMS).
rollback() {
    local p before files=()
    state rolling_back
    for p in "$@"; do files+=("$RPMS/$p.rpm"); done
    before=$(started_at)
    dnf -y --disablerepo='*' --allowerasing downgrade "${files[@]}" >&2
    if [ "$(installed)" != "$(sorted "$@")" ]; then
        log "dnf downgrade was not enough, using rpm"
        rpm -U --oldpackage --replacepkgs "${files[@]}" >&2
    fi
    [ "$(installed)" = "$(sorted "$@")" ] || return 1
    restart_unless_done "$before"
    healthy
}

roll_back_and_report() { # <from> <to> <reason> <old packages...>
    local from=$1 to=$2 why=$3
    shift 3
    if rollback "$@"; then
        finish rolled_back "$from" "$to" "$why The previous version is running again."
    else
        finish rollback_failed "$from" "$to" \
            "$why Going back to the previous version also failed. Please check the device."
    fi
}

install_update() {
    local from to old=() new=() n before rc
    if ! check; then
        finish failed "$(evr)" "" "PiDash could not look for updates. Nothing was changed."
        return
    fi
    from=$(evr)
    to=$AVAILABLE
    [ -n "$to" ] || return 0
    mapfile -t old < <(installed)
    for n in "${ALL_NAMES[@]}"; do rpm -q "$n" >/dev/null 2>&1 && new+=("$n-$to"); done

    state downloading
    if ! keep_old "${old[@]}"; then
        finish failed "$from" "$to" "The installed version could not be saved for going back, so nothing was changed. The installation guide explains how to update once by hand."
        return
    fi
    if ! timeout 1800 dnf -y "${STRICT[@]}" upgrade --downloadonly -- "${new[@]}" >&2; then
        finish failed "$from" "$to" "The download or its signature check failed. Nothing was changed."
        return
    fi
    keep_new "${new[@]}"
    if ! free; then
        finish failed "$from" "$to" "Not installed: a prayer is near or PiDash did not answer. Nothing was changed. Please try again later."
        return
    fi

    # From here on a power failure can leave a half-installed state.
    if ! { { echo "$from $to"; printf '%s\n' "${old[@]}"; } >"$DIR/pending.tmp" \
        && sync "$DIR/pending.tmp" && mv -f "$DIR/pending.tmp" "$DIR/pending" && sync "$DIR"; }; then
        finish failed "$from" "$to" "The disk cannot be written. Nothing was changed."
        return
    fi
    state installing
    before=$(started_at)
    # No time limit: never abort a package installation.
    dnf -y -C --setopt=exit_on_lock=1 upgrade -- "${new[@]}" >&2
    rc=$?
    if [ "$(installed)" = "$(sorted "${old[@]}")" ]; then
        finish failed "$from" "$to" "The update could not be installed. Nothing was changed."
        return
    fi
    if [ $rc -ne 0 ]; then
        roll_back_and_report "$from" "$to" "The installation did not complete." "${old[@]}"
        return
    fi
    state verifying
    restart_unless_done "$before"
    if healthy; then
        finish ok "$from" "$to" ""
    else
        roll_back_and_report "$from" "$to" "The new version did not run properly." "${old[@]}"
    fi
}

# The power failed during the installation.
recover() {
    local from="" to="" old=() now
    { read -r from to; mapfile -t old; } <"$DIR/pending"
    if [ -z "$to" ] || [ ${#old[@]} -eq 0 ]; then
        finish failed "" "" "The update was interrupted."
        return
    fi
    state verifying
    now=$(installed)
    # Exactly one version per package and the new one everywhere: the installation was complete.
    if [ "$now" = "$(sorted "${old[@]/"-$from."/"-$to."}")" ] && healthy; then
        finish ok "$from" "$to" ""
        return
    fi
    if [ "$now" = "$(sorted "${old[@]}")" ] && healthy; then
        finish failed "$from" "$to" "The power went out before the update was installed. Nothing was changed."
        return
    fi
    # If PiDash runs despite the half-installed state, do not disturb the next prayer; wait for
    # at most 2 h.
    wait_until_free 120
    roll_back_and_report "$from" "$to" "The update was interrupted." "${old[@]}"
}

# Do updated packages only take effect after a restart of the device? Which ones is up to dnf
# and /etc/dnf/plugins/needs-restarting.d/pidash.conf (kernel of the Raspberry Pi).
restart_needed() { dnf -q -C needs-restarting -r 2>/dev/null | grep -q 'Reboot is required'; }

# Names of the packages with an update from a source whose updates all count as security
# updates, because it publishes no list of the ones that are: the one for the Raspberry Pi
# (kernel, firmware), so `--security` never takes anything from it. Only the sources named
# here: a mirror of any other one that leaves its list out must not turn every update into one
# that installs itself. Not the source of PiDash either: Snapcast waits for the owner like PiDash
# does. A source that was never loaded is not judged.
UNMARKED=(raspberrypi)
H16='[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'
unmarked() {
    local id enabled from=()
    enabled=$(dnf -q -C repolist --enabled 2>/dev/null | awk '{ print $1 }')
    for id in "${UNMARKED[@]}"; do
        grep -qxF "$id" <<<"$enabled" || continue
        compgen -G "$CACHE/$id-$H16/repodata/*" >/dev/null || continue
        compgen -G "$CACHE/$id-$H16/repodata/*updateinfo*" >/dev/null || from+=(--repoid="$id")
    done
    [ ${#from[@]} -gt 0 ] || return 0
    # A name starts with a letter or a digit; dnf gets the names after `--` as well.
    timeout 900 dnf -q -y -C "${NOT_PIDASH[@]}" repoquery --upgrades "${from[@]}" --qf '%{name}' 2>/dev/null \
        | grep -E '^[A-Za-z0-9][A-Za-z0-9_.+-]*$' | sort -u
}

# <file> <seconds>: does the file hold a time less than that long ago? Not one in the future.
lately() {
    local at now
    at=$(cat "$DIR/$1" 2>/dev/null); now=$(date +%s)
    [[ $at =~ ^[0-9]{1,12}$ ]] && [ "$at" -le "$now" ] && [ $((now - at)) -lt "$2" ]
}
# Since when security updates have been waiting. The first call starts the clock.
waiting_since() {
    local since
    since=$(cat "$DIR/security-since" 2>/dev/null)
    [[ $since =~ ^[0-9]{1,12}$ ]] && [ "$since" -le "$(date +%s)" ] || { since=$(date +%s); echo "$since" >"$DIR/security-since"; }
    echo "$since"
}

# Counts the updates of all other packages and writes system-check.json.
OVERDUE=$((7 * 86400))
check_system() {
    local list rc count restart=no security="" since="" overdue=no more
    # Exit code 100: there are updates. No --refresh: dnf reloads the lists daily by itself.
    list=$(timeout 900 dnf -q -y "${NOT_PIDASH[@]}" check-update)
    rc=$?
    restart_needed && restart=yes
    if [ $rc -ne 0 ] && [ $rc -ne 100 ]; then
        put system-check.json result error count "" restart $restart \
            message "PiDash could not look for updates. Is the internet connection working?"
        return
    fi
    # Lines are "name.arch version source", then possibly a section about replaced packages.
    count=$(awk '/^Obsoleting/ { exit } NF == 3 { n++ } END { print n + 0 }' <<<"$list")
    # How many of them close security holes (AlmaLinux and EPEL say so in their lists; see
    # unmarked for the others), and since when they have been waiting. Empty = unknown.
    if list=$(timeout 900 dnf -q -y -C "${NOT_PIDASH[@]}" check-update --security) || [ $? -eq 100 ]; then
        security=$(awk '/^Obsoleting/ { exit } NF == 3 { n++ } END { print n + 0 }' <<<"$list")
        more=$(unmarked | grep -c .)
        security=$((security + more))
        if [ "$security" -gt 0 ]; then
            since=$(waiting_since)
            [ $(($(date +%s) - since)) -gt $OVERDUE ] && overdue=yes
        else
            rm -f "$DIR/security-since"
        fi
    fi
    if [ "$count" -gt 0 ]; then
        put system-check.json result available count "$count" restart $restart message "" \
            security "$security" since "$since" overdue $overdue
    else
        put system-check.json result current count 0 restart $restart message "" \
            security "$security" since "" overdue no
    fi
}

system_done() { # <result> <text>
    log "system: $1: $2"
    put system-last.json result "$1" message "$2"
}

# auto: only the updates that close security holes, without anybody asking. PiDash is asked
# first: the run waits for up to four hours until it says that nothing is in the way (a PiDash
# that does not run is not in the way), and does nothing when there is none.
#
# Whoever takes over the unprivileged service could say "a prayer is near" for ever. So its
# answer counts only while PiDash gets the updates in: the request of the system's timer (which
# knows neither the time zone of the owner nor what plays) stands back while PiDash got them in
# its own nights, and steps in after three days without that. Its run, and every run once the
# updates are overdue, installs after the four hours also without a yes. A real prayer has
# passed by then.
AUTO_EVERY=3600
AUTO_ALONE=$((3 * 86400))
install_system() { # [auto]
    local only=() names=() security=1 who="" force=0
    if [ "${1:-}" = auto ]; then
        only=(--security)
        AUTO_SKIPPED=1
        if ! systemctl is-enabled -q pidash-update-auto.timer 2>/dev/null; then
            log "system: security updates by themselves are turned off (pidash-update-auto.timer)"
            return
        fi
        if [ "$AUTO_TIMER" -eq 1 ] && ! lately auto-ok $AUTO_ALONE; then
            who=timer force=1
        elif [ "$AUTO_PIDASH" -eq 0 ]; then
            log "system: PiDash got the security updates in less than three days ago, the timer leaves them to it"
            return
        elif lately auto-at $AUTO_EVERY; then
            log "system: asked for security updates less than an hour ago"
            return
        else
            who=pidash
        fi
        AUTO_SKIPPED=0
        timeout 900 dnf -q -y "${NOT_PIDASH[@]}" check-update --security >/dev/null
        case $? in
            100) ;;
            0) security=0 ;;
            *) log "system: the package sources could not be read"; return ;;
        esac
        # Only now: a request that did not reach the sources must not hold up the next one.
        date +%s >"$DIR/auto-at"
        mapfile -t names < <(unmarked)
        if [ $security -eq 0 ] && [ ${#names[@]} -eq 0 ]; then
            log "system: no security updates"
            [ $who = pidash ] && date +%s >"$DIR/auto-ok"
            return
        fi
        [ $(($(date +%s) - $(waiting_since))) -gt $OVERDUE ] && force=1
    fi
    state downloading
    if [ $security -eq 1 ] && ! timeout 3600 dnf -y "${NOT_PIDASH[@]}" upgrade "${only[@]}" --downloadonly >&2; then
        system_done failed "The download or its signature check failed. Nothing was changed."
        return
    fi
    if [ ${#names[@]} -gt 0 ] && ! timeout 3600 dnf -y "${NOT_PIDASH[@]}" upgrade --downloadonly -- "${names[@]}" >&2; then
        system_done failed "The download or its signature check failed. Nothing was changed."
        return
    fi
    if [ "${1:-}" = auto ]; then
        if ! wait_until_free 240 system_before; then
            if [ $force -eq 0 ]; then
                system_done failed "Security updates were not installed tonight: PiDash was busy or did not answer. Nothing was changed."
                return
            fi
            log "system: PiDash did not say for four hours that nothing is in the way, installing without its answer"
        fi
    elif ! free; then
        system_done failed "Not installed: a prayer is near or PiDash did not answer. Nothing was changed. Please try again later."
        return
    fi
    # Stays like this if the power fails.
    system_done interrupted "The system update was interrupted. Please start it again."
    state system_installing
    # No time limit: never abort a package installation.
    if [ $security -eq 1 ] && ! dnf -y -C --setopt=exit_on_lock=1 "${NOT_PIDASH[@]}" upgrade "${only[@]}" >&2; then
        system_done failed "Not all system updates could be installed."
        return
    fi
    if [ ${#names[@]} -gt 0 ] && ! dnf -y -C --setopt=exit_on_lock=1 "${NOT_PIDASH[@]}" upgrade -- "${names[@]}" >&2; then
        system_done failed "Not all system updates could be installed."
        return
    fi
    [ "$who" = pidash ] && date +%s >"$DIR/auto-ok"
    if restart_needed; then
        # The same rule: a new kernel that never starts closes no hole.
        if wait_until_free 180 system_waiting || [ $force -eq 1 ]; then
            system_done ok ""
            RESTART=1
        else
            system_done restart "The system updates are installed. Please restart the device."
        fi
        return
    fi
    state verifying
    healthy || systemctl restart pidash.service
    if healthy; then
        system_done ok ""
    else
        system_done failed "The system updates are installed, but PiDash does not run properly. Please check the device."
    fi
}

# `health`: only check whether PiDash is running, for at most a little over two minutes.
if [ "${1:-}" = health ]; then
    healthy 40
    exit
fi

# The unprivileged service can create requests without end. A check right after another one
# brings nothing new, so the sources are asked at most every two minutes; the pause at the end
# of each run keeps the rest cheap. (The unit has no start limit: it would let the service
# switch the updates off.)
CHECK_EVERY=120
checked_lately() { lately checked $CHECK_EVERY; }
# The web interface waits for an answer newer than its request: the same result, as of now.
same_again() {
    local f
    for f in check.json system-check.json; do
        [ -s "$DIR/$f" ] || continue
        sed -E "s/^\{\"at\":[0-9]+/{\"at\":$(date +%s)/" "$DIR/$f" >"$DIR/$f.tmp" && mv -f "$DIR/$f.tmp" "$DIR/$f"
    done
}

main() {
    local check=0 install=0 system=0 auto=0
    RESTART=0 AUTO_PIDASH=0 AUTO_TIMER=0
    [ -e "$REQ/update-check" ] && check=1
    [ -e "$REQ/update-install" ] && install=1
    [ -e "$REQ/update-system" ] && system=1
    [ -e "$REQ/update-auto" ] && auto=1 AUTO_PIDASH=1
    [ -e "$DIR/auto" ] && auto=1 AUTO_TIMER=1
    mkdir -p "$DIR" && chmod 0755 "$DIR" || exit 1
    # Set the state before deleting, so that the web interface sees no gap.
    [ $((check + install + system + auto)) -gt 0 ] && state checking
    # Delete the requests, otherwise pidash-update.path would start this over and over. -r in
    # case there is a directory (the parent directory belongs to the service). The request of
    # the timer is deleted where it is served: the service must not be able to use it up.
    rm -rf -- "${REQ:?}/update-check" "${REQ:?}/update-install" "${REQ:?}/update-system" "${REQ:?}/update-auto"
    find_source
    prune_keys
    # A request to install that the service keeps renewing: nothing newer a moment ago is the
    # answer, without asking the sources twice each time.
    if [ $install -eq 1 ] && [ ! -e "$DIR/pending" ] && checked_lately && grep -qs '"result":"current"' "$DIR/check.json"; then
        log "checked less than $CHECK_EVERY seconds ago and nothing was newer, not asking again"
        install=0 check=1
    fi
    if [ -e "$DIR/pending" ]; then
        recover
        check=1
        rm -f "$DIR/checked"
        # Security updates wait for the next run; the request of the timer starts it.
        auto=0
    elif [ $install -eq 1 ]; then
        install_update
    elif [ $system -eq 1 ]; then
        install_system
    fi
    # After the others, not instead of them: requests of the service never keep these out.
    if [ $auto -eq 1 ] && [ $RESTART -eq 0 ]; then
        rm -f -- "$DIR/auto"
        AUTO_SKIPPED=0
        install_system auto
        [ $AUTO_SKIPPED -eq 1 ] || system=1
    fi
    if [ $RESTART -eq 1 ]; then
        put system-check.json result current count 0 restart no message ""
        state restarting
        sync "$DIR"
        systemctl reboot
        return 0
    fi
    if [ $check -eq 1 ] && [ $((install + system)) -eq 0 ] && checked_lately; then
        log "checked less than $CHECK_EVERY seconds ago, the result stays"
        same_again
        check=0
    fi
    # Afterwards the files describe what is installed now.
    if [ $((check + install)) -gt 0 ]; then
        check
        date +%s >"$DIR/checked"
    fi
    [ $((check + system)) -gt 0 ] && check_system
    state idle
    sleep 5
    return 0
}

main
exit
