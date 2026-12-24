#!/bin/sh
# Builds for the Pi in Docker: scripts/build-pi.sh [cargo args], default the app and the update fetcher.
# The result is in $CROSS_CACHE/target/aarch64-unknown-linux-gnu/$PROFILE/ (default release).
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
cache=${CROSS_CACHE:-$HOME/.cache/fliks-os/cross}
image=fliks-cross:trixie
mkdir -p "$cache/cargo" "$cache/target"
docker build -q -t "$image" -f "$repo/scripts/pi.Dockerfile" "$repo/scripts" >/dev/null
[ $# -gt 0 ] || set -- -p fliks-tv -p fliks-fetch
exec docker run --rm --user "$(id -u):$(id -g)" \
    -v "$repo:/src:ro" -v "$cache:/cache" -w /src \
    -e CARGO_HOME=/cache/cargo -e CARGO_TARGET_DIR=/cache/target \
    ${RUSTFLAGS:+-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="$RUSTFLAGS"} \
    "$image" cargo build --profile "${PROFILE:-release}" --locked --target aarch64-unknown-linux-gnu -j "${CARGO_BUILD_JOBS:-4}" "$@"
