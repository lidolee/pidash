#!/usr/bin/env bash
# dnf with retries for broken or slow mirrors (CI in the almalinux:10 container).
#
# Two failures seen in GitHub Actions:
#   * "Failed to download metadata for repo 'appstream': repomd.xml parser error": a mirror
#     returned something other than XML. dnf gives up at once; `retries` does not cover
#     metadata parse errors.
#   * A slow mirror made the installation take 20 to 26 minutes instead of about one.
#
# Options according to dnf.conf(5), dnf 4.20 on EL10:
#   * minrate=100k + timeout=30: drop a mirror that delivers <= 100 kB/s for 30 s and try
#     the next one (default minrate=1000 B/s).
#   * retries=10: the default, set explicitly.
#   * On failure: `dnf clean metadata`, a short pause, up to 4 attempts.
#
# Usage in the container: bash /work/.github/scripts/dnf.sh -y install PACKAGES...
set -uo pipefail

attempts=4
opts=(--setopt=minrate=100k --setopt=timeout=30 --setopt=retries=10)

for i in $(seq 1 "$attempts"); do
    dnf "${opts[@]}" "$@"
    rc=$?
    [ "$rc" -eq 0 ] && exit 0
    echo "dnf.sh: attempt $i/$attempts failed (exit $rc): dnf $*" >&2
    [ "$i" -lt "$attempts" ] || break
    dnf clean metadata >/dev/null 2>&1 || true
    sleep $((i * 15))
done
echo "dnf.sh: giving up after $attempts attempts" >&2
exit 1
