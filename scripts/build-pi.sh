#!/bin/sh
# Builds for the Pi in Docker: scripts/build-pi.sh [cargo args], default the app.
# The result is in $CROSS_CACHE/target/aarch64-unknown-linux-gnu/release/.
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
cache=${CROSS_CACHE:-$HOME/.cache/fliks-os/cross}
image=fliks-cross:trixie
mkdir -p "$cache/cargo" "$cache/target"
docker build -q -t "$image" -f "$repo/scripts/pi.Dockerfile" "$repo/scripts" >/dev/null
[ $# -gt 0 ] || set -- -p fliks-tv
exec docker run --rm --user "$(id -u):$(id -g)" \
    -v "$repo:/src:ro" -v "$cache:/cache" -w /src \
    -e CARGO_HOME=/cache/cargo -e CARGO_TARGET_DIR=/cache/target \
    "$image" cargo build --release --locked --target aarch64-unknown-linux-gnu -j "${CARGO_BUILD_JOBS:-4}" "$@"
