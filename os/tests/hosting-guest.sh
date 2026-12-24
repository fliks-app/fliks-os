# shellcheck shell=sh
# The box's own server, run by qemu.sh with a real server file and an empty USB stick.
failures=0
fail() { echo "FAIL: $*"; failures=$((failures + 1)); }
want() { if [ "$2" = "$3" ]; then echo "ok   $1"; else fail "$1: '$3', not '$2'"; fi; }
until_ok() { n=$1; shift; while ! eval "$*" >/dev/null 2>&1; do [ "$n" -gt 0 ] || return 1; n=$((n - 1)); sleep 1; done; }
call() { busctl --timeout=90 call media.fliks.Storage /media/fliks/Storage media.fliks.Storage "$@" 2>&1; }
up() { cut -d. -f1 /proc/uptime; }
pid() { systemctl show -P MainPID "$1"; }
server=http://127.0.0.1:4848/api
ready() { until_ok "$1" "wget -q -O /dev/null $server/system/health"; }
logs() { journalctl -b --no-pager -o cat -u fliks-db -u fliks-server -u run-hosting.mount | tail -"$1" | cut -c1-220; tail -5 /data/server/db/log/* 2>/dev/null; }
# The stand-in for the app, which needs a GPU.
printf '#!/bin/sh\ntouch /run/fliks/healthy /run/fliks/idle\nwhile :; do systemd-notify WATCHDOG=1; sleep 20; done\n' > /run/stand-in
chmod 755 /run/stand-in
mount --bind /run/stand-in /usr/bin/fliks-tv
systemctl start --no-block multi-user.target
until_ok 60 systemctl is-active fliks-storage.path NetworkManager

echo "=== a box that hosts nothing"
for u in fliks-server fliks-db run-hosting.mount; do want "$u" inactive "$(systemctl is-active $u)"; done
case $(call SetServer b true) in *"server"*) echo "ok   not without its file" ;; *) fail "turned on without a file" ;; esac
[ ! -e /data/server ] || fail "a refused server left a folder"

echo "=== the first start"
mkdir -m 755 /data/server /data/server/images
for d in /dev/vd?; do [ "$(head -c4 "$d")" = hsqs ] && dd if="$d" of=/data/server/images/a.squashfs bs=1M 2>/dev/null; done
ln -s images/a.squashfs /data/server/current.squashfs
start=$(up)
want "turned on" "" "$(call SetServer b true)"
ready 900 || { fail "the server does not answer"; logs 40; }
echo "first start: $(($(up) - start)) s"
case $(call Server) in *false*) fail "$(call Server)" ;; *) echo "ok   says so" ;; esac
want "restarts" "0 0" "$(systemctl show -P NRestarts fliks-db) $(systemctl show -P NRestarts fliks-server)"

echo "=== what others can reach"
# Listening, on any address but loopback: the port in hexadecimal.
open=$(awk '$4 == "0A" && $2 !~ /^(0100007F|00000000000000000000000001000000):/ { sub(/.*:/, "", $2); print $2 }' /proc/net/tcp /proc/net/tcp6 | sort -u | tr '\n' ' ')
want "one open port, 4848" "12F0 " "$open"
awk '$4 == "07" { print "udp", $2 }' /proc/net/udp /proc/net/udp6
until_ok 30 'ip route | grep -q default'
me=$(ip -4 -o addr show | awk '$2 != "lo" { sub("/.*", "", $4); print $4; exit }')
wget -q -O /dev/null "http://$me:4848/" && echo "ok   the web page at $me" || fail "no web page at $me"

echo "=== what the server can see"
s=$(pid fliks-server) d=$(pid fliks-db)
want "its user" "971 970" "$(awk '/^Uid/ { print $2 }' "/proc/$s/status") $(awk '/^Uid/ { print $2 }' "/proc/$d/status")"
want "the group of the disks" 972 "$(awk -F: '$1 == "fliks-media" { print $3 }' /etc/group)"
want "no right left" "0000000000000000" "$(awk '/^CapEff/ { print $2 }' "/proc/$s/status")"
for p in $s $d; do
	want "nothing of the box ($p)" "" "$(ls -d "/proc/$p/root/data/fliks" "/proc/$p/root/data/nm" "/proc/$p/root/data/server" "/proc/$p/root/run/dbus" "/proc/$p/root/run/fliks" "/proc/$p/root/etc/shadow" "/proc/$p/root/etc/fliks" 2>/dev/null)"
	! touch "/proc/$p/root/app/x" 2>/dev/null || fail "its files can be changed"
done
want "the database sees no film" "" "$(ls "/proc/$d/root/media")"
want "folders" "drwx------ drwx------" "$(ls -ld /data/server/db /data/server/app | cut -c1-10 | tr '\n' ' ' | sed 's/ $//')"
want "the app's user reads nothing" "" "$(su -s /bin/sh fliks -c 'cat /data/server/db/.db-password /data/server/app/conf/.jwt-secret' 2>/dev/null)"
want "no password in the journal" 0 "$(journalctl -b --no-pager | grep -c -F "$(cat /data/server/db/.db-password)")"

echo "=== the disks, seen by the real server"
json='--header=Content-Type:application/json'
wget -q -O /run/admin $json --post-data '{"username":"admin","password":"for-this-test-1"}' $server/auth/setup || fail "no administrator"
wget -q -O /run/admin $json --post-data '{"username":"admin","password":"for-this-test-1"}' $server/auth/login || fail "no sign-in"
token=$(sed -n 's/.*"access_*[tT]oken":"\([^"]*\)".*/\1/p' /run/admin)
browse() { wget -q -O - --header="Authorization: Bearer $token" "$server/fs/browse?path=$1"; }
until_ok 20 'ls -d /media/usb/STICK-*'
stick=$(echo /media/usb/STICK-*)
call SetWritable sb "${stick##*/}" true; mkdir "$stick/Films"
case $(browse "$stick") in *Films*) echo "ok   the stick" ;; *) fail "the stick: $(browse "$stick" | head -c 300)" ;; esac
port=$(readlink -f "/sys/class/block/$(awk -v m="$stick" '$5 == m' /proc/self/mountinfo | sed 's|.*/dev/\([a-z]*\).*|\1|')" | sed 's|\(/usb[0-9]*/[^/]*\)/.*|\1|')
echo 0 > "$port/authorized"; until_ok 10 "[ ! -e '$stick' ]"
case $(browse "$stick") in *Films*) fail "an unplugged stick is still there" ;; *) echo "ok   unplugged" ;; esac
echo 1 > "$port/authorized"; until_ok 20 "[ -e '$stick/Films' ]"
case $(browse "$stick") in *Films*) echo "ok   plugged in again, server not restarted" ;; *) fail "the stick did not come back" ;; esac

echo "=== limits"
want "slice" "20 hosting.slice hosting.slice" "$(systemctl show -P CPUWeight hosting.slice) $(systemctl show -P Slice fliks-server) $(systemctl show -P Slice fliks-db)"
total=$(awk '/^MemTotal/ { print $2 * 1024 }' /proc/meminfo) max=$(cat /sys/fs/cgroup/hosting.slice/memory.max)
echo "limit $((max / 1048576)) MB of $((total / 1048576)), used $(($(cat /sys/fs/cgroup/hosting.slice/memory.current) / 1048576))"
[ "$max" -lt $((total * 55 / 100)) ] && echo "ok   memory" || fail "memory limit: $max"
want "falls before the app" "500 300" "$(cat "/proc/$s/oom_score_adj") $(cat "/proc/$d/oom_score_adj")"

echo "=== killed"
kill -9 "$s"; start=$(up); sleep 3; ready 120 && [ "$(pid fliks-server)" != "$s" ] && echo "ok   the server is back after $(($(up) - start)) s" || { fail "server killed"; logs 30; }
kill -9 "$d"; start=$(up); sleep 3
until_ok 180 "[ \"\$(systemctl is-active fliks-db)\" = active ]" && ready 120 && echo "ok   the database is back after $(($(up) - start)) s" || { fail "database killed"; logs 30; }

echo "=== off and on"
want "turned off" "" "$(call SetServer b false)"
until_ok 60 '! grep -q " /run/hosting " /proc/self/mountinfo' || { fail "its files are still held"; logs 20; }
for u in fliks-server fliks-db run-hosting.mount; do want "$u" inactive "$(systemctl is-active $u)"; done
want "no process left" "" "$(ps -o user,comm | grep -E '^(fliks-db|fliks-server|97[01]) ')"
case $(tail -3 /data/server/db/log/*.log) in *"shut down"*) echo "ok   the database was closed properly" ;; *) fail "the database was cut"; tail -5 /data/server/db/log/*.log ;; esac
systemctl start fliks-server; want "stays off at the next start of the box" inactive "$(systemctl is-active fliks-server fliks-db | sort -u)"
start=$(up); want "turned on again" "" "$(call SetServer b true)"
ready 300 && echo "later start: $(($(up) - start)) s" || { fail "not back"; logs 30; }
case $(wget -q -O - $json --post-data '{"username":"admin","password":"for-this-test-1"}' $server/auth/login) in *oken*) echo "ok   the library is still there" ;; *) fail "the account is gone" ;; esac

echo "=== units"
want "failed units" "" "$(systemctl list-units --failed --plain --no-legend | awk '{print $1}' | grep -E 'hosting|fliks-(db|server|storage)')"
journalctl -b --no-pager -o cat | grep -iE 'ordering cycle|seccomp|audit.*(ffmpeg|fliks|postgres)' | head -5
echo "=== end: $failures failures"
