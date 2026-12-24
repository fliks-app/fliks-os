#!/bin/sh
# How our mpv jumps in a Matroska file with no index, cut or whole. mpv-seek.sh [mpv source]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
src=${1:-}
if [ -z "$src" ]; then
    . "$here/../../scripts/mpv-source.sh"
    tmp=$(mktemp -d)
    trap 'rm -rf "${tmp:?}"' EXIT
    mpv_checkout "$tmp/mpv"
    src=$tmp/mpv
fi
docker build --progress=plain --build-context "mpv=$src" "$here/mpv-seek"
echo "mpv seek: ok"
