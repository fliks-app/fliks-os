# shellcheck shell=sh
# systemd.run= replaces the default target: start the real one.
# The real app needs a GPU: a stand-in keeps the service, its sandbox and its watchdog under test.
printf '#!/bin/sh\ntouch /run/fliks/healthy\nwhile :; do systemd-notify WATCHDOG=1; sleep 20; done\n' > /run/stand-in
chmod 755 /run/stand-in
mount --bind /run/stand-in /usr/bin/fliks-tv
systemctl start --no-block multi-user.target timers.target
sleep 40
echo "=== failed units"; systemctl list-units --failed --no-pager --plain
echo "=== failed logs"; for u in $(systemctl list-units --failed --plain --no-legend | awk "{print \$1}"); do journalctl -b --no-pager -o cat -u $u | tail -8; done
echo "=== ordering cycles"; journalctl -b --no-pager | grep -i 'ordering cycle' || echo none
echo "=== app"; systemctl is-active fliks-app; ps -o user,group,args | grep -E "[s]leep|[f]liks"; cat /etc/fliks-device; grep -E 'Groups|CapEff' /proc/"$(systemctl show -P MainPID fliks-app)"/status
echo "=== services"; for u in NetworkManager bluetooth bluealsa dbus polkit systemd-timesyncd fliks-data fliks-confirm fliks-update.path fliks-erase.path fliks-trial.timer; do echo "$u $(systemctl is-active $u)"; done
echo "=== mounts"; grep -E ' (/|/data|/var|/var/lib/bluetooth|/var/lib/NetworkManager|/etc/NetworkManager/system-connections|/var/lib/systemd/timesync) ' /proc/mounts
echo "=== size"; df -h /data; grep -c . /proc/partitions
echo "=== partitions (MB)"; for p in /dev/disk/by-partlabel/*; do n=$(basename "$(readlink -f "$p")"); echo "${p##*/} $(($(cat "/sys/class/block/$n/size") / 2048))"; done
echo "=== data"; cat /run/fliks-data.state 2>/dev/null || echo sound; grep -E ' /data ' /proc/mounts; cat /etc/fliks/release; ls /etc/fliks
echo "=== root is read-only"; touch /usr/x 2>&1
echo "=== rights of fliks"
as() { su -s /bin/sh fliks -c "$1" 2>&1; }
for a in network-control settings.modify.system wifi.scan enable-disable-wifi settings.modify.hostname; do
	echo "$a: $(pkcheck --action-id org.freedesktop.NetworkManager.$a --process "$(systemctl show -P MainPID fliks-app)" >/dev/null 2>&1 && echo yes || echo no)"
done
echo "reboot: $(pkcheck --action-id org.freedesktop.login1.reboot --process "$(systemctl show -P MainPID fliks-app)" >/dev/null 2>&1 && echo yes || echo no)"
ls -ld /data/fliks /data/nm /etc/NetworkManager/system-connections
echo "=== power key"; busctl get-property org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager HandlePowerKey
echo "=== tools"; cec-ctl --version; mpv --version | head -2; mpv --hwdec=help | grep -E 'drm|v4l2' | head; ffmpeg -version 2>/dev/null | head -1; bluealsa --version; printf '1.10\n1.9\n' | sort -V | tr '\n' ' '; echo; grep --version | head -1
echo "=== update on the real partitions"
(
	t=$(mktemp -d); cd $t || exit; mkdir etc etc/fliks dt work
	openssl ecparam -name prime256v1 -genkey -noout -out key; openssl ec -in key -pubout -out etc/fliks/update.pub 2>/dev/null
	cp /etc/fliks-device etc/; printf 'VERSION=0.1.0\nVARIANT=release\n' > etc/fliks/release
	for f in boot-a.vfat boot-b.vfat root.squashfs; do head -c 3000000 /dev/urandom > $f; done
	gzip boot-a.vfat boot-b.vfat
	{ printf 'format=1\nkind=os\nvariant=release\nmodel=pi4\nversion=0.2.0\n'; sha256sum boot-a.vfat.gz boot-b.vfat.gz root.squashfs; } > manifest
	openssl dgst -sha256 -sign key -out manifest.sig manifest
	tar -cf b.tar manifest manifest.sig boot-a.vfat.gz boot-b.vfat.gz root.squashfs
	printf '\000\000\000\002' > dt/partition; printf '\000\000\000\000' > dt/tryboot
	export FLIKS_ETC=$t/etc FLIKS_DT=$t/dt FLIKS_WORK=$t/work FLIKS_REBOOT="echo REBOOT"
	fliks-update install $t/b.tar 2>&1
	printf '\000\000\000\003' > dt/partition; printf '\000\000\000\001' > dt/tryboot
	fliks-update confirm 2>&1
	cat work/state
	head -c 80 /dev/disk/by-partlabel/select >/dev/null; grep -a -A0 -m3 boot_partition /dev/disk/by-partlabel/select
)
echo "=== hardening"
echo "ctrl-alt-del -> $(readlink /etc/systemd/system/ctrl-alt-del.target)"
echo "started for nothing: $(systemctl list-units --no-legend --plain "systemd-report*" "systemd-pstore*" "systemd-network-generator*" "systemd-journald-audit*" | awk "{print \$1}" | tr "\n" " ")"
systemctl show -p Restart -p RestartUSec -p StartLimitIntervalUSec bluetooth
ffmpeg -hide_banner -protocols 2>&1 | tr "\n" " "; echo
grep -E " /proc/sys | /sys/fs/cgroup " /proc/"$(systemctl show -P MainPID fliks-app)"/mounts | cut -d" " -f2,4 | cut -d, -f1
echo "=== frozen app"
pid=$(systemctl show -P MainPID fliks-app)
kill -STOP "$pid"; sleep 80
echo "pid $pid -> $(systemctl show -P MainPID fliks-app), restarts $(systemctl show -P NRestarts fliks-app), $(systemctl is-active fliks-app)"
echo "=== crash loop"
mount --bind /bin/false /usr/bin/fliks-tv
systemctl restart fliks-app; sleep 25
echo "fliks-app $(systemctl is-failed fliks-app), restarts $(systemctl show -P NRestarts fliks-app), fallback $(systemctl show -P ExecMainStartTimestampMonotonic fliks-failed)"
journalctl -b --no-pager -u fliks-failed | tail -5
echo "retry $(systemctl is-active fliks-retry.timer)"
echo "=== journal"; journalctl --disk-usage; journalctl -b -p err --no-pager | tail -30
echo "=== end"
