#!/usr/bin/env bash
# Runs INSIDE the almalinux:10 container (called by el10.sh start): installs the build
# dependencies and exactly ONE Rust toolchain.
#
#   pinned  rustup (SHA256-verified) + the toolchain from rust-toolchain.toml
#           (including rustfmt and clippy), the same one used for development.
#   distro  cargo/rust from EL10 AppStream via dnf: the toolchain the RPM spec builds
#           with (BuildRequires: cargo, rust).
#   msrv    rustup + exactly the version declared as `rust-version` in Cargo.toml;
#           RUSTUP_TOOLCHAIN overrides rust-toolchain.toml.
#
# Result: /opt/el10-ci/env.sh (PATH, RUSTUP_HOME, RUSTUP_TOOLCHAIN if needed), which el10.sh
# sources before every `exec`. rustup and its proxies live under /opt, not in the cached
# CARGO_HOME=/work/.ci-cargo.
set -euo pipefail

mode="${1:?el10-toolchain.sh <pinned|distro|msrv>}"
here="$(cd "$(dirname "$0")" && pwd)"
envfile=/opt/el10-ci/env.sh
mkdir -p /opt/el10-ci
: > "$envfile"

install_rustup() {
  # Download a fixed version of rustup-init and verify its checksum instead of running
  # `curl | sh`. The checksums come from
  # static.rust-lang.org/rustup/archive/<version>/<target>/rustup-init.sha256; when
  # changing the version, update BOTH checksums along with it.
  local ver=1.29.3 arch sha
  arch="$(uname -m)"
  case "$arch" in
    aarch64) sha=9f608c142e0e38a78957d0661ba1dfaf0b6fb37184cfaa4b9a0aa57af6184282 ;;
    # x86_64 is only for local runs (the CI runners are aarch64).
    x86_64)  sha=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55 ;;
    *) echo "el10-toolchain: no rustup checksum for architecture $arch" >&2; exit 1 ;;
  esac
  curl -fsSL --retry 5 --retry-all-errors -o /tmp/rustup-init \
    "https://static.rust-lang.org/rustup/archive/${ver}/${arch}-unknown-linux-gnu/rustup-init"
  echo "${sha}  /tmp/rustup-init" | sha256sum -c -
  chmod +x /tmp/rustup-init
  # No default toolchain; the right one is installed afterwards.
  CARGO_HOME=/opt/cargo RUSTUP_HOME=/opt/rustup \
    /tmp/rustup-init -y --profile minimal --default-toolchain none --no-modify-path
  {
    echo "export RUSTUP_HOME=/opt/rustup"
    echo "export PATH=\"/opt/cargo/bin:\$PATH\""
  } >> "$envfile"
}

case "$mode" in
  pinned|msrv)
    echo "::group::Build dependencies (dnf, same as for the RPM)"
    # alsa-lib-devel + pkgconf + gcc: headers and linker for `--features audio`
    # (rodio/cpal -> alsa-sys).
    bash "$here/dnf.sh" -y install alsa-lib-devel pkgconf-pkg-config gcc >/dev/null
    cat /etc/almalinux-release
    pkg-config --modversion alsa
    echo "::endgroup::"

    if [ "$mode" = pinned ]; then
      echo "::group::Toolchain from rust-toolchain.toml (rustup, SHA256-verified)"
      install_rustup
      # rustup reads channel and components from rust-toolchain.toml in the working
      # directory (/work).
      CARGO_HOME=/opt/cargo RUSTUP_HOME=/opt/rustup /opt/cargo/bin/rustup toolchain install
    else
      # Declared minimum version: rust-version in the [package] section.
      msrv="$(awk '
        /^\[/ { in_pkg = ($0 == "[package]") }
        in_pkg && /^rust-version[[:space:]]*=/ {
          gsub(/^rust-version[[:space:]]*=[[:space:]]*"|".*$/, ""); print; exit
        }' /work/Cargo.toml)"
      [ -n "$msrv" ] || { echo "el10-toolchain: cannot read rust-version from Cargo.toml" >&2; exit 1; }
      echo "::group::MSRV toolchain ${msrv} (rust-version from Cargo.toml; rustup, SHA256-verified)"
      install_rustup
      CARGO_HOME=/opt/cargo RUSTUP_HOME=/opt/rustup \
        /opt/cargo/bin/rustup toolchain install "$msrv" --profile minimal
      echo "export RUSTUP_TOOLCHAIN=${msrv}" >> "$envfile"
    fi
    ;;
  distro)
    echo "::group::dnf: cargo/rust as in pidash.spec (BuildRequires)"
    bash "$here/dnf.sh" -y install cargo rust alsa-lib-devel pkgconf-pkg-config gcc >/dev/null
    cat /etc/almalinux-release
    pkg-config --modversion alsa
    ;;
  *)
    echo "el10-toolchain: unknown mode '$mode' (pinned|distro|msrv)" >&2
    exit 2
    ;;
esac

# shellcheck source=/dev/null  # only created at runtime, in the container
. "$envfile"
if [ "$mode" != distro ]; then rustup show active-toolchain; fi
cargo --version
rustc --version
echo "::endgroup::"
