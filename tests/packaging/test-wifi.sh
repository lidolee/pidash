#!/bin/bash
# Test for packaging/libexec/pidash-wifi.sh: which profile comes out of wifi.txt, what is left on
# the partition, and what the owner is told. All places are folders here; nmcli and iw are fakes
# that log their call, so the network of this computer is not touched.
#
#   bash tests/packaging/test-wifi.sh        # exit 0 = all passed
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
P=$HERE/../../packaging
T=$(mktemp -d)
trap 'chmod -R u+w "${T:?}"; rm -rf "${T:?}"' EXIT
FAIL=0
ok() { printf 'ok   - %s\n' "$1"; }
bad() { printf 'FAIL - %s\n' "$1"; FAIL=1; }
check() { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (expected '$2', got '$3')"; fi; }

F=$T/boot/wifi.txt
PROFILE=$T/nm/pidash-wifi.nmconnection
sed -e "s#^BOOT=.*#BOOT=$T/boot#" -e "s#^TEMPLATE=.*#TEMPLATE=$P/image/wifi.txt#" \
    -e "s#^PROFILES=.*#PROFILES=$T/nm#" -e "s#^REGDOMAIN=.*#REGDOMAIN=$T/regdomain#" \
    -e "s#^STATE=.*#STATE=$T/state/state#" -e "s#^DEVICE_WAIT=.*#DEVICE_WAIT=1#" \
    "$P/libexec/pidash-wifi.sh" >"$T/run.sh"
check "the places of the script were replaced" 6 "$(grep -cE "^(BOOT|PROFILES|REGDOMAIN|STATE)=$T|^TEMPLATE=$HERE|^DEVICE_WAIT=1" "$T/run.sh")"

mkdir "$T/bin"
# nmcli: the answer to `connection up` is in $T/up (missing: connected) and counts
# for profiles with the text in $T/up-for, the devices in $T/devices.
cat >"$T/bin/nmcli" <<FAKE
#!/bin/bash
echo "nmcli \$*" >>"$T/log"
case "\$*" in
    *'DEVICE,TYPE,STATE'*) cat "$T/devices" ;;
    *"connection up id pidash-wifi-previous") ;;
    *'connection up'*) cp "$T/state/state" "$T/meanwhile"; [ ! -e "$T/up" ] || ! grep -qf "$T/up-for" "$PROFILE" || { cat "$T/up" >&2; exit 4; } ;;
esac
FAKE
cat >"$T/bin/iw" <<FAKE
#!/bin/bash
echo "iw \$*" >>"$T/log"
[ "\$3" != scan ] || cat "$T/scan"
FAKE
# sync: notes what is safe on the drive, and whether the password is still in wifi.txt then.
cat >"$T/bin/sync" <<FAKE
#!/bin/bash
echo "\${*#$T/} \$(grep -c '^Password: .*[^[:space:]]' "$T/boot/wifi.txt")" | sed 's/nmconnection.*/x/; s/\.pidash-wifi\.[^ ]*/new/' >>"$T/synced"
FAKE
chmod +x "$T/bin/"*

world() {
    chmod -R u+w "$T" 2>/dev/null
    rm -rf "${T:?}"/{boot,nm,state,log,up,up-for,scan,regdomain,meanwhile,synced}
    mkdir "$T/boot" "$T/nm" "$T/state"
    printf 'eth0:ethernet:unavailable\np2p-dev-wlan0:wifi-p2p:disconnected\nwlan0:wifi:disconnected\n' >"$T/devices"
    : >"$T/log"; : >"$T/scan"; echo psk= >"$T/up-for"
}
run() { (cd "$T" && PATH="$T/bin:$PATH" timeout 60 bash "$T/run.sh") >"$T/out" 2>&1; echo $? >"$T/rc"; }
# fill <name> <password>: as an editor leaves the template, with the two lines filled in.
fill() { N=$1 W=$2 perl -pe 's/^Name: /Name: $ENV{N}/; s/^Password: /Password: $ENV{W}/' "$P/image/wifi.txt" >"$F"; }
# Without the start of the device, which is the same in every line here.
state() { [ ! -e "$T/state/state" ] || head -n 2 "$T/state/state" | tr '\n' '|'; }
# What NetworkManager reads in the profile.
ssid() { sed -n 's/^ssid=//p' "$PROFILE" 2>/dev/null | perl -ne 'chomp; print pack "C*", split /;/'; }
psk() { sed -n 's/^psk=//p' "$PROFILE" 2>/dev/null; }
top() { head -n "${1:-4}" "$F" | tail -c +4 | tr -d '\r'; }
left() { grep -cE '^(Name|Password): .*[^[:space:]]' "$F"; }

# --- the template ---
check "template: mark of UTF-8, for the editors of Windows and Mac" efbbbf "$(head -c 3 "$P/image/wifi.txt" | od -An -tx1 | tr -d ' \n')"
check "template: every line ends as on Windows" "$(wc -l <"$P/image/wifi.txt")" "$(grep -c $'\r$' "$P/image/wifi.txt")"
check "template: exactly two lines to fill in" "Name: Password: " "$(tail -c +4 "$P/image/wifi.txt" | tr -d '\r' | grep -vE '^(#|$)' | tr -d '\n')"
for word in ENGLISH DEUTSCH ITALIANO; do check "template: explained in $word" 1 "$(grep -c "^# $word" "$P/image/wifi.txt")"; done

world; run
check "no file: a fresh one is put there, nothing is connected" "0 yes " "$(cat "$T/rc") $(cmp -s "$F" "$P/image/wifi.txt" && echo yes) $(cat "$T/log")"
for empty in '' ' \r\n\t\r\n' '\0\0\0\0'; do
    printf '%b' "$empty" >"$F"; run
    check "an empty file ('$empty'): the template is back" " yes " "$(state) $(cmp -s "$F" "$P/image/wifi.txt" && echo yes) $(cat "$T/log")"
done
cp "$P/image/wifi.txt" "$F"; run
check "nothing filled in: nothing happens" " yes " "$(state) $(cmp -s "$F" "$P/image/wifi.txt" && echo yes) $(cat "$T/log")"

# --- it works ---
world; fill 'Casa Rossi' 'pasta e basta'
printf 'BSS 02:00:00:00:00:01(on wlan0)\n\tCountry: IT\tEnvironment: Indoor/Outdoor\n\tCountry: US\tEnvironment: bogus\n\tCountry: IT\tEnvironment: Indoor/Outdoor\n' >"$T/scan"
run
check "filled in: name and password reach the profile" 'Casa Rossi|pasta\se\sbasta' "$(ssid)|$(psk)"
check "filled in: only root can read the profile, nothing else is left there" "600 pidash-wifi.nmconnection" "$(stat -c %a "$PROFILE") $(ls -A "$T/nm")"
check "filled in: connects with it" 1 "$(grep -c '^nmcli --wait 60 connection up id pidash-wifi$' "$T/log")"
check "filled in: while it connects, the screen can say so" 'connecting|Casa Rossi|' "$(head -n 2 "$T/meanwhile" | tr '\n' '|')"
check "filled in: the result, readable for PiDash" 'connected|Casa Rossi| 644' "$(state) $(stat -c %a "$T/state/state")"
check "filled in: the result names the start of the device" "$(cat /proc/sys/kernel/random/boot_id)" "$(sed -n 3p "$T/state/state")"
check "filled in: the file is fresh again" 0 "$(left)"
check "filled in: it says how it went, in three languages" '# Connected to "Casa Rossi".|# Verbunden mit "Casa Rossi".|# Collegato a "Casa Rossi".' "$(top | tail -n +2 | paste -sd'|')"
check "filled in: the rest of it is the template" "" "$(diff <(tail -n +6 "$F") <(tail -c +4 "$P/image/wifi.txt"))"
check "the password is nowhere but in the profile" "$PROFILE" "$(grep -rlE 'pasta(\\s| )e' "$T/boot" "$T/state" "$T/nm" "$T/log" "$T/out")"
check "a power cut: the profile is safe before the password leaves the file, the new file before it replaces the old one" \
    "nm/new 1|nm 1|boot/wifi.new 1|-f boot 0" "$(paste -sd'|' "$T/synced")"
check "country: the one most routers name, now and at every start" "COUNTRY=IT 1 644" "$(cat "$T/regdomain") $(grep -c '^iw reg set IT$' "$T/log") $(stat -c %a "$T/regdomain")"
: >"$T/log"; run
check "the next start: nothing to do, the result stays" 'connected|Casa Rossi| ' "$(state) $(cat "$T/log")"
fill 'Casa Rossi' 'new password'; run
check "filled in again: the one profile is updated" 'new\spassword 1' "$(psk) $(find "$T/nm" -type f | wc -l)"

check "filled in again: the profile before is gone" "0 1" "$(find "$T/nm" -name '*previous*' | wc -l) $(grep -c '^nmcli connection reload$' "$T/log")"

# --- a network that works, and a new one that does not ---
OLD=$T/nm/pidash-wifi-previous.nmconnection
world; fill Old password1; run
echo 'Error: Connection activation failed: Secrets were required, but not provided' >"$T/up"
: >"$T/log"; fill New mistyped; run
check "wrong password: the file says so" "wrong_password|New| 0" "$(state) $(left)"
check "wrong password: the profile before is as it was, under its own name" "$(sed 's/^id=.*/id=pidash-wifi-previous/; s/^ssid=.*/ssid=79;108;100;/; s/^psk=.*/psk=password1/' "$PROFILE")" "$(cat "$OLD")"
check "wrong password: only root can read it" 600 "$(stat -c %a "$OLD")"
check "wrong password: the device returns to it, without waiting" "nmcli connection load $OLD|nmcli --wait 0 connection up id pidash-wifi-previous" "$(tail -n 2 "$T/log" | paste -sd'|')"
fill New 'mistyped again'; run
check "wrong a second time: still the one that worked" 'psk=password1|mistyped\sagain' "$(grep '^psk=' "$OLD")|$(psk)"
rm "$T/up"; fill New password2; run
check "right at last: only the new one is left" "New password2 pidash-wifi.nmconnection" "$(ssid) $(psk) $(ls -A "$T/nm")"

# The router of the second network was off when it was filled in, and has worked since.
world; fill Old password1; run
echo 'Error: Connection activation failed: The Wi-Fi network could not be found' >"$T/up"; fill Second password2; run
check "router off: the first profile stays" 'psk=password1|password2' "$(grep '^psk=' "$OLD")|$(psk)"
echo mistyped >"$T/up-for"; fill Third mistyped; run
check "a third network fails: the device returns to the second, which works by now" 'psk=password2|mistyped' "$(grep '^psk=' "$OLD")|$(psk)"

# --- country ---
for scan in '' $'\tCountry: XX\tEnvironment: x' $'\tCountry: $(touch x)' $'\tSSID: Country: IT' $'\tCountry: ITA'; do
    world; fill Home password1; echo COUNTRY=CH >"$T/regdomain"; printf '%s\n' "$scan" >"$T/scan"; run
    check "country: '$scan' is none, the setting stays" "COUNTRY=CH 0" "$(cat "$T/regdomain") $(grep -c 'reg set' "$T/log")"
done

# --- what editors and people do to the file ---
# reads <what> <name> <password as in the profile>
reads() { run; check "$1" "$2|$3" "$(ssid)|$(psk)"; }
world; printf 'Name: Müller\nPassword: grün1234\n' >"$F"; reads "plain UTF-8" Müller grün1234
world; printf 'Name: Müller\r\nPassword: grün1234\r\n' | iconv -t WINDOWS-1252 >"$F"; reads "old Windows encoding" Müller grün1234
world; printf 'Name: Müller\r\nPassword: grün1234' | iconv -t UTF-16 >"$F"; reads "UTF-16, no end of line" Müller grün1234
world; { printf '\xfe\xff'; printf 'Name: Müller\r\nPassword: grün1234' | iconv -t UTF-16BE; } >"$F"; reads "UTF-16 the other way round" Müller grün1234
world; printf 'Name: Home\rPassword: password1\r' >"$F"; reads "line ends of an old Mac" Home password1
world; printf '\tname =  Home net \t\nPASSWORT:   two words here  \n' >"$F"; reads "other case, equals sign, spaces around" 'Home net' 'two\swords\shere'
world; printf 'Name:\xc2\xa0Home net \xc2\xa0\nPassword: \xc2\xa0password1\xc2\xa0\n' >"$F"; reads "no-break spaces around, copied from a page" 'Home net' password1
world; printf 'Name: "\xc2\xa0Home"\nPassword: pass\xc2\xa0word\n' >"$F"; reads "no-break spaces inside count" $'\xc2\xa0Home' $'pass\xc2\xa0word'
world; printf 'Nome: Casa\nPassword: password1\n' >"$F"; reads "the Italian word for name" Casa password1
world; printf 'Name: "Home"\nPassword: “password1”\n' >"$F"; reads "quotation marks around are not part of it" Home password1
world; printf 'Name: ""Home""\nPassword: "  password1 "\n' >"$F"; reads "two pairs: one is meant; spaces inside count" '"Home"' '\s\spassword1\s'
world; printf "Name: Mom's \"net\"\nPassword: a\"b'c d\\\\e\n" >"$F"; reads "quotation marks and backslash inside" "Mom's \"net\"" "a\"b'c\\sd\\\\e"
world; printf 'Name: a:b=c;#[x]\nPassword: #a=b:c;[d]\n' >"$F"; reads "signs that mean something elsewhere" 'a:b=c;#[x]' '#a=b:c;[d]'
cat >"$T/hostile" <<'FILE'
Name: $(touch pwned)
Password: `touch pwned`x
FILE
# shellcheck disable=SC2016  # the command substitutions are the hostile content
hostile=('$(touch pwned)' '`touch\spwned`x')
world; cp "$T/hostile" "$F"; reads "nothing is executed" "${hostile[@]}"
check "nothing was executed" "" "$(find . "$T" -maxdepth 2 -name pwned)"
world; printf 'Name: Home\nPassword: password1\nName: Other\n' >"$F"; reads "a line twice: the first counts" Home password1
world; K=$(printf 'aB%.0s' {1..32}); printf 'Name: Home\nPassword: %s\n' "$K" >"$F"; reads "64 hexadecimal digits: the key itself" Home "$K"
world; S=$(printf 'ü%.0s' {1..16}); fill "$S" "$(printf 'x%.0s' {1..63})"; reads "the longest name and password" "$S" "$(printf 'x%.0s' {1..63})"

# --- what cannot be right ---
# refused <what> <result> <text>
refused() {
    world; printf '%b' "$3" >"$F"; run
    check "$1" "$2 no 0 0" "$(state) $([ -e "$PROFILE" ] && echo yes || echo no) $(left) $(wc -l <"$T/log")"
}
refused "only the name" 'incomplete|Home|' 'Name: Home\nPassword: \n'
refused "only the password" 'incomplete||' 'Name:\nPassword: password1\n'
refused "other text" 'incomplete||' 'My network is Home\n'
refused "empty quotation marks" 'incomplete|Home|' 'Name: Home\nPassword: ""\n'
refused "password too short" 'bad_password|Home|' 'Name: Home\nPassword: 1234567\n'
refused "password too long" 'bad_password|Home|' "Name: Home\nPassword: $(printf 'x%.0s' {1..64})\n"
refused "a control character in the password" 'bad_password|Home|' 'Name: Home\nPassword: pass\tword1\n'
refused "name too long" 'bad_name||' "Name: $(printf 'x%.0s' {1..33})\nPassword: password1\n"
refused "a control character in the name" 'bad_name||' 'Name: Ho\x1b[2Jme\nPassword: password1\n'
check "the file says why" "# This name is too long for a Wi-Fi network." "$(top 2 | tail -n 1)"

world; { echo 'Name: Home'; echo 'Password: password1'; head -c 70000 /dev/zero; } >"$F"; run
check "a huge file is not read" "no 1" "$([ -e "$PROFILE" ] && echo yes || echo no) $(grep -c 'too large' "$T/out")"
world; printf 'Name: Home\nPassword: password1\n' >"$T/elsewhere"; ln -s "$T/elsewhere" "$F"; run
check "a link is not followed" "no 0" "$([ -e "$PROFILE" ] && echo yes || echo no) $(cat "$T/rc")"
world; mkdir "$F"; run
check "a folder with this name is left alone" "no 0" "$([ -e "$PROFILE" ] && echo yes || echo no) $(cat "$T/rc")"

# --- it does not connect --- (the messages are those of nmcli 1.58)
# fails <result> <tries> <message of nmcli> <words in the file>
fails() {
    world; fill Home password1; echo "$3" >"$T/up"; run
    check "$1: result, tries, file without the password" "$1|Home| $2 0" "$(state) $(grep -c 'connection up' "$T/log") $(left)"
    check "$1: the profile stays, NetworkManager goes on trying" "Home" "$(ssid)"
    case $(top) in *"$4"*) ok "$1: the file says so" ;; *) bad "$1: the file says: $(top)" ;; esac
}
fails wrong_password 1 'Error: Connection activation failed: Secrets were required, but not provided' 'La password di "Home" è sbagliata.'
fails not_found 2 'Error: Connection activation failed: The Wi-Fi network could not be found' 'PiDash findet "Home" nicht.'
fails no_address 2 'Error: Connection activation failed: IP configuration could not be reserved (no available address, timeout, etc.)' 'Restart the router'
fails failed 2 'Error: Timeout expired (60 seconds)' 'did not work'

world; fill Home password1; echo 'wlan0:wifi:unavailable' >"$T/devices"; run
check "no Wi-Fi in the device: said, not tried" "no_device|Home| 0" "$(state) $(grep -c 'connection up' "$T/log")"
world; fill '"Home & Garden"' 'a\b "c" & d'; rmdir "$T/nm"; run
check "the profile cannot be saved: said, not tried" "not_saved|Home & Garden| 0" "$(state) $(grep -c 'connection up' "$T/log")"
case $(top) in *"full or damaged"*) ok "the profile cannot be saved: the file says so" ;; *) bad "the file says: $(top)" ;; esac
check "the profile cannot be saved: the file keeps the entries" 2 "$(left)"
mkdir "$T/nm"; run
check "the next start finds the same entries and tries again" 'connected|Home & Garden| a\\b\s"c"\s&\sd 0' "$(state) $(psk) $(left)"

world; printf 'connecting\nHome\n' >"$T/state/state"; run
check "a start that was cut off does not stay 'connecting'" "" "$(state)"
if [ "$(id -u)" != 0 ]; then
    world; fill Home password1; chmod a-w "$T/boot"; run
    check "read-only partition: connected all the same, and the log says that the password stays" "connected|Home| 1" "$(state) $(grep -c 'a password in it stays there' "$T/out")"
fi

# --- the unit ---
U=$P/systemd/system/pidash-wifi.service
for line in 'ConditionPathIsMountPoint=/boot' 'After=NetworkManager.service' 'NoNewPrivileges=yes' 'ProtectSystem=strict' \
    'CapabilityBoundingSet=CAP_NET_ADMIN' 'RestrictAddressFamilies=AF_UNIX AF_NETLINK' 'StateDirectory=pidash-wifi' \
    'ReadWritePaths=/boot /etc/NetworkManager/system-connections /etc/sysconfig' 'ExecStart=/usr/libexec/pidash/pidash-wifi.sh'; do
    if grep -qxF "$line" "$U"; then ok "unit: $line"; else bad "unit lacks: $line"; fi
done
check "a package installation does not enable the unit" 0 "$(grep -c 'pidash-wifi' "$P/systemd/system-preset/80-pidash.preset")"
check "the image enables the unit" 1 "$(grep -cE '^systemctl enable .*\bpidash-wifi\b' "$P/image/setup.sh")"
# shellcheck disable=SC2016  # the text of image.sh
check "the image has the file on its small partition" 1 "$(grep -cF 'cp "$here/wifi.txt" "$m/boot/wifi.txt"' "$P/image/image.sh")"

# --- an update to the first version with this helper: the lines of the package that enable it ---
# Its unit is a file in $T/units; enabled units are files in $T/enabled.
SPEC=$P/rpm/pidash.spec
scriptlet() { sed "s#%{_unitdir}#$T/units#g" | { echo "st=$T/rpm-state"; cat; } >"$1"; }
sed -n '/^if .*pidash-wifi\.service \]/,/^fi/p' "$SPEC" | scriptlet "$T/pre.sh"
sed -n -e '/^if .*wifi-new/,/^fi/p' -e '/^rm -f .*wifi-new/p' "$SPEC" | scriptlet "$T/posttrans.sh"
check "the lines were found in the package" "4 5" "$(wc -l <"$T/pre.sh") $(wc -l <"$T/posttrans.sh")"
cat >"$T/bin/systemctl" <<FAKE
#!/bin/bash
case \$1 in
    is-enabled) [ -e "$T/enabled/\${*: -1}" ] ;;
    enable) touch "$T/enabled/\$2" ;;
    *) echo "unexpected: \$*" >&2; exit 1 ;;
esac
FAKE
chmod +x "$T/bin/systemctl"
installed() { rm -rf "${T:?}"/{units,enabled,rpm-state}; mkdir "$T/units" "$T/enabled" "$T/rpm-state"; }
transaction() { bash "$T/pre.sh"; touch "$T/units/pidash-wifi.service"; PATH="$T/bin:$PATH" bash "$T/posttrans.sh"; }
wifi_unit() { [ -e "$T/enabled/pidash-wifi.service" ] && echo enabled || echo disabled; }
installed; touch "$T/enabled/pidash-boot-access.service"; transaction
check "update of a device made from the image: enabled, no marker left" "enabled " "$(wifi_unit) $(ls "$T/rpm-state")"
rm "$T/enabled/pidash-wifi.service"; transaction
check "disabled by the owner: the next update leaves it so" disabled "$(wifi_unit)"
installed; transaction
check "a package installation: stays disabled, no marker left" "disabled " "$(wifi_unit) $(ls "$T/rpm-state")"
touch "$T/enabled/pidash-boot-access.service"; transaction
check "the other helper enabled later: this one is left alone" disabled "$(wifi_unit)"

[ "$FAIL" = 0 ] && echo "all passed"
exit "$FAIL"
