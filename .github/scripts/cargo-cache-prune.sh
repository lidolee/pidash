#!/usr/bin/env bash
# Removes the crate's OWN artifacts from target/ before the cache is saved, so that the
# cache holds dependencies only.
#
# Its own artifacts change with every commit and are rebuilt after a fresh checkout even on
# an exact cache hit. In the cache they would be dead weight that grows with every release.
#
# Usage: cargo-cache-prune.sh [TARGET-DIRECTORY]   (default: ./target)
# Run it in the repository root (reads Cargo.toml and tests/).
set -euo pipefail

target="${1:-target}"
[ -d "$target" ] || { echo "cargo-cache-prune: $target does not exist, nothing to do"; exit 0; }

# Names of our own build units: package, [[bin]]/[lib] names and the integration tests
# (tests/*.rs), each spelled with - and with _.
mapfile -t names < <(
  {
    awk '
      /^\[/ { sect = $0 }
      (sect == "[package]" || sect == "[[bin]]" || sect == "[lib]") && /^name[[:space:]]*=/ {
        gsub(/^name[[:space:]]*=[[:space:]]*"|".*$/, ""); print
      }' Cargo.toml
    for f in tests/*.rs benches/*.rs examples/*.rs; do
      if [ -f "$f" ]; then basename "$f" .rs; fi
    done
  } | awk '{ print; a = $0; gsub(/-/, "_", a); print a; b = $0; gsub(/_/, "-", b); print b }' | sort -u
)
[ "${#names[@]}" -gt 0 ] || { echo "cargo-cache-prune: no crate names found" >&2; exit 1; }

# Cargo appends "-<16 hex digits>" to every unit. Match exactly that, so that no other
# crate whose name starts the same way is deleted.
x='[0-9a-f]'
h="$x$x$x$x$x$x$x$x$x$x$x$x$x$x$x$x"

before="$(du -sm "$target" | cut -f1)"
for profile in "$target"/*/; do
  [ -d "${profile}deps" ] || continue
  rm -rf "${profile}incremental" "${profile}examples"
  for n in "${names[@]}"; do
    # $h must expand as a glob here, so it is deliberately unquoted.
    # shellcheck disable=SC2086
    rm -rf "${profile}.fingerprint/${n}-"$h \
           "${profile}build/${n}-"$h \
           "${profile}deps/${n}-"$h "${profile}deps/${n}-"$h.* \
           "${profile}deps/lib${n}-"$h.* \
           "${profile}${n}" "${profile}${n}.d"
  done
done
after="$(du -sm "$target" | cut -f1)"
echo "cargo-cache-prune: $target ${before} MB -> ${after} MB (without own artifacts: ${names[*]})"
