#!/usr/bin/env bash
# Decides whether a pull request needs the RPM test build (rpm-build.yml, about 8 min).
#
# A plain path filter does not work: every pull request that changes the product bumps the
# version in Cargo.toml, Cargo.lock and pidash.spec (+ %changelog) and would trigger the
# build. Changes to version and changelog alone do not count here.
#
# Prints "true" if any of these changed compared to the base:
#   * packaging/, scripts/, .github/ (in the spec: only outside Version: and %changelog)
#   * the dependencies (cargo-deps-hash.sh)
#   * web/: files added, deleted or renamed (the spec installs from there); changes to
#     the content alone do not count
# On master the test build always runs (ci.yml), independent of this script.
#
# Usage: rpm-proof-needed.sh BASE-REF     Output: true|false (reason on stderr)
set -euo pipefail

base="${1:?rpm-proof-needed.sh BASE-REF}"
here="$(cd "$(dirname "$0")" && pwd)"
git rev-parse --verify --quiet "${base}^{commit}" >/dev/null \
  || { echo "rpm-proof-needed: base '$base' not found" >&2; exit 1; }

yes() { echo "RPM test build needed: $1" >&2; echo true; exit 0; }

files="$(git diff --name-only "$base" HEAD -- packaging scripts .github \
  ':(exclude)packaging/rpm/pidash.spec')"
[ -z "$files" ] || yes "$(head -n 3 <<< "$files" | tr '\n' ' ')"

files="$(git diff --name-only --diff-filter=ADR "$base" HEAD -- web)"
[ -z "$files" ] || yes "web/: files added/deleted/renamed"

spec_core() { git show "$1:packaging/rpm/pidash.spec" | sed -e '/^%changelog/,$d' -e '/^Version:/d'; }
a="$(spec_core "$base")"
b="$(spec_core HEAD)"
[ "$a" = "$b" ] || yes "pidash.spec (more than Version/%changelog)"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
for f in Cargo.toml Cargo.lock; do git show "$base:$f" > "$tmp/$f"; done
mkdir "$tmp/head"
for f in Cargo.toml Cargo.lock; do git show "HEAD:$f" > "$tmp/head/$f"; done
a="$(bash "$here/cargo-deps-hash.sh" "$tmp")"
b="$(bash "$here/cargo-deps-hash.sh" "$tmp/head")"
[ "$a" = "$b" ] || yes "dependencies/manifest changed"

echo "RPM test build not needed: no packaging or dependency change" >&2
echo false
