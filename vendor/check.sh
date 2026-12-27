#!/bin/sh
# Each vendor/NAME is its published crate with vendor/NAME.patches, byte for byte.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
version=1.19.1
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
check() {
    name=$2-$version
    curl -fsSL -o "$t/$name.crate" "https://static.crates.io/crates/$2/$name.crate"
    echo "$3  $t/$name.crate" | sha256sum -c --quiet
    tar -xzf "$t/$name.crate" -C "$t"
    for p in "$here/$1".patches/*.patch; do patch -d "$t/$name" -p1 -s -F0 -i "$p"; done
    # Not vendored: upstream's tests, the manifest as written, and a lock no build reads.
    rm -rf "$t/$name/tests" "$t/$name/Cargo.toml.orig" "$t/$name/Cargo.lock"
    diff -r "$t/$name" "$here/$1"
    echo "vendor/$1: $version and its patches"
}
check slint-core i-slint-core 8764dedbc051cd5813c320dfe91e0c5be99169f171e1385c6fc183ae7e1b90ba
check slint-femtovg i-slint-renderer-femtovg 3f4efddbd0a02cc8f0ea1b9bb308e3ec7fe2feefdcf1bc43fb17d450e8285573
