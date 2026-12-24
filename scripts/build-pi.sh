#!/bin/sh
# Builds for the Pi in Docker: scripts/build-pi.sh [cargo args], default the app, the update fetcher and the storage helper.
# The result is in $(scripts/cross-cache.sh target)/aarch64-unknown-linux-gnu/$PROFILE/ (default release).
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
cache=$("$repo/scripts/cross-cache.sh")
target=$("$repo/scripts/cross-cache.sh" target)
image=fliks-cross:trixie
mkdir -p "$cache/cargo" "$target"
docker build -q -t "$image" -f "$repo/scripts/pi.Dockerfile" "$repo/scripts" >/dev/null
[ $# -gt 0 ] || set -- -p fliks-tv -p fliks-fetch -p fliks-storage
exec docker run --rm --user "$(id -u):$(id -g)" \
    -v "$repo:/src:ro" -v "$cache:/cache" -w /src \
    -e CARGO_HOME=/cache/cargo -e CARGO_TARGET_DIR="/cache/target/${target##*/}" \
    ${RUSTFLAGS:+-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="$RUSTFLAGS"} \
    "$image" cargo build --profile "${PROFILE:-release}" --locked --target aarch64-unknown-linux-gnu -j "${CARGO_BUILD_JOBS:-4}" "$@"
