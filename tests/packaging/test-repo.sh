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
# PIDASH_OLD_REF: commit to update from. Default: the one that set the version before the present
# one, which is what devices have. Without such a commit (shallow clone) the present state.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
here="$root/tests/packaging/repo"
image="${EL10_IMAGE:-quay.io/almalinuxorg/almalinux:10}"
[ $# -gt 0 ] || set -- fresh keys old-with-youtube old-without-youtube snapcast

old="${PIDASH_OLD_REF:-$(git -C "$root" log --format=%H -G'^Version:' -- packaging/rpm/pidash.spec | sed -n 2p)}"
# A version that is not committed yet: the last commit that set one is the old version.
if [ -z "${PIDASH_OLD_REF:-}" ] && ! git -C "$root" diff --quiet HEAD -G'^Version:' -- packaging/rpm/pidash.spec; then
  old="$(git -C "$root" log -1 --format=%H -G'^Version:' -- packaging/rpm/pidash.spec)"
fi
[ -n "$old" ] || { echo "test-repo: NO OLDER VERSION in this clone, updating from the present state" >&2; old=HEAD; }
echo "== old version: $(git -C "$root" log -1 --format='%h %s' "$old")"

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
git -C "$root" archive "$old" | tar x -C "$W/old"
# The working tree, not only what is committed.
(cd "$root" && git ls-files -z --cached --others --exclude-standard | tar c --null --ignore-failed-read -T - 2>/dev/null) | tar x -C "$W/new"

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
echo "== after $SECONDS s"
exit $rc
