#!/bin/sh
# Signed update bundle: make-update.sh IMAGES_DIR VERSION KEY OUT.tar URL
#   URL: where the box fetches OUT.tar. FLIKS_MIN_SERVER=x.y.z, FLIKS_KEY_PASS (else openssl asks).
#   IMAGES_DIR with a server.squashfs: the box's own server, FLIKS_MIN_OS=x.y.z the oldest system it runs on.
#   FLIKS_DEV_BUNDLE=1 signs a development image, with a development key.
set -eu
[ $# = 5 ] || { echo "usage: make-update.sh IMAGES_DIR VERSION KEY OUT.tar URL" >&2; exit 1; }
images=$1 version=$2 key=$3 out=$4 url=$5
die() { echo "make-update: $*" >&2; exit 1; }
val() { sed -n "s/^$2=//p" "$1"; }
plain() { echo "$1" | grep -qxE '[0-9]+\.[0-9]+\.[0-9]+' || die "not an x.y.z version: '$1'"; }

model=$(val "$images/fliks-device" model)
variant=$(val "$images/release" VARIANT)
plain "$version"
[ "$version" = "$(val "$images/release" VERSION)" ] || die "the image is version $(val "$images/release" VERSION)"
case $variant in
release) ;;
dev) [ "${FLIKS_DEV_BUNDLE:-}" = 1 ] || die "development image" ;;
*) die "unknown variant '$variant'" ;;
esac
[ -z "${FLIKS_MIN_SERVER:-}" ] || plain "$FLIKS_MIN_SERVER"
[ -z "${FLIKS_MIN_OS:-}" ] || plain "$FLIKS_MIN_OS"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
if [ -f "$images/server.squashfs" ]; then
	kind=server images_in=server.squashfs
	cp "$images/server.squashfs" "$tmp/"
else
	kind=os images_in="boot-a.vfat.gz boot-b.vfat.gz root.squashfs"
	gzip -9 -n < "$images/boot-a.vfat" > "$tmp/boot-a.vfat.gz"
	gzip -9 -n < "$images/boot-b.vfat" > "$tmp/boot-b.vfat.gz"
	cp "$images/rootfs.squashfs" "$tmp/root.squashfs"
fi
# shellcheck disable=SC2086
sums=$(cd "$tmp" && sha256sum $images_in)

manifest() {
	printf 'format=1\nkind=%s\nvariant=%s\nmodel=%s\nversion=%s\n' "$kind" "$variant" "$model" "$version"
	[ -z "${FLIKS_MIN_SERVER:-}" ] || printf 'min_server=%s\n' "$FLIKS_MIN_SERVER"
	[ -z "${FLIKS_MIN_OS:-}" ] || printf 'min_os=%s\n' "$FLIKS_MIN_OS"
	printf 'url=%s\nsize=%s\n%s\n' "$url" "$1" "$sums"
}
pack() {
	# shellcheck disable=SC2086
	tar -C "$tmp" -cf "$tmp/bundle.tar" manifest manifest.sig $images_in
	wc -c < "$tmp/bundle.tar"
}
# The manifest holds the bundle's size: settle it first, then sign once.
size=0
head -c 72 /dev/zero > "$tmp/manifest.sig"
while :; do
	manifest "$size" > "$tmp/manifest"
	new=$(pack)
	[ "$new" != "$size" ] || break
	size=$new
done
openssl dgst -sha256 -sign "$key" ${FLIKS_KEY_PASS+-passin env:FLIKS_KEY_PASS} -out "$tmp/manifest.sig" "$tmp/manifest"
[ "$(pack)" = "$size" ] || die "bundle size changed while signing"
cp "$tmp/bundle.tar" "$out"
