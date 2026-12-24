#!/bin/sh
# Fast local development loop without audio:
#
#   ./scripts/dev.sh
#
# Builds without the audio feature (no ALSA needed) and starts the server on port 8080.
# After changing HTML/CSS/JS in web/, just reload the browser: with PIDASH_DEV_STATIC
# set, the server reads every file from disk on each request.
#
# Production builds include audio (default feature):
#   cargo build --release      # needs the ALSA headers
set -e
cd "$(dirname "$0")/.."

export PIDASH_DEV_STATIC="$PWD/web"
export PORT="${PORT:-8080}"
# Do not write to /boot/firmware; settings go to a temporary file.
export PIDASH_CONFIG="${PIDASH_CONFIG:-${TMPDIR:-/tmp}/pidash-dev.toml}"

# cargo from the PATH, or from rustup's default location.
CARGO="$(command -v cargo || echo "$HOME/.cargo/bin/cargo")"

"$CARGO" build --no-default-features
echo "Dashboard:    http://localhost:$PORT/"
echo "Settings:     http://localhost:$PORT/settings"
echo "(after changes in web/ just reload the browser; Ctrl-C stops the server)"
exec ./target/debug/pidash
