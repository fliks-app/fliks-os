#!/bin/bash
set -e
board=$(dirname "$0")
cd "$BINARIES_DIR"
cp "$TARGET_DIR/etc/fliks-device" "$TARGET_DIR/etc/fliks/release" .
cp "$board/grub.cfg" efi-part/EFI/BOOT/grub.cfg
# GRUB takes this file at 1024 bytes exactly.
{ printf '# GRUB Environment Block\nfliks_slot=a\nfliks_try=-\n'; printf '%1024s' '' | tr ' ' '#'; } | head -c 1024 > efi-part/EFI/BOOT/grubenv
cp "$board/args.cfg" args.cfg
[ ! -e "$TARGET_DIR/usr/bin/dropbear" ] || sed -i 's/console=tty3/console=ttyS0,115200 console=tty3/' args.cfg
tmp=$(mktemp -d)
rm -rf "$BUILD_DIR/genimage.tmp"
genimage --rootpath "$tmp" --tmppath "$BUILD_DIR/genimage.tmp" --inputpath . --outputpath . --config "$board/genimage.cfg"
rmdir "$tmp"
