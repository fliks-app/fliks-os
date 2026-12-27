#!/bin/sh
# Builds the fork's libmpv.so.2 for the Pi into $CROSS_CACHE/libmpv; run build-app.sh once before.
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
cache=$("$repo/scripts/cross-cache.sh")
. "$repo/scripts/mpv-source.sh"
mpv_checkout "$cache/mpv-src"
docker build --build-context "mpv=$cache/mpv-src" --output "type=local,dest=$cache/libmpv" "$repo/scripts/mpv-pi"
ls -l "$cache/libmpv/libmpv.so.2"
