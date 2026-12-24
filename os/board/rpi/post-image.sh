#!/bin/bash
set -e
board=$(dirname "$0")
cd "$BINARIES_DIR"
cp "$TARGET_DIR/etc/fliks-device" "$TARGET_DIR/etc/fliks/release" .
printf '[all]\ntryboot_a_b=1\nboot_partition=2\n[tryboot]\nboot_partition=3\n' > autoboot.txt
# rootA and rootB by their number on the card: a name could be another disk's.
for s in a:4 b:5; do sed "s/@PART@/${s#*:}/" "$board/cmdline.txt" > "cmdline-${s%:*}.txt"; done
if [ -e "$TARGET_DIR/usr/bin/dropbear" ]; then
	sed -i 's/console=tty3/console=serial0,115200 console=tty3/' cmdline-[ab].txt
	grep -q '^enable_uart=1' rpi-firmware/config.txt || echo enable_uart=1 >> rpi-firmware/config.txt
fi
rm -f rpi-firmware/cmdline.txt
files=$(for f in *.dtb rpi-firmware/* Image; do printf '\\t\\t\\t"%s",\\n' "$f"; done)
table=gpt mbr='' select='"autoboot.txt"'
# Up to the Pi 3 the chip reads bootcode.bin from the first partition, found through an MBR entry.
if [ -f rpi-firmware/bootcode.bin ]; then
	table=hybrid mbr='partition-type = 0x0c' select="$select, \"rpi-firmware/bootcode.bin\""
fi
sed -e "s|#TABLE#|$table|" -e "s|#SELECT_MBR#|$mbr|" -e "s|#SELECT_FILES#|$select|" -e "s|#BOOT_FILES#|$files|" "$board/genimage.cfg.in" > genimage.cfg
tmp=$(mktemp -d)
rm -rf "$BUILD_DIR/genimage.tmp"
genimage --rootpath "$tmp" --tmppath "$BUILD_DIR/genimage.tmp" --inputpath . --outputpath . --config genimage.cfg
rmdir "$tmp"
