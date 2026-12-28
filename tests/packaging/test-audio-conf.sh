#!/bin/sh
# Regression test for packaging/libexec/pidash-audio-conf.sh.
# Proves that the config is only read as data: injected shell code never runs, unknown keys
# and invalid values are dropped, and untrusted files (wrong owner, writable by others,
# symlink) are ignored.
#
#   sh tests/packaging/test-audio-conf.sh        # exit 0 = all passed
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
LIB="$HERE/../../packaging/libexec/pidash-audio-conf.sh"
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
ME=$(id -u)
FAIL=0

ok()   { printf 'ok   - %s\n' "$1"; }
fail() { printf 'FAIL - %s\n' "$1"; FAIL=1; }
# check "<name>" "<expected>" "<actual>"
check() { if [ "$2" = "$3" ]; then ok "$1"; else fail "$1 (expected '$2', got '$3')"; fi; }

# shellcheck source=../../packaging/libexec/pidash-audio-conf.sh
. "$LIB"

mk() { # mk <file> <content...>: writes the file with mode 0644
    f=$1; shift
    printf '%s\n' "$@" > "$f"
    chmod 0644 "$f"
}

# 1) valid MAC
mk "$T/a.conf" '# comment' '' 'PIDASH_BT_MAC=02:00:00:AB:CD:9A'
pidash_load_audio_conf "$T/a.conf" "$ME" 2>/dev/null
check "valid MAC is read" "02:00:00:AB:CD:9A" "$PIDASH_BT_MAC"

# 2) shell injection never runs (no marker file)
mk "$T/b.conf" "PIDASH_BT_MAC=\$(touch $T/pwned)" "touch $T/pwned2" "PIDASH_BT_MAC=\`touch $T/pwned3\`"
pidash_load_audio_conf "$T/b.conf" "$ME" 2>/dev/null
check "injection: MAC stays empty" "" "$PIDASH_BT_MAC"
if [ -e "$T/pwned" ] || [ -e "$T/pwned2" ] || [ -e "$T/pwned3" ]; then fail "injected code ran"; else ok "injected code does not run"; fi

# 3) invalid MAC formats
for bad in '02:00:00:AB:CD' '02:00:00:AB:CD:9A:11' '0200.00.AB.CD.9A' 'ZZ:00:00:AB:CD:9A' '02:00:00:AB:CD:9A;id' '"02:00:00:AB:CD:9A"' '02:00:00:AB:CD:9A '; do
    mk "$T/c.conf" "PIDASH_BT_MAC=$bad"
    pidash_load_audio_conf "$T/c.conf" "$ME" 2>/dev/null
    check "invalid MAC rejected: $bad" "" "$PIDASH_BT_MAC"
done

# 4) an unknown key (allowlist) affects nothing, not even through the environment
mk "$T/d.conf" 'PATH=/tmp/evil' 'LD_PRELOAD=/tmp/evil.so' 'PIDASH_BT_MAC=11:22:33:44:55:66'
OLDPATH=$PATH
pidash_load_audio_conf "$T/d.conf" "$ME" 2>/dev/null
check "Allowlist: PATH stays unchanged" "$OLDPATH" "$PATH"
check "Allowlist: valid key after unknown keys is read" "11:22:33:44:55:66" "$PIDASH_BT_MAC"

# 5) last valid line wins; empty value -> empty
mk "$T/e.conf" 'PIDASH_BT_MAC=11:22:33:44:55:66' 'PIDASH_BT_MAC=AA:BB:CC:DD:EE:FF'
pidash_load_audio_conf "$T/e.conf" "$ME" 2>/dev/null
check "last valid line wins" "AA:BB:CC:DD:EE:FF" "$PIDASH_BT_MAC"
mk "$T/f.conf" 'PIDASH_BT_MAC='
pidash_load_audio_conf "$T/f.conf" "$ME" 2>/dev/null
check "empty value stays empty" "" "$PIDASH_BT_MAC"

# 5b) audio path: pipewire by default, only the two known values
for l in '' 'PIDASH_OUTPUT=' 'PIDASH_OUTPUT=Direct' 'PIDASH_OUTPUT=direct ' 'PIDASH_OUTPUT="direct"'; do
    mk "$T/o.conf" "$l"
    pidash_load_audio_conf "$T/o.conf" "$ME" 2>/dev/null
    check "audio path stays pipewire: '$l'" "pipewire" "$PIDASH_OUTPUT"
done
mk "$T/o.conf" 'PIDASH_OUTPUT=direct'
pidash_load_audio_conf "$T/o.conf" "$ME" 2>/dev/null
check "audio path direct" "direct" "$PIDASH_OUTPUT"
pidash_load_audio_conf "$T/missing.conf" "$ME" 2>/dev/null
check "no file: pipewire" "pipewire" "$PIDASH_OUTPUT"

# 6) missing file -> returns 1
pidash_load_audio_conf "$T/missing.conf" "$ME" 2>/dev/null
check "missing file: returns 1" "1" "$?"

# 7) writable by group or others -> not trusted
mk "$T/g.conf" 'PIDASH_BT_MAC=11:22:33:44:55:66'
chmod 0664 "$T/g.conf"
pidash_load_audio_conf "$T/g.conf" "$ME" 2>/dev/null
check "group-writable: ignored" "" "$PIDASH_BT_MAC"
chmod 0666 "$T/g.conf"
pidash_load_audio_conf "$T/g.conf" "$ME" 2>/dev/null
check "world-writable: ignored" "" "$PIDASH_BT_MAC"

# 8) wrong owner (root expected, the file belongs to the test user) -> ignored.
#    Cannot be reproduced as root, so skip it there.
if [ "$ME" != "0" ]; then
    mk "$T/h.conf" 'PIDASH_BT_MAC=11:22:33:44:55:66'
    pidash_load_audio_conf "$T/h.conf" 2>/dev/null
    check "wrong owner (not root): ignored" "" "$PIDASH_BT_MAC"
else
    ok "wrong owner: skipped (running as root)"
fi

# 8b) the owner as this process sees it. Inside a user namespace (a user unit with
#     InaccessiblePaths=) only the mapped uids keep their number, every other one shows as the
#     overflow uid. test-unit-sandbox.sh proves the same with a real service.
echo 65534 > "$T/overflow"
printf '         0          0 4294967295\n' > "$T/map-all"
printf '      1000       1000          1\n' > "$T/map-self"
printf '         0     100000      65536\n' > "$T/map-shift"
check "all users mapped: root is 0" "0" "$(pidash_visible_uid 0 "$T/map-all" "$T/overflow")"
check "all users mapped: the user keeps its number" "1000" "$(pidash_visible_uid 1000 "$T/map-all" "$T/overflow")"
check "only the user mapped: root shows as the overflow uid" "65534" "$(pidash_visible_uid 0 "$T/map-self" "$T/overflow")"
check "only the user mapped: the user keeps its number" "1000" "$(pidash_visible_uid 1000 "$T/map-self" "$T/overflow")"
# A rootless container: its root is another uid outside, and still 0 to every process in it.
check "shifted range: root inside is 0" "0" "$(pidash_visible_uid 0 "$T/map-shift" "$T/overflow")"
check "shifted range: a uid inside keeps its number" "5" "$(pidash_visible_uid 5 "$T/map-shift" "$T/overflow")"
check "shifted range: just past its end" "65534" "$(pidash_visible_uid 65536 "$T/map-shift" "$T/overflow")"
check "shifted range: the number outside is no uid here" "65534" "$(pidash_visible_uid 100005 "$T/map-shift" "$T/overflow")"
check "no map to read: the uid as it is" "0" "$(pidash_visible_uid 0 "$T/no-map" "$T/overflow")"
check "no overflow uid to read: the uid as it is" "0" "$(pidash_visible_uid 0 "$T/map-self" "$T/no-overflow")"
echo '65534; id' > "$T/overflow-bad"
check "an overflow uid that is no number: the uid as it is" "0" "$(pidash_visible_uid 0 "$T/map-self" "$T/overflow-bad")"

# 9) symlink -> ignored
mk "$T/real.conf" 'PIDASH_BT_MAC=11:22:33:44:55:66'
ln -s "$T/real.conf" "$T/link.conf"
pidash_load_audio_conf "$T/link.conf" "$ME" 2>/dev/null
check "symlink: ignored" "" "$PIDASH_BT_MAC"

# 10) node prefix: uppercase, colon -> underscore
check "node prefix" "bluez_output.02_00_00_AB_CD_9A" "$(pidash_bt_node_prefix '02:00:00:ab:cd:9a')"

# 11) the speaker chosen in the web interface: only without an address set by hand, and only that
mk "$T/chosen.conf" 'PIDASH_BT_MAC=AA:BB:CC:DD:EE:FF' 'PIDASH_OUTPUT=direct'
mk "$T/hand.conf" 'PIDASH_BT_MAC=11:22:33:44:55:66'
pidash_load_audio_conf "$T/hand.conf" "$ME"; pidash_load_speaker "$T/chosen.conf" "$ME"
check "chosen speaker: the address set by hand wins" "11:22:33:44:55:66" "$PIDASH_BT_MAC"
pidash_load_audio_conf "$T/f.conf" "$ME"; pidash_load_speaker "$T/chosen.conf" "$ME"
check "chosen speaker: counts without one" "AA:BB:CC:DD:EE:FF pipewire" "$PIDASH_BT_MAC $PIDASH_OUTPUT"
pidash_load_audio_conf "$T/f.conf" "$ME"; pidash_load_speaker "$T/nothing" "$ME"
check "chosen speaker: none chosen" "" "$PIDASH_BT_MAC"

# 12) the shipped default config is valid and yields an empty MAC
DEFAULT="$HERE/../../packaging/config/audio.conf"
if [ -f "$DEFAULT" ]; then
    cp "$DEFAULT" "$T/default.conf"; chmod 0644 "$T/default.conf"
    pidash_load_audio_conf "$T/default.conf" "$ME" 2>"$T/default.err"
    check "default config: ships no MAC" "" "$PIDASH_BT_MAC"
    check "default config: no warnings" "" "$(cat "$T/default.err")"
fi

exit $FAIL
