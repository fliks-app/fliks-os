# shellcheck shell=sh
# The card is an SD card, a twin of it sits on USB: only the card may be read or written.
# Run by qemu.sh three times, $phase saying which, on a /data with blocks of $blocks bytes.
: "${phase:?}" "${blocks:?}"
failures=0
fail() { echo "FAIL: $*"; failures=$((failures + 1)); }
want() { if [ "$2" = "$3" ]; then echo "ok   $1"; else fail "$1: '$3', not '$2'"; fi; }
# until_ok <seconds> <command>: waits for it.
until_ok() { n=$1; shift; while ! eval "$*" >/dev/null 2>&1; do [ "$n" -gt 0 ] || return 1; n=$((n - 1)); sleep 1; done; }
dev_of() { awk -v m="$1" '$5 == m { d = $3 } END { print d }' /proc/self/mountinfo; }
on_card() { case $(dev_of "$1") in 179:*) echo "ok   $1 is on the card" ;; *) fail "$1 is on $(dev_of "$1"), not on the card" ;; esac; }
named() { readlink -f /dev/disk/by-partlabel/data; }
# Unplugs the twin and plugs it again: udev then gives it the names.
twin_again() {
	until_ok 30 '[ -e /sys/block/sda/sda1 ]' || fail "no twin"
	port=$(readlink -f /sys/class/block/sda | sed 's|\(/usb[0-9]*/[^/]*\)/.*|\1|')
	echo 0 > "$port/authorized"
	until_ok 10 '[ ! -e /sys/block/sda ]' || fail "the twin does not leave"
	echo 1 > "$port/authorized"
	# Else the rest proves nothing.
	until_ok 30 'udevadm settle; case $(named) in /dev/sd*) ;; *) false ;; esac' || fail "the twin does not have the name: $(named)"
}
# A stand-in for the app, which needs a GPU.
printf '#!/bin/sh\ntouch /run/fliks/healthy /run/fliks/idle\nwhile :; do systemd-notify WATCHDOG=1; sleep 20; done\n' > /run/stand-in
chmod 755 /run/stand-in
mount --bind /run/stand-in /usr/bin/fliks-tv
systemctl start --no-block multi-user.target
# Small blocks take longer to grow.
until_ok 300 systemctl is-active fliks-data fliks-erase.path fliks-app NetworkManager || fail "not started"

echo "=== phase $phase"
grep -o 'root=[^ ]*' /proc/cmdline
on_card /
case $phase in
1)
	on_card /data
	echo "=== the kept gigabyte, in the start that asks for it"
	data=$(basename "$(readlink -f "/sys/dev/block/$(dev_of /data)")")
	head=$(dumpe2fs -h "/dev/$data" 2>/dev/null)
	field() { echo "$head" | sed -n "s/^$1: *//p"; }
	want "size of the blocks" "$blocks" "$(field 'Block size')"
	want "MB kept" 1024 $(($(field 'Reserved block count') * blocks / 1048576))
	as() { su -s /bin/sh "$1" -c "$2" 2>&1; }
	install -d -o fliks-server /data/fill
	want "the server takes the rest" "" "$(as fliks-server "fallocate -l $((($(df -kP /data | awk 'END { print $4 }') - 1024) * 1024)) /data/fill/all")"
	case $(as fliks-server "dd if=/dev/zero of=/data/fill/more bs=1M count=8") in *"No space"*) echo "ok   the card is full for the server" ;; *) fail "the server can write on" ;; esac
	want "room for root" "" "$(head -c 8388608 /dev/zero 2>&1 > /data/root)"
	want "room for an update" "" "$(as fliks 'fallocate -l 838860800 /data/fliks/fill')"
	rm -r /data/fill /data/root /data/fliks/fill
	twin_again
	update_check
	: "${update:?}"
	slot=$(grep -a -m1 '^boot_partition=' /dev/mmcblk0p1)
	want "the slot kept, on the card" boot_partition=3 "$slot"
	want "the system written, on the card" "$(echo "$update" | sed -n 's/^wrote: //p' | head -n 1)" "$(head -c 3000000 /dev/mmcblk0p5 | sha256sum)"
	echo "=== a damaged file system"
	echo 1 > "/sys/fs/ext4/$data/trigger_fs_error"
	sleep 2
	! touch /data/written 2>/dev/null || fail "a damaged /data is still written"
	grep ' /data ' /proc/mounts
	;;
2)
	on_card /data
	want "sound again" sound "$(cat /run/fliks-data.state 2>/dev/null || echo sound)"
	touch /data/written || fail "/data is not writable"
	;;
3)
	want "the card's data is damaged" state=damaged "$(cat /run/fliks-data.state 2>/dev/null)"
	twin_again
	;;
esac
echo "=== end: $failures failures"
# Erasing restarts the box; the PC then looks at the card.
# Without the card's own erasing, which QEMU does 512 bytes at a time.
[ "$phase" != 3 ] || { echo 0 > /sys/block/mmcblk0/queue/discard_max_bytes; touch /data/fliks/erase; sleep 300; }
