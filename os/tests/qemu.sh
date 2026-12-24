#!/bin/sh
# Boots the release image's user space in QEMU with a generic kernel and runs tests/guest.sh in it.
# Not a test of the Pi: no firmware, vc4, Wi-Fi or Bluetooth here. Needs a finished release build.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
cache=${BR_CACHE:-$HOME/.cache/fliks-os/buildroot}
q=$cache/qemu
mkdir -p "$q"
if [ ! -f "$q/Image" ]; then
	docker run --rm --user "$(id -u):$(id -g)" -v "$cache:/cache" fliks-os-buildroot:trixie nice -n 19 sh -ec '
		rm -rf /cache/qemu/linux && mkdir -p /cache/qemu/linux
		tar -xf /cache/dl/linux/linux-*.tar.gz -C /cache/qemu/linux --strip-components=1
		cd /cache/qemu/linux
		h=/cache/output-pi4-release/host
		export ARCH=arm64 CROSS_COMPILE=aarch64-linux- PATH=$h/bin:$PATH
		# The build image has no OpenSSL headers: borrow the ones Buildroot built.
		make() { command make HOSTCC="gcc -I$h/include -L$h/lib -Wl,-rpath,$h/lib" "$@"; }
		make defconfig virt.config >/dev/null
		scripts/config -e SQUASHFS -e SQUASHFS_ZSTD -e EXT4_FS -e VIRTIO_BLK -e VIRTIO_MMIO -d DEBUG_INFO -d NETFILTER -d WLAN -d BT -d SOUND -d DRM
		make olddefconfig >/dev/null
		make -j4 Image >/dev/null
		cp arch/arm64/boot/Image /cache/qemu/Image
		cd / && rm -rf /cache/qemu/linux'
fi
cp "$cache/output-pi4-release/images/sdcard.img" "$q/disk.img"
truncate -s 4G "$q/disk.img"   # a bigger card: the data partition must grow
(echo "#guest"; cat "$os/tests/guest.sh") > "$q/guest.sh"
truncate -s 1M "$q/guest.sh"
docker build -q -t fliks-os-qemu:trixie - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends qemu-system-arm && rm -rf /var/lib/apt/lists/*
DOCKER
# The guest script is found by its first bytes: virtio disks have no stable order.
run='for d in /dev/vd?; do [ "$(head -c6 $d)" = "#guest" ] && tr -d \\000 <$d >/run/guest.sh; done; sh /run/guest.sh >/dev/ttyAMA0 2>&1'
cmd="root=PARTLABEL=rootA rootfstype=squashfs ro rootwait console=ttyAMA0 loglevel=4 panic=5 systemd.run=\"/bin/sh -c 'sleep 45; $(printf %s "$run" | base64 -w0 | sed 's/.*/echo & | base64 -d | sh/')'\" systemd.run_success_action=poweroff systemd.run_failure_action=poweroff"
docker run --rm --name fliks-os-qemu --user "$(id -u):$(id -g)" -v "$q:/q" fliks-os-qemu:trixie \
	timeout 900 qemu-system-aarch64 -M virt -cpu cortex-a72 -smp 4 -m 2048 -nographic -no-reboot -nic none \
	-kernel /q/Image -append "$cmd" \
	-drive if=none,file=/q/disk.img,format=raw,id=d0 -device virtio-blk-device,drive=d0 \
	-drive if=none,file=/q/guest.sh,format=raw,id=d1,readonly=on -device virtio-blk-device,drive=d1 | tee "$q/boot.log"
grep -q "=== end: 0 failures" "$q/boot.log"
