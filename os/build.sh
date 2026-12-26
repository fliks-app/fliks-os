#!/bin/sh
# Builds the SD image in Docker: os/build.sh DEVICE [release|dev] [make targets]
#   FLIKS_APP_BINARY=binary  FLIKS_VERSION=x.y.z  FLIKS_UPDATE_PUBKEY=update.pub
#   FLIKS_UPDATE_SPARE_PUBKEY=update.pub (release)  FLIKS_SSH_KEY=key.pub (dev)
#   FLIKS_FETCH_BINARY=binary (the update fetcher)  FLIKS_STORAGE_BINARY=binary (disks and network folders)  FLIKS_FIND_BINARY=binary (finds them)
# The target `sbom` prints the CycloneDX list of what the image holds.
# The target `base` builds all but our own packages and the file system.
# A release image needs the app, the fetcher, the storage helper, both keys and the version.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(dirname "$here")
cache=${BR_CACHE:-$HOME/.cache/fliks-os/buildroot}
device=${1:-}
[ -f "$here/configs/${device}_defconfig" ] || { echo "usage: build.sh DEVICE [release|dev] [targets]" >&2; exit 1; }
shift
variant=${1:-release}
[ $# -eq 0 ] || shift
br=2026.11
sha=55ca95e9c864403ebd87e346110a68d8c079644e9922cd886872674e4797d616

mkdir -p "$cache/dl" "$cache/ccache"
tarball=$cache/buildroot-$br.tar.xz
[ -f "$tarball" ] || wget -qO "$tarball" "https://buildroot.org/downloads/buildroot-$br.tar.xz"
echo "$sha  $tarball" | sha256sum -c --quiet
# A fresh pinned tree each time the pins change.
pins=$here/board/common/pins.sh
[ ! -f "$here/board/$device/pins.sh" ] || pins="$pins $here/board/$device/pins.sh"
# shellcheck disable=SC2086
stamp=$br-$device-$(cat $pins "$repo/scripts/mpv-source.sh" | sha256sum | cut -c1-12)
src=$cache/src-$stamp
if [ ! -d "$src" ]; then
	rm -rf "$src.tmp" && mkdir -p "$src.tmp"
	tar -xf "$tarball" -C "$src.tmp" --strip-components=1
	for p in $pins; do sh "$p" "$src.tmp"; done
	mv "$src.tmp" "$src"
fi

image=fliks-os-buildroot:trixie-$device
extra=$(cat "$here/board/$device/container" 2>/dev/null || true)
docker build -q -t "$image" --build-arg EXTRA="$extra" - < "$here/Dockerfile" >/dev/null

name=fliks-os-buildroot${BR_CACHE:+-$(basename "$BR_CACHE")}
out=$cache/output-$device-$variant
mkdir -p "$out"
# A first build starts from the packages of the other variant.
for o in "$cache/output-$device-"*; do
	[ ! -f "$out/pieces.json" ] && [ -f "$o/pieces.json" ] && [ -z "$(docker ps -q -f "name=^$name-${o##*/output-}$")" ] || continue
	echo "starting from ${o##*/}"
	"$here/scripts/slim-base.sh" "$o" "$out"
done

set -- "$device" "$variant" "$@"
# The same path for every output folder: programs keep it, and are moved from one to the other.
mounts="-v $repo:/repo:ro -v $src:/buildroot -v $cache:/cache -v $out:/out"
env="-e FLIKS_IMAGE=$device -e FLIKS_VERSION=${FLIKS_VERSION:-}"
for v in FLIKS_APP_BINARY FLIKS_FETCH_BINARY FLIKS_STORAGE_BINARY FLIKS_FIND_BINARY FLIKS_UPDATE_PUBKEY FLIKS_UPDATE_SPARE_PUBKEY FLIKS_SSH_KEY FLIKS_LICENSES; do
	eval "f=\${$v:-}"
	[ -n "$f" ] || continue
	mounts="$mounts -v $(readlink -f "$f"):/input/$v:ro"
	env="$env -e $v=/input/$v"
done
# shellcheck disable=SC2086
exec docker run --rm --name "$name-$device-$variant" --user "$(id -u):$(id -g)" \
	-e HOME=/cache/home -e BR2_DL_DIR=/cache/dl -e BR2_CCACHE_DIR=/cache/ccache \
	-e BR2_JLEVEL="${BR2_JLEVEL:-4}" $env $mounts "$image" \
	nice -n 19 sh /repo/os/in-container.sh "$@"
