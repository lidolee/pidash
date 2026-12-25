#!/bin/bash
# Test for packaging/libexec/pidash-update.sh with fake dnf/rpm/systemctl/curl.
# Proves that it installs only when no prayer is near and only PiDash packages, rolls back
# when the service is unhealthy, and recovers from a power cut halfway through.
#
#   bash tests/packaging/test-update.sh        # exit 0 = all passed
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
SCRIPT="$HERE/../../packaging/libexec/pidash-update.sh"
T=$(mktemp -d) || exit 1
trap 'rm -rf "${T:?}"' EXIT
FAIL=0
export T PIDASH_UPDATE_REQUESTS=$T/run PIDASH_UPDATE_DIR=$T/state PIDASH_UPDATE_DNF_CACHE=$T/cache
export PIDASH_UPDATE_KEYS=$T/keys
export PATH=$T/bin:$PATH

ok()   { printf 'ok   - %s\n' "$1"; }
fail() { printf 'FAIL - %s\n' "$1"; FAIL=1; }
check() { if [ "$2" = "$3" ]; then ok "$1"; else fail "$1 (expected '$2', got '$3')"; fi; }

# --- Fakes. $T/db = installed packages, $T/repo = version on offer,
#     $T/knob.<name> switches a failure on, $T/calls records the calls. ---
mkdir -p "$T/bin"
cat >"$T/bin/rpm" <<'FAKE'
#!/bin/bash
echo "rpm $*" >>"$T/calls"
# Signing keys: $T/pubkeys has "<version>-<release> <name>" per imported key; a key file has one
# such line.
db=$T/pubkeys; [ "$1" = --dbpath ] && { db=$2/pubkeys; shift 2; }
case "$*" in
--import*) shift; cat "$@" >>"$db"; exit ;;
*-qa*gpg-pubkey*) cut -d' ' -f1 "$db" 2>/dev/null; exit 0 ;;
*PUBKEYS*gpg-pubkey-*) sed 's/^/gpg-pubkey-/' "$db" | grep "^${*: -1} "; exit ;;
*SUMMARY*gpg-pubkey-*) sed 's/^/gpg-pubkey-/' "$db" | grep "^${*: -1} " | cut -d' ' -f2-; exit ;;
-e*gpg-pubkey-*) id=${*: -1}; sed -i "/^${id#gpg-pubkey-} /d" "$db"; exit ;;
esac
case "$*" in
# Digest of the header: 1 for a file signed with a key this device does not trust, and for the
# installed package while it is that very package (knob retired_key).
*-qp*SHA256HEADER*) if [ "$(cat "${*: -1}")" = foreign ]; then printf '%064d' 1; else printf '%064d' 2; fi; exit ;;
*SHA256HEADER*) grep -qx "${*: -1}" "$T/db" || exit 1
    if [ -e "$T/knob.retired_key" ]; then printf '%064d' 1; else printf '%064d' 3; fi; exit ;;
esac
case $1 in
-q)
    name=${*: -1}
    hits=$(grep -E "^$name-[0-9]" "$T/db") || { echo "package $name is not installed"; exit 1; }
    if [[ $* == *'%{NAME}'* ]]; then echo "$hits"; else
        sed -E "s/^$name-//; s/\.(aarch64|noarch)\$//" <<<"$hits"; fi ;;
-K|--checksig) case $(cat "$2") in
    good) echo "$2: digests signatures OK" ;;
    # Complete, but signed with a key this device does not trust.
    foreign) echo "$2: digests SIGNATURES NOT OK"; exit 1 ;;
    *) echo "$2: DIGESTS signatures NOT OK"; exit 1 ;;
    esac ;;
-U) if [ -e "$T/knob.rpm_broken" ] || [ -e "$T/new_package" ]; then exit 1; fi
    for f in "$@"; do [[ $f == *.rpm && ! -f $f ]] && exit 1; done
    shift; : >"$T/db"
    for f in "$@"; do [[ $f == *.rpm ]] && basename "$f" .rpm >>"$T/db"; done
    echo old >"$T/service"; echo $((RANDOM + 1000)) >"$T/start" ;;
esac
FAKE
cat >"$T/bin/dnf" <<'FAKE'
#!/bin/bash
echo "dnf $*" >>"$T/calls"
if [ -e "$T/knob.offline" ] && [[ $* != *' -C '* && $* != *repolist* ]]; then
    # Without skip_if_unavailable=0 dnf leaves the source out, as if it did not exist.
    [[ $* == *repoquery* && $* != *pidash.skip_if_unavailable=0* && ! -e "$T/knob.other_name" ]] && exit 0
fi
[ -e "$T/knob.offline" ] && [[ $* != *' -C '* && $* != *repolist* ]] && { echo "Error: Failed to download metadata for repo 'x'" >&2; exit 1; }
new=$(cat "$T/repo")
# The updates of all other packages.
if [[ $* == *'--exclude=pidash* '* ]]; then
    case "$*" in
    # Those of the updates that close security holes: $T/security of the $T/system ones.
    # Updates from the sources that do not say which ones close security holes: $T/unmarked.
    *repoquery*--upgrades*--repoid=*) cat "$T/unmarked" 2>/dev/null; exit 0 ;;
    *' -C '*upgrade\ --\ kernel-rpi*)
        [ -e "$T/knob.system_broken" ] && exit 1
        echo $(($(cat "$T/system") - 1)) >"$T/system"; : >"$T/unmarked" ;;
    *check-update*--security*)
        [ -e "$T/knob.advisories" ] && exit 1
        printf 'openssl.aarch64  3.5-1.el10  baseos\nglibc.aarch64  2.39-1.el10  baseos\n' | head -n "$(cat "$T/security")"
        [ "$(cat "$T/security")" = 0 ] || exit 100 ;;
    *' -C '*upgrade*--security*)
        [ -e "$T/knob.system_broken" ] && exit 1
        echo $(($(cat "$T/system") - $(cat "$T/security"))) >"$T/system"; echo 0 >"$T/security"
        [ -e "$T/knob.kernel" ] && : >"$T/restart" ;;
    *check-update*)
        printf 'glibc.aarch64  2.39-1.el10  baseos\nopenssl.aarch64  3.5-1.el10  baseos\nkernel-rpi.aarch64  6.12-2.el10  raspberrypi\n' | head -n "$(cat "$T/system")"
        [ "$(cat "$T/system")" = 0 ] || { printf 'Obsoleting Packages\nnew.noarch  1-1  baseos\n    old.noarch  1-1  @baseos\n'; exit 100; } ;;
    *' -C '*upgrade*)
        [ -e "$T/knob.system_broken" ] && exit 1
        echo 0 >"$T/system"; echo 0 >"$T/security"; [ -e "$T/knob.kernel" ] && : >"$T/restart" ;;
    *downloadonly*) [ -e "$T/knob.download" ] && exit 1 ;;
    esac
    exit 0
fi
case "$*" in
*repolist*) if [ -e "$T/knob.other_name" ]; then echo "own PiDash"; else echo "pidash PiDash"; fi
    printf 'repo id   repo name\nbaseos   AlmaLinux 10 - BaseOS\nraspberrypi   AlmaLinux 10 - RaspberryPi\nunread   Never loaded\nthirdparty   Somebody else\n' ;;
*needs-restarting*) [ -e "$T/restart" ] && { echo "Reboot is required to fully utilize these updates."; exit 1; } ;;
*repoquery*--available*) echo; [ -n "$new" ] && printf '%s src\n%s aarch64\n' "$new" "$new" ;;
*repoquery*--upgrades*) [ -n "$new" ] && ! grep -q "^pidash-$new" "$T/db" && echo "$new aarch64" ;;
*reinstall*--downloadonly*)
    [ -e "$T/knob.old_missing" ] && { echo "Error: no package available" >&2; exit 1; }
    dir=$(sed -E 's/.*--downloaddir=([^ ]+).*/\1/' <<<"$*")
    mkdir -p "$dir"
    for a in "$@"; do [[ $a == pidash* ]] && echo good >"$dir/$a.rpm" && echo "$dir/$a.rpm" >>"$T/dnf_own"; done ;;
*upgrade*--downloadonly*)
    [ -e "$T/knob.download" ] && exit 1
    mkdir -p "$T/cache/x/packages"
    while read -r p; do echo good >"$T/cache/x/packages/${p/-0.6.0-1.el10./-$new.}.rpm"; done <"$T/db" ;;
*' -C '*upgrade*)
    [ -e "$T/state/pending" ] || echo "NO PENDING" >>"$T/calls"
    [ -e "$T/knob.transaction" ] && exit 1
    sed -i "s/-0.6.0-1.el10\./-$new./" "$T/db"
    # The new version moves a file from pidash-youtube to a new package.
    [ -e "$T/knob.moved" ] && : >"$T/new_package"
    [ -e "$T/knob.half" ] && { echo "pidash-0.6.0-1.el10.aarch64" >>"$T/db"; exit 1; }
    # Like the real dnf: delete its own downloads after the transaction.
    while read -r f; do rm -f "${f:?}"; done <"$T/dnf_own"
    echo new >"$T/service"
    [ -e "$T/knob.no_restart" ] || echo 200 >"$T/start" ;;
*downgrade*)
    [ -e "$T/knob.downgrade" ] && exit 1
    for f in "$@"; do [[ $f == *.rpm && ! -f $f ]] && exit 1; done
    if [ -e "$T/new_package" ]; then
        # Only `Conflicts:` makes dnf remove the new package, and only with --allowerasing;
        # otherwise the file belongs to two packages, which ends the transaction.
        [ -e "$T/knob.conflicts" ] && [[ $* == *--allowerasing* ]] || exit 1
        rm "$T/new_package"
    fi
    : >"$T/db"
    for f in "$@"; do [[ $f == *.rpm ]] && basename "$f" .rpm >>"$T/db"; done
    sort -o "$T/db" "$T/db"
    echo old >"$T/service"; echo 300 >"$T/start" ;;
esac
exit 0
FAKE
cat >"$T/bin/systemctl" <<'FAKE'
#!/bin/bash
case "$*" in
*MainPID*) if [ -e "$T/knob.crash_loop" ] && [ "$(cat "$T/service")" = new ]; then
        n=$(cat "$T/pid"); echo $((n + 1)) | tee "$T/pid"; else cat "$T/pid"; fi ;;
*ActiveEnter*) cat "$T/start" ;;
*"-P Environment pidash.service") cat "$T/environment" ;;
restart*) echo "systemctl $*" >>"$T/calls"; echo 400 >"$T/start" ;;
is-enabled*pidash-update-auto.timer) [ ! -e "$T/knob.auto_off" ] ;;
reboot) echo "systemctl reboot" >>"$T/calls" ;;
esac
FAKE
cat >"$T/bin/curl" <<'FAKE'
#!/bin/bash
# PiDash answers on one port only.
[[ ${*: -1} == "http://127.0.0.1:$(cat "$T/port")/"* ]] || exit 7
case "$*" in
*/healthz)
    [ -e "$T/knob.new_sick" ] && [ "$(cat "$T/service")" = new ] && exit 22
    [ -e "$T/knob.all_sick" ] && exit 22
    exit 0 ;;
*/api/v1/update)
    [ -e "$T/knob.mute" ] && exit 7
    if [ -s "$T/prayer" ]; then
        echo $(($(cat "$T/prayer") - 1)) >"$T/prayer"
        [ "$(cat "$T/prayer")" = 0 ] && : >"$T/prayer"
        echo '{"supported":true,"blocked":"Too close to a prayer"}'
    else echo '{"supported":true,"blocked":null}'; fi ;;
esac
FAKE
# shellcheck disable=SC2016
printf '#!/bin/bash\necho "sleep $*" >>"$T/calls"\n' >"$T/bin/sleep"
ln -s rpm "$T/bin/rpmkeys"
chmod +x "$T"/bin/*
# The script restarts the device after some system updates. Never on the machine of a developer.
[ "$(command -v systemctl)" = "$T/bin/systemctl" ] || { echo "the fake systemctl is not in use" >&2; exit 1; }

OLD=$'pidash-0.6.0-1.el10.aarch64\npidash-youtube-0.6.0-1.el10.aarch64'
NEW=$'pidash-0.7.0-1.el10.aarch64\npidash-youtube-0.7.0-1.el10.aarch64'

# <settings of the unit> <where PiDash answers>
port() { echo "XDG_RUNTIME_DIR=/run/user/1000 $1 PIDASH_DB=/var/lib/pidash/broker.db" >"$T/environment"; echo "$2" >"$T/port"; }
reset() { # [knob…]: fresh Pi with 0.6.0, the repository offers 0.7.0
    rm -rf "${T:?}/state" "${T:?}/run" "${T:?}/cache" "${T:?}/calls" "${T:?}/restart" "${T:?}/new_package" "${T:?}"/knob.*
    rm -rf "${T:?}/keys" "${T:?}/pubkeys" "${T:?}/unmarked"
    echo 2 >"$T/system"; echo 1 >"$T/security"
    port "" 80
    mkdir -p "$T/state" "$T/run"
    echo "$OLD" >"$T/db"; echo 0.7.0-1.el10 >"$T/repo"
    echo old >"$T/service"; echo 100 >"$T/start"; echo 7 >"$T/pid"; : >"$T/prayer"; : >"$T/calls"; : >"$T/dnf_own"
    local k; for k in "$@"; do : >"$T/knob.$k"; done
}
# As if the last check were long ago; `soon` asks again right away.
go() { rm -f "$T/state/checked"; soon "$1"; }
soon() { : >"$T/run/update-$1"; bash "$SCRIPT" 2>"$T/log"; }
# The request of pidash-update-auto.timer, which does not need the service.
timer() { rm -f "$T/state/checked"; : >"$T/state/auto"; bash "$SCRIPT" 2>"$T/log"; }
# The source for the Raspberry Pi has an update of the kernel. Like the one of PiDash and the one
# of somebody else it does not say which updates close security holes; AlmaLinux does.
pi() {
    local id
    mkdir -p "$T/cache/baseos-0123456789abcdef/repodata" "$T/cache/baseos-debuginfo-0123456789abcdef/repodata"
    for id in raspberrypi pidash thirdparty; do
        mkdir -p "$T/cache/$id-0123456789abcdef/repodata"
        : >"$T/cache/$id-0123456789abcdef/repodata/primary.xml.gz"
    done
    : >"$T/cache/baseos-0123456789abcdef/repodata/primary.xml.gz"; : >"$T/cache/baseos-0123456789abcdef/repodata/updateinfo.xml.gz"
    echo kernel-rpi >"$T/unmarked"; echo 3 >"$T/system"
}
get() { # <file> <field>
    python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$T/state/$1.json" "$2"
}
calls() { grep -Ec -- "$1" "$T/calls"; }
unchanged() { check "$1: packages unchanged" "$OLD" "$(cat "$T/db")"; check "$1: no installation" 0 "$(calls ' -C .*upgrade ')"; }

# 1) Check
reset; go check
check "check: update found" "available 0.6.0-1.el10 0.7.0-1.el10" "$(get check result) $(get check installed) $(get check available)"
unchanged "check"
check "check: request deleted" "" "$(ls "$T/run")"
check "check: ends in state idle" idle "$(get state state)"
reset; echo 0.6.0-1.el10 >"$T/repo"; go check
check "check: up to date" current "$(get check result)"
reset; : >"$T/repo"; go check
check "check: no repository" no_repo "$(get check result)"
reset offline; go check
check "check: offline is an error, not 'no repository'" error "$(get check result)"
reset offline other_name; go check
check "check: offline, source with another name" error "$(get check result)"
reset; go check
check "check: only asks the source of PiDash" 0 "$(grep repoquery "$T/calls" | grep -vc -- '--repo=pidash ')"
check "check: accepts the key of the source without asking" 0 "$(grep repoquery "$T/calls" | grep -vc -- ' -y ')"
check "check: counts the system updates" "available 2 no" "$(get system-check result) $(get system-check count) $(get system-check restart)"
reset; echo 0 >"$T/system"; go check
check "check: system up to date" "current 0" "$(get system-check result) $(get system-check count)"

# 2) Success
reset; go install
check "success: reported" "ok 0.6.0-1.el10 0.7.0-1.el10" "$(get last result) $(get last from) $(get last to)"
check "success: new packages" "$NEW" "$(cat "$T/db")"
check "success: check.json names the new version" "current 0.7.0-1.el10" "$(get check result) $(get check installed)"
check "success: pending gone, state idle" "idle" "$(cd "$T/state" && find . -name "pending*")$(get state state)"
check "success: new RPMs kept for the next rollback" "$NEW" "$(cd "$T/state/rpms" && printf '%s\n' *.rpm | sed 's/\.rpm$//')"
check "success: no second restart" 0 "$(calls '^systemctl restart')"
check "pending existed before the installation" 0 "$(calls 'NO PENDING')"
check "signature check never disabled" 0 "$(calls 'nogpg|gpgcheck|nosignature')"
check "no repository added" 0 "$(calls 'repofrompath|config-manager|enablerepo')"
check "package names come after --, where dnf reads no options" "0 3" \
    "$(grep -E '^dnf .*(upgrade|reinstall) ' "$T/calls" | grep -v -e '--exclude=pidash' | grep -vc -- ' -- pidash') $(calls '^dnf .* -- pidash')"
check "only PiDash packages requested" 0 "$(grep '^dnf' "$T/calls" | grep -v -e repoquery -e repolist -e needs-restarting -e '--exclude=pidash' | tr ' ' '\n' | grep -v '^-' | grep -Evc '^(dnf|upgrade|reinstall|downgrade|pidash.*|.*/rpms/pidash.*)$')"
reset no_restart; go install
check "package did not restart the service: the script does" "ok 1" "$(get last result) $(calls '^systemctl restart pidash.service')"

# 3) Nothing to do / aborted early
reset; echo 0.6.0-1.el10 >"$T/repo"; go install; unchanged "no update"
for k in offline old_missing download mute; do
    reset "$k"; go install
    check "$k: reported" failed "$(get last result)"; unchanged "$k"
done
reset; echo 1 >"$T/prayer"; go install
check "prayer near: reported" failed "$(get last result)"; unchanged "prayer near"
reset transaction; go install
check "dnf fails without changes" "failed $OLD" "$(get last result) $(cat "$T/db")"

# 4) Rollback
for k in new_sick crash_loop half; do
    reset "$k"; go install
    check "$k: rolled back" "rolled_back $OLD" "$(get last result) $(cat "$T/db")"
done
reset new_sick downgrade; go install
check "dnf downgrade fails: rpm rolls back" "rolled_back $OLD" "$(get last result) $(cat "$T/db")"
reset new_sick downgrade rpm_broken; go install
check "rollback fails: reported as such" rollback_failed "$(get last result)"
check "rollback fails: no endless loop" "" "$(cd "$T/state" && find . -name "pending*")"
reset new_sick moved conflicts; go install
check "file moved, package with Conflicts: rolled back" "rolled_back $OLD" "$(get last result) $(cat "$T/db")"
reset new_sick moved; go install
check "file moved without Conflicts: this is why the line is needed" rollback_failed "$(get last result)"
reset all_sick; go install
check "old version unhealthy too" rollback_failed "$(get last result)"
reset; mkdir "$T/state/rpms"; echo truncated >"$T/state/rpms/pidash-0.6.0-1.el10.aarch64.rpm"; go install
check "damaged old RPM is downloaded again" 1 "$(calls 'reinstall.* pidash-0.6.0-1.el10.aarch64')"
reset; mkdir "$T/state/rpms"; echo foreign >"$T/state/rpms/pidash-0.6.0-1.el10.aarch64.rpm"; go install
check "old RPM without a trusted signature is downloaded again" "1 ok" "$(calls 'reinstall.* pidash-0.6.0-1.el10.aarch64') $(get last result)"
reset new_sick old_missing; mkdir "$T/state/rpms"
while read -r p; do echo foreign >"$T/state/rpms/$p.rpm"; done <<<"$OLD"; go install
check "no way back with a trusted signature: nothing is installed" "failed" "$(get last result)"; unchanged "untrusted copy"
# After going back from a release that changed the key, the installed version carries the
# signature of the retired key. Its copy is still the installed package, bit for bit.
reset new_sick old_missing retired_key; mkdir "$T/state/rpms"
while read -r p; do echo foreign >"$T/state/rpms/$p.rpm"; done <<<"$OLD"; go install
check "copy of the installed package, key retired since: good for the way back" "rolled_back $OLD" "$(get last result) $(cat "$T/db")"


# 4b) Copies stay limited: after every outcome only the RPMs of the installed packages
rpms() { (cd "$T/state/rpms" && printf '%s\n' * | sed 's/\.rpm$//'); }
for k in new_sick transaction; do
    reset "$k"; go install; echo 0.8.0-1.el10 >"$T/repo"; go install
    check "$k: no RPMs of the failed versions" "$OLD" "$(rpms)"
done
reset; echo 2 >"$T/prayer"; go install
check "prayer near: rollback stays possible, new RPMs gone" "$OLD" "$(rpms)"
reset new_sick downgrade rpm_broken; go install
check "rollback failed: all RPMs stay" "$(printf '%s\n' "$OLD" "$NEW" | sort)" "$(rpms | grep -v '^new$' | sort)"

# 5) Power cut halfway through
power_cut() { # <db content> [knob…]
    local db=$1; shift
    reset "$@"; mkdir "$T/state/rpms"
    printf '0.6.0-1.el10 0.7.0-1.el10\n%s\n' "$OLD" >"$T/state/pending"
    printf '{"at":1,"state":"installing"}\n' >"$T/state/state.json"
    while read -r p; do echo good >"$T/state/rpms/$p.rpm"; done <<<"$OLD"
    echo "$db" >"$T/db"; echo new >"$T/service"
}
power_cut "$NEW"; bash "$SCRIPT" 2>/dev/null
check "power cut, installation was finished" "ok idle" "$(get last result) $(get state state)"
power_cut "$OLD"; bash "$SCRIPT" 2>/dev/null
check "power cut before the installation" "failed $OLD" "$(get last result) $(cat "$T/db")"
power_cut "$OLD"$'\n'"$NEW"; bash "$SCRIPT" 2>/dev/null
check "power cut halfway (both versions)" "rolled_back $OLD" "$(get last result) $(cat "$T/db")"
power_cut "$NEW" new_sick; bash "$SCRIPT" 2>/dev/null
check "power cut, new version unhealthy" "rolled_back $OLD" "$(get last result) $(cat "$T/db")"
power_cut "$OLD"$'\n'"$NEW"; echo 3 >"$T/prayer"; bash "$SCRIPT" 2>/dev/null
check "power cut, service running, prayer near: wait first" "rolled_back 3" "$(get last result) $(calls '^sleep 60')"
power_cut "$NEW"; : >"$T/state/pending"; bash "$SCRIPT" 2>/dev/null
check "empty pending" "failed" "$(get last result)$(cd "$T/state" && find . -name "pending*")"

# 5b) System updates
reset; go system
check "system: installed, no restart needed" "ok current 0" "$(get system-last result) $(get system-check result) $(calls 'systemctl')"
check "system: PiDash stays out of it" 0 "$(grep -E '^dnf.*(upgrade|check-update)' "$T/calls" | grep -vc -- '--exclude=pidash\*')"
check "system: packages of PiDash unchanged" "$OLD" "$(cat "$T/db")"
reset kernel; go system
check "system: restart after a new kernel" "ok 1 restarting" "$(get system-last result) $(calls 'systemctl reboot') $(get state state)"
reset kernel; echo 1 >"$T/prayer"; go system
check "system: not close to a prayer" "failed 0 2" "$(get system-last result) $(calls ' -C .*upgrade') $(get system-check count)"
reset kernel mute; go system
check "system: not without an answer from PiDash" "failed 0" "$(get system-last result) $(calls ' -C .*upgrade')"
reset download; go system
check "system: download fails" "failed 0" "$(get system-last result) $(calls ' -C .*upgrade')"
reset system_broken; go system
check "system: dnf reports an error" "failed 0 idle" "$(get system-last result) $(calls 'systemctl reboot') $(get state state)"
# The first question comes before the installation, the prayer comes near during it.
reset kernel
cat >"$T/bin/late" <<'FAKE'
#!/bin/bash
# As soon as the restart is pending, a prayer is near for three questions.
[ -e "$T/restart" ] && [ ! -e "$T/late_done" ] && [[ $* == */api/v1/update ]] && { echo 3 >"$T/prayer"; : >"$T/late_done"; }
exit 0
FAKE
chmod +x "$T/bin/late"
# shellcheck disable=SC2016
sed -i '2i "$T/bin/late" "$@"' "$T/bin/curl"
go system
check "system: waits for the end of the prayer, then restarts" "ok 1 3" "$(get system-last result) $(calls 'systemctl reboot') $(calls '^sleep 60')"
sed -i 2d "$T/bin/curl"

# 6) The request directory belongs to the unprivileged service
reset; mkdir -p "$T/victim" "$T/run/update-check/x"; : >"$T/victim/important"
ln -s "$T/victim" "$T/run/update-install"; bash "$SCRIPT" 2>/dev/null
check "directory/symlink as a request: removed, target untouched" "important" "$(ls "$T/run")$(ls "$T/victim")"

# 7) Signing keys that left the key files are no longer trusted
keys() { # the device has had the keys 1 and 2 and now gets the files with 2 and 3
    reset; mkdir -p "$T/keys" "$T/cache/pidash-0a1b/pubring" "$T/cache/baseos-0a1b/pubring"
    printf '%s\n' 'c2a1e572-668fe8ef AlmaLinux OS 10 public key' '11111111-1 PiDash packages 1 public key' \
        '22222222-2 PiDash packages 2 public key' 'eeeeeeee-e Somebody else public key' >"$T/pubkeys"
    echo '22222222-2 PiDash packages 2 public key' >"$T/keys/RPM-GPG-KEY-pidash"
    echo '33333333-3 PiDash packages 3 public key' >"$T/keys/RPM-GPG-KEY-pidash-next"
}
imported() { cut -d' ' -f1 "$T/pubkeys" | cut -c1 | tr -d '\n'; }
keys; go check
check "retired key: removed, all others stay" c2e "$(imported)"
check "retired key: the keys of the source are read again, other sources untouched" "baseos-0a1b" \
    "$(cd "$T/cache" && find . -name pubring | cut -d/ -f2 | tr -d '\n')"
check "retired key: gone before the source is asked" "rpm dnf" \
    "$(grep -E -- '^rpm -e .*gpg-pubkey-11111111-1|^dnf .*repoquery' "$T/calls" | head -n 2 | cut -d' ' -f1 | tr '\n' ' ' | sed 's/ $//')"
mkdir -p "$T/cache/pidash-0a1b/pubring"; go check
check "keys unchanged: the keys of the source stay" 1 "$(find "$T/cache/pidash-0a1b" -name pubring | wc -l)"
echo '55555555-5 Other name public key' | tee -a "$T/pubkeys" >"$T/keys/RPM-GPG-KEY-pidash-next"; go check
check "a key in the files stays whatever its name" c2e5 "$(imported)"
mkdir -p "$T/cache/pidash-0a1b/pubring"
echo '44444444-4 PiDash packages 4 public key' >"$T/keys/RPM-GPG-KEY-pidash-next"; go check
check "a key that was in the files once: removed whatever its name" c2e "$(imported)"
check "key files changed: the keys of the source are read again" 0 "$(find "$T/cache/pidash-0a1b" -name pubring | wc -l)"
keys; go install
check "retired key: gone before an installation" "c2e ok" "$(imported) $(get last result)"
keys; rm "$T/keys/RPM-GPG-KEY-pidash-next"; go check
check "a key file is missing: no key removed" c12e "$(imported)"
keys; : >"$T/keys/RPM-GPG-KEY-pidash-next"; go check
check "a key file is empty: no key removed" c12e "$(imported)"
keys; rm -r "$T/keys"; go check
check "no key files (own package source): no key removed" "c12e available" "$(imported) $(get check result)"

# 8) An older list of versions than the one seen before is not used
list() { # <revision>: what the source delivers at the next refresh
    mkdir -p "$T/cache/pidash-0a1b/repodata"
    printf '<repomd>\n  <revision>%s</revision>\n</repomd>\n' "$1" >"$T/cache/pidash-0a1b/repodata/repomd.xml"
}
NOW=$(date +%s)
reset; list $((NOW - 100)); go check
check "list of versions: the first one counts" "available $((NOW - 100)) no" "$(get check result) $(cat "$T/state/revision") $(get check list_old)"
list $((NOW - 50)); go check; list $((NOW - 50)); go check
check "list of versions: a newer or the same one is taken" "available $((NOW - 50))" "$(get check result) $(cat "$T/state/revision")"
list $((NOW - 100)); go check
check "list of versions: an older one is an error" "error $((NOW - 50))" "$(get check result) $(cat "$T/state/revision")"
list $((NOW - 100)); go install
check "list of versions: nothing is installed from an older one" "failed" "$(get last result)"; unchanged "older list"
list $((NOW - 50)); go install
check "list of versions: the current one installs" "ok" "$(get last result)"
reset; list $((NOW - 200 * 86400)); go check
check "list of versions: older than half a year is said" "available yes" "$(get check result) $(get check list_old)"
reset other_name; echo 5 >"$T/state/revision"; list 1; go check
check "list of versions: a source with another name is not judged" available "$(get check result)"

# 5c) Security updates of the system by themselves (pidash-update-auto.timer)
reset; go auto
check "auto: security updates installed, the others wait for the owner" "ok available 1 0" \
    "$(get system-last result) $(get system-check result) $(get system-check count) $(get system-check security)"
check "auto: only security updates, never PiDash" "0 0" \
    "$(grep -E '^dnf.* upgrade' "$T/calls" | grep -vc -- ' --security') $(grep -E '^dnf.* upgrade' "$T/calls" | grep -vc -- '--exclude=pidash\*')"
check "auto: request deleted, state idle, no restart" "idle 0" "$(ls "$T/run")$(get state state) $(calls 'systemctl reboot')"
check "auto: packages of PiDash unchanged" "$OLD" "$(cat "$T/db")"
reset; echo 0 >"$T/security"; go auto
check "auto: nothing to do leaves no trace" "0 none" "$(calls ' upgrade') $([ -e "$T/state/system-last.json" ] || echo none)"
reset kernel; go auto
check "auto: restart after a new kernel" "ok 1 restarting" "$(get system-last result) $(calls 'systemctl reboot') $(get state state)"
reset; echo 3 >"$T/prayer"; go auto
check "auto: waits until nothing is in the way, then installs" "ok 3" "$(get system-last result) $(calls '^sleep 60')"
reset mute; go auto
check "auto: PiDash runs but never answers: not tonight" "failed 0 240" "$(get system-last result) $(calls ' -C .*upgrade') $(calls '^sleep 60')"
reset download; go auto
check "auto: download fails" "failed 0" "$(get system-last result) $(calls ' -C .*upgrade')"
reset advisories; go auto
check "auto: the sources cannot be read: nothing happens" "0" "$(calls ' upgrade')"
reset; go auto; : >"$T/calls"; echo 1 >"$T/security"; soon auto
check "auto: asked again within the hour: left alone" 0 "$(calls '^dnf .*(check-update|upgrade)')"
reset auto_off; go auto
check "auto: turned off by the owner: nothing happens" "0 idle" "$(calls '^dnf .*(check-update|upgrade)') $(get state state)"
reset all_sick; go auto
check "auto: PiDash does not run: installed without waiting for it" "1 0" "$(calls ' -C .*upgrade') $(calls '^sleep 60')"
# Kernel and firmware of the Raspberry Pi, Snapcast: their sources name no security updates.
reset; pi; go auto
check "auto: updates from a source without that list are installed too" "ok 1 1" \
    "$(get system-last result) $(calls ' -C .*upgrade --security') $(calls ' -C .*upgrade -- kernel-rpi')"
check "auto: only that source is asked for everything, not PiDash's (Snapcast) or somebody else's" "yes 0" \
    "$([ "$(calls 'repoquery .*--repoid=raspberrypi')" -ge 1 ] && echo yes) $(calls 'repoquery .*--repoid=(baseos|unread|pidash|thirdparty)')"
check "auto: the other updates still wait for the owner" "available 1 0" "$(get system-check result) $(get system-check count) $(get system-check security)"
check "auto: never PiDash" 0 "$(grep -E '^dnf.* (upgrade|repoquery .*--repoid)' "$T/calls" | grep -vc -- '--exclude=pidash\*')"
reset; pi; echo 0 >"$T/security"; echo 2 >"$T/system"; go auto
check "auto: a new kernel alone is reason enough" "ok 0 1" \
    "$(get system-last result) $(calls ' -C .*upgrade --security') $(calls ' -C .*upgrade -- kernel-rpi')"
# A mirror that leaves the list out must not turn every update into one that installs itself.
reset; pi; rm "$T/cache/baseos-0123456789abcdef/repodata/updateinfo.xml.gz"; go auto
check "auto: AlmaLinux without its list of security updates: not asked for everything" 0 "$(calls 'repoquery .*--repoid=baseos')"
reset; pi; printf -- '--nogpgcheck\n-y\nkernel-rpi\n' >"$T/unmarked"; go auto
check "auto: a package name that looks like an option is left out" "1 0" "$(calls ' -C .*upgrade -- kernel-rpi$') $(calls 'nogpgcheck')"
reset; pi; go check
check "check: those updates count as security updates" "3 2" "$(get system-check count) $(get system-check security)"
# The timer of the system: for a device on which PiDash does not ask.
reset; timer
check "timer: installs when nobody has asked yet" "ok none" "$(get system-last result) $([ -e "$T/state/auto" ] || echo none)"
reset; go auto; : >"$T/calls"; timer
check "timer: PiDash got them a moment ago: left to it" "0 none" "$(calls '^dnf .*(check-update --security|upgrade)') $([ -e "$T/state/auto" ] || echo none)"
reset; echo $(($(date +%s) - 86400)) >"$T/state/auto-ok"; timer
check "timer: PiDash got them last night: left to it" "0 none" "$(calls '^dnf .*(check-update --security|upgrade)') $([ -e "$T/state/auto" ] || echo none)"
reset; echo $(($(date +%s) - 4 * 86400)) >"$T/state/auto-ok"; timer
check "timer: PiDash has not got them for three days: installs" ok "$(get system-last result)"
reset; timer; echo 1 >"$T/security"; echo 2 >"$T/system"; : >"$T/calls"; timer
check "timer: alone, it installs every night" 1 "$(calls ' -C .*upgrade')"
# A PiDash that somebody took over says "a prayer is near" for ever, or nothing at all. It is
# asked first all the same: a real prayer passes within the four hours.
reset; echo $(($(date +%s) - 86400)) >"$T/state/auto-at"; echo 999 >"$T/prayer"; : >"$T/run/update-auto"; timer
check "timer: PiDash asks every night and never lets them in: installed after four hours" "ok 1 240" \
    "$(get system-last result) $(calls ' -C .*upgrade') $(calls '^sleep 60')"
reset mute; timer
check "timer: PiDash runs but never answers: installed after four hours" "ok 1 240" "$(get system-last result) $(calls ' -C .*upgrade') $(calls '^sleep 60')"
reset; echo 3 >"$T/prayer"; timer
check "timer: a prayer is near: waits for it to pass" "ok 3" "$(get system-last result) $(calls '^sleep 60')"
reset kernel mute; timer
check "timer: the restart for a new kernel does not wait for an answer for ever either" "ok 1 420" \
    "$(get system-last result) $(calls 'systemctl reboot') $(calls '^sleep 60')"
reset; echo 999 >"$T/prayer"; echo $(($(date +%s) - 2 * 86400)) >"$T/state/security-since"; go auto
check "auto: PiDash says no all night, the updates are two days old: not tonight" "failed 0" "$(get system-last result) $(calls ' -C .*upgrade')"
check "auto: a night without them does not count as got" none "$([ -e "$T/state/auto-ok" ] || echo none)"
reset; echo 999 >"$T/prayer"; echo $(($(date +%s) - 8 * 86400)) >"$T/state/security-since"; go auto
check "auto: PiDash says no all night, the updates are overdue: installed after four hours" "ok 1 240" \
    "$(get system-last result) $(calls ' -C .*upgrade') $(calls '^sleep 60')"
reset; echo 999 >"$T/prayer"; go auto
check "auto: the first night starts the clock for overdue" yes "$([ "$(cat "$T/state/security-since")" -ge "$NOW" ] && echo yes)"
# Requests of the service must not use up the one of the timer.
reset; echo 0.6.0-1.el10 >"$T/repo"; : >"$T/run/update-install"; timer
check "timer: a request to install PiDash at the same time: both are served" "ok none 1" \
    "$(get system-last result) $([ -e "$T/state/auto" ] || echo none) $(calls ' -C .*upgrade --security')"
reset; : >"$T/run/update-install"; timer
check "timer: PiDash is updated first, then the security updates" "ok ok none" "$(get last result) $(get system-last result) $([ -e "$T/state/auto" ] || echo none)"
power_cut "$OLD"$'\n'"$NEW"; : >"$T/state/auto"; bash "$SCRIPT" 2>/dev/null
check "timer: a run that has to recover first leaves the request for the next one" "rolled_back yes" "$(get last result) $([ -e "$T/state/auto" ] && echo yes)"
# The hour between two requests counts from one that reached the sources.
reset offline; go auto
check "auto: the sources cannot be reached: nothing happens" "0 none" "$(calls ' upgrade') $([ -e "$T/state/auto-at" ] || echo none)"
rm "$T/knob.offline"; soon auto
check "auto: asked again right after that: installs" ok "$(get system-last result)"
reset; echo $(($(date +%s) - 86400)) >"$T/state/auto-at"; go auto
check "auto: PiDash asks every night" ok "$(get system-last result)"
# How long security updates have been waiting
reset; go check
check "check: security updates counted, not overdue on the first day" "1 no" "$(get system-check security) $(get system-check overdue)"
since=$(($(date +%s) - 8 * 86400)); echo $since >"$T/state/security-since"; go check
check "check: security updates waiting for more than a week are overdue" "yes $since" \
    "$(get system-check overdue) $(get system-check since)"
go system; go check
check "check: installed, no longer overdue" "0 no none" "$(get system-check security) $(get system-check overdue) $([ -e "$T/state/security-since" ] || echo none)"
reset advisories; go check
check "check: without the list of security updates the count is unknown, not zero" "available  no" "$(get system-check result) $(get system-check security) $(get system-check overdue)"
SYS="$HERE/../../packaging/systemd"
check "auto: the timer asks every night" "1 1" "$(grep -c '^OnCalendar=' "$SYS/system/pidash-update-auto.timer") $(grep -c '^Persistent=true' "$SYS/system/pidash-update-auto.timer")"
check "timer: its request needs no running service: a file of root, in a directory of root" "/usr/bin/touch /var/lib/pidash-update/auto 0 pidash-update" \
    "$(sed -n 's/^ExecStart=//p' "$SYS/system/pidash-update-auto.service") $(grep -c '^User=' "$SYS/system/pidash-update-auto.service") $(sed -n 's/^StateDirectory=//p' "$SYS/system/pidash-update-auto.service")"
check "auto: the updater waits for both requests" 2 "$(grep -c -e '^PathExists=/run/pidash/update-auto$' -e '^PathExists=/var/lib/pidash-update/auto$' "$SYS/system/pidash-update.path")"
check "auto: off on a system installed by hand, on in the image" "1 1" \
    "$(grep -c '^disable pidash-update-auto.timer$' "$SYS/system-preset/80-pidash.preset") $(grep -c '^systemctl enable .*pidash-update-auto.timer' "$HERE/../../packaging/image/setup.sh")"

# PiDash on another port (docs/configuration.md): still asked before anything is installed
# shellcheck source=../../packaging/libexec/pidash-port.sh
. "$HERE/../../packaging/libexec/pidash-port.sh"
for setting in PORT=8080:8080 PORT=65535:65535 :80 PORT=:80 PORT=x:80 PORT=65536:80 PORT=999999999999999999999:80 REPORT=9:80; do
    port "${setting%:*}" 80
    check "port: '${setting%:*}' in the unit" "${setting##*:}" "$(pidash_port)"
done
reset; port PORT=8080 8080; go install
check "port: PiDash is updated" ok "$(get last result)"
reset; port PORT=8080 8080; echo 3 >"$T/prayer"; go auto
check "port: a prayer is near: security updates wait for it" "ok 3" "$(get system-last result) $(calls '^sleep 60')"
check "port: a healthy service is not restarted" 0 "$(calls '^systemctl restart')"

# 9) The unprivileged service can ask as often as it likes: it costs little and breaks nothing
reset; go check; : >"$T/calls"; echo 0.8.0-1.el10 >"$T/repo"
sed -i 's/"at":[0-9]*/"at":1/' "$T/state/check.json" "$T/state/system-check.json"
soon check
check "asked again at once: the package sources are left alone" 0 "$(calls '^dnf .*(repoquery|check-update)')"
check "asked again at once: the last result stays, as an answer of now" "0.7.0-1.el10 yes yes idle" \
    "$(get check available) $([ "$(get check at)" -gt 1 ] && echo yes) $([ "$(get system-check at)" -gt 1 ] && echo yes) $(get state state)"
check "every run ends with a pause" 1 "$(calls '^sleep 5$')"
soon install
check "asked again at once: an installation still checks" "ok 0.8.0-1.el10" "$(get last result) $(get last to)"
# A request to install that stands (the service can renew it without end) costs nothing more.
: >"$T/calls"; sed -i 's/"at":[0-9]*/"at":1/' "$T/state/check.json"; soon install
check "asked to install again at once, nothing newer: the package sources are left alone" "0 current yes" \
    "$(calls '^dnf .*(repoquery|check-update|upgrade)') $(get check result) $([ "$(get check at)" -gt 1 ] && echo yes)"
echo 0.9.0-1.el10 >"$T/repo"; : >"$T/calls"; go install
check "two minutes later: an installation asks the sources again" "yes 0.9.0-1.el10" "$([ "$(calls ' --refresh repoquery')" -ge 1 ] && echo yes) $(get last to)"
reset; go check; echo $(($(date +%s) - 121)) >"$T/state/checked"; : >"$T/calls"; soon check
check "two minutes later: checked again" 2 "$(calls '^dnf .*repoquery')"
reset; go check; echo $(($(date +%s) + 9999)) >"$T/state/checked"; : >"$T/calls"; soon check
check "a time in the future does not stop the checks" 2 "$(calls '^dnf .*repoquery')"
UNIT="$HERE/../../packaging/systemd/system/pidash-update.service"
check "the unit has no start limit that requests could use up" "StartLimitIntervalSec=0" "$(grep -E '^StartLimit' "$UNIT" | tr '\n' ' ' | sed 's/ $//')"

exit $FAIL
