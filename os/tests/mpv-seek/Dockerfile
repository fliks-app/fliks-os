FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
# mpv needs a newer libplacebo than Debian's; the same pin as scripts/mpv-pi.
ARG LIBPLACEBO_VERSION=v7.387.0
ARG LIBPLACEBO_COMMIT=275f7dea27924cdd34ab2e6c20e448b6bc4fab65
RUN apt-get update && apt-get install -y --no-install-recommends \
    gcc g++ libc6-dev git ca-certificates meson ninja-build pkg-config python3 python3-jinja2 ffmpeg mkvtoolnix \
    libass-dev zlib1g-dev libavcodec-dev libavdevice-dev libavfilter-dev libavformat-dev libavutil-dev \
    libswresample-dev libswscale-dev
RUN git clone -q --depth 1 --branch "$LIBPLACEBO_VERSION" --recurse-submodules --shallow-submodules \
    https://code.videolan.org/videolan/libplacebo.git /libplacebo \
 && [ "$(git -C /libplacebo rev-parse HEAD)" = "$LIBPLACEBO_COMMIT" ] \
 && meson setup /build-placebo /libplacebo --buildtype=release --default-library=static --prefix=/deps --libdir=lib \
    -Dvulkan=disabled -Dopengl=disabled -Dd3d11=disabled -Dglslang=disabled -Dshaderc=disabled -Dlcms=disabled \
    -Ddovi=disabled -Dlibdovi=disabled -Ddemos=false -Dtests=false \
 && ninja -C /build-placebo install \
 && sed -i "s/^Libs: .*/& -lstdc++/" /deps/lib/pkgconfig/libplacebo.pc
COPY --from=mpv . /mpv
RUN PKG_CONFIG_PATH=/deps/lib/pkgconfig meson setup /build /mpv -Dauto_features=disabled -Dlua=disabled \
    -Dlibmpv=true -Dcplayer=false -Dgl=disabled \
 && ninja -C /build
COPY check.py /
RUN python3 -u /check.py /build/libmpv.so.2
