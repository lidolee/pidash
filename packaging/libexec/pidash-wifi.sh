#!/bin/bash
# Wi-Fi from a text file (pidash-wifi.service, root, at every boot). The owner writes name and
# password of the network into wifi.txt on the small FAT partition of the card or SSD, from any
# computer. This script turns them into one profile of NetworkManager, connects, and puts a
# fresh wifi.txt in place: without the password, with the result at its top. The result also
# goes to $STATE, from where PiDash shows it on the screen while there is no network.
#
# The file is data: nothing in it is executed, and only a checked name and password reach the
# profile. The password never reaches a command line or the log.
set -u
export LC_ALL=C

BOOT=/boot
FILE=$BOOT/wifi.txt
TEMPLATE=/usr/share/pidash/wifi.txt
PROFILES=/etc/NetworkManager/system-connections
REGDOMAIN=/etc/sysconfig/regdomain
COUNTRIES=/usr/share/zoneinfo/iso3166.tab
# First line: a word for the result. Second line: the name of the network. Third line: the start
# of the device at which that was.
STATE=/var/lib/pidash-wifi/state
ID=pidash-wifi
# The profile that worked before that one, until the new one has worked.
OLD=$ID-previous
# Far more than the file needs; a larger one is not read.
MAX_BYTES=65536
# Seconds until the Wi-Fi of the device has to be there after a start.
DEVICE_WAIT=30
BOM=$'\xef\xbb\xbf'
# Looks like a space and often comes along when a password is copied from a page or a mail.
NBSP=$'\xc2\xa0'
NAME_KEYS='name|nome'
PASSWORD_KEYS='password|passwort'

log() { echo "pidash-wifi: $*" >&2; }

# <file>: its text as UTF-8 with plain line ends, whatever editor wrote it. Without a mark and
# not UTF-8 means an old Windows editor.
decode() {
    local from=WINDOWS-1252
    if [[ $(head -c 2 "$1" | od -An -tx1 | tr -d ' \n') =~ ^(fffe|feff)$ ]]; then from=UTF-16
    elif iconv -f UTF-8 -t UTF-8 "$1" >/dev/null 2>&1; then from=UTF-8
    fi
    iconv -f "$from" -t UTF-8 "$1" 2>/dev/null | tr -d '\0' | tr '\r' '\n' | sed "1s/^$BOM//"
}

# <text>: without the space around it, and without one pair of quotation marks, which people add
# although nobody asked for them. A password that really has them is written with two pairs.
bare() {
    local v pair open close
    v=$(printf '%s' "$1" | sed -E "s/^([[:space:]]|$NBSP)+//; s/([[:space:]]|$NBSP)+\$//")
    for pair in '" "' "' '" '“ ”' '„ “' '« »'; do
        open=${pair% *}; close=${pair#* }
        if [ "${#v}" -ge $((${#open} + ${#close})) ] && [[ $v == "$open"*"$close" ]]; then
            v=${v#"$open"}; v=${v%"$close"}; break
        fi
    done
    printf '%s' "$v"
}

# <text> <keys>: the first value that is filled in behind one of the keys.
field() {
    local line value
    shopt -s nocasematch
    while IFS= read -r line; do
        [[ $line =~ ^[[:space:]]*($2)[[:space:]]*[:=](.*)$ ]] || continue
        value=$(bare "${BASH_REMATCH[2]}")
        [ -z "$value" ] || { printf '%s' "$value"; return; }
    done <<<"$1"
}

# <text>: is there anything besides comments and empty fields?
filled_in() {
    grep -vE '^[[:space:]]*(#|$)' <<<"$1" \
        | grep -qviE "^[[:space:]]*($NAME_KEYS|$PASSWORD_KEYS)[[:space:]]*[:=][[:space:]]*\$"
}

# <name> <password>: prints what is wrong with them, or nothing. The limits are those of Wi-Fi,
# in bytes; 64 hexadecimal digits are the key that a router makes from the password.
wrong_with() {
    if [ -z "$1" ] || [ -z "$2" ]; then echo incomplete
    elif [ "${#1}" -gt 32 ] || [[ $1 == *[[:cntrl:]]* ]]; then echo bad_name
    elif [[ $2 == *[[:cntrl:]]* ]]; then echo bad_password
    elif [[ $2 =~ ^[0-9A-Fa-f]{64}$ ]]; then :
    elif [ "${#2}" -lt 8 ] || [ "${#2}" -gt 63 ]; then echo bad_password
    fi
}

# <id>: writes the profile that comes in. It is on the drive for good when this returns.
put_profile() {
    local new
    # NetworkManager ignores files that start with a dot.
    new=$(mktemp "$PROFILES/.$ID.XXXXXX") || return 1
    cat >"$new" && sync "$new" && mv -f "$new" "$PROFILES/$1.nmconnection" && sync "$PROFILES" && return
    rm -f "$new"; return 1
}

# <name> <password>: writes the profile. The name as numbers of its bytes, so that no character
# in it has a meaning; in the password only backslash and space have one. `wpa-psk` stands for
# WPA2 and WPA3. The one before it stays under another name: a mistyped password must not take a
# device off the network it is on. If there already is such a one, the last try had failed. It then
# only gives way to a profile that works by now, for example because its router was off that day.
save_profile() {
    local ssid psk=$2
    if [ -e "$PROFILES/$ID.nmconnection" ] \
        && { [ ! -e "$PROFILES/$OLD.nmconnection" ] || { wifi_device && look_around && bring_up; } >/dev/null; }; then
        sed "s/^id=.*/id=$OLD/" "$PROFILES/$ID.nmconnection" | put_profile "$OLD" || return 1
    fi
    ssid=$(printf '%s' "$1" | od -An -v -tu1 | tr -s ' \n' ';')
    psk=${psk//\\/\\\\}; psk=${psk// /\\s}
    printf '[connection]\nid=%s\ntype=wifi\n\n[wifi]\nssid=%s\n\n[wifi-security]\nkey-mgmt=wpa-psk\npsk=%s\n\n[ipv4]\nmethod=auto\n\n[ipv6]\nmethod=auto\n' \
        "$ID" "${ssid#;}" "$psk" | put_profile "$ID"
}

# <result>: the profile before the new one goes when the new one has worked. Otherwise the device
# returns to it, without waiting, and NetworkManager tries both from then on.
settle_previous() {
    [ -e "$PROFILES/$OLD.nmconnection" ] || return
    if [ "$1" = connected ]; then
        rm -f "$PROFILES/$OLD.nmconnection"
        nmcli connection reload
    else
        nmcli connection load "$PROFILES/$OLD.nmconnection"
        nmcli --wait 0 connection up id "$OLD"
    fi >/dev/null 2>&1 </dev/null
}

# Without it, NetworkManager does not know yet which networks are there soon after a start.
look_around() { timeout 30 nmcli device wifi list --rescan yes >/dev/null 2>&1 || true; }

# Connects with the profile and prints what nmcli says.
bring_up() { nmcli --wait 60 connection up id "$ID" 2>&1 </dev/null; }

# Prints the Wi-Fi device as soon as it can be used. Its driver may take a while after a start.
wifi_device() {
    local n dev
    for ((n = 0; n < DEVICE_WAIT; n++)); do
        dev=$(nmcli -t -f DEVICE,TYPE,STATE device 2>/dev/null | grep -vE ':(unavailable|unmanaged)$' \
            | sed -n 's/^\([^:]*\):wifi:.*/\1/p' | head -n 1)
        [ -z "$dev" ] || { echo "$dev"; return 0; }
        sleep 1
    done
    return 1
}

# <device>: which channels are allowed depends on the country, and without one the device may
# not see every network. The routers around it name theirs, as they do for phones; the most
# frequent one counts. If none does, the setting stays: the default allows what is allowed
# everywhere. /usr/sbin/setregdomain reads the file at every start.
set_country() {
    local country
    look_around
    country=$(iw dev "$1" scan dump 2>/dev/null \
        | sed -n 's/^[[:space:]]*Country: \([A-Z][A-Z]\)\([[:space:]].*\)\{0,1\}$/\1/p' \
        | sort | uniq -c | sort -rn | awk 'NR == 1 { print $2 }')
    if [ -z "$country" ] || ! grep -q "^$country"$'\t' "$COUNTRIES"; then
        log "no router around names its country, the setting stays"; return
    fi
    printf 'COUNTRY=%s\n' "$country" >"$REGDOMAIN" && chmod 0644 "$REGDOMAIN"
    iw reg set "$country" && log "country: $country"
}

# Connects with the saved profile and prints a word for the result.
connect() {
    local dev said result=failed try
    nmcli connection load "$PROFILES/$ID.nmconnection" >/dev/null 2>&1
    nmcli radio wifi on >/dev/null 2>&1
    dev=$(wifi_device) || { echo no_device; return; }
    set_country "$dev"
    for try in 1 2; do
        if said=$(bring_up); then echo connected; return; fi
        log "try $try: $said"
        case $said in
            *'Secrets were required'*) echo wrong_password; return ;;
            *'could not be found'*) result=not_found ;;
            *'IP configuration could not'*) result=no_address ;;
            *) result=failed ;;
        esac
    done
    echo "$result"
}

# <result> <name>: one line each in English, German and Italian, for the top of wifi.txt.
words() {
    case $1 in
        connected) printf '%s\n' "Connected to \"$2\"." "Verbunden mit \"$2\"." "Collegato a \"$2\"." ;;
        incomplete) printf '%s\n' "Please fill in both lines, Name and Password." \
            "Bitte fülle beide Zeilen aus, Name und Password." "Compila tutte e due le righe, Name e Password." ;;
        bad_name) printf '%s\n' "This name is too long for a Wi-Fi network." \
            "Dieser Name ist zu lang für ein WLAN." "Questo nome è troppo lungo per una rete Wi-Fi." ;;
        bad_password) printf '%s\n' "A Wi-Fi password has 8 to 63 characters. Please check it." \
            "Ein WLAN-Passwort hat 8 bis 63 Zeichen. Bitte prüfe es." \
            "Una password Wi-Fi ha da 8 a 63 caratteri. Controllala." ;;
        wrong_password) printf '%s\n' "The password for \"$2\" is wrong." \
            "Das Passwort für \"$2\" ist falsch." "La password di \"$2\" è sbagliata." ;;
        not_found) printf '%s\n' "PiDash cannot find \"$2\". Check the name, and whether the router is on and near." \
            "PiDash findet \"$2\" nicht. Prüfe den Namen und ob der Router an und in der Nähe ist." \
            "PiDash non trova \"$2\". Controlla il nome e che il router sia acceso e vicino." ;;
        no_address) printf '%s\n' "\"$2\" does not let PiDash in. Restart the router, then PiDash." \
            "\"$2\" lässt PiDash nicht hinein. Starte den Router neu, dann PiDash." \
            "\"$2\" non accetta PiDash. Riavvia il router, poi PiDash." ;;
        no_device) printf '%s\n' "This device has no working Wi-Fi. Use a network cable." \
            "Dieses Gerät hat kein funktionierendes WLAN. Nimm ein Netzwerkkabel." \
            "Questo dispositivo non ha un Wi-Fi funzionante. Usa un cavo di rete." ;;
        not_saved) printf '%s\n' "PiDash cannot store the Wi-Fi: its memory card or SSD is full or damaged. The password is still in this file." \
            "PiDash kann das WLAN nicht speichern: Die Speicherkarte oder SSD ist voll oder defekt. Das Passwort steht noch in dieser Datei." \
            "PiDash non può salvare il Wi-Fi: la sua memoria (scheda o SSD) è piena o guasta. La password è ancora in questo file." ;;
        *) printf '%s\n' "Connecting to \"$2\" did not work. Check the password and move PiDash closer to the router." \
            "Die Verbindung mit \"$2\" hat nicht geklappt. Prüfe das Passwort und stelle PiDash näher zum Router." \
            "Il collegamento a \"$2\" non è riuscito. Controlla la password e avvicina PiDash al router." ;;
    esac
}

# <result> <name>: for PiDash, which may read it but runs as another user.
save_state() {
    if ! { printf '%s\n%s\n%s\n' "$1" "$2" "$(</proc/sys/kernel/random/boot_id)" >"$STATE.new" && chmod 0644 "$STATE.new" && mv -f "$STATE.new" "$STATE"; }; then
        log "$STATE cannot be written"
    fi
}

# [text] [name] [password]: a fresh wifi.txt, with the text above it as comments, and filled in
# with name and password if they are given. Complete on the drive before it takes the place of the
# old one, so that a power cut leaves no empty file.
fresh_file() {
    local form
    form=$(tail -c "+$((${#BOM} + 1))" "$TEMPLATE")
    # In quotation marks, so that `bare` finds exactly the same again.
    if [ -n "${3:-}" ]; then
        form=${form/"Password: "/"Password: \"$3\""}
        form=${form/"Name: "/"Name: \"$2\""}
    fi
    { printf '%s' "$BOM"
      [ -z "${1:-}" ] || { sed 's/^/# /; s/$/\r/' <<<"$1"; printf '\r\n'; }
      printf '%s\n' "$form"; } >"$BOOT/wifi.new" \
        && sync "$BOOT/wifi.new" && mv -f "$BOOT/wifi.new" "$FILE" && sync -f "$BOOT" && return
    rm -f "$BOOT/wifi.new"
    log "wifi.txt cannot be replaced, a password in it stays there"
}

main() {
    local text name password result
    # Left by a start that was cut off; nobody is connecting any more.
    if [ "$(head -n 1 "$STATE" 2>/dev/null)" = connecting ]; then rm -f "$STATE"; fi
    [ -e "$FILE" ] || { fresh_file; return; }
    if [ ! -f "$FILE" ] || [ -L "$FILE" ]; then log "wifi.txt is not a file"; return; fi
    if [ "$(stat -c %s "$FILE")" -gt "$MAX_BYTES" ]; then log "wifi.txt is too large, not read"; return; fi
    text=$(decode "$FILE")
    # Emptied by somebody, or by a power cut while an editor saved it: nobody could fill that in.
    [[ $text == *[![:space:]]* ]] || { fresh_file; return; }
    filled_in "$text" || return

    name=$(field "$text" "$NAME_KEYS"); password=$(field "$text" "$PASSWORD_KEYS")
    result=$(wrong_with "$name" "$password")
    # Not to be shown: it is no name of a network.
    [ "$result" != bad_name ] || name=""
    if [ -z "$result" ]; then
        save_state connecting "$name"
        if save_profile "$name" "$password"; then
            result=$(connect)
            settle_previous "$result"
        else
            result=not_saved
        fi
    fi
    save_state "$result" "$name"
    text=$(words "$result" "$name")
    log "$(head -n 1 <<<"$text")"
    text=$(date -u '+%Y-%m-%d %H:%M UTC')$'\n'$text
    # The only place that still has what the owner entered: the next start tries again.
    if [ "$result" = not_saved ]; then fresh_file "$text" "$name" "$password"; else fresh_file "$text"; fi
}

main
exit 0
