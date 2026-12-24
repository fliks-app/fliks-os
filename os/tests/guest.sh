# shellcheck shell=sh
# systemd.run= replaces the default target: start the real one.
# The real app needs a GPU: a stand-in keeps the service, its sandbox and its watchdog under test.
# Before it stays up it starts the real app, up to the screen, then plays a film and music without one.
echo "${FILM:?}" | base64 -d > /run/film.mkv
echo "${MUSIC:?}" | base64 -d > /run/music.flac
# A copy: a bind mount of it would be covered by the stand-in too.
cp /usr/bin/fliks-tv /var/real-app
cat > /run/stand-in <<'APP'
#!/bin/sh
{
	/var/real-app & app=$!; sleep 15; kill $app 2>/dev/null; wait $app; echo "app=$?"
	systemd-notify WATCHDOG=1
	mpv --no-config --quiet --vo=null --ao=null --hwdec=drm,v4l2m2m /run/film.mkv; echo "film=$?"
	mpv --no-config --quiet --ao=null /run/music.flac; echo "music=$?"
	journalctl -b --no-pager -n 1 >/dev/null; echo "journal=$?"
} > /run/fliks/played 2>&1
touch /run/fliks/healthy /run/fliks/idle
while :; do systemd-notify WATCHDOG=1; sleep 20; done
APP
chmod 755 /run/stand-in
mount --bind /run/stand-in /usr/bin/fliks-tv
# A refused call kills here, so none passes unseen; the units as shipped answer an error.
for u in fliks-app fliks-fetch; do
	mkdir -p /run/systemd/system/$u.service.d
	printf '[Service]\nSystemCallErrorNumber=\n' > /run/systemd/system/$u.service.d/test.conf
done
systemctl daemon-reload
failures=0
fail() { echo "FAIL: $*"; failures=$((failures + 1)); }
# want <what> <expected> <got>
want() { [ "$2" = "$3" ] || fail "$1: '$3', not '$2'"; }
active() { for u; do want "$u" active "$(systemctl is-active "$u")"; done; }
systemctl start --no-block multi-user.target timers.target
sleep 40
echo "=== failed units"; systemctl list-units --failed --no-pager --plain
# This machine has no screen and no Wi-Fi: each of the two may fail, for that reason only.
says() { journalctl -b --no-pager -o cat -u "$1" | grep -qF "$2"; }
failed=
for u in $(systemctl list-units --failed --plain --no-legend | awk "{print \$1}"); do
	case $u in
	fliks-splash.service) says "$u" "/dev/fb0: No such file or directory" && { echo "SKIPPED: $u, no screen here"; continue; } ;;
	wpa_supplicant.service) says "$u" "'nl80211' generic netlink not found" && { echo "SKIPPED: $u, no Wi-Fi here"; continue; } ;;
	esac
	failed="$failed$u "
done
want "failed units" "" "$failed"
echo "=== failed logs"; for u in $(systemctl list-units --failed --plain --no-legend | awk "{print \$1}"); do journalctl -b --no-pager -o cat -u $u | tail -8; done
echo "=== ordering cycles"; ! journalctl -b --no-pager | grep -i 'ordering cycle' || fail "ordering cycle"
echo "=== app"; active fliks-app; ps -o user,group,args | grep -E "[s]leep|[f]liks"; cat /etc/fliks-device; grep -E 'Groups|CapEff' /proc/"$(systemctl show -P MainPID fliks-app)"/status
echo "=== under the system call filter"
case $(systemctl --version) in *+SECCOMP*) ;; *) fail "systemd cannot filter system calls" ;; esac
filtered() { awk '/^Seccomp:/ { print $2 }' "/proc/$1/status"; }
want "the app's filter" 2 "$(filtered "$(systemctl show -P MainPID fliks-app)")"
i=0; while ! grep -q '^journal=' /run/fliks/played && [ $i -lt 24 ]; do sleep 5; i=$((i + 1)); done
cat /run/fliks/played
for line in film=0 music=0 journal=0; do grep -qx "$line" /run/fliks/played || fail "under the app's filter: no $line"; done
# 159 is a call the filter refused.
! grep -qx app=159 /run/fliks/played || fail "the app was refused a call while starting"
echo "=== services"; echo "no adapter here: bluetooth $(systemctl is-active bluetooth), bluealsa $(systemctl is-active bluealsa)"
active NetworkManager dbus polkit systemd-timesyncd fliks-data fliks-confirm fliks-update.path fliks-erase.path fliks-trial.timer fliks-fetch.path fliks-fetch.timer
echo "=== fetcher"
systemctl start fliks-fetch.service
want "fliks-fetch" success "$(systemctl show -P Result fliks-fetch.service)"
/usr/libexec/fliks-probe; want "fliks-probe without a network" 1 $?
echo "=== mounts"; grep -E ' (/|/data|/var|/var/lib/bluetooth|/var/lib/NetworkManager|/etc/NetworkManager/system-connections|/var/lib/systemd/timesync) ' /proc/mounts
echo "=== size"; df -h /data; grep -c . /proc/partitions
echo "=== partitions (MB)"; for p in /dev/disk/by-partlabel/*; do n=$(basename "$(readlink -f "$p")"); echo "${p##*/} $(($(cat "/sys/class/block/$n/size") / 2048))"; done
echo "=== data"; want "/data" sound "$(cat /run/fliks-data.state 2>/dev/null || echo sound)"; grep -E ' /data ' /proc/mounts; cat /etc/fliks/release; ls /etc/fliks
echo "=== root is read-only"; ! touch /usr/x 2>&1 || fail "root is writable"
echo "=== rights of fliks"
as() { su -s /bin/sh fliks -c "$1" 2>&1; }
may() { pkcheck --action-id "$1" --process "$(systemctl show -P MainPID fliks-app)" >/dev/null 2>&1 && echo yes || echo no; }
for a in network-control settings.modify.system wifi.scan; do want "$a" yes "$(may org.freedesktop.NetworkManager.$a)"; done
for a in enable-disable-wifi settings.modify.hostname; do want "$a" no "$(may org.freedesktop.NetworkManager.$a)"; done
want reboot yes "$(may org.freedesktop.login1.reboot)"
ls -ld /data/fliks /data/nm /etc/NetworkManager/system-connections
echo "=== power key"; want "power key" 's "ignore"' "$(busctl get-property org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager HandlePowerKey)"
echo "=== tools"; cec-ctl --version; mpv --version | head -2; mpv --hwdec=help | grep -E 'drm|v4l2' | head; ffmpeg -version 2>/dev/null | head -1; bluealsa --version; printf '1.10\n1.9\n' | sort -V | tr '\n' ' '; echo; grep --version | head -1
echo "=== update on the real partitions"
update=$(
	t=$(mktemp -d); cd $t || exit; mkdir etc etc/fliks dt work
	openssl ecparam -name prime256v1 -genkey -noout -out key; openssl ec -in key -pubout -out etc/fliks/update.pub 2>/dev/null
	cp /etc/fliks-device etc/; printf 'VERSION=0.1.0\nVARIANT=release\n' > etc/fliks/release
	for f in boot-a.vfat boot-b.vfat root.squashfs; do head -c 3000000 /dev/urandom > $f; done
	gzip boot-a.vfat boot-b.vfat
	{ printf 'format=1\nkind=os\nvariant=release\nversion=0.2.0\n'; grep '^model=' etc/fliks-device; sha256sum boot-a.vfat.gz boot-b.vfat.gz root.squashfs; } > manifest
	openssl dgst -sha256 -sign key -out manifest.sig manifest
	tar -cf b.tar manifest manifest.sig boot-a.vfat.gz boot-b.vfat.gz root.squashfs
	old() { printf '\000\000\000\002' > dt/partition; printf '\000\000\000\000' > dt/tryboot; }
	trial() { printf '\000\000\000\003' > dt/partition; printf '\000\000\000\001' > dt/tryboot; }
	export FLIKS_ETC=$t/etc FLIKS_DT=$t/dt FLIKS_WORK=$t/work FLIKS_REBOOT="echo REBOOT"
	cp b.tar again.tar
	old; fliks-update install $t/b.tar 2>&1
	# Not confirmed in time: the trial's timer restarts, and the old system says it came back.
	trial; echo "timed out: $(fliks-update check-trial 2>&1)"
	old; fliks-update confirm 2>&1
	echo "gone back: $(tr "\n" " " < work/state)default=$(/usr/libexec/fliks-boot default)"
	fliks-update install $t/again.tar 2>&1
	trial
	# The image has no "timeout": a watcher ends a confirmation that never comes.
	fliks-update confirm 2>&1 &
	confirm=$!
	(sleep 300 && kill $confirm) >/dev/null 2>&1 &
	wait $confirm
	kill $! 2>/dev/null
	echo "kept: $(tr "\n" " " < work/state)default=$(/usr/libexec/fliks-boot default)"
)
echo "$update"
case $update in *"timed out: REBOOT"*"gone back: result=returned version=0.2.0 tries=1 default=a"*) ;; *) fail "a failed update did not go back" ;; esac
case $update in *"kept: result=ok version=0.1.0 tries=0 default=b"*) ;; *) fail "the update was not kept" ;; esac
echo "=== a system fetched and installed by the services"
fetched=$(mktemp -d /run/fetch.XXXXXX); cd "$fetched" || exit
mkdir -p serve/v1/pi4/stable bundle dt
openssl ecparam -name prime256v1 -genkey -noout -out key; openssl ec -in key -pubout -out pub 2>/dev/null
chmod 644 pub; mount --bind "$fetched/pub" /etc/fliks/update.pub
for f in boot-a.vfat boot-b.vfat root.squashfs; do head -c 3000000 /dev/urandom > bundle/$f; done
gzip bundle/boot-a.vfat bundle/boot-b.vfat
members="boot-a.vfat.gz boot-b.vfat.gz root.squashfs"
# The manifest says the bundle's size: settled first, then signed.
size=0
while :; do
	{ printf 'format=1\nkind=os\nvariant=release\nversion=0.2.0\n'; grep '^model=' /etc/fliks-device
	  printf 'url=https://os.fliks.media/bundle.tar\nsize=%s\n' $size; (cd bundle && sha256sum $members); } > bundle/manifest
	openssl dgst -sha256 -sign key -out bundle/manifest.sig bundle/manifest
	tar -C bundle -cf serve/bundle.tar manifest manifest.sig $members
	new=$(wc -c < serve/bundle.tar); [ "$new" != $size ] || break; size=$new
done
cp bundle/manifest bundle/manifest.sig serve/v1/pi4/stable/
# The box's update site, on itself: the fetcher checks the signature, not the certificate.
printf '[req]\ndistinguished_name=d\n[d]\n' > cnf
openssl req -config cnf -x509 -key key -subj /CN=os.fliks.media -days 1 -out cert
(cd serve && exec openssl s_server -quiet -accept 443 -cert ../cert -key ../key -WWW) >/dev/null 2>&1 &
server=$!
printf '127.0.0.1 localhost os.fliks.media\n' > hosts; chmod 644 hosts; mount --bind "$fetched/hosts" /etc/hosts
# The machine has no bootloader to restart into.
/usr/libexec/fliks-boot set-default a
printf '\000\000\000\002' > dt/partition; printf '\000\000\000\000' > dt/tryboot
mkdir -p /run/systemd/system/fliks-update.service.d
printf '[Service]\nEnvironment=FLIKS_DT=%s/dt FLIKS_REBOOT=true\n' "$fetched" > /run/systemd/system/fliks-update.service.d/test.conf
systemctl daemon-reload
touch /data/fliks/update/now
i=0; while ! grep -qs '^net=' /data/update/state && [ $i -lt 36 ]; do sleep 5; i=$((i + 1)); done
cat /run/fliks-fetch/status /data/update/state
journalctl -b --no-pager -o cat -u fliks-fetch -u fliks-update | tail -8
want "the fetcher" success "$(systemctl show -P Result fliks-fetch.service)"
want "installed by the services" "version=0.2.0 tries=1" "$(grep -sE '^(version|tries)=' /data/update/state | tr '\n' ' ' | sed 's/ $//')"
kill $server; umount /etc/hosts /etc/fliks/update.pub; cd / || exit
echo "=== hardening"
want ctrl-alt-del /dev/null "$(readlink /etc/systemd/system/ctrl-alt-del.target)"
want "started for nothing" "" "$(systemctl list-units --no-legend --plain "systemd-report*" "systemd-pstore*" "systemd-network-generator*" "systemd-journald-audit*" | awk "{print \$1}" | tr "\n" " ")"
want "bluetooth restart" "always 2s 0" "$(for p in Restart RestartUSec StartLimitIntervalUSec; do systemctl show -P $p bluetooth; done | tr "\n" " " | sed "s/ $//")"
protocols=" $(ffmpeg -hide_banner -protocols 2>&1 | tr -s " \n" "  ") "
echo "$protocols"
for p in hls https; do case $protocols in *" $p "*) ;; *) fail "ffmpeg lacks $p" ;; esac; done
for p in udp ftp rtmp; do case $protocols in *" $p "*) fail "ffmpeg still has $p" ;; esac; done
pid=$(systemctl show -P MainPID fliks-app)
# The options of a mount as the app sees it.
seen() { awk -v m="$1" '$2 == m { o = $4 } END { print o }' "/proc/$pid/mounts"; }
for m in /proc/sys /sys/fs/cgroup; do
	case $(seen "$m") in ro,*) ;; *) fail "the app can write $m" ;; esac
done
for m in /data /tmp /run; do
	case $(seen "$m") in *noexec*) ;; *) fail "the app can run programs from $m" ;; esac
done
case $(seen /proc) in *hidepid=invisible*) ;; *) fail "the app sees other processes" ;; esac
echo "=== listening"
sockets=$(netstat -lntu) || fail "netstat failed"
echo "$sockets"
# DHCP clients only: the box serves nothing.
open=$(echo "$sockets" | awk '/^(tcp|udp)/ { n = $4; sub(/.*:/, "", n); if (!($1 ~ /^udp/ && (n == 68 || n == 546))) print $1 ":" n }' | tr '\n' ' ')
want "listening ports" "" "$open"
echo "=== frozen app"
pid=$(systemctl show -P MainPID fliks-app)
kill -STOP "$pid"; sleep 80
echo "pid $pid -> $(systemctl show -P MainPID fliks-app), restarts $(systemctl show -P NRestarts fliks-app)"
[ "$pid" != "$(systemctl show -P MainPID fliks-app)" ] || fail "a frozen app is not restarted"
active fliks-app
echo "=== crash loop"
mount --bind /bin/false /usr/bin/fliks-tv
systemctl restart fliks-app
# Each start waits 10 s for the GPU this machine lacks: give five of them time.
i=0; while [ "$(systemctl is-failed fliks-app)" != failed ] && [ $i -lt 36 ]; do sleep 5; i=$((i + 1)); done
sleep 10
echo "restarts $(systemctl show -P NRestarts fliks-app)"
want "fliks-app in a crash loop" failed "$(systemctl is-failed fliks-app)"
[ "$(systemctl show -P ExecMainStartTimestampMonotonic fliks-failed)" != 0 ] || fail "fliks-failed did not run"
journalctl -b --no-pager -u fliks-failed | tail -5
active fliks-retry.timer
echo "=== refused system calls"
! journalctl -b --no-pager | grep -E 'status=31|SIGSYS|type=1326|Bad system call' || fail "a system call was refused"
echo "=== journal"; journalctl --disk-usage; journalctl -b -p err --no-pager | tail -30
echo "=== end: $failures failures"
