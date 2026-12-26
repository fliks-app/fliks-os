#!/bin/sh
# What each kind of change has built again, without building: pieces.sh. Needs Docker; Buildroot is downloaded once.
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
shared=${BR_CACHE:-$HOME/.cache/fliks-os/buildroot}
mkdir -p "$HOME/.cache"
tmp=$(mktemp -d "$HOME/.cache/pieces-test.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' INT TERM
mkdir -p "$tmp/cache-none"
cp "$shared"/buildroot-*.tar.xz "$tmp/cache-none/" 2>/dev/null || true

# build NAME [IMAGE]: what a build of this copy of the tree keeps and drops; its packages are then said to be built.
build() {
	BR_CACHE="$tmp/cache-$1" "$tmp/$1/os/build.sh" "${2:-rpi}" release show-targets > "$tmp/$1/log" 2>&1 || { cat "$tmp/$1/log"; exit 1; }
	python3 -c 'import json, pathlib, sys
out = pathlib.Path(sys.argv[1])
for f in (out / "pieces").glob("*.json"):
    n, p = f.stem, json.loads(f.read_text())
    (out / "build" / p["dir"]).mkdir(parents=True, exist_ok=True)
    (out / "per-package" / n).mkdir(parents=True, exist_ok=True)' "$tmp/cache-$1/output-${2:-rpi}-release"
}
# Each copy is another commit.
tree() {
	mkdir -p "$tmp/$1/scripts" && cp -a "$repo/os" "$tmp/$1/" && cp "$repo/scripts/mpv-source.sh" "$tmp/$1/scripts/"
	git -C "$tmp/$1" init -q && git -C "$tmp/$1" add -A
	git -C "$tmp/$1" -c user.name=test -c user.email=test@example.invalid commit -q -m "$1"
}
tree none
build none

# expect NAME "PACKAGES" COMMAND: after COMMAND in a copy of the tree, exactly PACKAGES are built again.
expect() {
	tree "$1"
	cp -a "$tmp/cache-none" "$tmp/cache-$1"
	(cd "$tmp/$1/os" && eval "$3")
	build "$1"
	got=$(sed -n 's/^pieces: .* to build: *//p' "$tmp/$1/log")
	[ "$got" = "$2" ] && echo "ok: $1" || { echo "FAILED: $1: built \"$got\", expected \"$2\""; return 1; }
}
pids=
# The PC has packages of its own.
(tree x86 && cp -a "$tmp/cache-none" "$tmp/cache-x86" && build x86 x86 && echo "ok: x86") & pids="$pids $!"
expect nothing "" "touch board/common/linux.fragment board/common/rootfs/etc/new" & pids="$pids $!"
expect option "ffmpeg mpv" "sed -i 's/MUXERS=\"spdif\"/MUXERS=\"spdif wav\"/' configs/common.fragment" & pids="$pids $!"
expect package "strace" "echo BR2_PACKAGE_STRACE=y >> configs/common.fragment" & pids="$pids $!"
expect patch "bluez-alsa bluez5_utils" "echo >> board/common/patches/bluez5_utils/0002-eir-fix-stack-overflow-in-remote-name.patch" & pids="$pids $!"
expect kernel "linux" "echo CONFIG_USB_ACM=n >> board/rpi/linux/pi4.fragment" & pids="$pids $!"
failed=0
for p in $pids; do wait "$p" || failed=1; done
exit $failed
