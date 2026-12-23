#!/bin/sh
# fliks-update against files standing in for partitions. Needs only sh, openssl and coreutils.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/etc/fliks" "$t/parts" "$t/dt" "$t/images"
"$os/scripts/keygen.sh" "$t/key" >/dev/null
"$os/scripts/keygen.sh" "$t/other" >/dev/null
cp "$t/key/update.pub" "$t/etc/fliks/"
printf 'model=pi4\nname=Fliks Box\n' > "$t/etc/fliks-device"
cp "$t/etc/fliks-device" "$t/images/"
printf 'VERSION=1.0.0\n' > "$t/etc/fliks/release"
head -c 300000 /dev/urandom > "$t/images/boot-a.vfat"
head -c 300000 /dev/urandom > "$t/images/boot-b.vfat"
head -c 900000 /dev/urandom > "$t/images/rootfs.squashfs"

export FLIKS_ETC="$t/etc" FLIKS_PARTS="$t/parts" FLIKS_DT="$t/dt" FLIKS_WORK="$t/work"
export FLIKS_REBOOT="echo REBOOT"
up() { "$os/board/common/rootfs/usr/bin/fliks-update" "$@" 2>&1; }
dt() { printf "\000\000\000\00$2" > "$t/dt/$1"; }
reset() {
	for p in bootA bootB rootA rootB; do head -c 1048576 /dev/zero > "$t/parts/$p"; done
	{ head -c 4096 /dev/zero
	  printf '[all]\ntryboot_a_b=1\nboot_partition=2\n[tryboot]\nboot_partition=3\n'
	  head -c 4096 /dev/zero; } > "$t/parts/select"
	dt partition 2; dt tryboot 0
}
bundle() { "$os/scripts/make-update.sh" "$t/images" "$1" "$t/$2/update.key" "$t/b.tar"; }
untouched() { for p in "$t"/parts/boot? "$t"/parts/root?; do [ -z "$(tr -d '\000' < "$p" | head -c 1)" ] || return 1; done; }
default() { grep -a -m1 '^boot_partition=' "$t/parts/select" | cut -d= -f2; }
fails=0
ok() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
refused() { # name, expected message
	want=$2; out=$(up install "$t/b.tar") && code=0 || code=$?
	ok "$1" '[ $code != 0 ] && echo "$out" | grep -q "$want" && ! echo "$out" | grep -q REBOOT && untouched'
}

reset; bundle 1.1.0 other; refused "wrong key" "bad signature"
echo model=rk3576 > "$t/images/fliks-device"; reset; bundle 1.1.0 key; refused "other model" "made for model"
cp "$t/etc/fliks-device" "$t/images/"
reset; bundle 1.0.0 key; refused "same version" "not newer"
reset; bundle 0.9.0 key; refused "older version" "not newer"
reset; bundle 1.1.0 key; truncate -s 700000 "$t/b.tar"; refused "truncated file" "truncated"
reset; bundle 1.1.0 key; truncate -s 1000 "$t/b.tar"; refused "nearly empty file" "not an update bundle"
reset; bundle 1.1.0 key; mkdir "$t/x"; tar -C "$t/x" -xf "$t/b.tar"; echo x >> "$t/x/root.squashfs"
tar -C "$t/x" -cf "$t/b.tar" manifest manifest.sig boot-a.vfat boot-b.vfat root.squashfs
refused "altered image" "corrupted"
reset; bundle 1.1.0 key; sed -i 's/version=1.1.0/version=9.9.9/' "$t/x/manifest"
tar -C "$t/x" -cf "$t/b.tar" manifest manifest.sig boot-a.vfat boot-b.vfat root.squashfs
refused "altered manifest" "bad signature"
reset; bundle 1.1.0 key; truncate -s 1000 "$t/parts/rootB"
out=$(up install "$t/b.tar") || true
ok "image bigger than partition" 'echo "$out" | grep -q "does not fit" && ! echo "$out" | grep -q REBOOT'
reset; rm "$t/etc/fliks/update.pub"; bundle 1.1.0 key; refused "image without key" "no update key"; cp "$t/key/update.pub" "$t/etc/fliks/"

same() { head -c "$(stat -c %s "$1")" "$2" | cmp -s - "$1"; }
reset; bundle 1.1.0 key; out=$(up install "$t/b.tar")
ok "from A: writes B, tries it" 'same "$t/images/boot-b.vfat" "$t/parts/bootB" && same "$t/images/rootfs.squashfs" "$t/parts/rootB" && echo "$out" | grep -q "REBOOT --reboot-argument=0 tryboot"'
ok "from A: A untouched, A still default" '[ -z "$(tr -d "\000" < "$t/parts/rootA" | head -c 1)" ] && [ "$(default)" = 2 ]'

dt partition 3; dt tryboot 1
ok "trial not confirmed: goes back" '[ "$(up check-trial)" = REBOOT ]'
out=$(up install "$t/b.tar") || true
ok "trial: no install over the fallback" 'echo "$out" | grep -q "not confirmed"'
size=$(stat -c %s "$t/parts/select")
up confirm >/dev/null
ok "confirm: B becomes default" '[ "$(default)" = 3 ] && [ "$(stat -c %s "$t/parts/select")" = $size ]'
ok "confirmed: no more reboot" '[ -z "$(up check-trial)" ]'
dt tryboot 0; bundle 1.2.0 key; out=$(up install "$t/b.tar")
ok "from B: writes A" 'same "$t/images/boot-a.vfat" "$t/parts/bootA" && same "$t/images/rootfs.squashfs" "$t/parts/rootA"'
reset; up confirm >/dev/null; ok "normal boot: confirm changes nothing" '[ "$(default)" = 2 ]'
reset; dt partition 1; bundle 1.1.0 key; refused "unknown boot partition" "unknown boot partition"

[ $fails = 0 ] && echo "all passed" || { echo "$fails failed"; exit 1; }
