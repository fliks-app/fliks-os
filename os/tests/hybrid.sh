#!/bin/sh
# A Pi 3 starts from the MBR entry of its hybrid table: growing /data must keep it.
# hybrid.sh [IMAGE], by default the pi3 release image. Works on a copy; needs Docker and sfdisk.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
image=${1:-${BR_CACHE:-$HOME/.cache/fliks-os/buildroot}/output-pi3-release/images/sdcard.img}
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
cp "$image" "$t/disk.img"

# The four MBR entries.
mbr() { od -An -v -tx1 -j446 -N64 "$t/disk.img" | tr -d ' \n'; }
# Partition 1 of the GPT: its first sector and size.
first=$(sfdisk -d "$t/disk.img" | sed -n 's/.*start= *\([0-9]*\), size= *\([0-9]*\),.*name="select".*/\1 \2/p')
le() { od -An -v -tu4 -j"$1" -N4 "$t/disk.img" | tr -d ' '; }
boot_entry() {
	for at in 446 462 478 494; do
		[ "$(od -An -tx1 -j$((at + 4)) -N1 "$t/disk.img" | tr -d ' ')" != 0c ] || { echo "$(le $((at + 8))) $(le $((at + 12)))"; return; }
	done
}
[ "$(boot_entry)" = "$first" ] || { echo "FAIL no MBR entry for the first partition" >&2; exit 1; }
before=$(mbr)
size() { sfdisk -d "$t/disk.img" | sed -n 's/.*size= *\([0-9]*\),.*name="data".*/\1/p'; }
small=$(size)

truncate -s 4G "$t/disk.img" # a bigger card
docker build -q -t fliks-os-repart:trixie - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends systemd-repart && rm -rf /var/lib/apt/lists/*
DOCKER
docker run --rm --user "$(id -u):$(id -g)" -v "$t:/t" -v "$os/board/common/rootfs/etc/repart.d:/d:ro" \
	fliks-os-repart:trixie systemd-repart --dry-run=no --definitions=/d /t/disk.img

[ "$(size)" -gt "$small" ] || { echo "FAIL /data did not grow" >&2; exit 1; }
[ "$(mbr)" = "$before" ] || { echo "FAIL the MBR changed" >&2; exit 1; }
echo "ok   /data grew, the MBR entry is kept"
