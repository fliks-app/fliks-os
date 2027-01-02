#!/bin/bash
# devkitPro's ffmpeg has http and tls but not https: its package built again with it, libavformat only.
set -euo pipefail
version=7.1
recipe=https://raw.githubusercontent.com/devkitPro/pacman-packages/5cf3a4da7665a04032565a3e788656cb485dd279/switch/ffmpeg
cd "$(mktemp -d)"
curl -fsSLO "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz"
curl -fsSLO "$recipe/ffmpeg-$version.patch"
curl -fsSLO "$recipe/tls.patch"
sha256sum -c --quiet <<SUMS
40973d44970dbc83ef302b0609f2e74982be2d85916dd2ee7472d30678a7abe6  ffmpeg-$version.tar.xz
1792380b992e3554a4abcddf0d7b395bfd8c118ac7c6e38c8f2fb0d39753a390  ffmpeg-$version.patch
57ea7ec8ed26d13d3172d0fd589b7883d22f0c180d50b7434fcc73fb2b3ab7d7  tls.patch
SUMS
tar -xf "ffmpeg-$version.tar.xz"
cd "ffmpeg-$version"
patch -Np1 -s -i "../ffmpeg-$version.patch"
patch -Np1 -s -i ../tls.patch
source "$DEVKITPRO/switchvars.sh"
flags='-D__SWITCH__ -D_GNU_SOURCE -O2 -march=armv8-a -mtune=cortex-a57 -mtp=soft -fPIC -ftls-model=local-exec'
# The PKGBUILD's own options, plus https.
./configure --prefix="$PORTLIBS_PREFIX" --enable-gpl --disable-shared --enable-static \
    --cross-prefix=aarch64-none-elf- --enable-cross-compile \
    --arch=aarch64 --cpu=cortex-a57 --target-os=horizon --enable-pic \
    --extra-cflags="$flags" --extra-cxxflags="$flags" \
    --extra-ldflags="-fPIE -L$PORTLIBS_PREFIX/lib -L$DEVKITPRO/libnx/lib" \
    --disable-runtime-cpudetect --disable-programs --disable-debug --disable-doc --disable-autodetect \
    --enable-asm --enable-neon \
    --disable-avdevice --disable-encoders --disable-muxers \
    --enable-swscale --enable-swresample --enable-network \
    --disable-protocols --enable-protocol=file,http,https,ftp,tcp,udp,rtmp,tls,httpproxy \
    --enable-zlib --enable-bzlib --enable-libass --enable-libfreetype --enable-libfribidi --enable-libdav1d \
    --enable-libnx --enable-nvtegra > /dev/null
make -s -j4 libavformat/libavformat.a
cp libavformat/libavformat.a "$PORTLIBS_PREFIX/lib/"
rm -rf "${PWD%/*}"
