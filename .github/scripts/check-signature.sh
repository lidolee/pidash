#!/usr/bin/env bash
# Every given package is complete and signed with one of the two keys in packaging/keys.
# Needs rpm: run it in the almalinux:10 container.
#
#   check-signature.sh FILE.rpm...
set -euo pipefail
keys="${PIDASH_KEYS:-$(cd "$(dirname "$0")/../../packaging/keys" && pwd)}"
[ $# -gt 0 ] || { echo "Usage: check-signature.sh FILE.rpm..." >&2; exit 2; }
db="$(mktemp -d)"
trap 'rm -rf "$db"' EXIT
rpmkeys --dbpath "$db" --import "$keys/RPM-GPG-KEY-pidash" "$keys/RPM-GPG-KEY-pidash-next"
for f in "$@"; do
  # "digests signatures OK": rpm leaves "signatures" out for a file that has none.
  out="$(rpmkeys --dbpath "$db" --define '_pkgverify_level all' --checksig "$f" 2>&1)" || :
  grep -q ': digests signatures OK$' <<<"$out" \
    || { echo "check-signature: $f is not signed with a key in packaging/keys" >&2; exit 1; }
done
echo "check-signature: ok, $# packages"
