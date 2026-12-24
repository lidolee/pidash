#!/usr/bin/env bash
# Puts the finished programs of others that the RPM contains into a directory: yt-dlp (and
# yt-dlp.sha256, against which pidash-rpm-build.sh checks the INSTALLED file), ffmpeg, ffprobe and
# ffmpeg-LICENSE.txt. What is already there and unchanged is not downloaded again.
#
# The checksums per architecture live only here, the versions in the spec
# (%global ytdlp_version, ffmpeg_build). When changing a version, update both architectures.
# ffmpeg: use month-end builds ONLY, the project deletes daily builds after about two weeks.
#
# Usage: third-party-tools.sh OUT [aarch64|x86_64]   (default: architecture of this machine)
set -euo pipefail
mkdir -p "${1:?third-party-tools.sh OUT [ARCH]}"
out="$(realpath "$1")"
arch="${2:-$(uname -m)}"
cd "$(dirname "$0")/../.."

ffmpeg_rev=N-129398-gbfce5ca571
case "$arch" in
  aarch64)
    ytdlp_asset=yt-dlp_linux_aarch64
    ytdlp_sha=e87e9533e89fe5889abaa21f5114dfe7756d6aa6219b83551add04d48b18e483
    ffmpeg_asset="ffmpeg-${ffmpeg_rev}-linuxarm64-gpl.tar.xz"
    ffmpeg_sha=e0d7d180d3dc3217f8ad353eac6026625ddc9aec1ecc7e85ee7d941c0adcaa64
    ;;
  x86_64)
    ytdlp_asset=yt-dlp_linux
    ytdlp_sha=767ba9dce7052aa196f8b12652f433d76de128ba168966fa84b6394d5e6c6795
    ffmpeg_asset="ffmpeg-${ffmpeg_rev}-linux64-gpl.tar.xz"
    ffmpeg_sha=8240b858d18ef9a725072d457fe9042e1aa7a9d87256759fb5f845c14b9d5acb
    ;;
  *) echo "third-party-tools: nothing for architecture $arch" >&2; exit 1 ;;
esac
spec() { awk -v k="$1" '$1 == "%global" && $2 == k { print $3; exit }' packaging/rpm/pidash.spec; }
ytdlp_ver="$(spec ytdlp_version)"
ffmpeg_tag="$(spec ffmpeg_build)"

# One at a time: the directory may be a cache that several runs share.
exec 9>"$out/third-party.lock"
flock 9
want="# $ytdlp_ver $ytdlp_sha $ffmpeg_tag $ffmpeg_sha"
if [ "$(head -1 "$out/third-party.sums" 2>/dev/null)" = "$want" ] \
  && (cd "$out" && sha256sum --quiet -c third-party.sums) 2>/dev/null; then
  echo "third-party-tools: $out is up to date"
  exit 0
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
get() { curl -fsSL --retry 5 --retry-all-errors -o "$tmp/$1" "$2"; }
get yt-dlp "https://github.com/yt-dlp/yt-dlp/releases/download/${ytdlp_ver}/${ytdlp_asset}"
( cd "$tmp" && echo "${ytdlp_sha}  yt-dlp" | sha256sum -c - )
echo "$ytdlp_sha" >"$tmp/yt-dlp.sha256"

# ffmpeg: check our own pin first, then the list published by the project (must agree).
base="https://github.com/yt-dlp/FFmpeg-Builds/releases/download/${ffmpeg_tag}"
get "$ffmpeg_asset" "$base/$ffmpeg_asset"
get checksums.sha256 "$base/checksums.sha256"
( cd "$tmp" && echo "${ffmpeg_sha}  ${ffmpeg_asset}" | sha256sum -c - )
grep -qxF "${ffmpeg_sha}  ${ffmpeg_asset}" "$tmp/checksums.sha256" \
  || { echo "third-party-tools: the project's checksums.sha256 lists a different checksum" >&2; exit 1; }
tar xJf "$tmp/$ffmpeg_asset" -C "$tmp" --strip-components=1
mv "$tmp/bin/ffmpeg" "$tmp/bin/ffprobe" "$tmp/"
mv "$tmp/LICENSE.txt" "$tmp/ffmpeg-LICENSE.txt"
chmod +x "$tmp/yt-dlp" "$tmp/ffmpeg" "$tmp/ffprobe"

files=(yt-dlp yt-dlp.sha256 ffmpeg ffprobe ffmpeg-LICENSE.txt)
rm -f "$out/third-party.sums"
( cd "$tmp" && { echo "$want"; sha256sum "${files[@]}"; } >third-party.sums && mv -f "${files[@]}" "$out/" )
mv -f "$tmp/third-party.sums" "$out/"
