#!/bin/sh
# vendor/slint-femtovg is the published crate with these patches, byte for byte: check.sh [CRATE]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
version=1.19.1 sum=3f4efddbd0a02cc8f0ea1b9bb308e3ec7fe2feefdcf1bc43fb17d450e8285573
name=i-slint-renderer-femtovg-$version
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
crate=${1:-$t/$name.crate}
[ $# -gt 0 ] || curl -fsSL -o "$crate" "https://static.crates.io/crates/i-slint-renderer-femtovg/$name.crate"
echo "$sum  $crate" | sha256sum -c --quiet
tar -xzf "$crate" -C "$t"
for p in "$here"/*.patch; do patch -d "$t/$name" -p1 -s -F0 -i "$p"; done
# Not vendored: upstream's tests, the manifest as written, and a lock no build reads.
rm -r "$t/$name/tests" "$t/$name/Cargo.toml.orig" "$t/$name/Cargo.lock"
diff -r "$t/$name" "$here/../slint-femtovg"
echo "vendor/slint-femtovg: $version and its patches"
