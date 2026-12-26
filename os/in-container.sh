#!/bin/sh
set -eu
device=$1 variant=$2
shift 2
out=/cache/output-$device-$variant
mk() { make -C /buildroot O="$out" BR2_EXTERNAL=/repo/os "$@"; }

mkdir -p "$HOME" "$out"
cat /repo/os/configs/common.fragment "/repo/os/configs/${device}_defconfig" > "$out/defconfig.in"
case $variant in
release) [ -z "${FLIKS_SSH_KEY:-}" ] || { echo "no SSH key in a release image" >&2; exit 1; } ;;
dev) cat /repo/os/configs/dev.fragment >> "$out/defconfig.in" ;;
*) echo "variant: release or dev" >&2; exit 1 ;;
esac
mk BR2_DEFCONFIG="$out/defconfig.in" defconfig >/dev/null
# Ours are always built again: their sources change.
[ "${1:-}" = sbom ] || /repo/os/scripts/pieces.py "$out"
case ${1:-} in
# In the container: show-info names files under /repo and /buildroot.
sbom) mk -s --no-print-directory show-info | /buildroot/utils/generate-cyclonedx ;;
# All that is not ours, which rarely changes: CI keeps it, and an image then takes minutes.
base)
	# shellcheck disable=SC2046
	mk -j"$BR2_JLEVEL" $(mk -s --no-print-directory show-targets | tr ' ' '\n' | grep -vE '^(fliks|rootfs)-') host-fakeroot
	/repo/os/scripts/pieces.py "$out" legal ;;
'') mk -j"$BR2_JLEVEL"; echo "image: $out/images/sdcard.img" ;;
*) mk "$@" ;;
esac
