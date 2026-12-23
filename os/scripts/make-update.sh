#!/bin/sh
# Signed update bundle: make-update.sh IMAGES_DIR VERSION KEY OUT.tar
set -eu
images=$1 version=$2 key=$3 out=$4
model=$(sed -n 's/^model=//p' "$images/fliks-device")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cp "$images/boot-a.vfat" "$images/boot-b.vfat" "$tmp/"
cp "$images/rootfs.squashfs" "$tmp/root.squashfs"
cd "$tmp"
{ printf 'model=%s\nversion=%s\n' "$model" "$version"; sha256sum boot-a.vfat boot-b.vfat root.squashfs; } > manifest
openssl dgst -sha256 -sign "$key" -out manifest.sig manifest
cd - >/dev/null
tar -C "$tmp" -cf "$out" manifest manifest.sig boot-a.vfat boot-b.vfat root.squashfs
