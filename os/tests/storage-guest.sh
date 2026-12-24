# shellcheck shell=sh
# Disks and network folders, run by qemu.sh with four USB disks and a NAS at 10.0.2.2.
failures=0
fail() { echo "FAIL: $*"; failures=$((failures + 1)); }
want() { if [ "$2" = "$3" ]; then echo "ok   $1"; else fail "$1: '$3', not '$2'"; fi; }
# until_ok <seconds> <command>: waits for it.
until_ok() { n=$1; shift; while ! eval "$*" >/dev/null 2>&1; do [ "$n" -gt 0 ] || return 1; n=$((n - 1)); sleep 1; done; }
call() { busctl --timeout=90 call media.fliks.Storage /media/fliks/Storage media.fliks.Storage "$@" 2>&1; }
at() { awk -v m="$1" '$5 == m' /proc/self/mountinfo; }
count() { find /media/usb -mindepth 1 -maxdepth 1 2>/dev/null | wc -l; }
systemctl mask --runtime --now fliks-app >/dev/null 2>&1
systemctl start --no-block multi-user.target
until_ok 60 systemctl is-active fliks-storage.path NetworkManager

echo "=== a box that hosts nothing"
want "helper" inactive "$(systemctl is-active fliks-storage)"
want "nothing mounted" 0 "$(count)"
case $(call AddShare ssssssb nas smb 10.0.2.2 films me right false) in *"no server here"*) echo "ok   no share without a server" ;; *) fail "a share without a server" ;; esac

echo "=== disks"
mkdir -m 755 /data/server
until_ok 30 '[ "$(count)" = 3 ]' || fail "disks: $(ls /media/usb)"
systemctl is-active fliks-storage; ls -l /media/usb
exfat=$(echo /media/usb/Elements-????????) ; set -- /media/usb/Elements-*
want "two disks, one label, two folders" 2 $#
exfat='' ntfs='' ext4=$(echo /media/usb/Films-*)
for d; do case $(at "$d") in *" exfat "*) exfat=$d ;; *" ntfs3 "*) ntfs=$d ;; esac; done
[ -d "$exfat" ] && [ -d "$ntfs" ] && [ -d "$ext4" ] || fail "folders: '$exfat' '$ntfs' '$ext4'"
disks=$(call Disks); echo "$disks"
case $disks in *'"format"'*) echo "ok   the unreadable disk is told" ;; *) fail "the unreadable disk is not told" ;; esac
for d in "$exfat" "$ntfs" "$ext4"; do
	! touch "$d/x" 2>/dev/null || fail "$d is writable"
	case $(at "$d") in *nosuid,nodev,noexec*) ;; *) fail "$d: $(at "$d")" ;; esac
	call SetWritable sb "${d##*/}" true
	touch "$d/x" && dd if=/dev/urandom of="$d/film" bs=1M count=8 2>/dev/null || fail "$d is not writable"
	sync
done
want "a normal user sees nothing" "" "$(su -s /bin/sh fliks -c "ls $exfat" 2>/dev/null)"

echo "=== who may ask"
want "the app" 0 "$(su -s /bin/sh fliks -c 'busctl call media.fliks.Storage /media/fliks/Storage media.fliks.Storage Disks >/dev/null 2>&1; echo $?')"
want "another user" 1 "$(su -s /bin/sh nobody -c 'busctl call media.fliks.Storage /media/fliks/Storage media.fliks.Storage Disks >/dev/null 2>&1; echo $?')"
case $(call Eject s ../../data) in *"disk"*) echo "ok   an unknown disk" ;; *) fail "an unknown disk" ;; esac

echo "=== a server in its own root sees them come and go"
mkdir /run/r && mount --bind / /run/r
cat > /run/reader.sh <<'R'
while :; do for f in /media/usb/*/film; do cat "$f" >/dev/null 2>&1 && echo "${f%/film}" > /run/reader/last; done; sleep 0.2; done
R
systemd-run -q --unit=reader -p RootDirectory=/run/r -p BindPaths="/media /run/reader.sh" -p RuntimeDirectory=reader \
	-p User=nobody -p SupplementaryGroups=fliks-media -p ProtectSystem=strict -p MountAPIVFS=yes /bin/sh /run/reader.sh
sleep 3
want "reader" active "$(systemctl is-active reader)"
[ -s /run/reader/last ] || fail "the server reads nothing"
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
want "the other disks did not move" 3 "$(count)"
[ -s "$ntfs/film" ] && [ -s "$ext4/film" ] || fail "another disk was lost"
want "reader" active "$(systemctl is-active reader)"
case $(at "$exfat") in *" rw,"*) echo "ok   still allowed to write" ;; *) fail "no longer writable: $(at "$exfat")" ;; esac
rm -f /run/reader/last; until_ok 20 "[ -s /run/reader/last ]" || fail "the server lost the disks"

echo "=== eject"
sh -c 'exec 3<"$1"; sleep 5' - "$ext4/film" &
sleep 1
case $(call Eject s "${ext4##*/}") in *busy*) echo "ok   not while it is read" ;; *) fail "ejected while it is read" ;; esac
wait $!
systemctl stop reader
want "eject" "" "$(call Eject s "${ext4##*/}")"
sleep 2
[ ! -e "$ext4" ] || fail "ejected, still there"
case $(call Disks) in *"${ext4##*/}"*) fail "ejected, still listed" ;; *) echo "ok   gone from the list" ;; esac
call SetWritable sb "${ntfs##*/}" false
! touch "$ntfs/y" 2>/dev/null || fail "NTFS is still writable"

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
want "NFS" "" "$(add nfs nfs 10.0.2.2 /nfs '' '' false)"
why "name taken" - "nas" "$(add nas smb 10.0.2.2 films me 'ri=ght, 1' false)"
grep ' /media/net' /proc/self/mountinfo
want "SMB film" film "$(cat /media/net/nas/film)"
want "NFS film" film "$(cat /media/net/nfs/film)"
touch /media/net/open/x || fail "the guest folder is not writable"
! touch /media/net/nas/x 2>/dev/null || fail "the NAS is writable"
want "files for root only" "600 700" "$(stat -c %a /data/server/shares/nas) $(stat -c %a /data/server/shares)"
want "no password in what is shown" "" "$(call Shares | grep ght)"
want "no password in the journal" "" "$(journalctl -b --no-pager | grep -v 'audit\|storage-guest' | grep 'ri=ght')"

echo "=== the NAS goes silent, then comes back"
echo "@nas-off"; sleep 2
start=$(cut -d. -f1 /proc/uptime)
cat /media/net/nas/film >/dev/null 2>&1; ls /media/net/nas/deep >/dev/null 2>&1
echo "a read gives up after $(($(cut -d. -f1 /proc/uptime) - start)) s"
[ $(($(cut -d. -f1 /proc/uptime) - start)) -lt 120 ] || fail "a read waits too long"
systemctl restart fliks-storage
start=$(cut -d. -f1 /proc/uptime); call Disks >/dev/null; call Shares >/dev/null
[ $(($(cut -d. -f1 /proc/uptime) - start)) -lt 5 ] || fail "a silent NAS holds back the helper"
echo "@nas-on"
until_ok 90 '[ "$(cat /media/net/nas/film)" = film ]' && echo "ok   the NAS is back" || fail "the NAS did not come back"
umount -l /media/net/nas /media/net/open /media/net/nfs; systemctl restart fliks-storage
until_ok 40 '[ "$(cat /media/net/nas/film)" = film ] && [ -d /media/net/open ] && [ "$(cat /media/net/nfs/film)" = film ]' || fail "folders are not mounted again at start"
want "remove" "" "$(call RemoveShare s nas)"
[ ! -e /media/net/nas ] && [ ! -e /data/server/shares/nas ] || fail "a removed share is left"

echo "=== the helper"
journalctl -b --no-pager -o cat -u fliks-storage | tail -40
want "failed units" "" "$(systemctl list-units --failed --plain --no-legend | awk '{print $1}' | grep storage)"
want "restarts" 0 "$(systemctl show -P NRestarts fliks-storage)"
echo "memory: $(grep VmRSS "/proc/$(systemctl show -P MainPID fliks-storage)/status")"
echo "=== end: $failures failures"
