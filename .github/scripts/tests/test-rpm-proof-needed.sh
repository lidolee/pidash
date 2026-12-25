#!/usr/bin/env bash
# Test for rpm-proof-needed.sh (runs in the CI job `hygiene`): which changes of a pull request
# build the packages and play the updates end to end.
set -euo pipefail

root="$(cd "$(dirname "$0")/../../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fail=0

# The files the script looks at, in a repository of its own.
cd "$tmp"
git init -q .
mkdir -p .github/scripts packaging/rpm tests/packaging/repo web src
cp "$root"/.github/scripts/{rpm-proof-needed,cargo-deps-hash}.sh .github/scripts/
cp "$root"/Cargo.{toml,lock} .
cp "$root/packaging/rpm/pidash.spec" packaging/rpm/
touch tests/packaging/{test-repo,test-update,repo/device}.sh web/a.js src/main.rs
save() { git add -A && git -c user.name=test -c user.email=test@example.invalid commit -q -m "$1"; }
save base
base="$(git rev-parse HEAD)"

# <true|false> <name> <command that changes something>
check() {
  local want=$1 name=$2 got; shift 2
  "$@"; save "$name"
  got="$(bash .github/scripts/rpm-proof-needed.sh "$base" 2>/dev/null)"
  if [ "$got" = "$want" ]; then echo "ok   - $name: $got"; else echo "FAIL - $name: $got"; fail=1; fi
  git reset -q --hard "$base"
}
# shellcheck disable=SC2329  # called by check
edit() { echo "# changed" >>"$1"; }
check false "the program" edit src/main.rs
check false "content of a page" edit web/a.js
check false "a new version" sed -i 's/^Version: .*/Version: 99.0.0/' packaging/rpm/pidash.spec
check false "a script test that runs on its own" edit tests/packaging/test-update.sh
check true "a new page" touch web/b.js
check true "the spec" sed -i 's/^%install$/%install\ntrue/' packaging/rpm/pidash.spec
check true "a build script" edit .github/scripts/cargo-deps-hash.sh
check true "the end-to-end test" edit tests/packaging/test-repo.sh
check true "its device" edit tests/packaging/repo/device.sh
exit $fail
