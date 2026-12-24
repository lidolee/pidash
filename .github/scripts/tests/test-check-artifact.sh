#!/usr/bin/env bash
# Test for check-artifact.sh with a fake gh: a job of the release takes an artifact only when
# GitHub holds, under the id the uploading job reported, exactly what that job uploaded.
#
#   bash .github/scripts/tests/test-check-artifact.sh        # exit 0 = all passed
set -u
here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../check-artifact.sh"
T="$(mktemp -d)" || exit 1
trap 'rm -rf "${T:?}"' EXIT
fail=0
check() { if [ "$2" = "$3" ]; then echo "ok   - $1"; else echo "FAIL - $1 (expected '$2', got '$3')"; fail=1; fi; }

# gh: $T/<id>.json is what GitHub knows about the artifact with that id.
mkdir "$T/bin"
cat >"$T/bin/gh" <<'FAKE'
#!/bin/bash
echo "gh $*" >>"$T/calls"
[ "$1 $2" = "api repos/someone/pidash/actions/artifacts/${2##*/}" ] || exit 2
cat "$T/${2##*/}.json" 2>/dev/null || { echo "gh: Not Found (HTTP 404)" >&2; exit 1; }
FAKE
chmod +x "$T/bin/gh"
export T PATH="$T/bin:$PATH" GH_TOKEN=x GITHUB_REPOSITORY=someone/pidash GITHUB_RUN_ID=77

A="$(printf 'a%.0s' {1..64})"; B="$(printf 'b%.0s' {1..64})"
artifact() { # <id> <name> <digest> [run] [expired]
  printf '{"id":%s,"name":"%s","digest":"sha256:%s","expired":%s,"workflow_run":{"id":%s}}\n' \
    "$1" "$2" "$3" "${5:-false}" "${4:-77}" >"$T/$1.json"
}
run() { : >"$T/out"; : >"$T/calls"; GITHUB_OUTPUT="$T/out" bash "$script" "$@" >"$T/log" 2>&1; echo $?; }
world() { rm -f "$T"/*.json; artifact 11 unsigned "$A"; artifact 12 previous "$B"; }

world
check "the artifact its job uploaded: taken, its id handed on" "0 unsigned=11" "$(run unsigned "11 $A") $(cat "$T/out")"
check "several at once" "0 unsigned=11 previous=12" "$(run unsigned "11 $A" previous "12 $B") $(tr '\n' ' ' <"$T/out" | sed 's/ $//')"
# Another job deleted the artifact and uploaded its own under the same name: a new id.
check "an id that GitHub does not know: refused" "1 " "$(run unsigned "13 $A") $(cat "$T/out")"
world; artifact 11 unsigned "$B"
check "another content under the id: refused" "1 " "$(run unsigned "11 $A") $(cat "$T/out")"
world
check "the id of another artifact of the run: refused" "1 " "$(run unsigned "12 $B") $(cat "$T/out")"
check "one of several is wrong: none is handed on" "1 " "$(run previous "12 $B" unsigned "11 $B") $(cat "$T/out")"
world; artifact 11 unsigned "$A" 78
check "an artifact of another run: refused" "1 " "$(run unsigned "11 $A") $(cat "$T/out")"
world; artifact 11 unsigned "$A" 77 true
check "an expired artifact: refused" "1 " "$(run unsigned "11 $A") $(cat "$T/out")"
world; printf '{"id":11,"name":"unsigned","expired":false,"workflow_run":{"id":77}}\n' >"$T/11.json"
check "GitHub names no digest: refused" "1 " "$(run unsigned "11 $A") $(cat "$T/out")"
world
# A job that uploaded nothing reports nothing; what it reports is never part of a command.
for said in "" "11" "11 " "$A" "11 ${A%a}" "11 ${A}a" "11 ${A^^}" "x $A" "11 $A 12" "../11 $A" "11?x=1 $A"; do
  check "reported '${said:0:24}': refused before GitHub is asked" "1 0" "$(run unsigned "$said") $(wc -l <"$T/calls")"
done
check "a name without what its job reported: refused" 1 "$(run unsigned)"
check "nothing to check: refused" 1 "$(run)"
exit $fail
