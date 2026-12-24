#!/bin/bash
# PiDash: builds the snapserver doc_root /run/pidash-snapweb from the unmodified upstream
# snapweb (/usr/share/snapweb, package snapserver) plus autoplay.js.
# Runs as ExecStartPre=+ of snapserver.service (50-pidash.conf) on EVERY start, so it picks up
# snapserver and snapweb updates; the upstream files are never modified. Everything except
# index.html is a symlink; index.html is a copy with an additional
# <script src="./autoplay.js"> before </head>.
set -eu
SRC=${PIDASH_SNAPWEB_SRC:-/usr/share/snapweb}
DST=${PIDASH_SNAPWEB_ROOT:-/run/pidash-snapweb}
JS=${PIDASH_AUTOPLAY_JS:-/usr/share/pidash/snapweb/autoplay.js}
[ -f "$SRC/index.html" ] || { echo "pidash-snapweb-root: $SRC/index.html not found" >&2; exit 1; }
[ -f "$JS" ]             || { echo "pidash-snapweb-root: $JS not found" >&2; exit 1; }
grep -q '</head>' "$SRC/index.html" || { echo "pidash-snapweb-root: no </head> in $SRC/index.html" >&2; exit 1; }
TMP=$(mktemp -d "${DST}.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
for f in "$SRC"/* ; do
  b=$(basename "$f")
  [ "$b" = index.html ] || [ "$b" = autoplay.js ] || ln -s "$(readlink -f "$f")" "$TMP/$b"
done
sed 's#</head>#<script src="./autoplay.js"></script></head>#' "$SRC/index.html" > "$TMP/index.html"
install -m 0644 "$JS" "$TMP/autoplay.js"
chmod 0755 "$TMP"
grep -q 'src="./autoplay.js"' "$TMP/index.html" || { echo "pidash-snapweb-root: injection failed" >&2; exit 1; }
rm -rf "$DST.old"; [ -e "$DST" ] && mv "$DST" "$DST.old"
mv "$TMP" "$DST"; trap - EXIT; rm -rf "$DST.old"
echo "pidash-snapweb-root: built $DST from $SRC (autoplay.js injected)"
