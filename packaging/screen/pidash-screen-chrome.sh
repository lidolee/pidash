#!/bin/bash
# Downloads Google Chrome directly from Google to this device and keeps it up to date
# (pidash-screen-chrome.service, as the user pidash-screen).
#
# Only Google may distribute Chrome, so it is neither in the package nor in the image;
# enabling the timer means accepting Google's terms of service. It is only unpacked to
# /var/lib/pidash-screen, no script from the package runs. It is installed only with a valid
# signature by the key below.
set -euo pipefail
base=${PIDASH_CHROME_BASE:-https://dl.google.com/linux}
key=EB4C1BFD4F042F6DDDCCEC917721F63BD38B4796
state=${STATE_DIRECTORY:-/var/lib/pidash-screen}
# Google offers both; aarch64 since July 2026.
arch=$(uname -m)

tmp=$(mktemp -d "$state/.chrome.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
get() { curl -fsSL --retry 5 --max-time 1800 "$@"; }

# Only download if Google has a different file.
[ -e "$state/chrome/chrome" ] || rm -f "$state/chrome.etag"
get --etag-compare "$state/chrome.etag" --etag-save "$tmp/etag" -o "$tmp/chrome.rpm" \
    "$base/direct/google-chrome-stable_current_$arch.rpm"
[ -s "$tmp/chrome.rpm" ] || { echo "Chrome is up to date"; exit 0; }

get -o "$tmp/key" "$base/linux_signing_key.pub"
# The file must contain exactly one primary key: the one above.
mkdir -m 700 "$tmp/gpg" "$tmp/db"
found=$(GNUPGHOME=$tmp/gpg gpg --batch --show-keys --with-colons "$tmp/key" 2>/dev/null \
    | awk -F: '$1 == "pub" { p = 1; next } p && $1 == "fpr" { print $10; p = 0 }')
[ "$found" = "$key" ] || { echo "Google's key is not the expected one, aborting" >&2; exit 1; }
rpmkeys --dbpath "$tmp/db" --import "$tmp/key"
rpmkeys --dbpath "$tmp/db" --define '_pkgverify_level all' --checksig "$tmp/chrome.rpm" >&2 \
    || { echo "Invalid signature on Chrome, aborting" >&2; exit 1; }

mkdir "$tmp/root"
# Without chrome-sandbox: the unit forbids its setuid bit (RestrictSUIDSGID), and Chrome does
# not need it, since it sandboxes itself with user namespaces.
rpm --dbpath "$tmp/db" -qpl "$tmp/chrome.rpm" \
    | sed -n '/chrome-sandbox$/d; s#^/opt/google/chrome/#.&#p' >"$tmp/files"
rpm2cpio "$tmp/chrome.rpm" | (cd "$tmp/root" && cpio -idm --quiet --no-absolute-filenames -E "$tmp/files")
new=chrome-$(rpm --dbpath "$tmp/db" -qp --qf '%{VERSION}' "$tmp/chrome.rpm")
[ -x "$tmp/root/opt/google/chrome/chrome" ]
rm -rf "${state:?}/${new:?}"
mv "$tmp/root/opt/google/chrome" "$state/$new"
ln -sfn "$new" "$tmp/link"
mv -Tf "$tmp/link" "$state/chrome"
mv -f "$tmp/etag" "$state/chrome.etag"
touch "$state/chrome.new"
echo "Chrome ready: $new"

# Delete old versions, except one that a running browser still reads from (that one goes next
# time).
for d in "$state"/chrome-*; do
    [ "$d" = "$state/$new" ] || pgrep -f "^$d/" >/dev/null || rm -rf "${d:?}"
done
