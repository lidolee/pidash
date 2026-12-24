#!/usr/bin/env bash
# Dependency hash for the Cargo cache (rust-checks.yml).
#
# Hashing Cargo.lock as a whole does not work: it also contains the version of the root crate
# itself, which every release bumps. Each release would miss the cache and store a new one.
#
# So this is a SHA256 over Cargo.lock and Cargo.toml in which ONLY the root crate's own
# version line is neutralized. Everything else (dependencies, features, profiles) counts.
#
# Usage:  cargo-deps-hash.sh [DIRECTORY]   (default: repository root)
# Output: 64 hex digits on stdout.
set -euo pipefail

dir="${1:-$(cd "$(dirname "$0")/../.." && pwd)}"
toml="$dir/Cargo.toml"
lock="$dir/Cargo.lock"
[ -f "$toml" ] || { echo "cargo-deps-hash: $toml not found" >&2; exit 1; }
[ -f "$lock" ] || { echo "cargo-deps-hash: $lock not found" >&2; exit 1; }

# Name of the root crate: first name line in the [package] section.
name="$(awk '
  /^\[/ { in_pkg = ($0 == "[package]") }
  in_pkg && /^name[[:space:]]*=/ {
    gsub(/^name[[:space:]]*=[[:space:]]*"|".*$/, ""); print; exit
  }' "$toml")"
[ -n "$name" ] || { echo "cargo-deps-hash: cannot read [package] name from $toml" >&2; exit 1; }

{
  # Cargo.lock: neutralize the version line right after `name = "<root>"`.
  awk -v want="name = \"$name\"" '
    prev == want && /^version = / { print "version = \"<root>\""; prev = ""; next }
    { print; prev = $0 }' "$lock"
  echo "--- Cargo.toml ---"
  # Cargo.toml: neutralize the version line in the [package] section.
  awk '
    /^\[/ { in_pkg = ($0 == "[package]") }
    in_pkg && /^version[[:space:]]*=/ { print "version = \"<root>\""; next }
    { print }' "$toml"
} | sha256sum | cut -d' ' -f1
