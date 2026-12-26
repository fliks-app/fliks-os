#!/bin/sh
# Leaves of a finished `base` what an image still needs, a tenth of it: slim-base.sh OUTPUT_DIR [NEW_DIR]
# With NEW_DIR, copies it there and changes nothing. The sources are gone: PACKAGE-dirclean brings them back.
set -eu
cd "$1"
# The stamps say what is built. The kernel is asked its version again, which takes its makefiles.
set -- "${2:-}" \( -name '.stamp_*' -o -name .config -o -path 'build/buildroot-config/*' \
	-o -path 'build/linux-[0-9c]*' \( -name 'Makefile*' -o -path '*/scripts/*' -o -path '*/include/config/*' \) \)
new=$1
shift
if [ -n "$new" ]; then
	mkdir -p "$new"
	rm -rf "$new/pieces" "$new/build" "$new/per-package" "$new/legal-info" "$new/images"
	# Only finished packages: the others need their sources.
	for d in build/*/.stamp_installed; do find "${d%/*}" ! -type d "$@" -print0; done | tar -c --null -T - | tar -x -C "$new"
	for d in per-package legal-info images; do [ ! -d $d ] || cp -a $d "$new/"; done
	cp -a pieces "$new/"
	exit
fi
[ -d pieces ] || { echo "$PWD: no base" >&2; exit 1; }
# An unfinished package starts again, its licences aside.
for d in build/*/; do
	[ -f "$d.stamp_installed" ] || [ "$d" = build/buildroot-config/ ] || find "$d" ! -type d ! -name .stamp_legal -delete
done
find build -mindepth 2 ! -type d ! "$@" -delete
find build -mindepth 1 -type d -empty -delete
# Put together again from per-package by each build.
rm -rf host target
