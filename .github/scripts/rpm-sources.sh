#!/usr/bin/env bash
# Puts the sources of the pidash RPM into the repository root (runs on the CI runner, also
# usable locally): source tarball (git archive), the programs of others (third-party-tools.sh)
# and the public keys.
#
# Usage: rpm-sources.sh VERSION [aarch64|x86_64]   (default: architecture of this machine)
set -euo pipefail
version="${1:?rpm-sources.sh VERSION [ARCH]}"
cd "$(dirname "$0")/../.."

git archive --format=tar.gz --prefix="pidash-${version}/" -o "pidash-${version}.tar.gz" HEAD
bash .github/scripts/third-party-tools.sh . "${2:-$(uname -m)}"
bash .github/scripts/signing-keys.sh prepare .
ls -l "pidash-${version}.tar.gz" yt-dlp ffmpeg ffprobe
