#!/bin/bash
# Way back into a device that nobody can sign in to (pidash-boot-access.service, root, at every
# boot). The image has no password and shows the dashboard instead of a login, so the owner
# puts a file on the small FAT partition of the card or SSD from another computer:
#   authorized_keys   public SSH keys, one per line; added to those of root
#   reset-login       any content; removes the account like `pidash login-reset`
# Both names also count with `.txt` at the end, which some editors add. A file is used once and
# then deleted. What was done stands in the journal and in pidash-access.txt next to the files.
# During the reset the marker is called reset-login.running; if it is still there at the next
# boot, the reset did not finish.
#
# Whoever can write these files holds the drive and owns the device anyway (SECURITY.md). Still,
# nothing from them is ever executed, and of a key line only its type and its key reach the
# file of root, never options such as command= or the comment.
set -u
export LC_ALL=C

BOOT=/boot
SSH_DIR=/root/.ssh
WHO=pidash
PIDASH=/usr/bin/pidash
NOTE=$BOOT/pidash-access.txt
RUNNING=$BOOT/reset-login.running
# Far more than a file of keys needs; a larger one is not read.
MAX_BYTES=65536
MAX_KEYS=20
TYPES='ssh-ed25519|ssh-rsa|ecdsa-sha2-nistp(256|384|521)|sk-ssh-ed25519@openssh\.com|sk-ecdsa-sha2-nistp256@openssh\.com'

notes=""
log() { echo "pidash-boot-access: $*" >&2; notes="$notes$*"$'\n'; }

# A regular file of root, no link. On FAT every file is one; elsewhere only root can make one.
plain() { [ -f "$1" ] && [ ! -L "$1" ] && [ "$(stat -c %u "$1" 2>/dev/null)" = 0 ]; }

# <file>: prints `type key` for every valid line and `!` for every other one.
keys_of() {
    local line one n=0
    one=$(mktemp) || return 1
    while IFS= read -r line || [ -n "$line" ]; do
        # What editors on other systems add: a mark at the start of the file, CR at the end of a line.
        line=${line#$'\xef\xbb\xbf'}; line=${line%$'\r'}
        [[ $line =~ ^[[:space:]]*(#.*)?$ ]] && continue
        if [[ $line =~ ^($TYPES)\ ([A-Za-z0-9+/]{32,8192}={0,2})(\ .*)?$ ]]; then
            printf '%s %s\n' "${BASH_REMATCH[1]}" "${BASH_REMATCH[3]}" >"$one"
            # Checks that the key itself is well-formed.
            if ssh-keygen -l -f "$one" >/dev/null 2>&1; then
                n=$((n + 1))
                [ "$n" -le "$MAX_KEYS" ] || break
                cat "$one"
                continue
            fi
        fi
        echo '!'
    done <"$1"
    rm -f "$one"
}

# <file>
add_keys() {
    local file=$1 lines keys bad new added=0 key
    if [ "$(stat -c %s "$file")" -gt "$MAX_BYTES" ]; then
        log "$(basename "$file"): too large, not read"; return
    fi
    command -v ssh-keygen >/dev/null 2>&1 || { log "$(basename "$file"): no OpenSSH on this device"; return; }
    lines=$(keys_of "$file")
    keys=$(grep -v '^!$' <<<"$lines"); bad=$(grep -c '^!$' <<<"$lines")
    if [ -z "$keys" ]; then
        log "$(basename "$file"): no public key found. A line looks like: ssh-ed25519 AAAA..."; return
    fi
    install -d -m 0700 "$SSH_DIR" || { log "$(basename "$file"): $SSH_DIR cannot be created"; return; }
    new=$(mktemp "$SSH_DIR/.authorized_keys.XXXXXX") || { log "$(basename "$file"): $SSH_DIR is not writable"; return; }
    # A link in the place of the list is not followed.
    if [ -f "$SSH_DIR/authorized_keys" ] && [ ! -L "$SSH_DIR/authorized_keys" ]; then
        cat "$SSH_DIR/authorized_keys" >"$new"
        # A last line without an end would swallow the first new key.
        [ -z "$(tail -c 1 "$new")" ] || echo >>"$new"
    fi
    while IFS= read -r key; do
        grep -qF -- "$key" "$new" && continue
        printf '%s pidash-boot-access\n' "$key" >>"$new"
        added=$((added + 1))
    done <<<"$keys"
    if ! { chmod 0600 "$new" && mv -f "$new" "$SSH_DIR/authorized_keys"; }; then
        rm -f "$new"; log "$(basename "$file"): the keys could not be saved"; return
    fi
    # sshd only reads the file with the label of SELinux for it.
    if command -v restorecon >/dev/null 2>&1; then restorecon -RF "$SSH_DIR" 2>/dev/null || :; fi
    log "$(basename "$file"): $added new key(s) for root, $bad line(s) left out that are no public key. Sign in with: ssh root@$(cat /etc/hostname 2>/dev/null || echo pidash).local"
    rm -f -- "$file" || log "$(basename "$file"): could not be deleted"
}

# <file>
reset_login() {
    local file=$1 name rc=0 said
    name=$(basename "$file")
    # Under another name first: a marker that stays would remove the account again at every
    # boot, also the new one of the owner. $RUNNING is never run, only reported.
    mv -f -- "$file" "$RUNNING" 2>/dev/null
    if [ -e "$file" ] || [ ! -e "$RUNNING" ]; then
        log "$name: cannot be renamed, so the account stays"; return
    fi
    # As the user of the service, to whom the database belongs. Nothing from the marker is passed
    # on. What comes back goes to a file on the partition: the start of it, without control
    # characters; the rest is read and dropped, so that PiDash is not cut off while it works.
    said=$(timeout -k 5 60 setpriv --reuid="$WHO" --regid="$WHO" --init-groups "$PIDASH" login-reset 2>&1 \
        | { head -c 2000 | tr -cd '[:print:]\n'; cat >/dev/null; }; exit "${PIPESTATUS[0]}") || rc=$?
    if [ "$rc" = 0 ]; then
        rm -f -- "$RUNNING" || log "$(basename "$RUNNING"): could not be deleted"
        log "$name: the account was removed. Open PiDash in a browser and create a new one"
    else
        # What PiDash itself says about it; it may have removed the account all the same.
        log "$name: removing the account ended with an error (exit $rc): $said"
    fi
}

# Left by a start that was cut off during the reset, or by a reset that failed.
if plain "$RUNNING"; then
    log "$(basename "$RUNNING"): the reset did not finish at the last start and is not run again. If the account is still there, put a new file reset-login on the partition"
    rm -f -- "$RUNNING"
fi
for name in authorized_keys authorized_keys.txt; do
    plain "$BOOT/$name" && add_keys "$BOOT/$name"
done
done_reset=""
for name in reset-login reset-login.txt; do
    plain "$BOOT/$name" || continue
    if [ -n "$done_reset" ]; then rm -f -- "$BOOT/$name"; continue; fi
    reset_login "$BOOT/$name"; done_reset=1
done

# Only words of this script and of PiDash, nothing read from the files. The partition may be
# read-only.
if [ -n "$notes" ]; then
    { rm -f -- "$NOTE" && printf '%s\n%s' "$(date -u '+%Y-%m-%d %H:%M UTC')" "$notes" >"$NOTE"; } 2>/dev/null || :
fi
exit 0
