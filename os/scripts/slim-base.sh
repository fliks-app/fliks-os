#!/bin/sh
# Leaves of a finished `base` what an image still needs, a tenth of it: slim-base.sh OUTPUT_DIR. Not for a build to work on.
set -eu
cd "$1"
[ -f legal-info/manifest.csv ] || { echo "$1: no finished base" >&2; exit 1; }
# The stamps say what is built. The kernel is asked its version again, which takes its makefiles.
find build -mindepth 2 ! -type d ! -name '.stamp_*' ! -name '.config' ! -path 'build/buildroot-config/*' \
	! \( -path 'build/linux-[0-9c]*' \( -name 'Makefile*' -o -path '*/scripts/*' -o -path '*/include/config/*' \) \) -delete
find build -mindepth 1 -type d -empty -delete
# Put together again from per-package by each build.
rm -rf host target
