#!/usr/bin/env bash
# Creates the metadata of the package source for el10/aarch64 and el10/x86_64. The packages stay
# files of their release on GitHub; the metadata points there.
#
#   repo-metadata.sh TREE VERSION OUT
#
# TREE has one directory per release (vX.Y.Z), named like its tag. Everything in it is listed,
# so that a device can go back and `dnf downgrade` works. PIDASH_ARCHES: for tests with only one.
# PIDASH_UNLISTED: releases to leave out (sign.sh: signed with a key devices no longer accept).
set -euo pipefail
tree="$(realpath "${1:?repo-metadata.sh TREE VERSION OUT}")"
version="${2:?repo-metadata.sh: VERSION is missing}"
mkdir -p "${3:?repo-metadata.sh: OUT is missing}"
out="$(realpath "$3")"
releases="${PIDASH_RELEASES:-https://github.com/lidolee/pidash/releases/download/}"

revision="$(date +%s)"

cd "$tree"
for arch in ${PIDASH_ARCHES:-aarch64 x86_64}; do
  # Without source packages. Snapcast only from the newest release: every release carries it, and
  # the same package must not be listed several times.
  find v*/ -name '*.rpm' ! -name '*.src.rpm' \( -name "*.$arch.rpm" -o -name '*.noarch.rpm' \) \
    \( ! -name 'snap*' -o -path "v$version/*" \) \
    | awk -F/ -v unlisted="${PIDASH_UNLISTED:-}" 'BEGIN { n = split(unlisted, u, " "); for (i = 1; i <= n; i++) skip[u[i]] = 1 } !($1 in skip)' \
    | sort -V >"$out/$arch.list"
  grep -q "^v$version/pidash-$version-.*\.$arch\.rpm$" "$out/$arch.list" \
    || { echo "repo-metadata: v$version has no pidash for $arch" >&2; exit 1; }
  rm -rf "$out/el10/$arch"; mkdir -p "$out/el10/$arch"
  # --revision: the time of this run (also the default of createrepo_c). Devices remember the
  # highest one they have seen and refuse a lower one (pidash-update.sh), so it must never go back.
  createrepo_c --quiet --revision "$revision" --baseurl "$releases" --pkglist "$out/$arch.list" \
    --outputdir "$out/el10/$arch" "$tree"
  echo "repo-metadata: $arch: $(wc -l <"$out/$arch.list") packages"
  rm "$out/$arch.list"
done
