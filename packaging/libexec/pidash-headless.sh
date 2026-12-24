#!/bin/sh
# Links the WirePlumber setting for Bluetooth speakers without a seat into the configuration of
# the user pidash (packaging/wireplumber/50-pidash-headless.conf says why). A link, so that the
# content follows the package.
#
# Always as the user pidash, never as root: the home belongs to that user, and whoever takes
# over the service could put a link there that leads root anywhere. Called by the user unit
# pidash-headless.service before every start of WirePlumber, and by the package (setpriv).
set -eu
target=/usr/share/pidash/wireplumber/50-pidash-headless.conf
dir=/home/pidash/.config/wireplumber/wireplumber.conf.d
link=$dir/50-pidash-headless.conf

[ "$(id -u)" != 0 ] || { echo "pidash-headless: not as root" >&2; exit 1; }
[ "$(readlink "$link" 2>/dev/null)" != "$target" ] || exit 0
mkdir -p "$dir"
# Whatever stands there is replaced.
rm -rf "$link"
ln -s "$target" "$link"
