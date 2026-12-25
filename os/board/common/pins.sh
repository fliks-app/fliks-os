#!/bin/sh
# Versions every device shares: pins.sh BUILDROOT_DIR
set -eu
. "$(dirname "$(readlink -f "$0")")/../../../scripts/mpv-source.sh"
cd "$1"

# Our mpv fork, pinned in scripts/mpv-source.sh; a new pin needs its tarball hash here.
repo=${MPV_REPO#https://github.com/}
rm -f package/mpv/*.patch
sed -i \
	-e "s|^MPV_VERSION = .*|MPV_VERSION = $MPV_COMMIT|" \
	-e "s|^MPV_SITE = .*|MPV_SITE = \$(call github,${repo%/*},mpv,\$(MPV_VERSION))|" \
	-e '/-Dsdl2=/s/.*/\t# no sdl2 option in mpv 0.42/' \
	-e "s|^MPV_CPE_ID_VENDOR = .*|&\nMPV_CPE_ID_VERSION = ${MPV_VERSION%-*}|" \
	package/mpv/mpv.mk
echo "sha256  d27721285730eec712f2eb1d56e92aa8d072548ca39679aa92a3b4b541a98d98  mpv-$MPV_COMMIT.tar.gz" >> package/mpv/mpv.hash

# systemd's recipe turns user namespaces back on over our kernel fragment, and no unit needs them.
sed -i '/KCONFIG_ENABLE_OPT,CONFIG_USER_NS)/d' package/systemd/systemd.mk
