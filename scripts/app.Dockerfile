# Build for a box (Debian trixie, whose glibc no image is older than): arm64, or amd64 with DEB and GNU given.
FROM rust:1.100-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f
ARG DEB=arm64
ARG GNU=aarch64-linux-gnu
RUN dpkg --add-architecture $DEB \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
    $([ $DEB = amd64 ] || echo gcc-$GNU g++-$GNU libc6-dev-$DEB-cross) lld pkg-config sccache \
    libmpv-dev:$DEB libdrm-dev:$DEB libgbm-dev:$DEB libegl-dev:$DEB libfontconfig-dev:$DEB \
 && rm -rf /var/lib/apt/lists/* \
 && rustup target add aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
    RUSTC_WRAPPER=sccache \
    PKG_CONFIG_ALLOW_CROSS=1 \
    PKG_CONFIG_LIBDIR=/usr/lib/$GNU/pkgconfig:/usr/share/pkgconfig
