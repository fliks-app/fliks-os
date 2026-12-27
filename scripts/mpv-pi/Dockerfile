# libmpv for tests on Raspberry Pi OS only: the final image gets libplacebo 7.387 from Buildroot.
FROM fliks-cross-arm64:trixie AS build
# Same pin as fliks desktop/scripts/build-libmpv-mac.sh.
ARG LIBPLACEBO_VERSION=v7.387.0
ARG LIBPLACEBO_COMMIT=275f7dea27924cdd34ab2e6c20e448b6bc4fab65
# FFmpeg as the Pi runs it.
ARG FFMPEG=8:7.1.6-0+deb13u1+rpt1
COPY raspberrypi-archive-keyring.pgp /usr/share/keyrings/
RUN echo "deb [arch=arm64 signed-by=/usr/share/keyrings/raspberrypi-archive-keyring.pgp] http://archive.raspberrypi.com/debian trixie main" \
    > /etc/apt/sources.list.d/raspi.list \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
    git ca-certificates meson ninja-build python3 python3-jinja2 \
    libavcodec-dev:arm64=$FFMPEG libavdevice-dev:arm64=$FFMPEG libavfilter-dev:arm64=$FFMPEG libavformat-dev:arm64=$FFMPEG \
    libavutil-dev:arm64=$FFMPEG libswresample-dev:arm64=$FFMPEG libswscale-dev:arm64=$FFMPEG \
    libass-dev:arm64 libasound2-dev:arm64 libdisplay-info-dev:arm64 zlib1g-dev:arm64 \
 && printf '%s\n' "[binaries]" "c = 'aarch64-linux-gnu-gcc'" "cpp = 'aarch64-linux-gnu-g++'" "ar = 'aarch64-linux-gnu-ar'" \
    "strip = 'aarch64-linux-gnu-strip'" "pkg-config = 'pkg-config'" \
    "[host_machine]" "system = 'linux'" "cpu_family = 'aarch64'" "cpu = 'aarch64'" "endian = 'little'" > /cross.ini
RUN git clone -q --depth 1 --branch "$LIBPLACEBO_VERSION" --recurse-submodules --shallow-submodules \
    https://code.videolan.org/videolan/libplacebo.git /libplacebo \
 && [ "$(git -C /libplacebo rev-parse HEAD)" = "$LIBPLACEBO_COMMIT" ] \
 && meson setup /build/libplacebo /libplacebo --cross-file /cross.ini --buildtype=release --default-library=static \
    --prefix=/deps --libdir=lib -Dvulkan=disabled -Dopengl=enabled -Dd3d11=disabled -Dglslang=disabled -Dshaderc=disabled \
    -Dlcms=disabled -Ddovi=disabled -Dlibdovi=disabled -Ddemos=false -Dtests=false \
 && ninja -C /build/libplacebo -j4 install \
 && sed -i "s/^Libs: .*/& -lstdc++/" /deps/lib/pkgconfig/libplacebo.pc
COPY --from=mpv . /mpv
RUN PKG_CONFIG_LIBDIR=/deps/lib/pkgconfig:$PKG_CONFIG_LIBDIR meson setup /build/mpv /mpv --cross-file /cross.ini \
    --buildtype=release -Dauto_features=disabled -Dlua=disabled -Dlibmpv=true -Dcplayer=true \
    -Ddrm=enabled -Dgbm=enabled -Degl=enabled -Degl-drm=enabled -Dgl=enabled -Dalsa=enabled \
 && ninja -C /build/mpv -j4 \
 && mkdir /out && cd /build/mpv && aarch64-linux-gnu-strip -o /out/libmpv.so.2 libmpv.so.2 && aarch64-linux-gnu-strip -o /out/mpv mpv

FROM scratch
# mpv is the standalone baseline the app is compared with.
COPY --from=build /out/ /
