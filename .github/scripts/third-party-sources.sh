#!/usr/bin/env bash
# Collects the source code of the GPL programs the packages contain as finished files: ffmpeg
# (pidash-ffmpeg, pidash-ytdlp) and yt-dlp (pidash-ytdlp). It is attached to each release.
#
#   third-party-sources.sh OUT
#
# Fetched by commit, which git verifies. FFmpeg-Builds contains the build scripts and the exact
# commit of every library linked into ffmpeg.
set -euo pipefail
mkdir -p "${1:?third-party-sources.sh OUT}"
out="$(realpath "$1")"
cd "$(dirname "$0")/../.."
spec() { awk -v k="$1" '$1 == "%global" && $2 == k { print $3; exit }' packaging/rpm/pidash.spec; }
short="$(sed -n 's/^ffmpeg_rev=.*-g//p' .github/scripts/third-party-tools.sh)"

ffmpeg=bfce5ca571a79b413a9e10f901f0ba23f342c6c9
[ "${ffmpeg#"$short"}" != "$ffmpeg" ] \
  || { echo "third-party-sources: commit $ffmpeg does not belong to the ffmpeg in third-party-tools.sh ($short)" >&2; exit 1; }

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fetch() { # <name> <repository> <commit or tag>
  local d="$tmp/$1"
  git init -q "$d"
  git -C "$d" fetch -q --depth 1 "https://github.com/$2.git" "$3"
  git -C "$d" archive --format=tar --prefix="$1/" FETCH_HEAD | xz -T0 >"$out/$1.source.tar.xz"
}
fetch "ffmpeg-$short" FFmpeg/FFmpeg "$ffmpeg"
fetch "ffmpeg-builds-$(spec ffmpeg_build)" yt-dlp/FFmpeg-Builds "refs/tags/$(spec ffmpeg_build)"
fetch "yt-dlp-$(spec ytdlp_version)" yt-dlp/yt-dlp "refs/tags/$(spec ytdlp_version)"
ls -l "$out"
