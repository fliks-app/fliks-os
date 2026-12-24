#!/bin/sh
# Frame timings of the same walk through the app, one line per scene and a capture beside it.
#   scripts/frames.sh <out dir> [runs]
# FRAMES_APP: a binary built with --features dev, signed in to a server with a few libraries.
# FRAMES_RUN: a command that runs the app with "$FLIKS_TV_SCRIPT" and prints what it says.
set -eu
[ $# -ge 1 ] || { echo "usage: $0 <out dir> [runs]" >&2; exit 2; }
out=$(mkdir -p "$1" && cd "$1" && pwd)
runs=${2:-5}
shots=${FRAMES_SHOTS:-$out}

# n times a key, then time for what it starts.
press() { i=0; while [ $i -lt "$2" ]; do printf '%s;wait %s;' "$1" "$3"; i=$((i + 1)); done; }
# Ends a scene: its timings, then what was on screen.
scene() { printf 'wait 1000;frames %s;shot %s/%s-%s.png;wait 1500;frames pause;' "$1" "$shots" "$1" "$run"; }

walk() {
    printf 'wait 7000;'
    scene home
    press down 3 700
    press right 8 350
    press left 4 350
    press up 3 700
    scene rows
    printf 'menu;wait 500;frames pause;'
    press right 1 1500
    press left 1 1500
    press right 1 1500
    scene tabs
    printf 'down;wait 1000;frames pause;'
    printf 'ok;wait 2000;'
    scene open
    printf 'back;wait 1500;'
    scene close
    press down 6 400
    press up 6 400
    scene grid
    printf 'home;wait 1500;menu;wait 500;'
    press right 7 400
    printf 'frames pause;ok;wait 1500;'
    press down 4 300
    press up 4 300
    scene settings
    printf 'quit'
}

run=1
while [ "$run" -le "$runs" ]; do
    FLIKS_TV_SCRIPT=$(walk)
    export FLIKS_TV_SCRIPT
    echo "run $run"
    if [ -n "${FRAMES_RUN:-}" ]; then sh -c "$FRAMES_RUN"; else "${FRAMES_APP:-fliks-tv}"; fi | grep -E '^(bin|frames|shot)' | grep -v '^frames pause'
    run=$((run + 1))
done
