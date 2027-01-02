#!/bin/sh
# Inside the image, from crates/switch: patches the crates, builds, packs the .nro.
set -eu
# std takes libc from the registry and no [patch] reaches it, so the registry copies are patched: this CARGO_HOME serves the Switch only.
cargo fetch --locked -Zjson-target-spec -Zbuild-std=std,panic_abort --target aarch64-nintendo-switch-libnx.json
patched() {
    name=$1-$2
    crate=$(echo "$CARGO_HOME"/registry/cache/*/"$name.crate")
    dir=$(echo "$CARGO_HOME"/registry/src/*/)$name
    echo "$3  $crate" | sha256sum -c --quiet
    stamp=$(sha256sum < "patches/$1.patch")
    [ "$(cat "$dir/.fliks-patch" 2> /dev/null)" != "$stamp" ] || return 0
    rm -rf "$dir"
    # -m: cargo compares dates, and the ones in the archive are older than any build.
    tar -xzmf "$crate" -C "$(dirname "$dir")"
    patch -d "$dir" -p1 -s -F0 -i "$PWD/patches/$1.patch"
    echo '{"v":1}' > "$dir/.cargo-ok"
    echo "$stamp" > "$dir/.fliks-patch"
    rm -rf "${CARGO_TARGET_DIR:?}"/*
}
patched getrandom 0.2.17 ff2abc00be7fca6ebc474524697ae276ad847ad0a6b3faa4bcb027e9a4614ad0
patched libc 0.2.192 8cccbe505377e09edd634cc071be482879f2a2c6e8503a71693da34dba924308
patched memmap2 0.9.12 6b0ca1155a9ecc25aa12e8313a119f32edf0255fea2f44839c4ac0a12b2ac157
patched ring 0.17.14 a4689e6c2294d81e88dc6261c768b63bc4fcdb852be6d1352498b114f61383b7
# Ryujinx 1.3.3 crashes on the vector fcvtpu that opt-level 3 makes of femtovg; a console has it.
case "$*" in *ryujinx*) export CARGO_PROFILE_RELEASE_OPT_LEVEL=2 ;; esac
cargo build --release --locked -Zjson-target-spec -Zbuild-std=std,panic_abort --target aarch64-nintendo-switch-libnx.json "$@"
nacptool --create Fliks Fliks "$(cargo pkgid | sed 's/.*[#@]//')" "$CARGO_TARGET_DIR/fliks.nacp"
elf2nro "$CARGO_TARGET_DIR/aarch64-nintendo-switch-libnx/release/fliks.elf" "$CARGO_TARGET_DIR/fliks.nro" \
    --icon=/opt/devkitpro/libnx/default_icon.jpg --nacp="$CARGO_TARGET_DIR/fliks.nacp"
