#!/bin/sh
# Fails on any development access in a finished image: release.sh IMAGES_DIR UPDATE_PUB SPARE_PUB
# Needs unsquashfs, mtools and sfdisk.
set -eu
images=$1 key=$2 spare=$3
t=$(mktemp -d)
trap 'chmod -R u+rwX "$t"; rm -rf "$t"' EXIT
# Device nodes cannot be made without root, and none of them matters here.
unsquashfs -q -n -no-exit-code -d "$t/root" "$images/rootfs.squashfs" >/dev/null
root=$t/root

fails=0
fail() { echo "FAIL $1"; fails=$((fails + 1)); }

found=$(cd "$root" && find . \( -name dropbear -o -name dropbearmulti -o -name sshd -o -name 'authorized_keys*' \
	-o -name gdb -o -name gdbserver -o -name ctl \) ! -type d)
[ -z "$found" ] || fail "development files: $(echo "$found" | tr '\n' ' ')"

app=$root/usr/bin/fliks-tv
# A script or a missing app would pass the string checks below.
[ "$(head -c 4 "$app" | tail -c 3)" = ELF ] || fail "no app"
# The list of dev doors is that script's.
found=$("$(dirname "$0")/../../scripts/check-release-app.sh" "$app" 2>/dev/null) || fail "dev access in the app: $(echo "$found" | tr '\n' ' ')"

# A box without it never updates again.
[ "$(head -c 4 "$root/usr/libexec/fliks-fetch" 2>/dev/null | tail -c 3)" = ELF ] || fail "no fetcher"
[ "$(readlink "$root/usr/libexec/fliks-probe")" = fliks-fetch ] || fail "fliks-probe is not the fetcher's"
for u in timer path; do
	found=$(find "$root/etc/systemd" "$root/usr/lib/systemd" -path "*.wants/fliks-fetch.$u")
	[ -n "$found" ] || fail "fliks-fetch.$u is not enabled"
done

[ "$(head -c 4 "$root/usr/libexec/fliks-storage" 2>/dev/null | tail -c 3)" = ELF ] || fail "no storage helper"
[ "$(head -c 4 "$root/usr/libexec/fliks-find" 2>/dev/null | tail -c 3)" = ELF ] || fail "no search of network disks"
media=$(awk -F: '$1 == "fliks-media" { print $3 }' "$root/etc/group")
[ "$media" = 972 ] || fail "the group of the disks is $media, their files belong to 972"

# Their files are on /data, whatever image comes next.
while read -r name owner; do
	found=$(awk -F: -v n="$name" '$1 == n { print $3 ":" $4 }' "$root/etc/passwd")
	[ "$found" = "$owner" ] || fail "$name is $found, its files on /data belong to $owner"
done <<END
fliks 103:111
systemd-timesync 102:105
fliks-db 970:970
fliks-server 971:971
END

found=$(find "$root/etc/avahi/services" -type f ! -name fliks.service 2>/dev/null | sed 's|.*/||' | tr '\n' ' ')
[ -z "$found" ] || fail "announced on the network: $found"

open=$(awk -F: '$2 !~ /^[*!]/ { print $1 }' "$root/etc/shadow" | tr '\n' ' ')
[ -z "$open" ] || fail "accounts with a password or none: $open"
for u in getty@ serial-getty@ autovt@; do
	[ "$(readlink "$root/etc/systemd/system/$u.service")" = /dev/null ] || fail "$u.service is not masked"
done
found=$(find "$root/etc/systemd" "$root/usr/lib/systemd" -path '*.wants/*' \( -name 'debug-shell*' -o -name 'console-getty*' \))
[ -z "$found" ] || fail "console enabled: $found"

# What a release starts by itself: a new unit is added here on purpose.
known='NetworkManager.service bluealsa.service bluetooth.service clonesetup.target dbus.service dbus.socket
dev-hugepages.mount dev-mqueue.mount fliks-app.service fliks-confirm.path fliks-data.service fliks-erase.path
fliks-fan.path fliks-fan.service fliks-fetch.path fliks-fetch.timer fliks-find.socket fliks-reset.service fliks-db-cut.service fliks-server-update.path fliks-server.service fliks-splash.service fliks-storage.path fliks-trial.timer fliks-update.path
getty.target kmod-static-nodes.service media.mount polkit.service remote-fs.target sys-fs-fuse-connections.mount
sys-kernel-config.mount sys-kernel-debug.mount sys-kernel-tracing.mount systemd-ask-password-console.path
systemd-ask-password-wall.path systemd-ask-password.socket systemd-creds.socket
systemd-factory-reset-request.service systemd-factory-reset.socket systemd-journal-flush.service
systemd-journalctl-metrics.socket systemd-journalctl.socket systemd-journald-dev-log.socket
systemd-journald.service systemd-journald.socket systemd-logind-varlink.socket systemd-logind.service
systemd-machine-id-commit.service systemd-modules-load.service systemd-mute-console.socket
systemd-repart.service systemd-repart.socket systemd-storage-block.socket systemd-storage-fs.socket
systemd-sysctl.service systemd-timesyncd.service systemd-tmpfiles-clean.timer
systemd-tmpfiles-setup-dev-early.service systemd-tmpfiles-setup-dev.service systemd-tmpfiles-setup.service
systemd-udev-load-credentials.service systemd-udev-trigger.service systemd-udevd-kernel.socket
systemd-udevd-varlink.socket systemd-udevd.service systemd-update-done.service tmp.mount wpa_supplicant.service'
known=" $(echo $known) "
unknown=$(cd "$root" && find etc/systemd/system usr/lib/systemd/system -path '*.wants/*' -o -path '*.requires/*' |
	sed 's|.*/||' | sort -u | while read -r u; do case $known in *" $u "*) ;; *) printf '%s ' "$u" ;; esac; done)
[ -z "$unknown" ] || fail "units not in the list: $unknown"

# Without the library systemd ignores every system call filter.
[ -n "$(find "$root/usr/lib" -name 'libseccomp.so*')" ] || fail "no system call filtering"
for u in fliks-app fliks-fetch; do
	f=$(find "$root/etc/systemd/system" "$root/usr/lib/systemd/system" -name $u.service | head -n 1)
	for line in SystemCallFilter=@system-service SystemCallErrorNumber=EPERM; do
		grep -qE "^$line( |\$)" "$f" 2>/dev/null || fail "$u.service lacks $line"
	done
done

grep -qx VARIANT=release "$root/etc/fliks/release" || fail "VARIANT is not release"
# The Licences page of the box, the app's font included: an image built without FLIKS_LICENSES has none.
grep -qs "SIL OPEN FONT LICENSE" "$root/usr/share/fliks/licenses.txt" || fail "no licence file, or the font's licence is not in it"
cmp -s "$key" "$root/etc/fliks/update.pub" || fail "update key is not the release one"
cmp -s "$spare" "$root/etc/fliks/update-spare.pub" || fail "spare key is not the release one"

table=$(sfdisk -d "$images/sdcard.img") || fail "no partition table"
for slot in a:A b:B; do
	n=$(echo "$table" | sed -n "s/^[^:]*[^0-9: ]\([0-9]\{1,\}\) *:.*name=\"root${slot#*:}\".*/\1/p")
	slot=${slot%:*}
	mkdir "$t/$slot"
	mcopy -s -n -i "$images/boot-$slot.vfat" '::*' "$t/$slot/"
	if [ -f "$t/$slot/args.cfg" ]; then # a PC: GRUB names the root
		grep -Eq 'console=ttyS|debug_shell' "$t/$slot/args.cfg" && fail "serial console or shell, boot $slot"
		continue
	fi
	grep -Eq "(^| )root=/dev/mmcblk0p$n( |\$)" "$t/$slot/cmdline.txt" || fail "boot $slot does not start root$(echo "$slot" | tr ab AB)"
	grep -Eq 'console=(serial|ttyS|ttyAMA)|debug_shell' "$t/$slot/cmdline.txt" && fail "serial console or shell, boot $slot"
	grep -Eqs '^enable_uart=1|^dtoverlay=dwc2' "$t/$slot/config.txt" && fail "serial port or USB gadget, boot $slot"
	grep -Eq 'modules-load=[^ ]*(g_|libcomposite)' "$t/$slot/cmdline.txt" && fail "USB gadget, boot $slot"
done

[ $fails = 0 ] && echo "release image: ok" || { echo "$fails failed"; exit 1; }
