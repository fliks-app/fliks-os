#!/bin/sh
# The FFmpeg patches apply on the pinned source in the build's order: ffmpeg-patches.sh
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
pins=$os/board/rpi/pins.sh
ff=$(sed -n 's/^ff=//p' "$pins")
sum=$(sed -n 's/.*"sha256  \([0-9a-f]*\)  ffmpeg-.*/\1/p' "$pins")
# Ours are written against the Raspberry Pi's tree: its patches come first.
grep -q 'FFMPEG_PRE_PATCH_HOOKS += FFMPEG_APPLY_RPI_PATCHES' "$pins"

dl=${BR_CACHE:-$HOME/.cache/fliks-os/buildroot}/dl/ffmpeg
tarball=$dl/ffmpeg-$ff.tar.gz
if [ ! -f "$tarball" ]; then
	mkdir -p "$dl"
	wget -qO "$tarball.tmp" "https://github.com/RPi-Distro/ffmpeg/archive/$ff/ffmpeg-$ff.tar.gz"
	mv "$tarball.tmp" "$tarball"
fi
echo "$sum  $tarball" | sha256sum -c --quiet

tmp=$(mktemp -d)
trap 'rm -rf "${tmp:?}"' EXIT
tar -xf "$tarball" -C "$tmp" --strip-components=1
# As Buildroot applies them: no fuzz.
apply() { patch -d "$tmp" -p1 -F0 -g0 -E -t -N -s -i "$1" || { echo "ffmpeg patches: ${1##*/} does not apply"; exit 1; }; }
while read -r name rest; do
	case $name in '' | '#'*) ;; *) apply "$tmp/debian/patches/$name" ;; esac
done < "$tmp/debian/patches/series"
for p in "$os"/board/rpi/patches/ffmpeg/*.patch; do apply "$p"; done
echo "ffmpeg patches: ok"
