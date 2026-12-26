#!/bin/sh
set -eu
device=$1 variant=$2
shift 2
out=/out
mk() { make -C /buildroot O="$out" BR2_EXTERNAL=/repo/os "$@"; }

mkdir -p "$HOME"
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
# All but our packages and the file system: CI keeps it, and an image then takes minutes.
base | base-but-kernel)
	[ "$1" = base ] && skip= || skip=linux
	# By name, those only our packages need too.
	# shellcheck disable=SC2046
	mk -j"$BR2_JLEVEL" $(cd "$out/pieces" && ls -- *.json | sed 's/\.json$//' | grep -vxF "$skip")
	/repo/os/scripts/pieces.py "$out" legal ;;
kernel) mk -j"$BR2_JLEVEL" linux ;;
'') mk -j"$BR2_JLEVEL"; echo "image: output-$device-$variant/images/sdcard.img" ;;
*) mk "$@" ;;
esac
