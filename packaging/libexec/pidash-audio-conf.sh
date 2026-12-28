#!/bin/sh
# Strict parser for /etc/pidash/audio.conf.
#
# The file must not be sourced: bt-autoconnect.sh runs as root, and whoever can write the file
# would be root. This library reads it only as DATA: line by line, only keys from the
# allowlist, values checked against fixed patterns. Nothing is ever evaluated, expanded or
# executed.
#
# Format (comments with # and empty lines are allowed):
#   PIDASH_BT_MAC=AA:BB:CC:DD:EE:FF
# No quotes, no spaces around the =. If a key occurs more than once, the LAST valid line wins.
#
# Usage (source it, do not execute it):
#   . /usr/libexec/pidash/pidash-audio-conf.sh
#   pidash_load_audio_conf /etc/pidash/audio.conf
#   echo "$PIDASH_BT_MAC"          # empty if not set or invalid
#
# Allowed keys:
#   PIDASH_BT_MAC  MAC address of the Bluetooth speaker, format AA:BB:CC:DD:EE:FF
#                  Without it the speaker chosen in the web interface counts, see
#                  pidash_load_speaker.
#   PIDASH_OUTPUT  pipewire (default) or direct: PiDash writes to the Snapcast FIFO itself.
#                  src/audio/conf.rs reads the file by the same rules.

# Prints the uid under which stat shows the files of uid $1 to this process. $1 is a uid as this
# process would name it: one that exists in its user namespace shows as itself, any other as the
# overflow uid. (A rootless container maps its own root, "0 <host uid> 1": root there is 0.)
#
# The user units of the audio chain set InaccessiblePaths=. In a user unit that takes a user
# namespace (systemd.exec(5): namespacing settings work in user services "in conjunction with
# PrivateUsers=true"), and it maps only the user of the service: /proc/self/uid_map there is
# "<uid> <uid> 1" (seen with systemd 257 on EL10, tests/packaging/test-unit-sandbox.sh). Every
# uid without a mapping shows as the overflow uid (user_namespaces(7)), so a file of root has
# the owner 65534 there and not 0.
#
# Without a map or an overflow uid to read, prints $1 unchanged: the check then stays as strict
# as outside a namespace.
# $1 = uid, $2 = uid map, $3 = file with the overflow uid (both only for tests).
pidash_visible_uid() {
    # Lines of the map: first uid inside, first uid outside, length (user_namespaces(7)).
    awk -v u="$1" '
        $1 <= u && u - $1 < $3 { print u; found = 1; exit }
        END { exit !found }' "${2:-/proc/self/uid_map}" 2>/dev/null && return 0
    _overflow=
    if [ -r "${2:-/proc/self/uid_map}" ]; then
        read -r _overflow 2>/dev/null < "${3:-/proc/sys/kernel/overflowuid}" || true
    fi
    case $_overflow in
        ''|*[!0-9]*) printf '%s\n' "$1" ;;
        *) printf '%s\n' "$_overflow" ;;
    esac
}

# Can the file be trusted? A regular file (no symlink), owned by the expected uid (default
# 0 = root) and not writable by group or others. A process that can only write to a directory
# owned by pidash must not be able to plant it.
# $1 = file, $2 = expected uid (only for tests; scripts pass nothing).
#
# The owner is compared as this process sees it (pidash_visible_uid). Inside the sandbox of a
# user unit root shows as the overflow uid, like every other user that is not the one of the
# service: there the check only tells that the file does not belong to that user. That user
# can neither create such a file nor link to one it cannot write (fs.protected_hardlinks,
# proc_sys_fs(5)).
pidash_conf_trusted() {
    _f=$1
    _uid=$(pidash_visible_uid "${2:-0}")
    [ -f "$_f" ] && [ ! -L "$_f" ] || return 1
    [ -n "$(find "$_f" -maxdepth 0 -user "$_uid" ! -perm /022 2>/dev/null)" ]
}

# Valid MAC address? (exactly six hex pairs separated by colons)
pidash_valid_mac() {
    printf '%s\n' "$1" | grep -Eq '^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$'
}

# MAC address -> PipeWire node prefix "bluez_output.AA_BB_CC_DD_EE_FF" (upper case).
pidash_bt_node_prefix() {
    printf 'bluez_output.%s' "$(printf '%s' "$1" | tr 'a-f:' 'A-F_')"
}

# Loads the configuration. Sets PIDASH_BT_MAC (empty if not set or invalid) and PIDASH_OUTPUT
# (always pipewire or direct).
# Returns 0 = file read, 1 = file missing or not trusted (the variables keep their defaults).
# Warnings go to stderr (journal), never to stdout.
# $1 = file, $2 = expected uid (only for tests).
pidash_load_audio_conf() {
    PIDASH_BT_MAC=""
    PIDASH_OUTPUT=pipewire
    _conf=$1
    [ -e "$_conf" ] || return 1
    if ! pidash_conf_trusted "$_conf" "${2:-0}"; then
        echo "pidash-audio-conf: $_conf is not trusted (owner/permissions/symlink) - ignored" >&2
        return 1
    fi
    while IFS= read -r _line || [ -n "$_line" ]; do
        case $_line in
            ''|'#'*) continue ;;
            PIDASH_BT_MAC=*)
                _val=${_line#PIDASH_BT_MAC=}
                if pidash_valid_mac "$_val"; then
                    # Result for the calling script (this library is sourced).
                    # shellcheck disable=SC2034
                    PIDASH_BT_MAC=$_val
                elif [ -n "$_val" ]; then
                    echo "pidash-audio-conf: PIDASH_BT_MAC is invalid - ignored" >&2
                fi
                ;;
            PIDASH_OUTPUT=pipewire|PIDASH_OUTPUT=direct)
                # shellcheck disable=SC2034
                PIDASH_OUTPUT=${_line#PIDASH_OUTPUT=}
                ;;
            *)
                echo "pidash-audio-conf: line not allowed (key not in the allowlist) - ignored" >&2
                ;;
        esac
    done < "$_conf"
    return 0
}

# After pidash_load_audio_conf: without a PIDASH_BT_MAC there, takes the speaker that was chosen
# in the web interface. pidash-speaker.sh writes it as root, in the same format and under the
# same rules. A line that the owner wrote into audio.conf by hand always wins.
# $1 = file, $2 = expected uid (only for tests).
pidash_load_speaker() {
    [ -z "${PIDASH_BT_MAC:-}" ] || return 0
    _output=$PIDASH_OUTPUT
    pidash_load_audio_conf "$1" "${2:-0}" || true
    # Only the speaker comes from this file.
    PIDASH_OUTPUT=$_output
}
