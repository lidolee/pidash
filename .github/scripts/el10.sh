#!/usr/bin/env bash
# EL10 container for CI jobs (runs on the RUNNER, not in the container).
#
# The single place for the almalinux:10 image (pinned by digest), the mounts and the Cargo
# environment; used by rust-checks.yml and rpm-build.yml.
#
# The build uses `docker run almalinux:10` rather than a job-level `container:` because
# actions/checkout would need Node INSIDE the container, which minimal EL10 does not have.
# This way the checkout stays on the host and only the build runs in the container.
#
#   el10.sh start <pinned|distro|msrv|tools>
#       Start the container in the background, set up build dependencies and toolchain
#       (el10-toolchain.sh) and write the cache key part
#       "<hash of rustc -vV>-<dependency hash>" to $GITHUB_OUTPUT (key=...).
#       The container keeps running for the following steps, so actions/cache/restore can
#       sit BETWEEN installing the toolchain and running Cargo (the distro's rustc version
#       is only known after dnf has run).
#       `tools` instead of a toolchain: only the container, without any setup.
#   el10.sh exec '<bash script>'
#       Run a script in the running container (bash -euo pipefail, /work). The variables named
#       in EL10_EXEC_ENV are passed on.
#   el10.sh run [docker run options ...] -- <command ...>
#       One-off container (for the RPM build): `docker run --rm ... <command>`.
#
# To reproduce locally, for example with podman:
#   EL10_ENGINE=podman EL10_ENGINE_ARGS="--security-opt label=disable" \
#     .github/scripts/el10.sh start pinned
set -euo pipefail

# Build image pinned by digest for reproducible builds. The digest is a manifest list
# (multi-arch): aarch64 runners pull the aarch64 image.
EL10_IMAGE="${EL10_IMAGE:-almalinux@sha256:5a4b41a427c9717be8f4ac2a32aa22efbae5f9124fbcb79a6765394f312acfe8}" # almalinux:10
engine="${EL10_ENGINE:-docker}"
name="${EL10_CONTAINER:-el10-ci}"
# Extra options for the container engine (only needed locally, e.g. for SELinux).
extra=()
if [ -n "${EL10_ENGINE_ARGS:-}" ]; then
  read -r -a extra <<< "$EL10_ENGINE_ARGS"
fi

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

# The container ran as root: give the files back to the runner user, for actions/cache and
# the runner's workspace cleanup. Only needed with docker (rootless podman already maps root
# in the container to the calling user).
give_back() {
  if [ "$engine" = docker ] && [ "$(id -u)" -ne 0 ]; then
    sudo chown -R "$(id -u):$(id -g)" "$root"
  fi
}

cmd="${1:-}"
if [ "$#" -gt 0 ]; then shift; fi

case "$cmd" in
  start)
    toolchain="${1:?el10.sh start <pinned|distro|msrv|tools>}"
    # Create these as the runner user BEFORE the container (root) writes to them:
    # actions/cache/restore later unpacks there as the runner user.
    mkdir -p .ci-cargo target
    # CARGO_HOME (registry) and target/ are in the mounted workspace and can be cached.
    # CARGO_INCREMENTAL=0: incremental data is useless in a fresh checkout and would only
    # bloat the cache.
    "$engine" run -d --name "$name" "${extra[@]}" \
      -v "$root":/work -w /work \
      -e CARGO_HOME=/work/.ci-cargo -e CARGO_INCREMENTAL=0 \
      "$EL10_IMAGE" sleep infinity >/dev/null
    trap give_back EXIT
    if [ "$toolchain" = tools ]; then exit 0; fi
    "$engine" exec "$name" bash /work/.github/scripts/el10-toolchain.sh "$toolchain"
    rustc_id="$("$engine" exec "$name" bash -c '. /opt/el10-ci/env.sh; rustc -vV' | sha256sum | cut -c1-16)"
    deps="$(bash .github/scripts/cargo-deps-hash.sh | cut -c1-16)"
    echo "el10: cache key part ${rustc_id}-${deps} (rustc -vV / dependencies)"
    if [ -n "${GITHUB_OUTPUT:-}" ]; then
      echo "key=${rustc_id}-${deps}" >> "$GITHUB_OUTPUT"
    fi
    ;;
  exec)
    script="${1:?el10.sh exec <bash script>}"
    trap give_back EXIT
    pass=()
    for v in ${EL10_EXEC_ENV:-}; do pass+=(-e "$v"); done
    "$engine" exec "${pass[@]}" "$name" bash -euo pipefail -c "if [ -e /opt/el10-ci/env.sh ]; then . /opt/el10-ci/env.sh; fi
$script"
    ;;
  run)
    opts=()
    while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do opts+=("$1"); shift; done
    [ "${1:-}" = "--" ] || { echo "el10.sh run: missing '--' before the command" >&2; exit 2; }
    shift
    trap give_back EXIT
    "$engine" run --rm "${extra[@]}" -v "$root":/work -w /work "${opts[@]}" "$EL10_IMAGE" "$@"
    ;;
  *)
    echo "Usage: el10.sh start <pinned|distro|msrv|tools> | exec '<script>' | run [options] -- <command>" >&2
    exit 2
    ;;
esac
