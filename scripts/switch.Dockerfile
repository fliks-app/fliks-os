# The Switch build: devkitPro's image by digest, and one dated nightly for std.
FROM devkitpro/devkita64@sha256:1fc388c3a0d34bd2045a6dadcb1020e069d5f876a187fd705de14b4440c00282
ENV RUSTUP_HOME=/opt/rust/rustup \
    PATH=/opt/rust/cargo/bin:/opt/devkitpro/devkitA64/bin:/opt/devkitpro/tools/bin:/usr/local/bin:/usr/bin:/bin \
    CC_aarch64_nintendo_switch_libnx=aarch64-none-elf-gcc \
    AR_aarch64_nintendo_switch_libnx=aarch64-none-elf-ar \
    CFLAGS_aarch64_nintendo_switch_libnx="-march=armv8-a+crc+crypto -mtune=cortex-a57 -mtp=soft -fPIE -D__SWITCH__ -I/opt/devkitpro/libnx/include"
RUN curl -fsSL https://sh.rustup.rs | CARGO_HOME=/opt/rust/cargo sh -s -- -y --no-modify-path --profile minimal \
    --default-toolchain nightly-2027-01-01 -c rust-src
COPY switch-ffmpeg.sh /tmp/
RUN /tmp/switch-ffmpeg.sh
