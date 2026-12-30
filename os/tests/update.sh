#!/bin/sh
# Updater, bundle and release-build rules, with files standing in for partitions.
# Needs sh, bash, openssl, gzip and coreutils.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
board=${1:-rpi} # update.sh [BOARD]
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/etc/fliks" "$t/parts" "$t/dt" "$t/images" "$t/bin"
export FLIKS_KEY_PASS=
for k in main spare dev other; do "$os/scripts/keygen.sh" "$t/$k" >/dev/null 2>&1; done
cp "$os/board/$board/rootfs/etc/fliks-device" "$t/etc/"
head -c 300000 /dev/urandom > "$t/images/boot-a.vfat"
head -c 300000 /dev/urandom > "$t/images/boot-b.vfat"
head -c 900000 /dev/urandom > "$t/images/rootfs.squashfs"

# The box around the updater: app, network, update source and time, all scripted.
cat > "$t/bin/systemctl" <<EOF2
#!/bin/sh
case "\$*" in
*ExecMainStatus*) cat "$t/status" 2>/dev/null || echo 0 ;;
"-q is-active run-hosting.mount") [ -e "$t/mounted" ] ;;
*Watchdog*) cat "$t/beat" ;;
show*) cat "$t/pid" ;;
*) echo "systemctl \$*" >> "$t/calls" ;;
esac
EOF2
printf '#!/bin/sh\ncat "%s/route" 2>/dev/null\nexit 0\n' "$t" > "$t/bin/ip"
# Each sleep is a minute; after the fifth the trial timer is over. A second is real.
cat > "$t/bin/sleep" <<EOF2
#!/bin/sh
[ "\$1" != 1 ] || exec /bin/sleep 0.05
echo x >> "$t/minutes"
[ ! -f "$t/then" ] || . "$t/then"
[ "\$(wc -l < "$t/minutes")" -lt 5 ] || kill \$PPID
EOF2
printf '#!/bin/sh\n[ -f "%s/source" ]\n' "$t" > "$t/probe"
printf '#!/bin/sh\n[ ! -f "%s/stuck" ] || exec /bin/sleep 60\necho "a line of the log"\n' "$t" > "$t/bin/journalctl"
printf '#!/bin/sh\n[ "$1" = ready ] && [ -f "%s/ready" ]\n' "$t" > "$t/ask"
chmod +x "$t/bin/"* "$t/probe" "$t/ask"

# The partitions of the disk, as fliks-part names them.
printf '#!/bin/sh\n[ -e "%s/parts/$1" ] && echo "%s/parts/$1"\n' "$t" "$t" > "$t/bin/part"
chmod +x "$t/bin/part"
export FLIKS_ASK="$t/ask" FLIKS_SERVER="$t/server" FLIKS_ETC="$t/etc" FLIKS_PART="$t/bin/part" FLIKS_DT="$t/dt" FLIKS_WORK="$t/work"
export FLIKS_RUN="$t" FLIKS_BOOT="$os/board/rpi/rootfs/usr/libexec/fliks-boot" FLIKS_PROBE="$t/probe" FLIKS_REBOOT="echo REBOOT"
up() { PATH="$t/bin:$PATH" FLIKS_UPTIME="$t/now" "$os/board/common/rootfs/usr/bin/fliks-update" "$@" 2>&1; }
install() { cp "$t/b.tar" "$t/drop.tar"; up install "$t/drop.tar"; } # the updater consumes what it is given
dt() { printf "\000\000\000\00$2" > "$t/dt/$1"; }
image() { printf 'VERSION=%s\nVARIANT=%s\n' "$1" "${2:-release}" > "$t/etc/fliks/release"; }
keys() { rm -f "$t"/etc/fliks/*.pub; cp "$t/main/update.pub" "$t/etc/fliks/"; cp "$t/spare/update.pub" "$t/etc/fliks/update-spare.pub"; }
reset() { # a box freshly written with 1.0.0, running slot A
	for p in bootA bootB rootA rootB; do head -c 1048576 /dev/zero > "$t/parts/$p"; done
	{ head -c 4096 /dev/zero
	  printf '[all]\ntryboot_a_b=1\nboot_partition=2\n[tryboot]\nboot_partition=3\n'
	  head -c 4096 /dev/zero; } > "$t/parts/select"
	dt partition 2; dt tryboot 0; dt boot-mode 1
	rm -rf "$t/work" "$t/then" "$t/minutes" "$t/stuck" "$t/fliks-trial.why" "$t/source" "$t/ready" "$t/mounted" "$t/status" "$t/server" "$t/fliks-data.state" "$t/fliks-update.installing" "$t/fliks-server.installing"
	echo 100 > "$t/pid"; echo default > "$t/route"
	echo "100.00 0.00" > "$t/now"; echo 90000000 > "$t/beat" # its watchdog ping, 10 s old
	mkdir -p "$t/fliks"; : > "$t/fliks/idle"
	image 1.0.0; keys
}
make() { # version key [variant]
	printf 'VERSION=%s\nVARIANT=%s\n' "$1" "${3:-release}" > "$t/images/release"
	cp "$t/etc/fliks-device" "$t/images/"
	[ -z "${model:-}" ] || echo "model=$model" > "$t/images/fliks-device"
	"$os/scripts/make-update.sh" "$t/images" "$1" "$t/$2/update.key" "$t/b.tar" https://example.org/b.tar 2>&1
}
bundle() { make "$@" >/dev/null; }
forge() { # sed expression on the manifest, signed again with the main key
	rm -rf "$t/x"; mkdir "$t/x"; tar -C "$t/x" -xf "$t/b.tar"
	sed -i "$1" "$t/x/manifest"
	openssl dgst -sha256 -sign "$t/main/update.key" -out "$t/x/manifest.sig" "$t/x/manifest"
	repack
}
repack() { (cd "$t/x" && tar -cf "$t/b.tar" manifest manifest.sig *.gz root.squashfs); }
blank() { [ -z "$(tr -d '\000' < "$t/parts/$1" | head -c 1)" ]; }
untouched() { blank bootA && blank bootB && blank rootA && blank rootB; }
same() { head -c "$(stat -c %s "$1")" "$2" | cmp -s - "$1"; }
default() { grep -a -m1 '^boot_partition=' "$t/parts/select" | cut -d= -f2; }
state() { tr '\n' ' ' < "$t/work/state" 2>/dev/null; }
fails=0
ok() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
refused() { # name, expected message
	want=$2; out=$(install) && code=0 || code=$?
	ok "$1" '[ $code != 0 ] && echo "$out" | grep -q "$want" && ! echo "$out" | grep -q REBOOT && untouched'
}

echo "--- refused bundles"
reset; bundle 1.1.0 other; refused "wrong key" "bad signature"
reset; bundle 1.1.0 main; rm "$t"/etc/fliks/*.pub; refused "image without key" "no update key"
reset; model=rk3576; bundle 1.1.0 main; model=; refused "other model" "made for model"
reset; bundle 1.0.0 main; refused "same version" "not newer"
reset; bundle 0.9.0 main; refused "older version" "not newer"
reset; bundle 1.1.0 main; forge 's/^format=1/format=2/'; refused "unknown format" "unknown bundle format"
reset; bundle 1.1.0 main; forge 's/^kind=os/kind=app/'; refused "other kind" "not a system update"
reset; bundle 1.1.0 main; forge 's/^version=.*/version=1.1.0-beta.1/'; refused "version with a suffix" "bad version"
reset; FLIKS_DEV_BUNDLE=1 bundle 1.1.0 main dev; refused "development bundle" "not a release bundle"
reset; image 1.0.0 dev; bundle 1.1.0 main; refused "release bundle on a development box" "not a dev bundle"
reset; bundle 1.1.0 main; truncate -s 600000 "$t/b.tar"; refused "truncated file" "truncated"
reset; bundle 1.1.0 main; truncate -s 1000 "$t/b.tar"; refused "nearly empty file" "not an update bundle"
reset; bundle 1.1.0 main; forge 's/^/&/'; echo x >> "$t/x/root.squashfs"; repack; refused "altered image" "corrupted"
reset; bundle 1.1.0 main; forge 's/^/&/'; sed -i 's/version=1.1.0/version=9.9.9/' "$t/x/manifest"; repack
refused "altered manifest" "bad signature"
reset; bundle 1.1.0 main; truncate -s 100000 "$t/parts/bootB"; refused "boot partition too small" "boot.vfat does not fit"
reset; bundle 1.1.0 main; truncate -s 100000 "$t/parts/rootB"; refused "root partition too small: nothing written" "root.squashfs does not fit"
reset; dt partition 1; bundle 1.1.0 main; refused "unknown boot partition" "unknown boot partition"
reset; dt partition 3; bundle 1.1.0 main; refused "not the default system" "not running the default system"

reset; bundle 1.1.0 main; forge 's/^/&/'; mv "$t/x/root.squashfs" "$t/outside"; ln -s "$t/outside" "$t/x/root.squashfs"; repack
refused "link in the bundle: not followed" "corrupted"
reset; bundle 1.1.0 main; echo state=damaged > "$t/fliks-data.state"; refused "damaged data partition: no install" "data partition is damaged"
ok "a refused bundle is gone" '[ ! -e "$t/drop.tar" ] && [ ! -e "$t/work/bundle.tar" ]'

reset; dt boot-mode 4; bundle 1.1.0 main; refused "kernel from a USB disk" "kernel not from the card"
reset; rm "$t/parts/select"; bundle 1.1.0 main; refused "card without its select partition" "not on the card"
reset; rm "$t/parts/bootB"; bundle 1.1.0 main; out=$(install) && code=0 || code=$?
ok "a partition that cannot be told: nothing written" '[ $code != 0 ] && echo "$out" | grep -q "no partition bootB" && blank rootB && blank bootA && blank rootA'

echo "--- accepted bundles"
reset; rm "$t/dt/boot-mode"; bundle 1.1.0 main; out=$(install) || true
ok "no boot mode published" 'echo "$out" | grep -q REBOOT'
reset; dt boot-mode 0; bundle 1.1.0 main; out=$(install) || true
ok "unknown boot mode: accepted, and said" 'echo "$out" | grep -q "unknown boot mode 0" && echo "$out" | grep -q REBOOT'
for mode in 2 4 6 7; do
	reset; dt boot-mode $mode; bundle 1.1.0 main; install >/dev/null || true
	ok "boot mode $mode: refused, and counted so it is not fetched for ever" 'untouched && [ "$(state)" = "result=failed version=1.1.0 tries=1 " ]'
done

reset; FLIKS_MIN_SERVER=4.2.0 bundle 1.1.0 main; tar -C "$t" -xf "$t/b.tar" manifest
ok "manifest holds its keys" 'for k in format=1 kind=os variant=release model=$board version=1.1.0 min_server=4.2.0 url=https://example.org/b.tar "size=$(stat -c %s "$t/b.tar")"; do grep -qx "$k" "$t/manifest" || exit 1; done'
forge 's/^format=1/&\nsomething=new/'; out=$(install) || true
ok "unknown lines are ignored" 'echo "$out" | grep -q "REBOOT --reboot-argument=0 tryboot"'
ok "from A: writes B, tries it" 'same "$t/images/boot-b.vfat" "$t/parts/bootB" && same "$t/images/rootfs.squashfs" "$t/parts/rootB"'
ok "from A: A untouched, A still default" 'blank bootA && blank rootA && [ "$(default)" = 2 ]'
reset; bundle 1.1.0 spare; out=$(install) || true
ok "spare key accepted" 'echo "$out" | grep -q REBOOT'
reset; bundle 1.1.0 main; forge 's/boot-b\.vfat\.gz/boot.vfat.gz/; /boot-a/d'; mv "$t/x/boot-b.vfat.gz" "$t/x/boot.vfat.gz"; rm "$t/x/boot-a.vfat.gz"; repack
out=$(install) || true
ok "one boot image for both slots accepted" 'echo "$out" | grep -q REBOOT && same "$t/images/boot-b.vfat" "$t/parts/bootB"'
reset; image 1.0.0 dev; FLIKS_DEV_BUNDLE=1 bundle 1.1.0 main dev; out=$(install) || true
ok "development box takes a development bundle" 'echo "$out" | grep -q REBOOT'

echo "--- something plays at the end of the writing"
reset; bundle 1.1.0 main; rm "$t/fliks/idle"
cat > "$t/then" <<-THEN
	cp "$t/work/state" "$t/during"
	[ ! -e "$t/fliks-update.installing" ] || echo yes > "$t/marker"
	[ "\$(wc -l < "$t/minutes")" != 2 ] || : > "$t/fliks/idle"
THEN
out=$(install) || true
ok "waits for the end, then restarts" 'echo "$out" | grep -q REBOOT && [ "$(wc -l < "$t/minutes")" = 2 ]'
ok "while waiting: a power cut counts a failed try" '[ "$(tr "\n" " " < "$t/during")" = "result=failed version=1.1.0 tries=1 " ]'
ok "while waiting: said to be installing" '[ -e "$t/marker" ]'
trying() { mkdir -p "$t/server/update"; : > "$t/server/update/trial"; }
reset; bundle 1.1.0 main; trying; : > "$t/server/on"
echo "[ \$(wc -l < \"$t/minutes\") != 3 ] || rm -f \"$t/server/update/trial\"" > "$t/then"
out=$(install) || true
ok "own server on trial: the restart waits for it" 'echo "$out" | grep -q REBOOT && [ "$(wc -l < "$t/minutes")" = 3 ]'
reset; bundle 1.1.0 main; : > "$t/fliks-server.installing"; mkdir -p "$t/server"; : > "$t/server/on"
echo "[ \$(wc -l < \"$t/minutes\") != 3 ] || rm -f \"$t/fliks-server.installing\"" > "$t/then"
out=$(install) || true
ok "own server being unpacked: the restart waits for it" 'echo "$out" | grep -q REBOOT && [ "$(wc -l < "$t/minutes")" = 3 ]'
reset; bundle 1.1.0 main; trying
ok "own server turned off: its trial is not waited for" 'install | grep -q REBOOT && [ ! -e "$t/minutes" ]'
reset; bundle 1.1.0 main; rm "$t/fliks/idle"; echo 0 > "$t/pid"
ok "a stopped app is not waited for" 'install | grep -q REBOOT'
reset; echo junk > "$t/b.tar"; install >/dev/null 2>&1 || true
ok "a failed install is no longer installing" '[ ! -e "$t/fliks-update.installing" ]'

echo "--- a start that cannot say whether it is a trial"
doubt() { reset; dt tryboot 1; mv "$t/parts/select" "$t/select.gone"; bundle 1.1.0 main; }
doubt; install >/dev/null || true
ok "cannot tell: the bundle waits, no try counted" '[ -e "$t/drop.tar" ] && [ ! -e "$t/work/state" ] && untouched'
doubt; echo "[ \$(wc -l < \"$t/minutes\") != 2 ] || mv \"$t/select.gone\" \"$t/parts/select\"" > "$t/then"
out=$(install) || true
ok "told at last: installed" 'echo "$out" | grep -q REBOOT'

echo "--- trial, confirmation and return"
trial() { # install 1.1.0 from A and boot it
	bundle 1.1.0 main; install >/dev/null
	dt partition 3; dt tryboot 1; image 1.1.0; rm -f "$t/minutes"
}
reset; echo x > "$t/source"; trial
ok "on trial: what worked before is noted" '[ "$(state)" = "version=1.1.0 tries=1 net=1 source=1 server=0 " ]'
ok "trial not confirmed in time: goes back" '[ "$(up check-trial)" = REBOOT ]'
bundle 1.2.0 main; out=$(install) || true
ok "trial: no install over the fallback, the bundle waits" '[ -e "$t/drop.tar" ] && blank bootA && blank rootA && [ "$(state)" = "version=1.1.0 tries=1 net=1 source=1 server=0 why=app " ]'
rm -f "$t/minutes"
size=$(stat -c %s "$t/parts/select")
up confirm >/dev/null
ok "confirm: B becomes default" '[ "$(default)" = 3 ] && [ "$(stat -c %s "$t/parts/select")" = $size ]'
ok "confirm: result ok" '[ "$(state)" = "result=ok version=1.1.0 tries=0 " ]'
ok "confirmed: no more reboot" '[ -z "$(up check-trial)" ]'
dt tryboot 0; bundle 1.2.0 main; out=$(install)
ok "from B: writes A" 'same "$t/images/boot-a.vfat" "$t/parts/bootA" && same "$t/images/rootfs.squashfs" "$t/parts/rootA"'
reset; up confirm >/dev/null; ok "normal boot: confirm changes nothing" '[ "$(default)" = 2 ] && [ ! -e "$t/work/state" ]'

not_confirmed() { out=$(up confirm) && code=0 || code=$?; [ $code != 0 ] && [ "$(default)" = 2 ]; }
reset; trial; echo "echo \$\$ > \"$t/pid\"" > "$t/then"
ok "app keeps restarting: not confirmed" 'not_confirmed'
reset; trial; echo 0 > "$t/pid"
ok "app stopped: not confirmed" 'not_confirmed'
reset; trial; echo "[ \$(wc -l < \"$t/minutes\") != 1 ] || echo 200 > \"$t/pid\"" > "$t/then"
up confirm >/dev/null
ok "app restarted once: another minute, then confirmed" '[ "$(default)" = 3 ] && [ "$(wc -l < "$t/minutes")" = 2 ]'
reset; trial; echo 60000000 > "$t/beat"
ok "app frozen, the watchdog not yet fired: not confirmed" 'not_confirmed'
reset; trial; echo 60000000 > "$t/beat"; echo "[ \$(wc -l < \"$t/minutes\") != 2 ] || echo 95000000 > \"$t/beat\"" > "$t/then"
up confirm >/dev/null
ok "app busy for a while at its start: confirmed once it pings again" '[ "$(default)" = 3 ]'
reset; trial; rm "$t/route"
ok "network lost: not confirmed" 'not_confirmed'
reset; echo x > "$t/source"; trial; rm "$t/source"
ok "update source lost: not confirmed" 'not_confirmed'
reset; trial; rm "$t/route"; echo "[ \$(wc -l < \"$t/minutes\") != 2 ] || echo default > \"$t/route\"" > "$t/then"
up confirm >/dev/null
ok "network back late: confirmed" '[ "$(default)" = 3 ]'
reset; rm "$t/route"; trial; up confirm >/dev/null
ok "no network before the update: not asked after" '[ "$(default)" = 3 ]'

# The server itself is never asked: slow or crashing, it keeps the system. Only the system's part counts.
hosting() { mkdir -p "$t/server"; : > "$t/server/on"; : > "$t/mounted"; : > "$t/ready"; }
reset; hosting; trial; rm "$t/ready"; echo 1 > "$t/status"; up confirm >/dev/null || true
ok "own server slow or crashing: the system is kept" '[ "$(default)" = 3 ]'
reset; hosting; trial; rm "$t/mounted"
ok "the system no longer mounts the server's files: not confirmed" 'not_confirmed'
reset; hosting; trial; echo 226 > "$t/status"
ok "the system no longer starts the server: not confirmed" 'not_confirmed'
reset; hosting; trial; rm "$t/mounted" "$t/server/on"; up confirm >/dev/null
ok "own server turned off on trial: not asked after" '[ "$(default)" = 3 ]'
reset; hosting; echo 226 > "$t/status"; trial; up confirm >/dev/null
ok "a server that did not start before: not asked after" '[ "$(default)" = 3 ]'

reset; trial; rm "$t/fliks/idle"
ok "app never says it is idle: not confirmed" 'not_confirmed'
reset; trial; echo "rm -f \"$t/fliks/idle\"" > "$t/then"
up confirm >/dev/null
ok "something plays after the start: confirmed" '[ "$(default)" = 3 ]'
reset; trial; rm "$t/fliks/idle"; echo "[ \$(wc -l < \"$t/minutes\") != 2 ] || : > \"$t/fliks/idle\"" > "$t/then"
up confirm >/dev/null
ok "idle said later: confirmed" '[ "$(default)" = 3 ]'

echo "--- cannot tell, on trial"
unsure() { # name, the change that hides the answer
	reset; trial; eval "$2"
	ok "$1: the 5-minute check restarts" '[ "$(up check-trial | tail -n 1)" = REBOOT ]'
	size=$(cat "$t/work/state")
	out=$(up confirm) && code=0 || code=$?
	ok "$1: confirm leaves the state alone" '[ $code != 0 ] && [ "$(cat "$t/work/state")" = "$size" ]'
}
unsure "kernel from USB" 'dt boot-mode 4'
unsure "no select partition" 'rm "$t/parts/select"'
reset; trial; chmod 500 "$t/work"
if [ "$(id -u)" != 0 ]; then
	ok "read-only /data: not confirmed" 'not_confirmed'
fi
chmod 700 "$t/work"

back() { dt partition 2; dt tryboot 0; image 1.0.0; }
reset; trial; back; up check-trial >/dev/null
ok "back on the old system: returned" '[ "$(state)" = "result=returned version=1.1.0 tries=1 " ]'
reset; trial; back; up confirm >/dev/null
ok "returned is seen when the app starts too" '[ "$(state)" = "result=returned version=1.1.0 tries=1 " ]'
for i in 2 3; do trial; back; up check-trial >/dev/null; done
ok "three tries of one version are counted" '[ "$(state)" = "result=returned version=1.1.0 tries=3 " ]'
bundle 1.2.0 main; install >/dev/null
ok "a newer version starts again" 'state | grep -q "version=1.2.0 tries=1 "'
reset; trial; up confirm >/dev/null; dt tryboot 0; sed -i '/^result=/d' "$t/work/state"; up check-trial >/dev/null
ok "power cut after confirming: ok" '[ "$(state)" = "result=ok version=1.1.0 tries=0 " ]'
reset; bundle 1.1.0 main; truncate -s 100000 "$t/parts/rootB"; install >/dev/null || true
install >/dev/null || true
ok "failed install: counted" '[ "$(state)" = "result=failed version=1.1.0 tries=2 " ]'
reset; bundle 1.1.0 other; install >/dev/null || true
ok "unsigned bundle: not counted" '[ ! -e "$t/work/state" ]'
# A power cut in the middle of the write: nothing of the updater runs after it.
printf '#!/bin/sh\ncase "$*" in *of=*/bootB*) kill -9 $PPID ;; esac\nexec %s "$@"\n' "$(command -v dd)" > "$t/bin/dd"
chmod +x "$t/bin/dd"; reset; bundle 1.1.0 main; install >/dev/null || true; rm "$t/bin/dd"
ok "cut while writing: counted, not started again" '[ "$(state)" = "result=failed version=1.1.0 tries=1 " ] && [ ! -e "$t/drop.tar" ]'
reset; trial; echo state=damaged > "$t/fliks-data.state"
ok "data lost on trial: not confirmed" 'not_confirmed'

reset; trial; mv "$t/parts/select" "$t/select.gone"
ok "select unreadable on a tryboot start: goes back" '[ "$(up check-trial | tail -n 1)" = REBOOT ]'
dt tryboot 0
ok "select unreadable on a normal start: no restart" '! up check-trial | grep -q REBOOT'
mv "$t/select.gone" "$t/parts/select"

echo "--- why it went back"
why() { grep '^why=' "$t/work/state" | cut -d= -f2; }
# trial, what breaks it, then the trial timer: the old system comes back and says why.
returns() { # name, expected reason, the change
	reset; echo x > "$t/source"; hosting; trial; eval "$3"
	up confirm >/dev/null || true
	want=$2
	ok "$1: said" '[ "$(up check-trial | tail -n 1)" = REBOOT ] && [ "$(why)" = "$want" ]'
}
returns "no network" net 'rm "$t/route"'
ok "no network: the log lines are kept" 'grep -q "a line of the log" "$t/work/journal.log"'
back; up check-trial >/dev/null
ok "no network: still said on the old system" '[ "$(state)" = "result=returned version=1.1.0 tries=1 why=net " ]'
returns "no update source" source 'rm "$t/source"'
returns "box server not started" server 'echo 226 > "$t/status"'
returns "app restarting" app 'echo "echo \$\$ > \"$t/pid\"" > "$t/then"'
returns "data damaged" data 'echo state=damaged > "$t/fliks-data.state"'
reset; trial
ok "never confirmed: the app" '[ "$(up check-trial | tail -n 1)" = REBOOT ] && [ "$(why)" = app ]'
reset; trial; : > "$t/stuck"
ok "a log that never ends does not hold the return" '[ "$(up check-trial | tail -n 1)" = REBOOT ] && [ "$(why)" = app ]'
reset; trial; : > "$t/fliks-trial.why"
ok "a failure with no name: no reason" '[ "$(up check-trial | tail -n 1)" = REBOOT ] && [ -z "$(why)" ]'
reset; trial; chmod 500 "$t/work"
ok "a state that cannot be written still goes back" '[ "$(up check-trial | tail -n 1)" = REBOOT ]'
chmod 700 "$t/work"
reset; trial; up confirm >/dev/null
ok "kept: no log left" '[ ! -e "$t/work/journal.log" ]'

echo "--- crash loop after confirmation"
reset; echo 0 > "$t/pid"; bundle 1.1.0 main; out=$(install) || true
ok "app stopped: the fix still installs" 'echo "$out" | grep -q REBOOT'
ok "update units do not depend on the app" '! grep -q fliks-app "$os"/board/common/rootfs/etc/systemd/system/fliks-update.*'

echo "--- an app that no longer starts"
printf '#!/bin/sh\nwhile [ "$1" != /bin/sh ]; do shift; done\nexec "$@"\n' > "$t/bin/systemd-run"
chmod +x "$t/bin/systemd-run"
cfg=$t/data/fliks/config/fliks-tv
rm -rf "$t/data" "$t/fliks-failed.rounds"; mkdir -p "$cfg"
for f in session settings remotes choices; do echo "$f" > "$cfg/$f.json"; done
failed() { # uptime
	echo "$1.00 1.00" > "$t/uptime"
	PATH="$t/bin:$PATH" FLIKS_UPTIME="$t/uptime" FLIKS_DATA="$t/data" FLIKS_TTY="$t/tty" FLIKS_RUN="$t" \
		sh "$os/board/common/rootfs/usr/libexec/fliks-failed"
}
failed 100; failed 800
ok "the first rounds: settings stay" '[ -e "$cfg/settings.json" ] && grep -q "Repairing" "$t/tty"'
failed 1500
ok "after a few: settings set aside, sign-in kept" '[ ! -e "$cfg/settings.json" ] && [ -e "$cfg/settings.json.aside" ] && [ -e "$cfg/remotes.json.aside" ] && [ -e "$cfg/choices.json.aside" ] && [ -e "$cfg/session.json" ]'
echo new > "$cfg/settings.json"; failed 2200
ok "once in an episode" '[ "$(cat "$cfg/settings.json")" = new ] && [ "$(cat "$cfg/settings.json.aside")" = settings ]'
rm "$t/fliks-failed.rounds"
failed 200; failed 900; said=$(failed 1600)
want="set aside"
ok "a later episode: the new file is set aside too, the others kept, and it is logged" '[ ! -e "$cfg/settings.json" ] && [ "$(cat "$cfg/settings.json.aside")" = new ] && [ "$(cat "$cfg/remotes.json.aside")" = remotes ] && echo "$said" | grep -q "$want"'
now=1600; while [ $now -lt 90000 ]; do now=$((now + 700)); failed $now; done
ok "after a day: says what to do" 'grep -q "has to be written again" "$t/tty"'
failed $((now + 4000))
ok "after a long quiet it starts counting anew" 'grep -q "Repairing" "$t/tty"'
ok "the unit runs it" 'grep -qx "ExecStart=/usr/libexec/fliks-failed" "$os/board/common/rootfs/etc/systemd/system/fliks-failed.service"'

echo "--- make-update and keys"
reset
out=$(make 1.1.0 dev dev) && code=0 || code=$?
ok "development image refused" '[ $code != 0 ] && echo "$out" | grep -q "development image"'
printf 'VERSION=1.0.0\nVARIANT=release\n' > "$t/images/release"
ok "version must be the image's" '! "$os/scripts/make-update.sh" "$t/images" 1.1.0 "$t/main/update.key" "$t/b.tar" u >/dev/null 2>&1'
ok "version with a suffix refused" '! make 1.1.0-beta.1 main >/dev/null'
FLIKS_KEY_PASS=sesame "$os/scripts/keygen.sh" "$t/locked" >/dev/null 2>&1
ok "key with a passphrase" 'grep -q ENCRYPTED "$t/locked/update.key" && FLIKS_KEY_PASS=sesame bundle 1.1.0 locked && ! FLIKS_KEY_PASS=wrong make 1.1.0 locked >/dev/null'

echo "--- release builds"
target() {
	rm -rf "$t/target"; mkdir -p "$t/target/usr/bin" "$t/target/usr/lib" "$t/target/lib/modules/k" "$t/target/etc/fliks" "$t/target/etc/systemd/system"
	cp "$t/etc/fliks-device" "$t/target/etc/"; echo x > "$t/target/lib/modules/k/modules.dep"
	printf '\177ELF' > "$t/target/usr/bin/fliks-tv"
}
build() { # app key spare version
	out=$(TARGET_READELF=true FLIKS_UPDATE_PUBKEY=$2 FLIKS_UPDATE_SPARE_PUBKEY=$3 FLIKS_VERSION=$4 \
		bash "$os/board/common/post-build.sh" "$t/target" 2>&1) && code=0 || code=$?
}
m=$t/main/update.pub s=$t/spare/update.pub
stops() { want=$2; ok "$1" '[ $code != 0 ] && echo "$out" | grep -q "$want"'; }
target; build x "$m" "$s" 1.0.0
ok "complete release build" '[ $code = 0 ] && cmp -s "$m" "$t/target/etc/fliks/update.pub" && cmp -s "$s" "$t/target/etc/fliks/update-spare.pub" && grep -qx VARIANT=release "$t/target/etc/fliks/release"'
target; printf '#!/bin/sh\n' > "$t/target/usr/bin/fliks-tv"; build x "$m" "$s" 1.0.0; stops "release without the app" "no app"
target; build x "" "$s" 1.0.0; stops "release without the main key" "two update keys"
target; build x "$m" "" 1.0.0; stops "release without the spare key" "two update keys"
target; build x "$m" "$m" 1.0.0; stops "release with one key twice" "the same"
target; build x "$m" "$s" ""; stops "release without a version" "FLIKS_VERSION"
target; build x "$m" "$s" 1.0; stops "release with a partial version" "FLIKS_VERSION"
target; build x "$t/main/update.key" "$s" 1.0.0; stops "private key refused" "not a public key"
target; touch "$t/target/usr/bin/dropbear"; FLIKS_SSH_KEY="$t/dev/update.pub"; export FLIKS_SSH_KEY
build x "$t/dev/update.pub" "$s" ""; stops "development build refuses the spare" "development key only"

echo "--- damaged data partition"
for c in e2fsck mke2fs resize2fs tune2fs mount umount install chmod mkdir rm touch; do
	printf '#!/bin/sh\necho "%s $*" >> "%s/calls"\n[ ! -f "%s/broken" ] || case "%s $*" in e2fsck*) exit 8 ;; "mount -t ext4"*) exit 32 ;; esac\n' \
		"$c" "$t" "$t" "$c" > "$t/data-$c"
done
printf '#!/bin/sh\necho 111\n' > "$t/data-id"
mkdir "$t/databin"; for c in "$t"/data-*; do mv "$c" "$t/databin/${c##*data-}"; done
cp "$t/bin/systemctl" "$t/databin/"; chmod +x "$t/databin/"*
printf '#!/bin/sh\n[ "$1" != select ] || exec echo "%s/parts/select"\n[ ! -f "%s/unknown" ] && echo /dev/card-data\n' "$t" "$t" > "$t/databin/part"; chmod +x "$t/databin/part"
data() { : > "$t/calls"; PATH="$t/databin:$PATH" FLIKS_RUN="$t" FLIKS_PART="$t/databin/part" FLIKS_FAULTS="$t/card-faults" sh "$os/board/common/rootfs/usr/libexec/fliks-data" "$@"; }
called() { grep -q "^$1" "$t/calls"; }
data
ok "sound partition: mounted, nothing said" 'called "mount -t ext4" && ! called mke2fs && [ ! -e "$t/fliks-data.state" ]'
ok "a damaged file system turns read-only" 'called "mount -t ext4 -o [a-z,]*errors=remount-ro,resgid=111 /dev/card-data"'
ok "a gigabyte only root and the app can use" 'grep -q "^mount -t ext4 -o .*resgid=111" "$t/calls" && called "tune2fs -r 262144"'
cp "$t/databin/tune2fs" "$t/databin/tune2fs.4k"; sed -i '2i [ "$1" != -l ] || echo "Block size:               1024"' "$t/databin/tune2fs"
data; ok "on a card with small blocks too" 'called "tune2fs -r 1048576"'
cp "$t/databin/tune2fs.4k" "$t/databin/tune2fs"
sed -i '2i [ "$1" != -l ] || printf "Block size: 4096\\nReserved block count:     262144\\n"' "$t/databin/tune2fs"
data; ok "a reserve already set is not written again" '! called "tune2fs -r" && called "tune2fs -l" && [ ! -e "$t/card-faults" ]'
cp "$t/databin/tune2fs.4k" "$t/databin/tune2fs"
sed -i '2i [ "$1" != -l ] || echo "Filesystem state:         clean with errors"' "$t/databin/tune2fs"
data; ok "an error the kernel met is counted" 'called "e2fsck -p" && ! called "e2fsck -y" && [ "$(wc -l < "$t/card-faults")" = 1 ]'
mv "$t/databin/tune2fs.4k" "$t/databin/tune2fs"
data; ok "a clean start adds nothing" '[ "$(wc -l < "$t/card-faults")" = 1 ]'
cp "$t/databin/e2fsck" "$t/databin/e2fsck.ok"; sed -i '2i [ "$1" != -p ] || { echo "e2fsck $*" >> "'"$t"'/calls"; exit 4; }' "$t/databin/e2fsck"
data; ok "a check that gives up is forced, not counted: a power cut can do that" 'called "e2fsck -y" && called "mount -t ext4" && [ ! -e "$t/fliks-data.state" ] && [ "$(wc -l < "$t/card-faults")" = 1 ]'
mv "$t/databin/e2fsck.ok" "$t/databin/e2fsck"; rm "$t/card-faults"
ok "what a cut install left is removed, and nothing a trial reads" 'called "rm -rf /data/update/tmp.[*] /data/update/bundle.tar /data/server/update/tmp.[*] /data/server/update/bundle.tar /data/server/images/[*].new$"'
data erase
ok "sound partition: never erased" '! called mke2fs'
touch "$t/broken"; data
ok "damaged: kept, runs from memory, app told" '! called mke2fs && called "mount -t tmpfs" && grep -qx state=damaged "$t/fliks-data.state" && ! called "rm -rf"'
data erase
ok "damaged: erased when asked, then restarts" 'called mke2fs && called "systemctl reboot"'
printf '#!/bin/sh\nexit 1\n' > "$t/databin/mke2fs"; data erase || true
ok "card that cannot be formatted: replace it" 'grep -qx state=replace "$t/fliks-data.state" && ! called "systemctl reboot"'
rm "$t/broken" "$t/fliks-data.state"
# Mounts, but writing fails until memory has taken over.
printf '#!/bin/sh\necho "install $*" >> "%s/calls"\ngrep -q "^mount -t tmpfs" "%s/calls"\n' "$t" "$t" > "$t/databin/install"
data
ok "mounts but does not work: runs from memory" 'called "umount -l /data" && called "mount -t tmpfs" && grep -qx state=damaged "$t/fliks-data.state" && called "mount --bind /data/timesync"'

# A release that cannot read a sound card must not judge it.
went_back() { [ $code != 0 ] && called "systemctl reboot" && ! called mke2fs && ! called "mount -t tmpfs" && [ ! -e "$t/fliks-data.state" ]; }
reset; dt partition 3; dt tryboot 1; rm "$t/databin/mke2fs" "$t/databin/install"
printf '#!/bin/sh\necho "mke2fs $*" >> "%s/calls"\n' "$t" > "$t/databin/mke2fs"
printf '#!/bin/sh\nexit 0\n' > "$t/databin/install"; chmod +x "$t/databin/mke2fs" "$t/databin/install"
touch "$t/broken"; data && code=0 || code=$?
ok "on trial and /data does not mount: goes back, no question" 'went_back'
ok "on trial: the card is not repaired by force" '! called "e2fsck -y"'
rm "$t/broken"; printf '#!/bin/sh\nexit 1\n' > "$t/databin/install"; data && code=0 || code=$?
ok "on trial and /data setup fails: goes back, no question" 'went_back'
echo state=damaged > "$t/fliks-data.state"; data erase && code=0 || code=$?
ok "on trial: erase refused" 'called "systemctl reboot" && ! called mke2fs'
dt partition 2; dt tryboot 0; touch "$t/broken"; printf '#!/bin/sh\nexit 0\n' > "$t/databin/install"; data
ok "back on the confirmed system, a damaged card is asked about" 'grep -qx state=damaged "$t/fliks-data.state" && ! called mke2fs'
rm "$t/fliks-data.state"; dt partition 3; dt tryboot 1; mv "$t/parts/select" "$t/select.gone"; data && code=0 || code=$?
ok "cannot tell if on trial: the card is not judged" 'went_back'
mv "$t/select.gone" "$t/parts/select"; dt partition 2; dt tryboot 0
(FLIKS_BOOT="$t/none"; data) || true
ok "no fliks-boot: no restart, the card is asked about" '! called "systemctl reboot" && grep -qx state=damaged "$t/fliks-data.state"'

rm "$t/fliks-data.state"; touch "$t/unknown"; data
ok "data cannot be told: left alone, runs from memory" '! grep -qE "^(e2fsck|mke2fs|resize2fs|mount -t ext4)" "$t/calls" && called "mount -t tmpfs" && grep -qx state=replace "$t/fliks-data.state"'
data erase || true
ok "data cannot be told: never erased" '! called mke2fs'
echo state=damaged > "$t/fliks-data.state"; data erase || true
ok "told no more at the erase: nothing formatted" '! called mke2fs && grep -qx state=replace "$t/fliks-data.state"'

echo "--- the partitions of the disk that holds /"
# disk <name> <dev> <partition names...>, as the kernel lists them.
disk() {
	d=$t/sys/devices/$1 n=0 maj=$2 at=$1
	shift 2
	mkdir -p "$d" "$t/sys/dev/block"
	for name; do
		n=$((n + 1))
		mkdir "$d/${d##*/}$n"; echo "$n" > "$d/${d##*/}$n/partition"
		printf 'MAJOR=%s\nPARTNAME=%s\n' "$maj" "$name" > "$d/${d##*/}$n/uevent"
		ln -s "../../devices/$at/${d##*/}$n" "$t/sys/dev/block/$maj:$n"
	done
}
# part <dev of /> <name>
part() {
	printf '1 0 0:2 / / rw - rootfs rootfs rw\n2 1 %s / / ro - squashfs /dev/root ro\n3 2 0:5 / /dev rw - devtmpfs d rw\n' "$1" > "$t/mounts"
	out=$(FLIKS_SYS="$t/sys" FLIKS_MOUNTS="$t/mounts" sh "$os/board/common/rootfs/usr/libexec/fliks-part" "$2" 2>&1) && code=0 || code=$?
}
disk mmcblk0 179 select bootA bootB rootA rootB spare data
disk usb1/1-1/sdc 7 select bootA bootB rootA rootB spare data
disk sda 8 select bootA bootB rootA rootB spare data extra
disk sdb 9 data data rootA
part 179:4 data; ok "found, on the disk of /" '[ $code = 0 ] && [ "$out" = /dev/mmcblk07 ]'
part 8:4 data; ok "the same names on a second disk" '[ "$out" = /dev/sda7 ]'
part 179:4 extra; ok "absent here, there on another disk" '[ $code != 0 ] && echo "$out" | grep -q "no single"'
part 9:3 data; ok "there twice" '[ $code != 0 ] && echo "$out" | grep -q "no single"'
part 7:4 data; ok "/ on a USB disk: nothing is its own" '[ $code != 0 ] && echo "$out" | grep -q "not on the card"'
echo disk=any > "$t/pc-fliks-device"; mkdir "$t/pc"; mv "$t/pc-fliks-device" "$t/pc/fliks-device"
export FLIKS_ETC="$t/pc"; part 7:4 data; ok "/ on a USB disk of a PC" '[ "$out" = /dev/sdc7 ]'; export FLIKS_ETC="$t/etc"
# As read on a real Pi 4: boot-mode 1, partition 3, tryboot 0, / 179:5.
reset; dt partition 3
boot() {
	printf '2 1 %s / / ro - squashfs /dev/root ro\n' "$1" > "$t/mounts"
	out=$(FLIKS_PART="$os/board/common/rootfs/usr/libexec/fliks-part" FLIKS_SYS="$t/sys" FLIKS_MOUNTS="$t/mounts" \
		"$FLIKS_BOOT" booted 2>&1) && code=0 || code=$?
}
boot 179:5; ok "a real Pi 4: slot b" '[ "$out" = b ]'
boot 7:5; ok "card kernel but / on USB: no slot" '[ $code != 0 ] && echo "$out" | grep -q "not on the card"'
part 0:30 data; ok "/ not on a partition" '[ $code != 0 ] && echo "$out" | grep -q "not on a partition"'

[ $fails = 0 ] && echo "all passed" || { echo "$fails failed"; exit 1; }
