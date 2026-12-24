#!/usr/bin/env bash
# Version gate: tag == Cargo.toml == pidash.spec == Cargo.lock.
#
# The RPM release derives its version from the tag (tarball name, rpmbuild paths). If
# Cargo.toml, spec or lockfile differ, the result is an RPM whose file name and binary
# version do not match. So fail BEFORE building.
#
# Usage: check-version.sh [TAG_VERSION]   (TAG_VERSION without the leading "v"; empty or
#        missing: only compare Cargo.toml, spec and lockfile with each other)
# Output: the verified version on stdout, diagnostics and errors on stderr.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
tag_version="${1:-}"

# First "version = " line in the [package] section of Cargo.toml.
cargo_v="$(sed -nE '/^\[package\]/,/^\[(dependencies|lib|bin)/{s/^version[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p}' "$root/Cargo.toml" | head -1)"
spec_v="$(sed -nE 's/^Version:[[:space:]]*([^[:space:]]+).*/\1/p' "$root/packaging/rpm/pidash.spec" | head -1)"
lock_v="$(awk '/^name = "pidash"$/ {getline; gsub(/version = |"/, ""); print; exit}' "$root/Cargo.lock")"

echo "Cargo.toml: ${cargo_v:-?}  spec: ${spec_v:-?}  Cargo.lock: ${lock_v:-?}  tag: ${tag_version:-(no tag)}" >&2

rc=0
for pair in "Cargo.toml:$cargo_v" "pidash.spec:$spec_v" "Cargo.lock:$lock_v"; do
  name="${pair%%:*}"
  val="${pair#*:}"
  if [ -z "$val" ]; then
    echo "check-version: cannot read the version in $name" >&2
    rc=1
    continue
  fi
  if [ "$val" != "$cargo_v" ]; then
    echo "check-version: $name ($val) != Cargo.toml ($cargo_v)" >&2
    rc=1
  fi
  if [ -n "$tag_version" ] && [ "$val" != "$tag_version" ]; then
    echo "check-version: $name ($val) != tag ($tag_version)" >&2
    rc=1
  fi
done
[ "$rc" -eq 0 ] || exit 1
echo "$cargo_v"
