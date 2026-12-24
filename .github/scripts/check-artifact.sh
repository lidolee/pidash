#!/usr/bin/env bash
# Is the artifact a job is about to use the one that the job before it uploaded? Any job of a
# run can delete an artifact and upload another under the same name, so a name says nothing.
# The uploading job reports the id and the SHA-256 digest of what it uploaded as its output
# (actions/upload-artifact: artifact-id, artifact-digest), which no other job can change. This
# asks GitHub what it holds under that id: the same name, the same digest, of this run. The id
# then goes to actions/download-artifact (artifact-ids), which compares what it downloads with
# the digest GitHub holds (digest-mismatch: error). An id never changes what it stands for.
#
#   check-artifact.sh NAME "ID DIGEST" [NAME "ID DIGEST"]...
#       (needs gh, jq, GH_TOKEN with actions: read, GITHUB_REPOSITORY, GITHUB_RUN_ID)
#
# Writes NAME=ID to $GITHUB_OUTPUT for the download step, and only when every artifact is right.
set -euo pipefail
: "${GITHUB_REPOSITORY:?}" "${GITHUB_RUN_ID:?}" "${GITHUB_OUTPUT:?}"
[ $# -gt 0 ] && [ $(($# % 2)) -eq 0 ] || { echo 'check-artifact.sh NAME "ID DIGEST" [NAME "ID DIGEST"]...' >&2; exit 1; }

out=()
while [ $# -gt 0 ]; do
  name="$1" said="$2"
  shift 2
  if ! [[ $said =~ ^([0-9]{1,20})\ ([0-9a-f]{64})$ ]]; then
    echo "::error::$name: its job reported no id and digest of an artifact ('$said')" >&2; exit 1
  fi
  id="${BASH_REMATCH[1]}" digest="${BASH_REMATCH[2]}"
  info="$(gh api "repos/$GITHUB_REPOSITORY/actions/artifacts/$id")" \
    || { echo "::error::$name: GitHub has no artifact $id" >&2; exit 1; }
  have="$(jq -r '[.name, .digest, (.workflow_run.id | tostring), (.expired | tostring)] | join(" ")' <<<"$info")"
  want="$name sha256:$digest $GITHUB_RUN_ID false"
  if [ "$have" != "$want" ]; then
    echo "::error::$name: artifact $id is not what its job uploaded (expected '$want', GitHub has '$have')" >&2; exit 1
  fi
  echo "check-artifact: $name is artifact $id, sha256:$digest"
  out+=("$name=$id")
done
printf '%s\n' "${out[@]}" >>"$GITHUB_OUTPUT"
