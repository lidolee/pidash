#!/usr/bin/env bash
# Correctness gate for all JavaScript: the inline <script> blocks in web/*.html,
# web/settings/*.html and relay/*.html, and every .js file in extensions/, relay/ and web/.
# `deno lint` runs with a small set of rules that only find real bugs (js-lint-deno.json),
# above all `no-redeclare`: a duplicate `const` keeps a whole script from loading, and
# neither `cargo clippy` nor `deno check` notices.
#
# Runs locally (./scripts/check-js.sh) and in CI.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
cfg="scripts/js-lint-deno.json"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# 1) Extract inline <script> blocks (without src=) into files. The file name encodes the
#    source and block index, so errors can be traced back.
python3 - "$tmp" web/*.html web/settings/*.html relay/*.html <<'PY'
import re, sys, os
tmp = sys.argv[1]
for html in sys.argv[2:]:
    src = open(html, encoding="utf-8").read()
    for i, m in enumerate(re.finditer(r"<script(?![^>]*\bsrc=)[^>]*>(.*?)</script>",
                                      src, re.S | re.I)):
        name = f"{html.replace(os.sep, '__')}.block{i}.js"
        with open(os.path.join(tmp, name), "w", encoding="utf-8") as fh:
            fh.write(m.group(1))
PY

# 2) Collect everything to check: the extracted blocks and the real .js files.
# web/vendor/ holds unmodified third-party libraries (hls.js, minified, verified by an
# integrity hash) and is not linted.
for d in extensions relay web; do [ -d "$d" ] || { echo "check-js: $d/ is missing" >&2; exit 1; }; done
mapfile -t units < <(find "$tmp" -name '*.js' -print; find extensions relay web -path web/vendor -prune -o -name '*.js' -print)

if [ "${#units[@]}" -eq 0 ]; then
  echo "check-js: no JavaScript found"; exit 0
fi

echo "check-js: checking ${#units[@]} scripts (inline + .js) with deno lint ($cfg)"
if ! deno lint --config "$cfg" "${units[@]}"; then
  echo "check-js: FAILED -- JavaScript errors (see above)."
  exit 1
fi
# 2b) Undefined names in the ES modules (web/settings/js/**, web/pages/**): a forgotten
#     `import` only throws a ReferenceError when the affected function runs, and the smoke
#     test runs just the top level and the init functions. So check `no-undef` for these
#     trees only, minus the browser globals Deno does not know (document, Audio) and the
#     global of the classic script next to them (PidashLiveTv).
undef="$(deno lint --config "$cfg" --rules-include=no-undef web/settings/js web/pages 2>&1 \
  | sed 's/\x1b\[[0-9;]*m//g' | grep -E '^error\[no-undef\]' \
  | grep -vE ' (document|Audio|PidashLiveTv) is not defined' || true)"
if [ -n "$undef" ]; then
  echo "$undef"
  echo "check-js: FAILED -- undefined names in the ES modules (missing import?)."
  exit 1
fi
# 3) Front-end tests: every page in web/ is really loaded in a fake DOM. That catches
#    ReferenceErrors `deno lint` cannot see. Only --allow-read, no network. Native ES
#    modules are loaded with a real import(), which also checks the import and export
#    names of the whole chain. Every *.test.ts in this directory runs.
echo "check-js: front-end tests (deno test tests/web/)"
if ! deno test --quiet --allow-read tests/web/; then
  echo "check-js: FAILED -- front-end tests (see above)."
  exit 1
fi
# 4) Unit tests of the browser extensions.
echo "check-js: extension tests (deno test extensions/youtube/ extensions/sunrise-tv/)"
if ! deno test --allow-read --quiet extensions/youtube/ extensions/sunrise-tv/; then
  echo "check-js: FAILED -- extension tests (see above)."
  exit 1
fi
# 5) Redirect page for Google sign-in (relay/index.html).
echo "check-js: redirect page (deno test relay/)"
if ! deno test --allow-read --quiet relay/; then
  echo "check-js: FAILED -- redirect page (see above)."
  exit 1
fi
# 6) Does the shipped crx match its source?
if ! ./scripts/pack-extension-tv.sh --check; then
  echo "check-js: FAILED -- extension not repacked (see above)."
  exit 1
fi
echo "check-js: ok"
