#!/bin/sh
# Builds for a box in Docker: scripts/build-app.sh [cargo args], default the app, the update fetcher, the storage helper and the search of network disks.
# BOX_ARCH: aarch64 (default, the Raspberry Pi) or x86_64.
# The result is in $(scripts/cross-cache.sh target)/$BOX_ARCH-unknown-linux-gnu/$PROFILE/ (default release).
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
cache=$("$repo/scripts/cross-cache.sh")
target=$("$repo/scripts/cross-cache.sh" target)
# Shared by all worktrees: a library compiled in one is not compiled again in the next.
sccache=$HOME/.cache/fliks-os/sccache
mkdir -p "$cache/cargo" "$target" "$sccache"
arch=${BOX_ARCH:-aarch64}
case $arch in
aarch64) deb=arm64 ;;
x86_64) deb=amd64 ;;
*) echo "BOX_ARCH: aarch64 or x86_64" >&2; exit 1 ;;
esac
image=$(docker build -q -t "fliks-cross-$deb:trixie" --build-arg DEB=$deb --build-arg GNU="$arch-linux-gnu" -f "$repo/scripts/app.Dockerfile" "$repo/scripts")
[ $# -gt 0 ] || set -- -p fliks-tv -p fliks-fetch -p fliks-storage -p fliks-find
exec docker run --rm --user "$(id -u):$(id -g)" \
    -v "$repo:/src:ro" -v "$cache:/cache" -v "$target:/target" -v "$sccache:/sccache" -w /src \
    -e CARGO_HOME=/cache/cargo -e CARGO_TARGET_DIR=/target -e SCCACHE_DIR=/sccache \
    ${RUSTFLAGS:+-e CARGO_TARGET_$(echo "$arch" | tr a-z A-Z)_UNKNOWN_LINUX_GNU_RUSTFLAGS="$RUSTFLAGS"} \
    "$image" cargo build --profile "${PROFILE:-release}" --locked --target "$arch-unknown-linux-gnu" -j "${CARGO_BUILD_JOBS:-4}" "$@"
