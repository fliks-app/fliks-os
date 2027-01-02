#!/bin/sh
# Builds the Switch app in Docker: scripts/build-switch.sh [cargo args]. Prints the path of fliks.nro.
# SWITCH_MPV_DIR: the output of the mpv fork's ci/build-switch.sh, built from the pin below when unset.
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
cache=${SWITCH_CACHE:-$HOME/.cache/fliks-os/switch}
target=$cache/target/$(basename "$repo")
mkdir -p "$cache/cargo" "$target"
# The cargo home and the mpv sources serve every worktree: one build at a time.
exec 9> "$cache/lock"
flock 9
image=$(docker build -q -t fliks-switch -f "$repo/scripts/switch.Dockerfile" "$repo/scripts")
mpv_commit=049f1342611bb457edcb2c4bbc4107689f678e8f
if [ -z "${SWITCH_MPV_DIR:-}" ]; then
    SWITCH_MPV_DIR=$cache/mpv/$mpv_commit
    if [ ! -d "$SWITCH_MPV_DIR" ]; then
        src=$cache/mpv/src
        rm -rf "$src" "$SWITCH_MPV_DIR.part"
        git init -q "$src"
        git -C "$src" fetch -q --depth 1 https://github.com/clementdelestre/mpv.git "$mpv_commit"
        git -C "$src" -c advice.detachedHead=false checkout -q FETCH_HEAD
        mkdir -p "$SWITCH_MPV_DIR.part"
        docker run --rm --user "$(id -u):$(id -g)" -v "$src:/mpv" -v "$SWITCH_MPV_DIR.part:/out" "$image" /mpv/ci/build-switch.sh /out >&2
        mv "$SWITCH_MPV_DIR.part" "$SWITCH_MPV_DIR"
        rm -rf "$src"
    fi
fi
# Cargo sees neither a patched registry crate nor a C library change: either starts this target over.
stamp="$image $(cat "$repo"/crates/switch/patches/*.patch "$SWITCH_MPV_DIR"/lib/*.a | sha256sum)"
if [ "$(cat "$target/.stamp" 2> /dev/null)" != "$stamp" ]; then
    rm -rf "${target:?}"/*
    echo "$stamp" > "$target/.stamp"
fi
docker run --rm --user "$(id -u):$(id -g)" \
    -v "$repo:/src:ro" -v "$cache/cargo:/cargo" -v "$target:/target" -w /src/crates/switch \
    -v "$(realpath "$SWITCH_MPV_DIR"):/mpv:ro" -e SWITCH_MPV_DIR=/mpv \
    -e CARGO_HOME=/cargo -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" \
    "$image" /src/scripts/switch-nro.sh "$@" >&2
echo "$target/fliks.nro"
