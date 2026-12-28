# shellcheck shell=sh
# Runs in the PC image, once per start: pc.sh says why. The step it is at is kept in /data.
step=$(cat /data/pc-step 2>/dev/null || echo 1)
boot=/usr/libexec/fliks-boot
failures=$(cat /data/pc-failures 2>/dev/null || echo 0)
fail() { echo "FAIL: $*"; failures=$((failures + 1)); echo $failures > /data/pc-failures; }
want() { if [ "$2" = "$3" ]; then echo "ok   $1"; else fail "$1: '$3', not '$2'"; fi; }
part() { /usr/libexec/fliks-part "$1"; }
trial() { code=0; $boot on-trial || code=$?; echo $code; }
next() { echo $((step + 1)) > /data/pc-step; sync; }
echo "=== start $step: $(sed 's/ rootfstype.*//' /proc/cmdline)"
case $step in
1)
	want "slot, default, trial" "a a 1" "$($boot booted) $($boot default) $(trial)"
	want "the system is on its own partition" "$(part rootA)" "$(readlink -f "/dev/disk/by-partuuid/$(sed 's/.*PARTUUID=\([^ ]*\).*/\1/' /proc/cmdline)")"
	[ "$(($(cat "/sys/class/block/$(basename "$(part data)")/size") / 2048))" -gt 1000 ] || fail "/data did not grow"
	want "/data" sound "$(cat /run/fliks-data.state 2>/dev/null || echo sound)"
	i=0; while [ ! -e /run/fliks/healthy ] && ! systemctl is-failed -q fliks-app && [ $i -lt 30 ]; do sleep 2; i=$((i + 1)); done
	want "the app's first page is on screen" yes "$([ -e /run/fliks/healthy ] && echo yes || echo no)"
	journalctl -b --no-pager -o cat -u fliks-app | tail -15
	want "failed units" "" "$(systemctl list-units --failed --plain --no-legend | awk '{ print $1 }' | tr '\n' ' ')"
	# Without the rule, then with it: the kernel must hold a unit to both.
	runs() { systemd-run --wait --quiet "$@" >/dev/null 2>&1 && echo yes || echo no; }
	want "a unit kept from the box's own address" "yes no" "$(runs ping -c1 -W2 127.0.0.1) $(runs -p IPAddressDeny=localhost ping -c1 -W2 127.0.0.1)"
	want "a unit kept from the disks" "yes no" "$(runs head -c1 "$(part data)") $(runs -p DevicePolicy=closed head -c1 "$(part data)")"
	want "BPF for root alone" 2 "$(cat /proc/sys/kernel/unprivileged_bpf_disabled)"
	echo "=== errors"; journalctl -b -p err --no-pager -o short-monotonic | tail -20
	echo "=== picture"; sleep 8 # pc.sh takes it
	dd if="$(part rootA)" of="$(part rootB)" bs=4M 2>/dev/null
	next; $boot try-once b ;;
2)
	want "on trial in b" "b a 0" "$($boot booted) $($boot default) $(trial)"
	next; reboot -f ;;
3)
	want "back in a after a reset" "a a 1" "$($boot booted) $($boot default) $(trial)"
	dd if="$(part bootB)" of=/data/bootB bs=1M 2>/dev/null
	dd if=/dev/zero of="$(part bootB)" bs=1M count=8 conv=fsync 2>/dev/null
	next; $boot try-once b ;;
4)
	want "back in a when b has no kernel" "a a 1" "$($boot booted) $($boot default) $(trial)"
	dd if=/data/bootB of="$(part bootB)" bs=1M conv=fsync 2>/dev/null
	next; $boot try-once b ;;
5)
	want "on trial again" "b a 0" "$($boot booted) $($boot default) $(trial)"
	$boot set-default b
	next; reboot -f ;;
6)
	want "b is kept" "b b 1" "$($boot booted) $($boot default) $(trial)"
	echo "=== end: $failures failures"
	systemctl poweroff ;;
esac
