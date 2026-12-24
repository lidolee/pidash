#!/bin/bash
# Test for packaging/libexec/pidash-boot-access.sh: which keys reach the file of root, and when
# is the account removed? The boot partition and the home of root are folders here, `setpriv`
# and `pidash` are fakes that log their call; ssh-keygen is the real one.
#
#   bash tests/packaging/test-boot-access.sh        # exit 0 = all passed
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
T=$(mktemp -d)
trap 'chmod -R u+w "${T:?}"; rm -rf "${T:?}"' EXIT
FAIL=0
ok() { printf 'ok   - %s\n' "$1"; }
bad() { printf 'FAIL - %s\n' "$1"; FAIL=1; }
check() { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (expected '$2', got '$3')"; fi; }
# says <name> <text>: the note on the partition contains the text.
says() { case $(cat "$T/boot/pidash-access.txt" 2>/dev/null) in *"$2"*) ok "$1" ;; *) bad "$1 (note: $(cat "$T/boot/pidash-access.txt" 2>&1))" ;; esac; }

# The files of the test belong to the one who runs it, where the device expects root.
paths=(-e "s#^BOOT=.*#BOOT=$T/boot#" -e "s#^SSH_DIR=.*#SSH_DIR=$T/root/.ssh#" -e "s#^PIDASH=.*#PIDASH=pidash#")
sed "${paths[@]}" -e "s#2>/dev/null)\" = 0 \\]#2>/dev/null)\" = $(id -u) ]#" \
    "$HERE/../../packaging/libexec/pidash-boot-access.sh" > "$T/run.sh"
grep -q "= $(id -u) \]" "$T/run.sh" || bad "the owner check was not found in the script"
mkdir "$T/bin" "$T/keys"
# setpriv: logs how it was called and runs the command, as the device would as the user pidash.
# shellcheck disable=SC2016  # the arguments belong to the generated scripts
printf '#!/bin/sh\necho "setpriv $*" >> "%s/log"\nwhile [ "${1#--}" != "$1" ]; do shift; done\nexec "$@"\n' "$T" > "$T/bin/setpriv"
# pidash: logs its call and what lies on the partition meanwhile. reset-fails, reset-hangs and
# reset-shouts make it fail, never end, or say far too much.
cat > "$T/bin/pidash" <<FAKE
#!/bin/bash
echo "pidash \$*" >> "$T/log"
ls "$T/boot" > "$T/during"
[ ! -e "$T/reset-hangs" ] || exec sleep 25
if [ -e "$T/reset-shouts" ]; then
    head -c 5000 /dev/zero | tr '\\0' 'x'; printf '\\033[2J\\r\\001 and the end\\n'
    head -c 200000 /dev/zero | tr '\\0' 'y'; echo "$T/still-alive" > "$T/still-alive"; exit 1
fi
[ ! -e "$T/reset-fails" ] || { echo "cannot open the database" >&2; exit 1; }
echo "The account was removed"
FAKE
chmod +x "$T/bin/"*

for kind in ed25519 ecdsa; do ssh-keygen -q -t $kind -N '' -C "me@laptop" -f "$T/keys/$kind"; done
ED=$(cut -d' ' -f1,2 "$T/keys/ed25519.pub"); EC=$(cut -d' ' -f1,2 "$T/keys/ecdsa.pub")
A=$T/root/.ssh/authorized_keys

# An empty partition and a home of root without keys.
world() {
    chmod -R u+w "${T:?}/boot" "${T:?}/root" 2>/dev/null
    rm -rf "${T:?}/boot" "${T:?}/root" "${T:?}/log" "${T:?}"/reset-* "${T:?}/pwned" "${T:?}/during" "${T:?}/still-alive"
    mkdir -p "$T/boot" "$T/root"
}
run() { ( cd "$T" && PATH="$T/bin:$PATH" timeout 30 bash "${1:-$T/run.sh}" ) >"$T/out" 2>&1; echo $? > "$T/rc"; }
installed() { [ -e "$A" ] && echo yes || echo no; }

world; run
check "nothing on the partition: nothing happens" "0  " "$(cat "$T/rc") $(ls "$T/boot") $(ls -A "$T/root")"

world
cat "$T/keys/ed25519.pub" > "$T/boot/authorized_keys"
run
check "a key: installed without its comment" "$ED pidash-boot-access" "$(cat "$A")"
check "a key: modes of the file and its folder" "600 700" "$(stat -c %a "$A") $(stat -c %a "$T/root/.ssh")"
check "a key: the file on the partition is used once" "pidash-access.txt" "$(ls "$T/boot")"
says "a key: the note says so" "1 new key(s) for root, 0 line(s) left out"

# What must never get through: options in front of a key, a command, anything after the key.
world; mkdir -p "$T/root/.ssh"; echo "ssh-rsa AAAAold old@key" > "$A"
{
    printf '\xef\xbb\xbf# my keys\r\n'
    # shellcheck disable=SC2016  # the command substitutions are the hostile content
    printf '%s $(touch %s/pwned) `touch %s/pwned`; touch %s/pwned\r\n' "$ED" "$T" "$T" "$T"
    printf 'command="touch %s/pwned" %s\n' "$T" "$EC"
    printf 'no-pty,%s\n' "$EC"
    printf ' %s\n' "$EC"
    printf 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIbroken+key+that+is+long+enough+to+pass++ x\n'
    printf 'ssh-dss AAAAB3NzaC1kc3MAAACBAJ3hB5SAF6mBXPlZlRoJEZi0KSIN+NU2iGiaXZXi9CDrgVxp x\n'
    # shellcheck disable=SC2016
    printf '$(touch %s/pwned)\n\n' "$T"
    printf '%s second@key' "$EC"
} > "$T/boot/authorized_keys.txt"
run
check "strict: old keys stay, new ones are type and key only" \
    "ssh-rsa AAAAold old@key|$ED pidash-boot-access|$EC pidash-boot-access|" "$(tr '\n' '|' < "$A")"
if [ -e "$T/pwned" ]; then bad "something from the file was executed"; else ok "strict: nothing from the file is executed"; fi
says "strict: the note counts what was left out" "2 new key(s) for root, 6 line(s) left out"
cat "$T/keys/ed25519.pub" "$T/keys/ecdsa.pub" > "$T/boot/authorized_keys"
run
check "the same keys again: none twice" 3 "$(wc -l < "$A")"

world
echo "hello" > "$T/boot/authorized_keys"
run
check "no key in the file: nothing is installed, the file stays" "no authorized_keys" "$(installed) $(find "$T/boot" -name 'auth*' -printf '%f')"
says "no key in the file: the note says so" "no public key found"

world
head -c 70000 /dev/zero | tr '\0' 'a' > "$T/boot/authorized_keys"
run
says "a huge file is not read" "too large"

world
ln -s "$T/keys/ed25519.pub" "$T/boot/authorized_keys"; mkdir "$T/boot/reset-login"
run
check "a link or a folder under these names is ignored" "no " "$(installed) $(cat "$T/log" 2>/dev/null)"

world; mkdir "$T/root/.ssh"; echo keep > "$T/root/elsewhere"; ln -s "$T/root/elsewhere" "$A"
cat "$T/keys/ed25519.pub" > "$T/boot/authorized_keys"
run
check "a link in the place of the list is replaced, not written through" \
    "keep|$ED pidash-boot-access" "$(cat "$T/root/elsewhere")|$(cat "$A")"

# With the owner check as on the device: these files do not belong to root.
if [ "$(id -u)" != 0 ]; then
    world
    cat "$T/keys/ed25519.pub" > "$T/boot/authorized_keys"; : > "$T/boot/reset-login"
    sed "${paths[@]}" "$HERE/../../packaging/libexec/pidash-boot-access.sh" > "$T/strict.sh"
    run "$T/strict.sh"
    check "files that do not belong to root are ignored" "no  2" "$(installed) $(cat "$T/log" 2>/dev/null) $(find "$T/boot" -type f | wc -l)"
fi

# --- reset-login ---
world; echo "anything" > "$T/boot/reset-login.txt"
run
check "reset: the reset of PiDash as its user, with nothing from the file" \
    "setpriv --reuid=pidash --regid=pidash --init-groups pidash login-reset|pidash login-reset|" "$(tr '\n' '|' < "$T/log")"
check "reset: the marker is gone" "pidash-access.txt" "$(ls "$T/boot")"
check "reset: meanwhile the marker says that it runs" "reset-login.running" "$(cat "$T/during")"
says "reset: the note says so" "the account was removed"

world; : > "$T/boot/reset-login"; : > "$T/boot/reset-login.txt"
run
check "both markers: one reset, both gone" "2 pidash-access.txt" "$(wc -l < "$T/log") $(ls "$T/boot")"

world; : > "$T/boot/reset-login"; : > "$T/reset-fails"
run
says "reset fails: the note says so, in the words of PiDash" "removing the account ended with an error (exit 1): cannot open the database"
[ ! -e "$T/boot/reset-login" ] || bad "reset fails: the marker stays"

# A reset that never ends is ended. What it left half done is said at the next start, and it does
# not run again by itself: that would remove the new account of the owner.
world; : > "$T/boot/reset-login"; : > "$T/reset-hangs"
sed 's/timeout -k 5 60 /timeout -k 1 2 /' "$T/run.sh" > "$T/short.sh"
grep -q 'timeout -k 1 2 ' "$T/short.sh" || bad "the time limit was not found in the script"
run "$T/short.sh"
check "reset hangs: ended after its time, the script ends well" "0 2" "$(cat "$T/rc") $(wc -l < "$T/log")"
says "reset hangs: the note says so" "removing the account ended with an error (exit 124)"
check "reset hangs: the marker stays as running" "pidash-access.txt reset-login.running" "$(find "$T/boot" -type f -printf "%f\n" | sort | tr "\n" " " | sed "s/ $//")"
rm "$T/reset-hangs" "$T/boot/pidash-access.txt"
run
check "a reset that did not finish: not run again at the next start" 2 "$(wc -l < "$T/log")"
says "a reset that did not finish: the note says so" "reset-login.running: the reset did not finish"
check "a reset that did not finish: said once" "pidash-access.txt" "$(ls "$T/boot")"
world; : > "$T/boot/reset-login.running"; : > "$T/boot/reset-login"
run
check "a new marker next to a leftover: one reset" "2 pidash-access.txt" "$(wc -l < "$T/log") $(ls "$T/boot")"
says "a new marker next to a leftover: both are said" "the reset did not finish"
says "a new marker next to a leftover: the account is removed" "the account was removed"

# What PiDash says reaches a file on the partition: a part of it, and letters only.
world; : > "$T/boot/reset-login"; : > "$T/reset-shouts"
run
N=$T/boot/pidash-access.txt
check "reset says too much: the note stays small and has no control characters" "yes 0 0" \
    "$(if [ "$(wc -c < "$N")" -lt 2400 ]; then echo yes; else wc -c < "$N"; fi) $(LC_ALL=C tr -d '[:print:]\n' < "$N" | wc -c) $(grep -c 'and the end' "$N")"
check "reset says too much: it is not cut off for that" yes "$([ -e "$T/still-alive" ] && echo yes)"

# A marker that cannot be deleted would remove the account at every boot.
if [ "$(id -u)" != 0 ]; then
    world; : > "$T/boot/reset-login"; chmod a-w "$T/boot"
    run
    check "a marker that cannot be deleted: no reset" "" "$(cat "$T/log" 2>/dev/null)"
fi
check "the script always ends well" 0 "$(cat "$T/rc")"

# --- the unit ---
P=$HERE/../../packaging
U=$P/systemd/system/pidash-boot-access.service
for line in 'ConditionPathIsMountPoint=/boot' 'Before=pidash.service sshd.service' 'NoNewPrivileges=yes' \
    'ProtectSystem=strict' 'ReadWritePaths=/boot /root -/var/lib/pidash' 'PrivateNetwork=yes' 'CapabilityBoundingSet=CAP_SETUID CAP_SETGID CAP_DAC_OVERRIDE CAP_KILL' \
    'ExecStart=/usr/libexec/pidash/pidash-boot-access.sh'; do
    if grep -qxF "$line" "$U"; then ok "unit: $line"; else bad "unit lacks: $line"; fi
done
if grep -q '^enable pidash-boot-access' "$P/systemd/system-preset/80-pidash.preset"; then
    bad "the preset enables the unit on every installation"
else
    ok "a package installation does not enable the unit"
fi
if grep -Eq '^systemctl enable .*\bpidash-boot-access\b' "$P/image/setup.sh"; then
    ok "the image enables the unit"
else
    bad "the image does not enable the unit"
fi

[ "$FAIL" = 0 ] && echo "all passed"
exit "$FAIL"
