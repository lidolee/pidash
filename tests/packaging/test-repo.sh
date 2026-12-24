#!/bin/bash
# The way of an update from the release to the device, end to end with the real spec, the real
# scripts and units, real signatures, dnf and systemd. Only the program itself is a stand-in
# (repo/pidash-standin.py), so no Rust build is needed. The addresses are the real ones too: the
# device resolves lidolee.github.io and github.com to a server inside the container.
#
#   bash tests/packaging/test-repo.sh [SCENARIO...]     (default: all; see repo/device.sh)
#
# Every scenario has a device of its own, and as many as possible run at the same time. Needs
# podman and network access: the AlmaLinux mirrors, and once ffmpeg from GitHub (kept in
# ~/.cache/pidash).
#
# The version to update from is the newest older one that this clone knows: the release tag of a
# version below the present one, or the commit that set such a version, whichever is newer (the tag
# when both are the same version). PIDASH_OLD_REF names another commit.
#
# A clone that knows no older version (the first public version, a shallow clone) updates from the
# PRESENT STATE instead and says so at the start and at the end. That still proves what the
# scenarios old-* are about (installed by hand, own package source, broken version, change of
# key), but by the present updater: the way up from a version that is really older is then not
# tested. What an older version lacked (0.12.0: the WirePlumber setting, the packages pidash-ytdlp,
# pidash-ffmpeg and pidash-release, the root helper) device.sh reads from its packages.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
here="$root/tests/packaging/repo"
image="${EL10_IMAGE:-quay.io/almalinuxorg/almalinux:10}"
[ $# -gt 0 ] || set -- fresh keys old-with-youtube old-without-youtube snapcast

spec=packaging/rpm/pidash.spec
version_in() { sed -n 's/^Version:[[:space:]]*//p' | head -n 1; }
# <a> <b>: version a is lower than b
lower() { [ "$1" != "$2" ] && [ "$(printf '%s\n' "$1" "$2" | sort -V | head -n 1)" = "$1" ]; }
present="$(version_in <"$root/$spec")"
old="${PIDASH_OLD_REF:-}"
if [ -z "$old" ]; then
  old_version=
  # Tags first: of a tag and a commit with the same version, the tag is what was released.
  for ref in $(git -C "$root" tag --list 'v[0-9]*' --sort=-version:refname 2>/dev/null) \
    $(git -C "$root" log --format=%H -G'^Version:' -- "$spec" 2>/dev/null); do
    v="$(git -C "$root" show "$ref:$spec" 2>/dev/null | version_in || :)" # a tag from before this file
    { [ -n "$v" ] && lower "$v" "$present"; } || continue
    if [ -z "$old" ] || lower "$old_version" "$v"; then old=$ref; old_version=$v; fi
  done
fi
no_older="NO OLDER VERSION in this clone: old-* update from the present state ($present), not from a version before it"
if [ -n "$old" ]; then
  echo "== old version: $(git -C "$root" show "$old:$spec" | version_in), $(git -C "$root" log -1 --format='%h %s' "$old")"
else
  echo "== $no_older" >&2
  [ -z "${GITHUB_ACTIONS:-}" ] || echo "::warning title=Updates end to end::$no_older"
fi

ff="${XDG_CACHE_HOME:-$HOME/.cache}/pidash/third-party-$(uname -m)"
bash "$root/.github/scripts/third-party-tools.sh" "$ff"

W="$(mktemp -d "${TMPDIR:-/var/tmp}/pidash-repo.XXXXXX")"
name="$(basename "$W")"
# shellcheck disable=SC2329
cleanup() {
  podman ps -aq --filter "name=^$name" | xargs -r podman rm -f >/dev/null 2>&1 || :
  podman unshare rm -rf "${W:?}"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
mkdir -p "$W"/{old,new,out,log}
# The working tree, not only what is committed.
(cd "$root" && git ls-files -z --cached --others --exclude-standard | tar c --null --ignore-failed-read -T - 2>/dev/null) | tar x -C "$W/new"
if [ -n "$old" ]; then git -C "$root" archive "$old" | tar x -C "$W/old"; else cp -a "$W/new/." "$W/old/"; fi

echo "== build and sign the releases"
podman run --rm --name "$name-build" --security-opt label=disable -v "$W":/w -v "$ff":/ff:ro \
  "$image" bash /w/new/tests/packaging/repo/build.sh
podman build -q --security-opt label=disable -t pidash-test-device -f "$here/Containerfile" \
  --build-arg IMAGE="$image" "$here" >/dev/null

device() { # <scenario>
  # --privileged (still rootless): the sandbox of pidash.service needs mounts of its own.
  podman run -d --name "$name-$1" --privileged --systemd=always \
    --add-host lidolee.github.io:127.0.0.1 --add-host github.com:127.0.0.1 \
    --add-host release-assets.githubusercontent.com:127.0.0.1 \
    -v "$W":/w pidash-test-device >/dev/null
  timeout 900 podman exec "$name-$1" bash /w/new/tests/packaging/repo/device.sh "$1" || return 1
  if [ "$1" = snapcast ]; then
    podman restart -t 20 "$name-$1" >/dev/null
    timeout 300 podman exec "$name-$1" bash /w/new/tests/packaging/repo/device.sh snapcast-reboot || return 1
  fi
  podman rm -f "$name-$1" >/dev/null 2>&1
}
# systemd needs inotify instances. A user has 128 of them, containers included, and a desktop takes
# half: with too many devices at once, path units fail. So the next one starts when there is room
# for it, and a device that ran short of them anyway gets a second try alone.
free_instances() {
  echo $(($(cat /proc/sys/fs/inotify/max_user_instances) \
    - $(find /proc/[0-9]*/fd -lname 'anon_inode:inotify' 2>/dev/null | wc -l)))
}
run() { # <scenario>
  local rc=0
  device "$1" >"$W/log/$1" 2>&1 || rc=$?
  echo $rc >"$W/log/$1.rc"
}
echo "== on $# devices: $*"
running=0
for scenario; do
  while [ "$running" -gt 0 ] && [ "$(free_instances)" -lt 18 ]; do wait -n || :; running=$((running - 1)); done
  run "$scenario" & running=$((running + 1))
  sleep 8 # until it has taken what it needs
done
wait
for scenario; do
  if [ "$(cat "$W/log/$scenario.rc")" != 0 ] && grep -q '^HOST OUT OF INOTIFY' "$W/log/$scenario"; then
    echo "== $scenario: once more, alone (the host was out of inotify instances)"
    podman rm -f "$name-$scenario" >/dev/null 2>&1 || :
    run "$scenario"
  fi
done
rc=0
for scenario; do
  if [ "$(cat "$W/log/$scenario.rc")" = 0 ]; then echo "== $scenario: passed"; else echo "== $scenario: FAILED"; rc=1; fi
  cat "$W/log/$scenario"
done
[ -n "$old" ] || echo "== $no_older" >&2
echo "== after $SECONDS s"
exit $rc
