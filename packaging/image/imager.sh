#!/usr/bin/env bash
# Compresses the image and writes `os_list.json` next to it, which makes PiDash available in
# the Raspberry Pi Imager (App Options > Content Repository > Use custom URL).
#
#   packaging/image/imager.sh IMAGE.img VERSION [https://WEB/DIRECTORY [https://WEB/ICON.png]]
#
# WEB/DIRECTORY: where the compressed image can be downloaded. Without it the script only
# compresses. Format:
# https://github.com/raspberrypi/rpi-imager/blob/main/doc/json-schema/os-list-schema.json
set -euo pipefail
img="${1:?imager.sh IMAGE.img VERSION [https://WEB/DIRECTORY [https://WEB/ICON.png]]}"
version="${2:?imager.sh: VERSION is missing}"
web="${3:-}"; web="${web%/}"
icon="${4:-$web/icon-192.png}"

if [ -n "$web" ]; then
  for url in "$web" "$icon"; do
    [[ "$url" =~ ^https://[A-Za-z0-9./_-]+$ ]] || { echo "imager.sh: not an https URL: $url" >&2; exit 1; }
  done
  [[ "$version" =~ ^[0-9.]+$ ]] || { echo "imager.sh: not a version: $version" >&2; exit 1; }
  # Both refer to the uncompressed image, so determine them before compressing.
  size="$(stat -c %s "$img")"
  sum="$(sha256sum "$img" | cut -d' ' -f1)"
fi
xz -T0 -f "$img"
[ -n "$web" ] || exit 0
[ -n "${4:-}" ] || cp "$(dirname "$0")/../../web/icons/icon-192.png" "$(dirname "$img")/"

# init_format none: the Imager does not ask for user and Wi-Fi; it would overwrite user-data.
# Wi-Fi: wifi.txt on the small partition (pidash-wifi.sh).
# devices: only what the image was tested on. For a Pi 4 it stays available as a file
# (docs/install.md).
cat >"$(dirname "$img")/os_list.json" <<JSON
{
  "os_list": [
    {
      "name": "PiDash $version",
      "description": "Prayer times, music and smart home on one screen (Raspberry Pi 5)",
      "icon": "$icon",
      "url": "$web/$(basename "$img").xz",
      "extract_size": $size,
      "extract_sha256": "$sum",
      "image_download_size": $(stat -c %s "$img.xz"),
      "release_date": "$(date -u +%F)",
      "devices": ["pi5-64bit"],
      "architecture": "armv8",
      "init_format": "none"
    }
  ]
}
JSON
