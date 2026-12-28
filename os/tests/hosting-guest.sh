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
# as <user> <command>, then what it made: an empty answer alone could be a command that never ran.
as() { su -s /bin/sh "$1" -c "$2" 2>&1; }
size() { ls -l "$1" 2>/dev/null | awk '{ print $5 }'; }
# How many programs run as the server or its database: "ps" cuts their names.
owned() { grep -lE '^Uid:.97[01]' /proc/[0-9]*/status 2>/dev/null | wc -l; }
ready() { until_ok "$1" "wget -q -O /dev/null $server/auth/setup"; }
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
for d in /dev/vd?; do [ "$(head -c4 "$d")" = hsqs ] && dd if="$d" of=/data/server/images/1.0.0.squashfs bs=1M 2>/dev/null; done
ln -s images/1.0.0.squashfs /data/server/current.squashfs
start=$(up)
want "turned on" "" "$(call SetServer b true)"
said='' now=''
until_ok 900 'now=$(call Server | sed -n "s/.*\"step\" s \"\([a-z]*\)\".*/\1/p"); case " $said " in *" $now "*) ;; *) said="$said $now" ;; esac; wget -q -O /dev/null $server/auth/setup' || { fail "the server does not answer"; logs 40; }
# This disk may be too fast for the second one to be seen.
case "$said |$now" in " creating |" | " creating writing |") echo "ok   the steps the TV shows:$said" ;; *) fail "the steps the TV shows: $said |$now" ;; esac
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
until_ok 30 'journalctl -b --no-pager -o cat -u fliks-announce | grep -q "successfully established"' && echo "ok   announced" || { fail "not announced"; journalctl -b --no-pager -o cat -u fliks-announce | tail -10; }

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
want "the app's user reads nothing" "" "$(su -s /bin/sh fliks -c 'cat /data/server/db-password /data/server/app/conf/.jwt-secret' 2>/dev/null)"
want "no password in the journal" 0 "$(journalctl -b --no-pager | grep -c -F "$(cat /data/server/db-password)")"

echo "=== a server that was broken into"
shown() { call Server | grep -o '"code" s "[^"]*"' | cut -d'"' -f4; }
code=$(cat /data/server/app/conf/.setup-code)
want "its code is shown" "$code" "$(shown)"
echo 999999 > /data/secret
tamper() { as fliks-server "cd /data/server/app/conf && $1" || fail "not done: $1"; }
tamper 'mv .setup-code kept && ln -s /data/secret .setup-code'; want "not through a link" "" "$(shown)"
tamper 'rm .setup-code && mkfifo .setup-code'; want "nor a pipe" "" "$(shown)"
tamper 'rm .setup-code && ln -s /dev/zero .setup-code'; want "nor a device" "" "$(shown)"
tamper 'rm .setup-code && mv kept .setup-code'; want "its code again" "$code" "$(shown)"
# 0 someone watches, 1 nobody, 2 no answer.
watched() { /usr/libexec/fliks-fetch ask watched; echo $?; }
/usr/libexec/fliks-fetch ask ready && echo "ok   it answers the updater" || fail "it does not answer the updater"
want "nobody watches" 1 "$(watched)"
su -s /bin/sh fliks-db -c 'rm -f /data/server/db-password' 2>/dev/null; [ -s /data/server/db-password ] || fail "the database can delete its password file"
inside=/proc/$d/root/data/.db-password
want "the database reads its password" "$(cat /data/server/db-password)" "$(su -s /bin/sh fliks-db -c "cat $inside")"
su -s /bin/sh fliks-db -c "echo x > $inside" 2>/dev/null && fail "the database can change its password"
rm /data/secret

echo "=== the disks, seen by the real server"
json='--header=Content-Type:application/json'
wget -q -O /dev/null $json --post-data '{"username":"admin","password":"for-this-test-1"}' $server/auth/setup 2>/dev/null && fail "an administrator without the code"
wget -q -O /run/admin $json --post-data "{\"username\":\"admin\",\"password\":\"for-this-test-1\",\"code\":\"$code\"}" $server/auth/setup || fail "no administrator"
wget -q -O /run/admin $json --post-data '{"username":"admin","password":"for-this-test-1"}' $server/auth/login || fail "no sign-in"
token=$(sed -n 's/.*"access_*[tT]oken":"\([^"]*\)".*/\1/p' /run/admin)
browse() { wget -q -O - --header="Authorization: Bearer $token" "$server/fs/browse?path=$1"; }
until_ok 20 'ls -d /media/usb/STICK-*'
stick=$(echo /media/usb/STICK-*)
call SetWritable sb "${stick##*/}" true; mkdir "$stick/Films"; sync
case $(browse "$stick") in *Films*) echo "ok   the stick" ;; *) fail "the stick: $(browse "$stick" | head -c 300)" ;; esac
port=$(readlink -f "/sys/class/block/$(awk -v m="$stick" '$5 == m' /proc/self/mountinfo | sed 's|.*/dev/\([a-z]*\).*|\1|')" | sed 's|\(/usb[0-9]*/[^/]*\)/.*|\1|')
echo 0 > "$port/authorized"; until_ok 10 "[ ! -e '$stick' ]"
case $(browse "$stick") in *Films*) fail "an unplugged stick is still there" ;; *) echo "ok   unplugged" ;; esac
echo 1 > "$port/authorized"; until_ok 20 "[ -e '$stick/Films' ]"
case $(browse "$stick") in *Films*) echo "ok   plugged in again, server not restarted" ;; *) fail "the stick did not come back" ;; esac

echo "=== a film played as it is"
# The server's own ffmpeg, run as the server is: the box has no encoder, and without a /dev this one crashes.
systemd-run --pipe --wait --quiet -p RootDirectory=/run/hosting -p PrivateDevices=yes -p User=fliks-server /usr/lib/jellyfin-ffmpeg/ffmpeg -nostdin -v error -f lavfi -i testsrc2=size=320x180:rate=10:duration=20 \
	-c:v libx264 -preset ultrafast -pix_fmt yuv420p -f matroska - > "$stick/Films/Test Clip (2020).mkv" && [ -s "$stick/Films/Test Clip (2020).mkv" ] || fail "no film made"
send() { wget -q -O - $json --header="Authorization: Bearer $token" --post-data "$2" "$server/$1"; }
send libraries "{\"name\":\"Films\",\"mediaTypes\":[\"movie\"],\"path\":\"$stick/Films\"}" >/dev/null || fail "no library"
film=$(send imports/library/orphans/relink "{\"libraryId\":1,\"type\":\"movie\",\"title\":\"Test Clip\",\"folderName\":\"\",\"scanRoot\":\"$stick/Films\",\"files\":[{\"filePath\":\"$stick/Films/Test Clip (2020).mkv\"}]}")
case $film in *'"linked":1'*) ;; *) fail "the film is not in the library: $film" ;; esac
play='{"directPlayProfiles":[{"containers":["mkv","matroska"],"videoCodecs":["h264"],"audioCodecs":["aac"]}],"supportsDirectPlay":true}'
until_ok 60 "send stream/1/playback-info '$play' > /run/play" || fail "the film does not open"
want "not converted" DirectPlay "$(sed -n 's/.*"playMethod":"\([^"]*\)".*/\1/p' /run/play)"
sid=$(sed -n 's/.*"sessionId":"\([^"]*\)".*/\1/p' /run/play)
wget -q -O /dev/null --header="Authorization: Bearer $token" "$server/stream/1?sid=$sid" || fail "the film cannot be read"
want "it is watched" 0 "$(watched)"
wget -q -O /dev/null $json --header="Authorization: Bearer $(cat /data/server/app/conf/.engine-token)" --post-data '{"action":"stop"}' "http://127.0.0.1:4850/v1/sessions/$sid/command" || fail "it does not close"
want "and no more once closed" 1 "$(watched)"

echo "=== limits"
want "slice" "20 hosting.slice hosting.slice" "$(systemctl show -P CPUWeight hosting.slice) $(systemctl show -P Slice fliks-server) $(systemctl show -P Slice fliks-db)"
total=$(awk '/^MemTotal/ { print $2 * 1024 }' /proc/meminfo) max=$(cat /sys/fs/cgroup/hosting.slice/memory.max)
echo "limit $((max / 1048576)) MB of $((total / 1048576)), used $(($(cat /sys/fs/cgroup/hosting.slice/memory.current) / 1048576))"
[ "$max" -lt $((total * 55 / 100)) ] && echo "ok   memory" || fail "memory limit: $max"
# Without swap, a soft limit only slows the server to a stop, well before the hard one.
want "no soft limit" max "$(cat /sys/fs/cgroup/hosting.slice/memory.high)"
want "the server reads its limit" "$max" "$(cat "/proc/$s/root/sys/fs/cgroup/hosting.slice/memory.max")"
want "falls before the app" "500 300" "$(cat "/proc/$s/oom_score_adj") $(cat "/proc/$d/oom_score_adj")"
# Whatever the server writes, the app can still download an update.
rest=$((($(df -kP /data | awk 'END { print $4 }') - 1024) * 1024))
want "the server takes the rest" "0 $rest" "$(as fliks-server "fallocate -l $rest /data/server/app/fill"; echo "$? $(size /data/server/app/fill)")"
case $(as fliks-server "dd if=/dev/zero of=/data/server/app/more bs=1M count=8") in *"No space"*) echo "ok   the card is full for the server" ;; *) fail "the server can write on" ;; esac
want "room for an update" "0 838860800" "$(as fliks 'fallocate -l 838860800 /data/fliks/fill'; echo "$? $(size /data/fliks/fill)")"
rm -f /data/server/app/fill /data/server/app/more /data/fliks/fill

echo "=== killed"
kill -9 "$s"; start=$(up); sleep 3; ready 120 && [ "$(pid fliks-server)" != "$s" ] && echo "ok   the server is back after $(($(up) - start)) s" || { fail "server killed"; logs 30; }
kill -9 "$d"; start=$(up); sleep 3
until_ok 180 "[ \"\$(systemctl is-active fliks-db)\" = active ]" && ready 120 && echo "ok   the database is back after $(($(up) - start)) s" || { fail "database killed"; logs 30; }

echo "=== out of memory"
slice=/sys/fs/cgroup/hosting.slice
kills() { awk '$1 == "oom_kill" { print $2 }' $slice/memory.events; }
silences() { journalctl -b --no-pager -o cat -u fliks-server-watch | grep -c "no longer answers"; }
want "watched" active "$(systemctl is-active fliks-server-watch)"
# A program the kernel may not kill leaves too little for the server, whatever it gives back.
# Without the watch, tried next: it could be the first to end it.
systemctl stop fliks-server-watch
take=$((max - 128 * 1048576)) killed=$(kills) start=$(up)
sh -c "echo \$\$ > $slice/fliks-server.service/cgroup.procs; echo -1000 > /proc/self/oom_score_adj; { head -c $take /dev/zero; sleep 3000; } | tail -c $take > /dev/null" &
until_ok 900 '[ "$(kills)" != "$killed" ]' && echo "ok   the kernel kills $(($(kills) - killed)) after $(($(up) - start)) s" || { fail "the kernel kills nothing"; logs 20; }
# With the memory each one held.
journalctl -b -k --no-pager -o cat | grep -o 'Killed process.*' | tail -3 | cut -c1-160
# Gone with the server, unless the kernel left its first program alive.
for p in $(cat $slice/fliks-server.service/cgroup.procs 2>/dev/null); do [ "$(cat "/proc/$p/oom_score_adj" 2>/dev/null)" != -1000 ] || kill -9 "$p"; done
ready 300 && echo "ok   it answers again after $(($(up) - start)) s" || { fail "it does not come back"; logs 30; }
systemctl start fliks-server-watch

echo "=== hung"
# The watch counts silences only once it has had an answer.
sleep 30; s=$(pid fliks-server) watching=$(pid fliks-server-watch) silent=$(silences) start=$(up)
kill -STOP "$s" || fail "not stopped: $s"
until_ok 400 '[ "$(pid fliks-server)" != "$s" ]' || { fail "nothing ends it"; kill -CONT "$s"; logs 20; }
echo "ended after $(($(up) - start)) s"
want "by the watch, once" $((silent + 1)) "$(silences)"
ready 300 && echo "ok   it answers again after $(($(up) - start)) s" || { fail "it does not come back"; logs 30; }
want "watched again" yes "$(until_ok 30 "p=\$(pid fliks-server-watch); [ \$p != 0 ] && [ \$p != $watching ]" && echo yes)"

echo "=== off and on"
[ "$(owned)" -gt 2 ] || fail "its programs are not seen: $(owned)"
want "turned off" "" "$(call SetServer b false)"
until_ok 660 '! grep -q " /run/hosting " /proc/self/mountinfo' || { fail "its files are still held"; logs 20; }
for u in fliks-server fliks-db fliks-announce fliks-server-watch run-hosting.mount; do want "$u" inactive "$(systemctl is-active $u)"; done
want "no process left" 0 "$(owned)"
case $(tail -3 /data/server/db/log/*.log) in *"shut down"*) echo "ok   the database was closed properly" ;; *) fail "the database was cut"; tail -5 /data/server/db/log/*.log ;; esac
systemctl start fliks-server; want "stays off at the next start of the box" inactive "$(systemctl is-active fliks-server fliks-db | sort -u)"
left=$(ls /data/fliks/server 2>/dev/null) # by the checks made while it was on
as fliks 'mkdir -p /data/fliks/server && touch /data/fliks/server/now' || fail "no request"
until_ok 60 '[ ! -e /data/fliks/server/now ]' && want "no update while off" "$left" "$(ls /data/fliks/server)" || fail "the request stays"
start=$(up); want "turned on again" "" "$(call SetServer b true)"
ready 300 && echo "later start: $(($(up) - start)) s" || { fail "not back"; logs 30; }
case $(wget -q -O - $json --post-data '{"username":"admin","password":"for-this-test-1"}' $server/auth/login) in *oken*) echo "ok   the library is still there" ;; *) fail "the account is gone" ;; esac

echo "=== off, then on while the database still closes"
# Stopped, its last writer makes it close for as long as wanted.
writer=$(grep -l 'postgres: [c]heckpointer' /proc/[0-9]*/cmdline 2>/dev/null | cut -d/ -f3)
d=$(pid fliks-db); kill -STOP "$writer" || fail "no writer: $writer"
want "turned off" "" "$(call SetServer b false)"
until_ok 60 '[ "$(systemctl is-active fliks-server fliks-db | tr "\n" " ")" = "inactive deactivating " ]' || fail "not closing: $(systemctl is-active fliks-server fliks-db)"
case $(call Server) in *'"on" b false'*) echo "ok   says it is off" ;; *) fail "$(call Server)" ;; esac
start=$(up); want "turned on again" "" "$(call SetServer b true)"
[ $(($(up) - start)) -lt 5 ] || fail "the TV waits for the database"
sleep 5; want "it waits" "inactive deactivating " "$(systemctl is-active fliks-server fliks-db | tr '\n' ' ')"
# What the TV shows as "Starting…".
case $(call Server) in *'"on" b true'*'"running" b false'*) echo "ok   says it is on, not running yet" ;; *) fail "$(call Server)" ;; esac
kill -CONT "$writer"
ready 300 && [ "$(pid fliks-db)" != "$d" ] && echo "ok   it came at the end" || { fail "turned on, not back"; logs 30; }

echo "=== updates"
account() { wget -q -O - $json --post-data '{"username":"admin","password":"for-this-test-1"}' $server/auth/login; }
at() { basename "$(readlink /data/server/current.squashfs)" .squashfs; }
state() { tr '\n' ' ' < /data/server/update/state; }
for d in /dev/vd?; do [ "$(head -c10 "$d" | tr -d '\000')" = update.pub ] && updates=$d; done
mkdir -p /run/keys /data/fliks/server; cp -a /etc/fliks/. /run/keys/; tar -xOf "$updates" update.pub > /run/keys/update.pub
mount --bind /run/keys /etc/fliks
give() { systemctl reset-failed fliks-server-update 2>/dev/null; tar -xOf "$updates" "$1" > /data/fliks/server/part; mv /data/fliks/server/part /data/fliks/server/bundle.tar; }
# Waits $1 s for $2, or until the update's service fails, whose journal then says why.
ends() {
	until_ok "$1" "{ $2; } || systemctl -q is-failed fliks-server-update"
	eval "$2" && return
	journalctl -b --no-pager -o cat -u fliks-server-update | tail -20; logs 20
	fail "the update did not get there"
}
# Nobody watches: the engine must say so, through the token.
start=$(up); give good.tar
ends 900 '[ "$(at)" = 1.1.0 ] && grep -q result=ok /data/server/update/state'
want "a newer one" "result=ok version=1.1.0 tries=0 " "$(state)"
echo "update: $(($(up) - start)) s"
case $(account) in *oken*) echo "ok   the account is still there" ;; *) fail "the account is gone" ;; esac
# It changes the database, then does not start; at the return the database is late.
mkdir -p /run/systemd/system/fliks-db.service.d
printf '[Unit]\nConditionPathExists=!/run/late\n' > /run/systemd/system/fliks-db.service.d/late.conf
systemctl daemon-reload
start=$(up); give broken.tar
until_ok 600 '[ -e /data/server/update/before.dump ]' || fail "no database kept"
touch /run/late
ends 1200 'grep -q result=returned /data/server/update/state'
want "a broken one" "1.1.0 result=returned version=1.2.0 tries=1 " "$(at) $(state)"
sleep 40; want "kept while the database is not there" /data/server/app/restore.dump "$(ls -d /data/server/app/restore*.dump)"
rm /run/late; systemctl start fliks-db
ready 600 || { fail "the old one does not start"; logs 40; }
echo "return: $(($(up) - start)) s"
case $(account) in *oken*) echo "ok   the account is back" ;; *) fail "the database was not put back"; logs 30 ;; esac
want "nothing left behind" "1.0.0.squashfs 1.1.0.squashfs " "$(ls /data/server/images | tr '\n' ' ')"
want "put back at the first try or the second" "" "$(cd /data/server/app && ls -d restore*.dump 2>/dev/null)"

# A confirmation that never comes is ended: the image has no "timeout".
confirmed() {
	fliks-update confirm >/run/confirm.log 2>&1 &
	confirm=$!
	(sleep "$1" && kill $confirm) >/dev/null 2>&1 &
	wait $confirm
	ended=$?
	kill $! 2>/dev/null
	return $ended
}

echo "=== a system and a server update in the same minute"
t=/run/both; mkdir -p $t/etc/fliks $t/dt $t/work
(
	cd $t || exit
	openssl ecparam -name prime256v1 -genkey -noout -out key; openssl ec -in key -pubout -out etc/fliks/update.pub 2>/dev/null
	cp /etc/fliks-device etc/; printf 'VERSION=0.1.0\nVARIANT=release\n' > etc/fliks/release
	for f in boot-a.vfat boot-b.vfat root.squashfs; do head -c 3000000 /dev/urandom > $f; done
	gzip boot-a.vfat boot-b.vfat
	{ printf 'format=1\nkind=os\nvariant=release\nversion=0.2.0\n'; grep '^model=' etc/fliks-device; sha256sum boot-a.vfat.gz boot-b.vfat.gz root.squashfs; } > manifest
	openssl dgst -sha256 -sign key -out manifest.sig manifest
	tar -cf b.tar manifest manifest.sig boot-a.vfat.gz boot-b.vfat.gz root.squashfs
)
# The restart notes where the server stands when it is asked for.
printf '#!/bin/sh\n{ cat /data/server/update/state; ls /data/server/update/trial /run/fliks-server.installing; } >/run/at-restart 2>/dev/null\ntrue\n' > $t/reboot
chmod 755 $t/reboot
# The slot's boot partition and whether it is a trial, as the Raspberry Pi's firmware says it, then as GRUB does.
dt() {
	printf "\000\000\000\00$1" > $t/dt/partition; printf "\000\000\000\00$2" > $t/dt/tryboot
	echo "root=none fliks.slot=$(echo "$1" | tr 23 ab) fliks.trial=$2" > $t/cmdline
}
system() { FLIKS_ETC=$t/etc FLIKS_DT=$t/dt FLIKS_CMDLINE=$t/cmdline FLIKS_WORK=$t/work FLIKS_REBOOT=$t/reboot "$@"; }
dt 2 0; give again.tar
until_ok 120 '[ -e /run/fliks-server.installing ]' || fail "the server update did not start"
system fliks-update install $t/b.tar || fail "the system update"
want "restarted once the server is kept" "result=ok version=1.1.1 tries=0 " "$(tr '\n' ' ' </run/at-restart)"
dt 3 1; system confirmed 240 || { fail "the system is not confirmed"; cat /run/confirm.log; }
want "both kept" "result=ok version=0.1.0 tries=0  1.1.1" "$(tr '\n' ' ' <$t/work/state) $(at)"

echo "=== what a system on trial reads of the server"
# On trial for good, with nothing to write: only the judgement is real.
printf '#!/bin/sh\n[ "$1" != booted ] || echo b\n' > /run/on-trial; chmod 755 /run/on-trial
judged() {
	printf 'version=0.2.0\ntries=1\nnet=0\nsource=0\nserver=1\n' > $t/work/state
	FLIKS_BOOT=/run/on-trial FLIKS_WORK=$t/work confirmed 150
}
status() { echo "$(systemctl is-active run-hosting.mount) $(systemctl show -P ExecMainStatus fliks-server)"; }
drop() { mkdir -p "/run/systemd/system/$1.d"; printf '[Service]\n%b\n' "$2" > "/run/systemd/system/$1.d/test.conf"; systemctl daemon-reload; }
undrop() { rm -r "/run/systemd/system/$1.d"; systemctl daemon-reload; }
again() { systemctl stop run-hosting.mount; systemctl reset-failed; systemctl start --no-block fliks-server; sleep 30; echo "server: $(status)"; }
drop fliks-db.service 'ExecStartPre=/bin/sleep 600\nTimeoutStartSec=infinity'; again
judged && echo "ok   a database long to recover keeps the system" || fail "a slow database sends the system back: $(status)"
undrop fliks-db.service
# The server's own program fails each time it is run.
drop fliks-server.service 'ExecStart=\nExecStart=/usr/bin/sh -c "exit 1"'; again
until_ok 120 '[ "$(systemctl show -P NRestarts fliks-server)" -ge 3 ]' || fail "no crash loop: $(status)"
judged && echo "ok   a server that crashes in a loop keeps the system" || fail "a crashing server sends the system back: $(status)"
echo "restarted $(systemctl show -P NRestarts fliks-server) times"
undrop fliks-server.service
drop fliks-server.service 'User=no-such-user'; again
! judged && echo "ok   a server systemd cannot run: not confirmed" || fail "confirmed with $(status)"
undrop fliks-server.service
# Back to a sound server, or the status just left would explain the next refusal.
again; ready 600 || { fail "the server is not back"; logs 30; }
want "nothing left of it" 0 "$(systemctl show -P ExecMainStatus fliks-server)"
file=/data/server/images/$(at).squashfs
systemctl stop run-hosting.mount; mv "$file" "$file.aside"; head -c 1048576 /dev/urandom > "$file"; again
! judged && [ "$(systemctl show -P ExecMainStatus fliks-server)" -lt 200 ] && echo "ok   files that do not mount: not confirmed" || fail "confirmed, or not for the mount: $(status)"
systemctl stop run-hosting.mount; mv "$file.aside" "$file"; again
ready 600 || { fail "the server is not back"; logs 30; }

echo "=== deleted"
touch /data/fliks/server/manifest
# Turned off in the middle of a trial, which then waits for it.
give broken.tar
until_ok 300 '[ -e /data/server/update/trial ] && [ "$(at)" = 1.2.0 ]' || fail "no trial"
want "off during a trial" "" "$(call SetServer b false)"
# Stopped as it starts, the mount says "failed": nothing is held all the same.
until_ok 660 'case $(systemctl is-active run-hosting.mount) in inactive | failed) ! grep -q " /run/hosting " /proc/self/mountinfo ;; *) false ;; esac' || fail "still on"
want "the trial waits" activating "$(systemctl is-active fliks-server-update)"
# What a broken server could leave: a folder only its owner can empty, and more levels than files can be open.
chain=/data/server/app/chain$(i=0; while [ $i -lt 1500 ]; do printf /d; i=$((i + 1)); done)
want "traps" "0 drwx-----T deep" "$(as fliks-server 'cd /data/server/app && mkdir sticky chain && touch sticky/file && chmod 1700 sticky && i=0 && while [ $i -lt 1500 ]; do mkdir n && mv chain n/d && mv n chain && i=$((i + 1)) || exit 1; done'
	echo "$? $(ls -ld /data/server/app/sticky | cut -c1-10) $([ -d "$chain" ] && echo deep)")"
want "deleted" "" "$(call DeleteServer)"
want "nothing left" "" "$(ls -d /data/server* /data/fliks/server 2>/dev/null)"
for u in fliks-server fliks-db run-hosting.mount; do want "$u" inactive "$(systemctl is-active $u)"; done
want "the next one can come" "active inactive" "$(systemctl is-active fliks-server-update.path fliks-server-update.service | tr '\n' ' ' | sed 's/ $//')"
[ ! -e /run/fliks-server.installing ] || fail "still updating"
until_ok 10 '[ -z "$(ls /media/usb)" ]' || fail "a disk is still mounted: $(ls /media/usb)"
case $(call Server) in *'"installed" b false'*) echo "ok   says so" ;; *) fail "$(call Server)" ;; esac

echo "=== units"
want "failed units" "" "$(systemctl list-units --failed --plain --no-legend | awk '{print $1}' | grep -E 'hosting|fliks-(db|server|storage)')"
journalctl -b --no-pager -o cat | grep -iE 'ordering cycle|seccomp|audit.*(ffmpeg|fliks|postgres)' | head -5
echo "=== end: $failures failures"
