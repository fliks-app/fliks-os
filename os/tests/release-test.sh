#!/bin/sh
# release.sh against small images made here. Needs mksquashfs, mkfs.vfat, mtools and sfdisk.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
PATH=$PATH:/usr/sbin
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
echo key > "$t/key.pub"
echo spare > "$t/spare.pub"

reset() {
	rm -rf "${t:?}/root" "${t:?}/boot"
	r=$t/root
	mkdir -p "$r/etc/fliks" "$r/etc/systemd/system" "$r/usr/bin" "$r/usr/lib/systemd/system" "$t/boot"
	printf '\177ELF app' > "$r/usr/bin/fliks-tv"
	mkdir -p "$r/usr/share/fliks" "$r/usr/libexec" "$r/etc/systemd/system/timers.target.wants" "$r/etc/systemd/system/multi-user.target.wants"
	echo "SIL OPEN FONT LICENSE Version 1.1" > "$r/usr/share/fliks/licenses.txt"
	printf '\177ELF fetcher' > "$r/usr/libexec/fliks-fetch"
	printf '\177ELF storage' > "$r/usr/libexec/fliks-storage"
	printf '\177ELF find' > "$r/usr/libexec/fliks-find"
	echo 'fliks-media:x:972:' > "$r/etc/group"
	ln -s fliks-fetch "$r/usr/libexec/fliks-probe"
	ln -s ../fliks-fetch.timer "$r/etc/systemd/system/timers.target.wants/fliks-fetch.timer"
	ln -s ../fliks-fetch.path "$r/etc/systemd/system/multi-user.target.wants/fliks-fetch.path"
	echo 'root:*:::::::' > "$r/etc/shadow"
	printf '%s:x:%s::/:/bin/false\n' fliks 103:111 systemd-timesync 102:105 fliks-db 970:970 fliks-server 971:971 > "$r/etc/passwd"
	touch "$r/usr/lib/libseccomp.so.2"
	for u in etc/systemd/system/fliks-app usr/lib/systemd/system/fliks-fetch; do
		printf 'SystemCallFilter=@system-service\nSystemCallErrorNumber=EPERM\n' > "$r/$u.service"
	done
	printf 'VERSION=1.0.0\nVARIANT=release\n' > "$r/etc/fliks/release"
	cp "$t/key.pub" "$r/etc/fliks/update.pub"
	cp "$t/spare.pub" "$r/etc/fliks/update-spare.pub"
	for u in getty@ serial-getty@ autovt@; do ln -s /dev/null "$r/etc/systemd/system/$u.service"; done
	for n in 4 5; do echo "root=/dev/mmcblk0p$n console=tty3" > "$t/cmdline-$n"; done
	cp "$t/cmdline-4" "$t/boot/cmdline.txt"
	rm -f "$t/extra"
	echo 'kernel=Image' > "$t/boot/config.txt"
}
check() {
	rm -f "$t"/*.squashfs "$t"/*.vfat
	mksquashfs "$t/root" "$t/rootfs.squashfs" -quiet -no-progress >/dev/null
	for s in a:4 b:5; do
		n=${s#*:} s=${s%:*}
		# What a case changes in boot/cmdline.txt goes to both slots.
		sed "s/mmcblk0p4/mmcblk0p$n/" "$t/boot/cmdline.txt" > "$t/cmdline-$n"
		mkfs.vfat -C "$t/boot-$s.vfat" 1024 >/dev/null
		mcopy -i "$t/boot-$s.vfat" "$t/cmdline-$n" ::/cmdline.txt
		mcopy -i "$t/boot-$s.vfat" "$t/boot/config.txt" ::/
	done
	truncate -s 8M "$t/sdcard.img"
	printf 'label: gpt\n' > "$t/table"
	for p in select bootA bootB rootA rootB; do echo "size=1M, name=$p" >> "$t/table"; done
	sfdisk -q "$t/sdcard.img" < "$t/table"
	"$os/tests/release.sh" "$t" "$t/key.pub" "$t/spare.pub" 2>&1
}

fails=0
ok() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
# name, expected message, change made to the good image
refused() {
	reset
	(cd "$t" && eval "$3")
	out=$(check) && code=0 || code=$?
	ok "$1" "[ $code != 0 ] && echo \"\$out\" | grep -q '$2'"
}

ok "min-server is empty or one x.y.z line" '[ ! -s "$os/min-server" ] || { [ "$(wc -l < "$os/min-server")" = 1 ] && grep -qxE "[0-9]+\.[0-9]+\.[0-9]+" "$os/min-server"; }'

reset
out=$(check) && code=0 || code=$?
ok "a release image passes" '[ $code = 0 ]' || true
[ $code = 0 ] || echo "$out"
refused "SSH server" "development files" 'touch root/usr/bin/dropbear'
refused "authorized keys" "development files" 'mkdir -p root/root/.ssh && touch root/root/.ssh/authorized_keys'
refused "SSH announced" "announced on the network: ssh.service" 'mkdir -p root/etc/avahi/services && touch root/etc/avahi/services/ssh.service root/etc/avahi/services/fliks.service'
refused "gdb" "development files" 'touch root/usr/bin/gdb'
refused "ctl" "development files" 'touch root/usr/bin/ctl'
refused "script in the app" "FLIKS_TV_SCRIPT" 'echo FLIKS_TV_SCRIPT >> root/usr/bin/fliks-tv'
refused "MCP in the app" "SLINT_MCP_PORT" 'echo SLINT_MCP_PORT >> root/usr/bin/fliks-tv'
refused "control pipe in the app" "FLIKS_TV_CONTROL" 'echo FLIKS_TV_CONTROL >> root/usr/bin/fliks-tv'
refused "mpv socket in the app" "FLIKS_TV_MPV_SOCKET" 'echo FLIKS_TV_MPV_SOCKET >> root/usr/bin/fliks-tv'
refused "placeholder app" "no app" 'echo "#!/bin/sh" > root/usr/bin/fliks-tv'
refused "no licence file" "licence" 'rm root/usr/share/fliks/licenses.txt'
refused "the font's licence left out" "licence" 'echo AGPL > root/usr/share/fliks/licenses.txt'
refused "no fetcher" "no fetcher" 'rm root/usr/libexec/fliks-fetch'
refused "no storage helper" "no storage helper" 'rm root/usr/libexec/fliks-storage'
refused "no search" "no search of network disks" 'rm root/usr/libexec/fliks-find'
refused "the group of the disks moved" "belong to 972" 'sed -i s/972/112/ root/etc/group'
refused "probe replaced" "fliks-probe is not" 'rm root/usr/libexec/fliks-probe && touch root/usr/libexec/fliks-probe'
refused "timer off" "not enabled" 'rm root/etc/systemd/system/timers.target.wants/fliks-fetch.timer'
refused "serial console" "serial console" 'echo root=/dev/mmcblk0p4 console=serial0,115200 > boot/cmdline.txt'
refused "debug shell" "serial console or shell" 'echo root=/dev/mmcblk0p4 systemd.debug_shell > boot/cmdline.txt'
refused "serial port" "serial port" 'echo enable_uart=1 >> boot/config.txt'
refused "USB gadget" "USB gadget" 'echo root=/dev/mmcblk0p4 modules-load=dwc2,g_serial > boot/cmdline.txt'
refused "root password" "accounts with a password" 'echo "root:\$6\$abc:::::::" > root/etc/shadow'
refused "empty password" "accounts with a password" 'echo root:::::::: > root/etc/shadow'
refused "the app's user moved" "belong to 103:111" 'sed -i s/103/104/ root/etc/passwd'
refused "the clock's user moved" "belong to 102:105" 'sed -i s/102:105/104:106/ root/etc/passwd'
refused "no database user" "belong to 970:970" 'sed -i /fliks-db/d root/etc/passwd'
refused "getty" "not masked" 'rm root/etc/systemd/system/getty@.service'
refused "debug shell unit" "console enabled" 'mkdir root/etc/systemd/system/x.wants && touch root/etc/systemd/system/x.wants/debug-shell.service'
refused "unknown unit" "units not in the list" 'mkdir root/etc/systemd/system/x.wants && touch root/etc/systemd/system/x.wants/smbd.service'
refused "root by name" "does not start rootA" 'echo root=PARTLABEL=rootA > boot/cmdline.txt'
refused "root on the other slot" "does not start rootA" 'echo root=/dev/mmcblk0p5 > boot/cmdline.txt'
refused "no libseccomp" "no system call filtering" 'rm root/usr/lib/libseccomp.so.2'
refused "app not filtered" "fliks-app.service lacks" 'rm root/etc/systemd/system/fliks-app.service'
refused "fetcher kills" "fliks-fetch.service lacks SystemCallErrorNumber" 'echo SystemCallFilter=@system-service > root/usr/lib/systemd/system/fliks-fetch.service'
refused "dev variant" "VARIANT" 'echo VARIANT=dev > root/etc/fliks/release'
refused "dev update key" "update key" 'echo dev > root/etc/fliks/update.pub'
refused "no spare key" "spare key" 'rm root/etc/fliks/update-spare.pub'

[ $fails = 0 ] && echo "all passed" || { echo "$fails failed"; exit 1; }
