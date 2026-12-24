#!/bin/sh
# Raspberry Pi versions of Buildroot packages: pins.sh BUILDROOT_DIR
set -eu
cd "$1"

# Raspberry Pi's FFmpeg (HEVC through V4L2 requests), tag pios/8%7.1.6-0+deb13u1+rpt1.
ff=34e4fa4c2ae4906626f2c860cce534da52ed3adf
rm package/ffmpeg/0*.patch
echo "sha256  f73535b636409a5b8e6f104a956c55d78d46e5a6aa5ca528f1cbd681fe87d6c1  ffmpeg-$ff.tar.gz" >> package/ffmpeg/ffmpeg.hash
sed -i \
	-e "s|^FFMPEG_VERSION = .*|FFMPEG_VERSION = $ff|" \
	-e 's|^FFMPEG_SOURCE = .*|FFMPEG_SOURCE = ffmpeg-$(FFMPEG_VERSION).tar.gz|' \
	-e 's|^FFMPEG_SITE = .*|FFMPEG_SITE = $(call github,RPi-Distro,ffmpeg,$(FFMPEG_VERSION))|' \
	-e '/^FFMPEG_EXTRA_DOWNLOADS/,/^$/d' \
	-e '/^define FFMPEG_APPLY_POSTPROC_PATCH/,/^endef/c\
define FFMPEG_APPLY_RPI_PATCHES\
	$(APPLY_PATCHES) $(@D) $(@D)/debian/patches\
endef' \
	-e 's|^FFMPEG_PRE_PATCH_HOOKS += .*|FFMPEG_POST_PATCH_HOOKS += FFMPEG_APPLY_RPI_PATCHES\
FFMPEG_DEPENDENCIES += udev|' \
	package/ffmpeg/ffmpeg.mk

# Firmware and overlays of the stable branch (kernel 6.18).
fw=12eeaa12865869b07db760f4bbb7507ec6f1976c
sed -i "s|^RPI_FIRMWARE_VERSION = .*|RPI_FIRMWARE_VERSION = $fw|" package/rpi-firmware/rpi-firmware.mk
echo "sha256  4de4f38b8b383efb4d739bb40f92b7c89698cd8a737957001d6d0c261c3b6d2a  rpi-firmware-$fw.tar.gz" >> package/rpi-firmware/rpi-firmware.hash

# The versions behind the pinned commits, for the CVE check; the kernel's is pi4_defconfig's commit.
sed -i 's|^FFMPEG_CPE_ID_VENDOR = .*|&\nFFMPEG_CPE_ID_VERSION = 7.1.6|' package/ffmpeg/ffmpeg.mk
sed -i 's|^LINUX_CPE_ID_PREFIX = .*|&\nLINUX_CPE_ID_VERSION = 6.18.70|' linux/linux.mk
