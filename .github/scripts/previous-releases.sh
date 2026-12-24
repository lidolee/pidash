#!/usr/bin/env bash
# Downloads the packages of the last releases into TREE/vX.Y.Z; they stay in the package source.
#
#   previous-releases.sh TREE NEW-VERSION [COUNT]      (default: 3)
#
# Needs gh, GH_TOKEN and GITHUB_REPOSITORY.
set -euo pipefail
tree="${1:?previous-releases.sh TREE NEW-VERSION [COUNT]}"
new="v${2:?previous-releases.sh: NEW-VERSION is missing}"
count="${3:-3}"
mkdir -p "$tree"
tags="$(gh release list --repo "$GITHUB_REPOSITORY" --exclude-drafts --exclude-pre-releases --limit 100 \
  --json tagName --jq '.[].tagName')"
mapfile -t last < <(grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' <<<"$tags" | grep -vxF "$new" | sort -rV | head -n "$count")
for tag in "${last[@]}"; do
  gh release download "$tag" --repo "$GITHUB_REPOSITORY" --dir "$tree/$tag" \
    --pattern 'pidash*.rpm' --pattern 'snap*.rpm'
  echo "previous-releases: $tag: $(find "$tree/$tag" -name '*.rpm' | wc -l) packages"
done
