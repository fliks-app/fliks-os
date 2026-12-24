#!/bin/sh
# Plays every title of the bench server on the box and writes one line each to results.tsv.
#   play-all.sh [--seconds N] [--only TEXT] [--report FILE]; titles already in the report are skipped
# The box is taken for 14 minutes at a time and gets its own app back in between.
exec python3 -I "$(cd "$(dirname "$0")" && pwd)/bench.py" play "$@"
