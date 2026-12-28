#!/bin/sh
# Boots a release image in QEMU and runs a test in it: qemu.sh [BOARD] [SUITE], where SUITE is
# guest, raspi3b, storage, hosting, own-disk, own-disk-first or trial-data. Needs a finished release build.
# storage: tests/storage-guest.sh, with USB disks and a NAS.
# hosting: tests/hosting-guest.sh, with the server file named by FLIKS_SERVER_FILE. The only one for the board x86,
# on the image's own kernel; pc.sh starts that image as a PC does.
# own-disk: tests/own-disk-guest.sh, the card as an SD card and its twin on USB;
# own-disk-first: the same on the partitions of the first cards.
# trial-data: a system on trial whose /data does not mount restarts without touching it.
# kernel: only builds the generic kernel of the other suites; kernel-name: the name it has in the cache.
# raspi3b: the guest suite with the image's own kernel on QEMU's Pi 3, the others use a generic one, built from the
# build's kernel archive or named by QEMU_KERNEL. Not a test of the hardware:
# no firmware, display, Wi-Fi or Bluetooth here.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
board=${1:-rpi} suite=${2:-guest} machine=virt
[ "$suite" != raspi3b ] || machine=raspi3b suite=guest
cpu=aarch64 server=server-arm64 package=qemu-system-arm size=4G kvm=
if [ "$board" = x86 ]; then
	[ "$suite" = hosting ] || { echo "qemu.sh: only hosting for x86" >&2; exit 1; }
	machine=q35 cpu=x86_64 server=server-x86_64 package="qemu-system-x86 mtools" size=8G
	[ ! -w /dev/kvm ] || kvm="--device /dev/kvm --group-add $(stat -c %g /dev/kvm)"
fi
tools=fliks-os-qemu-$cpu:trixie
cache=${BR_CACHE:-$HOME/.cache/fliks-os/buildroot}
q=$cache/qemu
images=${IMAGES:-$cache/output-$board-release/images}
mkdir -p "$q"
options="-e SQUASHFS -e SQUASHFS_ZSTD -e EXT4_FS -e VIRTIO_BLK -e VIRTIO_MMIO -e VIRTIO_PCI -e VIRTIO_NET
	-e MMC -e MMC_BLOCK -e MMC_SDHCI -e MMC_SDHCI_PCI -e USB_XHCI_HCD -e USB_STORAGE -e VFAT_FS -e EXFAT_FS -e NTFS3_FS -e NLS_UTF8 -e CIFS -d CIFS_ALLOW_INSECURE_LEGACY
	-e NFS_FS -e NFS_V3 -e NFS_V4 -e NFS_V4_1 -e NFS_V4_2 -d ROOT_NFS -d DEBUG_INFO -d NETFILTER -d WLAN -d BT -d SOUND -d DRM"
kernel=
if [ -n "${QEMU_KERNEL:-}" ]; then
	kernel=Image-given
	cp "$QEMU_KERNEL" "$q/$kernel"
elif [ $machine = virt ]; then
	# The archive the build under test names, never another one lying around.
	tarball=$(sed -n 's/^BR2_LINUX_KERNEL_CUSTOM_TARBALL_LOCATION=.*\/\([^\/"]*\)"$/\1/p' "$os/configs/rpi_defconfig")
	kernel=Image-$({ cat "$os/board/common/linux-hardening.fragment"; echo "$options $tarball"; } | cksum | cut -d' ' -f1)
	[ "$suite" != kernel-name ] || { echo "$kernel"; exit 0; }
	find "$q" -maxdepth 1 -name 'Image-[0-9]*' ! -name "$kernel" -delete
fi
if [ -n "$kernel" ] && [ ! -f "$q/$kernel" ]; then
	[ -f "$cache/dl/linux/$tarball" ] || "$os/build.sh" rpi release linux-source
	docker build -q -t fliks-os-test-kernel:trixie - >/dev/null <<-'DOCKER'
		FROM debian:trixie-slim
		RUN apt-get update && apt-get install -y --no-install-recommends bc bison build-essential flex \
			gcc-aarch64-linux-gnu libssl-dev python3 && rm -rf /var/lib/apt/lists/*
	DOCKER
	docker run --rm -e options="$options" -e kernel="$kernel" -e tarball="$tarball" --user "$(id -u):$(id -g)" -v "$cache:/cache" \
		-v "$os/board/common:/common:ro" fliks-os-test-kernel:trixie nice -n 19 sh -ec '
		rm -rf /cache/qemu/linux && mkdir -p /cache/qemu/linux
		tar -xf "/cache/dl/linux/$tarball" -C /cache/qemu/linux --strip-components=1
		cd /cache/qemu/linux
		export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu-
		make defconfig virt.config >/dev/null
		scripts/config $options
		# As the box is hardened, so that its services are tried without what it leaves out.
		scripts/kconfig/merge_config.sh -m .config /common/linux-hardening.fragment >/dev/null
		make olddefconfig >/dev/null
		/common/check-linux-config.sh .config /common/linux-hardening.fragment
		make -j4 Image >/dev/null
		cp arch/arm64/boot/Image "/cache/qemu/$kernel"
		cd / && rm -rf /cache/qemu/linux'
fi
[ "$suite" != kernel ] || exit 0
cp "$images/sdcard.img" "$q/disk.img"
truncate -s $size "$q/disk.img" # a bigger card: the data partition must grow
# The guest script, after the lines given.
guest_disk() {
	name=${suite%-first}
	{
		echo "#guest"
		printf '%s\n' "$@"
		case $name in guest | own-disk) cat "$os/tests/update-guest.sh" ;; esac
		cat "$os/tests/$([ "$name" = guest ] || echo "$name-")guest.sh"
	} > "$q/guest.sh"
	truncate -s 1M "$q/guest.sh"
}
docker build -q --build-arg package="$package" -t "$tools" - >/dev/null <<'DOCKER'
FROM debian:trixie-slim
ARG package
RUN apt-get update && apt-get install -y --no-install-recommends $package ffmpeg \
	samba dosfstools exfatprogs ntfs-3g e2fsprogs fdisk netbase rpcbind nfs-ganesha nfs-ganesha-mem && rm -rf /var/lib/apt/lists/*
DOCKER
set --
if [ "$suite" = guest ]; then
	# A short film and a tune for the guest to play.
	docker run --rm --user "$(id -u):$(id -g)" -v "$q:/q" "$tools" sh -ec '
		ffmpeg -loglevel error -y -f lavfi -i testsrc2=size=160x120:rate=25 -f lavfi -i sine -t 2 -c:v libx264 -pix_fmt yuv420p -c:a aac /q/film.mkv
		ffmpeg -loglevel error -y -f lavfi -i sine -t 2 /q/music.flac'
	set -- "FILM=$(base64 -w0 < "$q/film.mkv")" "MUSIC=$(base64 -w0 < "$q/music.flac")"
fi
guest_disk "$@"
run_cmd() { # guest-side command finding and running the script, then the kernel command line
	printf "root=PARTLABEL=rootA rootfstype=squashfs ro rootwait console=$1,115200 loglevel=4 panic=5 ${3:-} systemd.run=\"/bin/sh -c 'sleep 5; %s'\" systemd.run_success_action=poweroff systemd.run_failure_action=poweroff" \
		"$(printf %s "$2" | base64 -w0 | sed 's/.*/echo & | base64 -d | sh/')"
}
if [ $machine = raspi3b ]; then
	# One SD slot and no virtio: the script sits in the spare partition, which nothing else reads.
	spare=$(sfdisk -d "$q/disk.img" | sed -n 's/.*start= *\([0-9]*\),.*name="spare".*/\1/p')
	dd if="$q/guest.sh" of="$q/disk.img" bs=512 seek="$spare" conv=notrunc 2>/dev/null
	cp "$images/Image" "$q/Image-raspi3b"
	cp "$images/bcm2710-rpi-3-b.dtb" "$q/"
	# QEMU resets the machine as soon as the watchdog is armed; its PL011 is ttyAMA1 with this DTB.
	cmd=$(run_cmd ttyAMA1 'tr -d \\000 </dev/disk/by-partlabel/spare >/run/guest.sh; sh /run/guest.sh >/dev/console 2>&1' systemd.watchdog_sec=0)
	set -- -M raspi3b -kernel /q/Image-raspi3b -dtb /q/bcm2710-rpi-3-b.dtb -drive if=sd,file=/q/disk.img,format=raw
else
	tty=ttyAMA0 disk=virtio-blk-device
	set -- -M virt -cpu cortex-a72
	if [ $machine = q35 ]; then
		tty=ttyS0 disk=virtio-blk-pci kernel=bzImage
		boot=$(sfdisk -d "$q/disk.img" | sed -n 's/.*start= *\([0-9]*\),.*name="bootA".*/\1/p')
		docker run --rm --user "$(id -u):$(id -g)" -v "$q:/q" "$tools" mcopy -n -o -i "/q/disk.img@@$((boot * 512))" ::bzImage /q/bzImage
		set -- -M q35 -accel tcg -cpu max
		[ -z "$kvm" ] || set -- -M q35 -accel kvm -cpu host
	fi
	# The guest script is found by its first bytes: virtio disks have no stable order.
	cmd=$(run_cmd $tty 'for d in /dev/vd?; do [ "$(head -c6 $d)" = "#guest" ] && tr -d \\000 <$d >/run/guest.sh; done; sh /run/guest.sh >/dev/'$tty' 2>&1')
	set -- "$@" -smp 4 -m 2048 -kernel "/q/$kernel" \
		-drive if=none,file=/q/disk.img,format=raw,id=d0 -device $disk,drive=d0 \
		-drive if=none,file=/q/guest.sh,format=raw,id=d1,readonly=on -device $disk,drive=d1
fi
if [ "${suite%-first}" = own-disk ]; then
	if [ "$suite" = own-disk-first ]; then
		# The first cards: smaller slots and no spare, so data is number 6.
		rm "$q/disk.img"
		truncate -s 720M "$q/disk.img"
		sfdisk -q "$q/disk.img" <<-TABLE
			label: gpt
			size=8M, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=select
			size=64M, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=bootA
			size=64M, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=bootB
			size=256M, type=linux, name=rootA
			size=256M, type=linux, name=rootB
			size=64M, type=ec3c1b3d-4593-4fdb-ba48-4f7bea50d2fb, name=data
		TABLE
	fi
	blocks=4096
	start() { sfdisk -d "$q/disk.img" | sed -n "s/.*start= *\([0-9]*\),.*name=\"$1\".*/\1/p"; }
	if [ "$suite" = own-disk-first ]; then
		blocks=1024
		rm -f "$q/data-first.ext4"
		docker run --rm --user "$(id -u):$(id -g)" -v "$q:/q" "$tools" \
			/sbin/mke2fs -q -t ext4 -L data -b $blocks -E root_owner=0:0 /q/data-first.ext4 64M
		for p in select:"$images/select.vfat" bootA:"$images/boot-a.vfat" bootB:"$images/boot-b.vfat" rootA:"$images/rootfs.squashfs" data:"$q/data-first.ext4"; do
			dd if="${p#*:}" of="$q/disk.img" bs=512 seek="$(start "${p%:*}")" conv=notrunc 2>/dev/null
		done
	else
		cp "$images/sdcard.img" "$q/disk.img"
	fi
	cp "$q/disk.img" "$q/twin.img"
	cp "$q/disk.img" "$q/twin.orig"
	truncate -s 4G "$q/disk.img" # a power of two, as QEMU wants of an SD card
	# The image's own root=, which no other suite tries.
	root=$(grep -o 'root=[^ ]*' "$images/cmdline-a.txt")
	cmd=$(printf %s "$cmd" | sed "s|^root=[^ ]*|$root|")" usb-storage.delay_use=0"
	set -- -M virt -cpu cortex-a72 -smp 4 -m 2048 -kernel "/q/$kernel" -nic none \
		-device sdhci-pci -drive if=none,file=/q/disk.img,format=raw,id=d0 -device sd-card,drive=d0 \
		-drive if=none,file=/q/guest.sh,format=raw,id=d1,readonly=on -device virtio-blk-device,drive=d1 \
		-device qemu-xhci -drive if=none,file=/q/twin.img,format=raw,id=t -device usb-storage,drive=t
	for phase in 1 2 3; do
		guest_disk "phase=$phase" "blocks=$blocks"
		if [ $phase = 3 ]; then
			# The superblocks e2fsck can find: the first, and its copy 128 MB further, 8 with small blocks.
			at=$(($(start data) / 2048))
			for mb in $at $((at + 8)) $((at + 128)); do dd if=/dev/zero of="$q/disk.img" bs=1M seek=$mb count=1 conv=notrunc 2>/dev/null; done
		fi
		docker run --rm --name fliks-os-qemu --user "$(id -u):$(id -g)" -v "$q:/q" "$tools" \
			timeout 1500 qemu-system-aarch64 "$@" -nographic -no-reboot -append "$cmd" | tee "$q/boot-$suite-$phase.log"
		grep -q "=== end: 0 failures" "$q/boot-$suite-$phase.log"
		cmp "$q/twin.img" "$q/twin.orig" || { echo "FAIL: the USB disk was written (phase $phase)"; exit 1; }
	done
	# ext4's magic number: the card was formatted again.
	magic=$(od -An -tx1 -j$(($(start data) * 512 + 1080)) -N2 "$q/disk.img" | tr -d ' ')
	[ "$magic" = 53ef ] || { echo "FAIL: the card's data was not erased"; exit 1; }
	echo "$suite: ok"
	exit
fi
if [ "$suite" = trial-data ]; then
	data=$(($(sfdisk -d "$q/disk.img" | sed -n 's/.*start= *\([0-9]*\),.*name="data".*/\1/p') * 512))
	# No superblock left, and the box told it is on trial.
	dd if=/dev/zero of="$q/disk.img" bs=1 seek=$((data + 1024)) count=1024 conv=notrunc 2>/dev/null
	cp "$q/disk.img" "$q/disk.orig"
	docker run --rm --name fliks-os-qemu --user "$(id -u):$(id -g)" -v "$q:/q" "$tools" \
		timeout 600 qemu-system-aarch64 "$@" -nic none -nographic -no-reboot -append "$cmd systemd.setenv=FLIKS_BOOT=/bin/true" |
		tee "$q/boot-trial-data.log"
	grep -q "Restarting system" "$q/boot-trial-data.log" || { echo "FAIL: no restart"; exit 1; }
	! grep -q "=== " "$q/boot-trial-data.log" || { echo "FAIL: the start went on"; exit 1; }
	cmp -n 67108864 -i "$data" "$q/disk.img" "$q/disk.orig" || { echo "FAIL: the data partition was written"; exit 1; }
	rm "$q/disk.orig"
	echo "trial-data: ok"
	exit
fi
if [ "$suite" = storage ]; then
	# Root in the container for the NAS, whose folders are in memory.
	docker run --rm --name fliks-os-qemu-storage --tmpfs /nas \
		-v "$q:/q:ro" -v "$os/tests/storage-host.sh:/host.sh:ro" --tmpfs /tmp "$tools" \
		sh /host.sh "$@" -append "$cmd" | tee "$q/boot-storage.log"
	grep -q "=== end: 0 failures" "$q/boot-storage.log"
	exit
fi
log=$q/boot.log name=fliks-os-qemu
if [ "$suite" = hosting ]; then
	# A port of its own and a stick, so that what the server shows and reads can be looked at.
	log=$q/boot-hosting.log name=fliks-os-qemu-hosting
	file=$(realpath "${FLIKS_SERVER_FILE:?the server file, a squashfs}")
	"$os/tests/hosting-updates.sh" "$file" "$images" "$q/updates.img" "$server"
	truncate -s 64M "$q/stick.img"
	docker run --rm --user "$(id -u):$(id -g)" -v "$q:/q" "$tools" sh -c '/sbin/mkfs.vfat -F 32 -n STICK /q/stick.img >/dev/null'
	set -- "$@" -drive if=none,file=/server.squashfs,format=raw,id=d2,readonly=on -device $disk,drive=d2 \
		-drive if=none,file=/q/updates.img,format=raw,id=d3,readonly=on -device $disk,drive=d3 \
		-device qemu-xhci -drive if=none,id=u0,file=/q/stick.img,format=raw -device usb-storage,drive=u0 \
		-netdev user,id=n0 -device virtio-net-pci,netdev=n0,romfile=
elif [ $machine = virt ]; then
	set -- "$@" -nic none
fi
# shellcheck disable=SC2086
docker run --rm --name "$name" --user "$(id -u):$(id -g)" $kvm -v "$q:/q" ${file:+-v "$file:/server.squashfs:ro"} "$tools" \
	timeout "${QEMU_TIMEOUT:-3000}" qemu-system-$cpu "$@" -nographic -no-reboot -append "$cmd" | tee "$log"
grep -q "=== end: 0 failures" "$log"
