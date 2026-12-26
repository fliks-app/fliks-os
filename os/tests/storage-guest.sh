# shellcheck shell=sh
# Disks and network folders, run by qemu.sh with six USB disks and a NAS at 10.0.2.2.
failures=0
fail() { echo "FAIL: $*"; failures=$((failures + 1)); }
want() { if [ "$2" = "$3" ]; then echo "ok   $1"; else fail "$1: '$3', not '$2'"; fi; }
# until_ok <seconds> <command>: waits for it.
until_ok() { n=$1; shift; while ! eval "$*" >/dev/null 2>&1; do [ "$n" -gt 0 ] || return 1; n=$((n - 1)); sleep 1; done; }
call() { busctl --timeout=90 call media.fliks.Storage /media/fliks/Storage media.fliks.Storage "$@" 2>&1; }
at() { awk -v m="$1" '$5 == m' /proc/self/mountinfo; }
count() { find /media/usb -mindepth 1 -maxdepth 1 2>/dev/null | wc -l; }
# A stand-in for the app, which needs a GPU.
printf '#!/bin/sh\ntouch /run/fliks/healthy /run/fliks/idle\nwhile :; do systemd-notify WATCHDOG=1; sleep 20; done\n' > /run/stand-in
chmod 755 /run/stand-in
mount --bind /run/stand-in /usr/bin/fliks-tv
systemctl start --no-block multi-user.target
until_ok 120 systemctl is-active fliks-storage.path NetworkManager

echo "=== a box that hosts nothing"
want "helper" inactive "$(systemctl is-active fliks-storage)"
want "nothing mounted" 0 "$(count)"
mkdir -p /data/server.deleted/app
until_ok 30 '[ ! -e /data/server.deleted ]' && echo "ok   a deletion cut short is ended" || fail "a deletion cut short stays"
case $(call AddShare ssssssb nas smb 10.0.2.2 films me right false) in *"no server here"*) echo "ok   no share without a server" ;; *) fail "a share without a server" ;; esac

echo "=== disks"
mkdir -m 755 /data/server
until_ok 30 '[ "$(count)" = 6 ]' || fail "disks: $(ls /media/usb)"
systemctl is-active fliks-storage; ls -l /media/usb
exfat=$(echo /media/usb/Elements-????????) ; set -- /media/usb/Elements-*
want "two disks, one label, two folders" 2 $#
exfat='' ntfs='' ext4=$(echo /media/usb/Films-*) fat=$(echo /media/usb/STICK-*)
for d; do case $(at "$d") in *" exfat "*) exfat=$d ;; *" ntfs3 "*) ntfs=$d ;; esac; done
[ -d "$exfat" ] && [ -d "$ntfs" ] && [ -d "$ext4" ] || fail "folders: '$exfat' '$ntfs' '$ext4'"
disks=$(call Disks); echo "$disks"
case $disks in *'"format"'*) echo "ok   the unreadable disk is told" ;; *) fail "the unreadable disk is not told" ;; esac
for d in "$exfat" "$ntfs" "$ext4" "$fat"; do
	! touch "$d/x" 2>/dev/null || fail "$d is writable"
	case $(at "$d") in *nosuid,nodev,noexec*) ;; *) fail "$d: $(at "$d")" ;; esac
	call SetWritable sb "${d##*/}" true
	touch "$d/x" "$d/Été.txt" && [ -e "$d/Été.txt" ] && dd if=/dev/urandom of="$d/film" bs=1M count=8 2>/dev/null || fail "$d is not writable"
	sync
done
want "the app's user sees nothing" "" "$(for d in "$exfat" "$ntfs" /media/usb; do su -s /bin/sh fliks -c "ls -d $d/*" 2>/dev/null; done)"

echo "=== who may ask"
want "the app" 0 "$(su -s /bin/sh fliks -c 'busctl call media.fliks.Storage /media/fliks/Storage media.fliks.Storage Disks >/dev/null 2>&1; echo $?')"
want "another user" 1 "$(su -s /bin/sh nobody -c 'busctl call media.fliks.Storage /media/fliks/Storage media.fliks.Storage Disks >/dev/null 2>&1; echo $?')"
case $(call Eject s ../../data) in *"disk"*) echo "ok   an unknown disk" ;; *) fail "an unknown disk" ;; esac

echo "=== a server in its own root sees them come and go"
mkdir /run/r && mount --bind / /run/r
cat > /run/reader.sh <<'R'
ls -l /media/usb; while :; do for f in /media/usb/*/film; do cat "$f" >/dev/null 2>&1 && echo "${f%/film}" > /run/reader/last; done; sleep 0.2; done
R
systemd-run -q --unit=reader -p RootDirectory=/run/r -p BindPaths="/media /run/reader.sh" -p RuntimeDirectory=reader \
	-p User=nobody -p SupplementaryGroups=fliks-media -p ProtectSystem=strict -p MountAPIVFS=yes /bin/sh /run/reader.sh
sleep 3
want "reader" active "$(systemctl is-active reader)"
[ -s /run/reader/last ] || { fail "the server reads nothing"; journalctl -b --no-pager -o cat -u reader | tail -8; ls -ld /run/reader /run/reader/*; }
usb() { readlink -f "/sys/class/block/$(at "$1" | sed 's|.*/dev/\([a-z]*\).*|\1|')" | sed 's|\(/usb[0-9]*/[^/]*\)/.*|\1|'; }
port=$(usb "$exfat"); echo "$port"
i=0 lost=0
while [ $i -lt 20 ]; do
	i=$((i + 1))
	echo 0 > "$port/authorized"
	until_ok 10 "[ ! -e '$exfat' ]" || { lost=$((lost + 1)); echo "round $i: still there"; }
	echo 1 > "$port/authorized"
	until_ok 15 "[ -s '$exfat/film' ]" || { lost=$((lost + 1)); echo "round $i: not back"; }
done
want "20 unplugs while it is read" 0 $lost
want "the other disks did not move" 6 "$(count)"
[ -s "$ntfs/film" ] && [ -s "$ext4/film" ] || fail "another disk was lost"
want "reader" active "$(systemctl is-active reader)"
case $(at "$exfat") in *" rw,"*) echo "ok   still allowed to write" ;; *) fail "no longer writable: $(at "$exfat")" ;; esac
rm -f /run/reader/last; until_ok 20 "[ -s /run/reader/last ]" || fail "the server lost the disks"

cpu() { systemctl show -P CPUUsageNSec fliks-storage; }
before=$(cpu); sleep 10; used=$((($(cpu) - before) / 1000000))
[ $used -lt 200 ] && echo "ok   at rest: $used ms in 10 s" || fail "$used ms of processor in 10 s with nothing to do"

echo "=== eject"
a=$(echo /media/usb/PartA-*) b=$(echo /media/usb/PartB-*)
call SetWritable sb "${b##*/}" true
# What the server says: 0 someone watches, 1 nobody, 2 no answer.
says() { printf '#!/bin/sh\nexit %s\n' "$1" > /run/says; }
says 1; chmod 755 /run/says; mount --bind /run/says /usr/libexec/fliks-fetch
# $1: why it is refused. Both parts stay, each as it was.
refused() {
	case $(call Eject s "${a##*/}") in *busy*) ;; *) fail "ejected: $1" ;; esac
	want "$1: still there, as they were" "ro rw" "$(for p in "$a" "$b"; do at "$p" | sed 's/.* //; s/,.*//'; done | tr '\n' ' ' | sed 's/ $//')"
	touch "$b/y" || fail "$1: no longer writable"
}
exec 3>> "$b/x"; refused "a file being written"; exec 3>&-
exec 3< "$a" 4< "$b/x"
says 0; refused "someone watches"
says 2; refused "the server does not say"
says 1; want "eject both parts, films being analysed, one may be written to" "" "$(call Eject s "${b##*/}")"
until_ok 10 "[ ! -e '$a' ] && [ ! -e '$b' ]" || fail "a part is still there"
exec 3<&- 4<&-
umount /usr/libexec/fliks-fetch
sh -c 'exec 3<"$1"; sleep 5' - "$ext4/film" &
sleep 1
case $(call Eject s "${ext4##*/}") in *busy*) echo "ok   not while it is read, with no server to ask" ;; *) fail "ejected while it is used" ;; esac
wait $!
systemctl stop reader
want "eject" "" "$(call Eject s "${ext4##*/}")"
sleep 2
[ ! -e "$ext4" ] || fail "ejected, still there"
case $(call Disks) in *"${ext4##*/}"*) fail "ejected, still listed" ;; *) echo "ok   gone from the list" ;; esac
call SetWritable sb "${ntfs##*/}" false
! touch "$ntfs/y" 2>/dev/null || fail "NTFS is still writable"

echo "=== a USB controller that dies"
before=$(count)
# Its registers no longer answer, as after a drop of the voltage.
controller=$(basename "$(readlink -f /sys/bus/usb/devices/usb1/..)")
printf '\000\000' | dd of="/sys/bus/pci/devices/$controller/config" bs=1 seek=4 conv=notrunc 2>/dev/null
# The next look at a port finds it out.
cat /sys/bus/usb/devices/usb1/1-0:1.0/usb1-port*/disable >/dev/null 2>&1
until_ok 60 'grep -q result=ok /run/fliks-usb.state' || { fail "not started again"; journalctl -k -b --no-pager -o cat | tail -15; }
cat /run/fliks-usb.state
until_ok 40 '[ "$(count)" -ge "$before" ] && echo 3 > /proc/sys/vm/drop_caches && cat "$ntfs/film"' && echo "ok   its $before disks are back" || fail "disks after it: $(ls /media/usb)"

echo "=== network folders"
until_ok 60 'ip route | grep -q default' || fail "no network"
add() { call AddShare ssssssb "$@"; }
why() { case $4 in *"$3"*) echo "ok   $1" ;; *) fail "$1: $4" ;; esac; }
why "wrong password" - "ermission denied" "$(add nas smb 10.0.2.2 films me wrong false)"
why "no such folder" - "o such file" "$(add nas smb 10.0.2.2 nothing me 'ri=ght, 1' false)"
why "no such address" - "no answer" "$(add nas smb 10.0.2.77 films me 'ri=ght, 1' false)"
want "nothing kept of those" "" "$(ls /data/server/shares 2>/dev/null)"
want "right password" "" "$(add nas smb 10.0.2.2 films me 'ri=ght, 1' false)"
want "a guest" "" "$(add open smb 10.0.2.2 open '' '' true)"
want "NFS 4" "" "$(add new nfs 10.0.2.2 /new '' '' true)"
want "NFS 3" "" "$(add old nfs 10.0.2.2 /old '' '' true)"
why "no such NFS folder" - "o such file" "$(add x nfs 10.0.2.2 /nothing '' '' false)"
why "name taken" - "nas" "$(add nas smb 10.0.2.2 films me 'ri=ght, 1' false)"
grep ' /media/net' /proc/self/mountinfo
want "SMB film" film "$(cat /media/net/nas/film)"
for d in new old; do echo film > /media/net/$d/film; want "NFS film, $d" film "$(cat /media/net/$d/film)"; done
touch /media/net/open/x || fail "the guest folder is not writable"
! touch /media/net/nas/x 2>/dev/null || fail "the NAS is writable"
want "files for root only" "-rw------- drwx------" "$(ls -ld /data/server/shares/nas /data/server/shares | sort -r | cut -c1-10 | tr '\n' ' ' | sed 's/ $//' | awk '{ print ($1 ~ /^-/) ? $1 " " $2 : $2 " " $1 }')"
want "no password in what is shown" "" "$(call Shares | grep ght)"
want "no password in the journal" "" "$(journalctl -b --no-pager | grep -v 'audit\|storage-guest' | grep 'ri=ght')"

echo "=== what the network shares"
want "its socket, for the app alone" "srw------- fliks" "$(ls -l /run/fliks-find.sock | awk '{ print $1, $3 }')"
# The question comes from a file: nothing in the box writes to such a socket. The rest is the real unit.
mkdir -p /run/systemd/system/fliks-find@.service.d
printf '[Service]\nStandardInput=file:/run/question\nStandardOutput=truncate:/run/answer\n' > /run/systemd/system/fliks-find@.service.d/test.conf
systemctl daemon-reload
ask() { (umask 077; echo "$1" > /run/question); systemctl start --wait fliks-find@test; cat /run/answer; }
folders() { ask "{\"folders\":{\"address\":\"$1\",\"user\":\"$2\",\"password\":\"$3\"}}"; }
why "machines, none here" - '{"machines":[' "$(ask '"machines"')"
got=$(folders 10.0.2.2 me 'ri=ght, 1')
for d in films open; do why "folder $d" - "{\"kind\":\"smb\",\"path\":\"$d\"}" "$got"; done
want "nothing hidden" "" "$(echo "$got" | grep -F '$')"
want "folders, wrong password" '{"problem":"denied"}' "$(folders 10.0.2.2 me wrong)"
want "no machine there" '{"problem":"unreachable"}' "$(folders 10.0.2.77 me 'ri=ght, 1')"
want "another network" '{"problem":"unreachable"}' "$(folders 192.0.2.7 me 'ri=ght, 1')"
want "no password in its journal" "" "$(journalctl -b --no-pager -u 'fliks-find@*' | grep 'ri=ght')"
rm -f /run/question

echo "=== the NAS goes silent, then comes back"
echo "@nas-off"; sleep 2
want "a silent NAS still shows its NFS folders" '{"kind":"nfs","path":"/old"}' "$(folders 10.0.2.2 me 'ri=ght, 1' | grep -o '{"kind":"nfs","path":"/old"}')"
start=$(cut -d. -f1 /proc/uptime)
echo 3 > /proc/sys/vm/drop_caches
cat /media/net/nas/film >/dev/null 2>&1 && fail "read a film from a silent NAS"
echo "a read gives up after $(($(cut -d. -f1 /proc/uptime) - start)) s"
[ $(($(cut -d. -f1 /proc/uptime) - start)) -lt 120 ] || fail "a read waits too long"
systemctl restart fliks-storage
start=$(cut -d. -f1 /proc/uptime); call Disks >/dev/null; call Shares >/dev/null
[ $(($(cut -d. -f1 /proc/uptime) - start)) -lt 5 ] || fail "a silent NAS holds back the helper"
echo "@nas-on"
until_ok 90 '[ "$(cat /media/net/nas/film)" = film ]' && echo "ok   the NAS is back" || fail "the NAS did not come back"
umount -l /media/net/*; systemctl restart fliks-storage
# This NFS server forgets what is in a file, not the file.
until_ok 40 '[ "$(cat /media/net/nas/film)" = film ] && [ -d /media/net/open ] && [ -s /media/net/new/film ] && [ -s /media/net/old/film ]' && echo "ok   mounted again at start" || { fail "folders are not mounted again at start"; ls -l /media/net/*; }
want "remove" "" "$(call RemoveShare s nas)"
[ ! -e /media/net/nas ] && [ ! -e /data/server/shares/nas ] || fail "a removed share is left"

echo "=== the helper"
journalctl -b --no-pager -o cat -u fliks-storage | tail -40
want "failed units" "" "$(systemctl list-units --failed --plain --no-legend | awk '{print $1}' | grep storage)"
want "restarts" 0 "$(systemctl show -P NRestarts fliks-storage)"
echo "memory: $(grep VmRSS "/proc/$(systemctl show -P MainPID fliks-storage)/status")"
echo "=== end: $failures failures"
