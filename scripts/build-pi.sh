#!/bin/sh
# Builds for the Pi in Docker: scripts/build-pi.sh [cargo args], default the app, the update fetcher, the storage helper and the search of network disks.
# The result is in $(scripts/cross-cache.sh target)/aarch64-unknown-linux-gnu/$PROFILE/ (default release).
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
cache=$("$repo/scripts/cross-cache.sh")
target=$("$repo/scripts/cross-cache.sh" target)
# Shared by all worktrees: a library compiled in one is not compiled again in the next.
sccache=$HOME/.cache/fliks-os/sccache
mkdir -p "$cache/cargo" "$target" "$sccache"
image=$(docker build -q -t fliks-cross:trixie -f "$repo/scripts/pi.Dockerfile" "$repo/scripts")
[ $# -gt 0 ] || set -- -p fliks-tv -p fliks-fetch -p fliks-storage -p fliks-find
exec docker run --rm --user "$(id -u):$(id -g)" \
    -v "$repo:/src:ro" -v "$cache:/cache" -v "$target:/target" -v "$sccache:/sccache" -w /src \
    -e CARGO_HOME=/cache/cargo -e CARGO_TARGET_DIR=/target -e SCCACHE_DIR=/sccache \
    ${RUSTFLAGS:+-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="$RUSTFLAGS"} \
    "$image" cargo build --profile "${PROFILE:-release}" --locked --target aarch64-unknown-linux-gnu -j "${CARGO_BUILD_JOBS:-4}" "$@"
