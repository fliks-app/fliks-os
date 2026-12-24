#!/bin/sh
set -eu
device=$1 variant=$2
shift 2
out=/cache/output-$device-$variant
mk() { make -C /buildroot O="$out" BR2_EXTERNAL=/repo/os "$@"; }

mkdir -p "$HOME" "$out"
family=
case $device in pi*) family=/repo/os/configs/rpi.fragment ;; esac
cat /repo/os/configs/common.fragment $family "/repo/os/configs/${device}_defconfig" > "$out/defconfig.in"
case $variant in
release) [ -z "${FLIKS_SSH_KEY:-}" ] || { echo "no SSH key in a release image" >&2; exit 1; } ;;
dev) cat /repo/os/configs/dev.fragment >> "$out/defconfig.in" ;;
*) echo "variant: release or dev" >&2; exit 1 ;;
esac
mk BR2_DEFCONFIG="$out/defconfig.in" defconfig >/dev/null
# Local packages are only copied once: redo ours, their sources change.
rm -rf "$out"/build/fliks-app-* "$out"/build/fliks-fetch-* "$out"/build/fliks-storage-* "$out"/build/fliks-splash-*
case ${1:-} in
# In the container: show-info names files under /repo and /buildroot.
sbom) mk -s --no-print-directory show-info | /buildroot/utils/generate-cyclonedx ;;
'') mk; echo "image: $out/images/sdcard.img" ;;
*) mk "$@" ;;
esac
