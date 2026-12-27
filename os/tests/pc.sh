#!/bin/sh
# Starts the x86 release image as a PC does, UEFI, GRUB and its own kernel, in QEMU: pc.sh [IMAGES_DIR]
# The app shows its first page, then slot b is tried: reset, broken, kept. Needs Docker, sfdisk; quick with /dev/kvm.
# The picture on screen is left in $BR_CACHE/qemu/pc.png. Not a test of a real graphics chip, Wi-Fi or sound.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
cache=${BR_CACHE:-$HOME/.cache/fliks-os/buildroot}
q=$cache/qemu
images=${1:-$cache/output-x86-release/images}
mkdir -p "$q"
cp "$images/sdcard.img" "$q/pc.img"
truncate -s 8G "$q/pc.img" # a bigger disk: the data partition must grow
# The script sits in the spare partition, which nothing else reads. systemd takes a unit from the machine's firmware.
spare=$(sfdisk -d "$q/pc.img" | sed -n 's/.*start= *\([0-9]*\),.*name="spare".*/\1/p')
dd if="$os/tests/pc-guest.sh" of="$q/pc.img" bs=512 seek="$spare" conv=notrunc 2>/dev/null
credential() { printf 'type=11,value=io.systemd.credential.binary:%s=%s' "$1" "$(base64 -w0)"; }
unit=$(credential systemd.extra-unit.fliks-test.service <<'UNIT'
[Unit]
Wants=dev-disk-by\x2dpartlabel-spare.device
After=fliks-data.service dev-disk-by\x2dpartlabel-spare.device
[Service]
ExecStart=/bin/sh -c 'tr -d "\\000" < /dev/disk/by-partlabel/spare > /run/pc-guest.sh; exec sh /run/pc-guest.sh > /dev/ttyS0 2>&1'
UNIT
)
wants=$(printf '[Unit]\nWants=fliks-test.service\n' | credential systemd.unit-dropin.multi-user.target)
docker build -q -t fliks-os-qemu-pc:trixie - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends qemu-system-x86 qemu-system-modules-opengl ovmf socat && rm -rf /var/lib/apt/lists/*
DOCKER
limit=1500 kvm=
[ ! -w /dev/kvm ] || limit=240 kvm="--device /dev/kvm --group-add $(stat -c %g /dev/kvm)"
rm -f "$q/pc.png" "$q/pc.log"
# shellcheck disable=SC2016,SC2086
docker run --rm --name fliks-os-qemu-pc --user "$(id -u):$(id -g)" $kvm -e limit=$limit -e unit="$unit" -e wants="$wants" -v "$q:/q" fliks-os-qemu-pc:trixie sh -ec '
	cp /usr/share/OVMF/OVMF_VARS_4M.fd /tmp/vars.fd
	accel="-accel tcg -cpu max"; [ ! -w /dev/kvm ] || accel="-accel kvm -cpu host"
	(
		until grep -qs "^=== picture" /q/pc.log; do sleep 1; done; sleep 2
		echo "screendump /q/pc.png -f png" | socat - UNIX:/tmp/monitor >/dev/null
	) &
	timeout "$limit" qemu-system-x86_64 -M q35 $accel -smp 4 -m 2048 -nic none -display none \
		-drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd -drive if=pflash,format=raw,file=/tmp/vars.fd \
		-drive if=none,id=d0,format=raw,file=/q/pc.img -device nvme,drive=d0,serial=fliks -device virtio-vga \
		-smbios "$unit" -smbios "$wants" -monitor unix:/tmp/monitor,server,nowait -serial file:/q/pc.log' || true
tr -d '\r' < "$q/pc.log" | grep -aE '^(ok|FAIL|===)' || true
grep -aq "=== end: 0 failures" "$q/pc.log" || { echo "FAIL: see $q/pc.log"; tail -40 "$q/pc.log"; exit 1; }
