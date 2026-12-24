#!/usr/bin/env bash
# Test for cargo-deps-hash.sh (runs in the CI job `hygiene`). Covers the two properties the
# cache depends on:
#   1. A mere version bump of the root crate does NOT change the hash.
#   2. Any change to a dependency (lockfile or manifest) does.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
hash_sh="$here/../cargo-deps-hash.sh"
root="$(cd "$here/../../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

fail=0
ok()   { printf 'ok   - %s\n' "$1"; }
bad()  { printf 'FAIL - %s\n' "$1"; fail=1; }

fresh() { # fresh <name>: copy Cargo.toml/Cargo.lock into a directory of its own
  mkdir -p "$tmp/$1"
  cp "$root/Cargo.toml" "$root/Cargo.lock" "$tmp/$1/"
}

name="$(awk '/^\[/ { p = ($0 == "[package]") } p && /^name[[:space:]]*=/ { gsub(/^name[[:space:]]*=[[:space:]]*"|".*$/, ""); print; exit }' "$root/Cargo.toml")"

fresh base
base="$(bash "$hash_sh" "$tmp/base")"
case "$base" in
  *[!0-9a-f]*|"") bad "hash is not a hex string: '$base'" ;;
  *) if [ "${#base}" -eq 64 ]; then ok "hash has 64 hex digits"; else bad "hash length ${#base} != 64"; fi ;;
esac

# 1) Bump only our own version (Cargo.toml AND Cargo.lock, as for a release).
fresh bump
sed -i -E '/^\[package\]/,/^\[/{s/^version[[:space:]]*=.*/version = "99.99.99"/}' "$tmp/bump/Cargo.toml"
awk -v want="name = \"$name\"" '
  prev == want && /^version = / { print "version = \"99.99.99\""; prev = ""; next }
  { print; prev = $0 }' "$root/Cargo.lock" > "$tmp/bump/Cargo.lock"
if cmp -s "$root/Cargo.lock" "$tmp/bump/Cargo.lock" || cmp -s "$root/Cargo.toml" "$tmp/bump/Cargo.toml"; then
  bad "test setup: the version bump did not change the files"
fi
if [ "$(bash "$hash_sh" "$tmp/bump")" = "$base" ]; then
  ok "version bump of the root crate: hash unchanged"
else
  bad "version bump of the root crate changed the hash"
fi

# 2a) Change the version of ONE dependency in Cargo.lock (first package != root).
fresh dep
awk -v root="name = \"$name\"" '
  !done && prev ~ /^name = / && prev != root && /^version = / {
    print "version = \"0.0.0-changed\""; done = 1; prev = $0; next }
  { print; prev = $0 }' "$root/Cargo.lock" > "$tmp/dep/Cargo.lock"
if cmp -s "$root/Cargo.lock" "$tmp/dep/Cargo.lock"; then bad "test setup: dependency not changed"; fi
if [ "$(bash "$hash_sh" "$tmp/dep")" != "$base" ]; then
  ok "changed dependency version (Cargo.lock): hash differs"
else
  bad "changed dependency version did NOT change the hash"
fi

# 2b) New package in Cargo.lock.
fresh add
printf '\n[[package]]\nname = "zzz-new"\nversion = "1.0.0"\n' >> "$tmp/add/Cargo.lock"
if [ "$(bash "$hash_sh" "$tmp/add")" != "$base" ]; then
  ok "additional package (Cargo.lock): hash differs"
else
  bad "additional package did NOT change the hash"
fi

# 2c) Manifest change outside our own version (profile, feature).
fresh toml
printf '\n[profile.dev]\nopt-level = 1\n' >> "$tmp/toml/Cargo.toml"
if [ "$(bash "$hash_sh" "$tmp/toml")" != "$base" ]; then
  ok "changed manifest (Cargo.toml): hash differs"
else
  bad "changed manifest did NOT change the hash"
fi

# 2d) A dependency that happens to have the root version still counts: only the line right
#     after name = "<root>" may be neutralized.
fresh same
printf '\n[[package]]\nname = "other"\nversion = "1.0.0"\n' >> "$tmp/same/Cargo.lock"
h1="$(bash "$hash_sh" "$tmp/same")"
sed -i '$ s/1\.0\.0/2.0.0/' "$tmp/same/Cargo.lock"
if [ "$(bash "$hash_sh" "$tmp/same")" != "$h1" ]; then
  ok "version line of another package is not neutralized"
else
  bad "version line of another package was neutralized"
fi

[ "$fail" -eq 0 ] || { echo "test-cargo-deps-hash: FAILED"; exit 1; }
echo "test-cargo-deps-hash: ok ($base)"
