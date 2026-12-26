#!/bin/sh
# A Raspberry Pi starts from the MBR of the hybrid table: it lists select, bootA and bootB under their GPT numbers,
# and growing /data keeps it.
# hybrid.sh [IMAGE], by default the release image. Works on a copy; needs Docker and sfdisk.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
image=${1:-${BR_CACHE:-$HOME/.cache/fliks-os/buildroot}/output-rpi-release/images/sdcard.img}
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
cp "$image" "$t/disk.img"

# The four MBR entries.
mbr() { od -An -v -tx1 -j446 -N64 "$t/disk.img" | tr -d ' \n'; }
le() { od -An -v -tu4 -j"$1" -N4 "$t/disk.img" | tr -d ' '; }
n=0
for name in select bootA bootB; do
	at=$((446 + 16 * n)) n=$((n + 1))
	gpt=$(sfdisk -d "$t/disk.img" | sed -n "s/.*img$n : start= *\([0-9]*\), size= *\([0-9]*\),.*name=\"$name\".*/0c \1 \2/p")
	entry="$(od -An -tx1 -j$((at + 4)) -N1 "$t/disk.img" | tr -d ' ') $(le $((at + 8))) $(le $((at + 12)))"
	[ -n "$gpt" ] && [ "$entry" = "$gpt" ] || { echo "FAIL MBR entry $n is '$entry', $name is '$gpt'" >&2; exit 1; }
done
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
echo "ok   the MBR lists what a Pi starts from, and /data grew without a change to it"
