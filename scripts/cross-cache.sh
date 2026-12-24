#!/bin/sh
# Prints the cross build cache; with "target", this worktree's own build folder in it.
# One per worktree: all are mounted at /src, and cargo would take another tree's build for its own.
set -eu
cache=${CROSS_CACHE:-$HOME/.cache/fliks-os/cross}
[ "${1:-}" = target ] || { echo "$cache"; exit; }
echo "$cache/target/$(basename "$(cd "$(dirname "$0")/.." && pwd)")"
