#!/usr/bin/env bash
# Packs extensions/sunrise-tv/ as a signed crx, which PiDash serves under /ext/pidash-tv/.
# Chrome on the wall displays fetches it from there (ExtensionSettings policy) and updates
# itself: raise `version` in the manifest first.
#
# The key determines the extension's ID and is NOT in the repository:
#   PIDASH_TV_KEY (default ~/.config/pidash-tv/pidash-tv.pem)
#
#   scripts/pack-extension-tv.sh          pack
#   scripts/pack-extension-tv.sh --check  check that the crx matches the source (CI)
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=web/ext/pidash-tv
# _locales/it joins with the next version: a changed crx needs a higher one, see the README.
FILES=(manifest.json background.js local.js wall.js sync.js frame.js sunrise.js
  _locales/en/messages.json _locales/de/messages.json)

if [ "${1:-}" != --check ]; then
  KEY=${PIDASH_TV_KEY:-$HOME/.config/pidash-tv/pidash-tv.pem}
  [ -r "$KEY" ] || { echo "Missing key: $KEY" >&2; exit 1; }
  TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
  mkdir "$TMP/pidash-tv"
  for f in "${FILES[@]}"; do install -Dm 644 "extensions/sunrise-tv/$f" "$TMP/pidash-tv/$f"; done
  google-chrome --headless=new --user-data-dir="$TMP/profile" \
    --pack-extension="$TMP/pidash-tv" --pack-extension-key="$KEY" >/dev/null 2>&1 || true
  [ -s "$TMP/pidash-tv.crx" ] || { echo "Chrome packed nothing" >&2; exit 1; }
  install -m 644 "$TMP/pidash-tv.crx" "$OUT/pidash-tv.crx"
  V=$(python3 -c 'import json; print(json.load(open("extensions/sunrise-tv/manifest.json"))["version"])')
  sed -i -E "s/(pidash-tv\.crx' version=')[^']*/\1$V/" "$OUT/updates.xml"
fi

python3 - "$OUT" "${FILES[@]}" <<'P'
import hashlib, json, re, struct, sys, zipfile
out, files = sys.argv[1], sys.argv[2:]
crx = open(f"{out}/pidash-tv.crx", "rb").read()
xml = open(f"{out}/updates.xml", encoding="utf-8").read()
bad = []
# CRX3: the header holds the first 16 bytes of the key's hash (field crx_id), which is the ID.
assert crx[:4] == b"Cr24" and struct.unpack("<I", crx[4:8])[0] == 3, "not a CRX3 file"
head = crx[12:12 + struct.unpack("<I", crx[8:12])[0]]
appid = re.search(r"appid='([a-p]{32})'", xml).group(1)
if bytes(int("".join(f"{ord(c) - 97:x}" for c in appid[i:i + 2]), 16) for i in range(0, 32, 2)) not in head:
    bad.append("the ID in updates.xml does not belong to the crx")
with zipfile.ZipFile(f"{out}/pidash-tv.crx") as z:
    names = [n for n in z.namelist() if not n.endswith("/")]   # without the directories
    if sorted(names) != sorted(files):
        bad.append(f"different files: {names}")
    for f in files:
        if f in z.namelist() and z.read(f) != open(f"extensions/sunrise-tv/{f}", "rb").read():
            bad.append(f"{f} is newer than the crx")
    version = json.loads(z.read("manifest.json"))["version"]
if f"version='{version}'" not in xml.split("<updatecheck")[1]:
    bad.append(f"updates.xml does not name version {version}")
if bad:
    sys.exit("pidash-tv.crx is out of date (run scripts/pack-extension-tv.sh):\n  " + "\n  ".join(bad))
print(f"pidash-tv {version} ok")
P
