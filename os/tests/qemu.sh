#!/bin/sh
# Boots a release image in QEMU and runs a test in it: qemu.sh [BOARD] [guest|storage|hosting]. Needs a finished release build.
# storage: tests/storage-guest.sh, with USB disks and a NAS (not on pi3).
# hosting: tests/hosting-guest.sh, with the server file named by FLIKS_SERVER_FILE (not on pi3).
# pi3 boots its own kernel on QEMU's raspi3b, the others a generic one. Not a test of the hardware:
# no firmware, display, Wi-Fi or Bluetooth here.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
board=${1:-pi4} suite=${2:-guest}
cache=${BR_CACHE:-$HOME/.cache/fliks-os/buildroot}
q=$cache/qemu
images=${IMAGES:-$cache/output-$board-release/images}
mkdir -p "$q"
options="-e SQUASHFS -e SQUASHFS_ZSTD -e EXT4_FS -e VIRTIO_BLK -e VIRTIO_MMIO -e VIRTIO_PCI -e VIRTIO_NET
	-e USB_XHCI_HCD -e USB_STORAGE -e VFAT_FS -e EXFAT_FS -e NTFS3_FS -e NLS_UTF8 -e CIFS -d CIFS_ALLOW_INSECURE_LEGACY
	-e NFS_FS -e NFS_V3 -e NFS_V4 -e NFS_V4_1 -e NFS_V4_2 -d ROOT_NFS -d DEBUG_INFO -d NETFILTER -d WLAN -d BT -d SOUND -d DRM"
kernel=Image-$(echo "$options" | cksum | cut -d' ' -f1)
if [ "$board" != pi3 ] && [ ! -f "$q/$kernel" ]; then
	docker run --rm -e options="$options" -e kernel="$kernel" --user "$(id -u):$(id -g)" -v "$cache:/cache" fliks-os-buildroot:trixie nice -n 19 sh -ec '
		rm -rf /cache/qemu/linux && mkdir -p /cache/qemu/linux
		tar -xf /cache/dl/linux/linux-*.tar.gz -C /cache/qemu/linux --strip-components=1
		cd /cache/qemu/linux
		h=/cache/output-pi4-release/host
		export ARCH=arm64 CROSS_COMPILE=aarch64-linux- PATH=$h/bin:$PATH
		# The build image has no OpenSSL headers: borrow the ones Buildroot built.
		make() { command make HOSTCC="gcc -I$h/include -L$h/lib -Wl,-rpath,$h/lib" "$@"; }
		make defconfig virt.config >/dev/null
		scripts/config $options
		make olddefconfig >/dev/null
		make -j4 Image >/dev/null
		cp arch/arm64/boot/Image "/cache/qemu/$kernel"
		cd / && rm -rf /cache/qemu/linux'
fi
cp "$images/sdcard.img" "$q/disk.img"
truncate -s 4G "$q/disk.img"   # a bigger card: the data partition must grow
(echo "#guest"; cat "$os/tests/$([ "$suite" = guest ] || echo "$suite-")guest.sh") > "$q/guest.sh"
truncate -s 1M "$q/guest.sh"
docker build -q -t fliks-os-qemu:trixie - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends qemu-system-arm \
	samba dosfstools exfatprogs ntfs-3g e2fsprogs fdisk netbase rpcbind nfs-ganesha nfs-ganesha-mem && rm -rf /var/lib/apt/lists/*
DOCKER
run_cmd() { # guest-side command finding and running the script, then the kernel command line
	printf "root=PARTLABEL=rootA rootfstype=squashfs ro rootwait console=$1,115200 loglevel=4 panic=5 ${3:-} systemd.run=\"/bin/sh -c 'sleep 45; %s'\" systemd.run_success_action=poweroff systemd.run_failure_action=poweroff" \
		"$(printf %s "$2" | base64 -w0 | sed 's/.*/echo & | base64 -d | sh/')"
}
if [ "$board" = pi3 ]; then
	# One SD slot and no virtio: the script sits in the spare partition, which nothing else reads.
	spare=$(sfdisk -d "$q/disk.img" | sed -n 's/.*start= *\([0-9]*\),.*name="spare".*/\1/p')
	dd if="$q/guest.sh" of="$q/disk.img" bs=512 seek="$spare" conv=notrunc 2>/dev/null
	cp "$images/Image" "$q/Image-pi3"  # not Image: that name is the pi4 test's cached kernel
	cp "$images/bcm2710-rpi-3-b.dtb" "$q/"
	# QEMU resets the machine as soon as the watchdog is armed; its PL011 is ttyAMA1 with this DTB.
	cmd=$(run_cmd ttyAMA1 'tr -d \\000 </dev/disk/by-partlabel/spare >/run/guest.sh; sh /run/guest.sh >/dev/console 2>&1' systemd.watchdog_sec=0)
	set -- -M raspi3b -kernel /q/Image-pi3 -dtb /q/bcm2710-rpi-3-b.dtb -drive if=sd,file=/q/disk.img,format=raw
else
	# The guest script is found by its first bytes: virtio disks have no stable order.
	cmd=$(run_cmd ttyAMA0 'for d in /dev/vd?; do [ "$(head -c6 $d)" = "#guest" ] && tr -d \\000 <$d >/run/guest.sh; done; sh /run/guest.sh >/dev/ttyAMA0 2>&1')
	set -- -M virt -cpu cortex-a72 -smp 4 -m 2048 -kernel "/q/$kernel" \
		-drive if=none,file=/q/disk.img,format=raw,id=d0 -device virtio-blk-device,drive=d0 \
		-drive if=none,file=/q/guest.sh,format=raw,id=d1,readonly=on -device virtio-blk-device,drive=d1
fi
if [ "$suite" = storage ]; then
	# Root in the container for the NAS, whose folders are in memory.
	docker run --rm --name fliks-os-qemu-storage --tmpfs /nas \
		-v "$q:/q:ro" -v "$os/tests/storage-host.sh:/host.sh:ro" --tmpfs /tmp fliks-os-qemu:trixie \
		sh /host.sh "$@" -append "$cmd" | tee "$q/boot-storage.log"
	grep -q "=== end: 0 failures" "$q/boot-storage.log"
	exit
fi
log=$q/boot.log name=fliks-os-qemu
if [ "$suite" = hosting ]; then
	# A port of its own and a stick, so that what the server shows and reads can be looked at.
	log=$q/boot-hosting.log name=fliks-os-qemu-hosting
	file=$(realpath "${FLIKS_SERVER_FILE:?the server file, a squashfs}")
	"$os/tests/hosting-updates.sh" "$file" "$q/updates.img"
	truncate -s 64M "$q/stick.img"
	docker run --rm --user "$(id -u):$(id -g)" -v "$q:/q" fliks-os-qemu:trixie sh -c '/sbin/mkfs.vfat -F 32 -n STICK /q/stick.img >/dev/null'
	set -- "$@" -drive if=none,file=/server.squashfs,format=raw,id=d2,readonly=on -device virtio-blk-device,drive=d2 \
		-drive if=none,file=/q/updates.img,format=raw,id=d3,readonly=on -device virtio-blk-device,drive=d3 \
		-device qemu-xhci -drive if=none,id=u0,file=/q/stick.img,format=raw -device usb-storage,drive=u0 \
		-netdev user,id=n0 -device virtio-net-pci,netdev=n0,romfile=
elif [ "$board" != pi3 ]; then
	set -- "$@" -nic none
fi
docker run --rm --name "$name" --user "$(id -u):$(id -g)" -v "$q:/q" ${file:+-v "$file:/server.squashfs:ro"} fliks-os-qemu:trixie \
	timeout 3000 qemu-system-aarch64 "$@" -nographic -no-reboot -append "$cmd" | tee "$log"
grep -q "=== end: 0 failures" "$log"
