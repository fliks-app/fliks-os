#!/bin/sh
# Install, trial and return of the box's own server, with a scripted server. Needs openssl and coreutils.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
export FLIKS_KEY_PASS='' FLIKS_ETC="$t/box/etc" FLIKS_RUN="$t/box/run" FLIKS_SERVER="$t/box/server" FLIKS_WORK="$t/box/work"
# The system on trial while the file is there.
export FLIKS_BOOT="$t/bin/boot"
for k in main spare other; do "$os/scripts/keygen.sh" "$t/$k" >/dev/null 2>&1; done
mkdir -p "$t/bin" "$t/images"
model=server-$(uname -m | sed s/aarch64/arm64/)

# The unit that holds the files: starting it runs what the current file says ("ok", "slow", "dead").
cat > "$t/bin/systemctl" <<EOF
#!/bin/sh
case "\$1 \$*" in
show*) cat "$t/box/pid" ;;
is-active*) cat "$t/box/active" ;;
-q*) [ -e "$t/box/unmountable" ] ;;
*) echo "\$* [\$(basename "\$(readlink "$t/box/server/current.squashfs")")]" >> "$t/box/calls"
	# A server that changes the database saves it first.
	case "\$*" in *start*) [ ! -e "$t/box/changes" ] || case \$(cat "$t/box/server/current.squashfs") in dead*)
		for d in two three; do echo \$d > "$t/box/server/app/data/backups/pre-migration/\$d.dump"; touch -d "2026-01-0\${#d}" "$t/box/server/app/data/backups/pre-migration/\$d.dump"; done ;; esac ;; esac ;;
esac
EOF
cat > "$t/bin/ask" <<EOF
#!/bin/sh
what=\$(cat "$t/box/server/current.squashfs" 2>/dev/null)
n=\$(wc -l < "$t/box/looks")
case "\$1" in
watched) [ -e "$t/box/watched" ] ;;
ready) case \$what in ok*) ;; slow*) [ "\$n" -gt 100 ] ;; hung*) "$t/bin/pass" 10; false ;; *) false ;; esac ;;
liveness) case \$what in dead*) false ;; esac ;;
esac
EOF
cat > "$t/bin/pass" <<EOF
#!/bin/sh
echo "\$((\$(cut -d. -f1 "$t/box/uptime") + \$1)).00 0.00" > "$t/box/uptime"
EOF
# Time passes only here, and in an answer that does not come.
cat > "$t/bin/sleep" <<EOF
#!/bin/sh
echo x >> "$t/box/looks"; "$t/bin/pass" 5
[ ! -f "$t/box/then" ] || . "$t/box/then"
EOF
# The real one waits for every disk of the machine.
# What is on the card if the power goes then: the current file, once a trial is written.
cat > "$t/bin/sync" <<EOF
#!/bin/sh
[ ! -s "$t/box/server/update/trial" ] || readlink "$t/box/server/current.squashfs" >> "$t/box/flushed"
EOF
printf '#!/bin/sh\n[ ! -e "%s/box/cannot-tell" ] || exit 2\n[ -e "%s/box/trial-system" ]\n' "$t" "$t" > "$t/bin/boot"
chmod +x "$t/bin/"*
up() { PATH="$t/bin:$PATH" FLIKS_ASK="$t/bin/ask" FLIKS_UPTIME="$t/box/uptime" "$os/board/common/rootfs/usr/bin/fliks-update" "$@" 2>&1; }
give() { cp "$t/b.tar" "$t/drop.tar"; : > "$t/box/looks"; up server "$t/drop.tar"; }
make() { # version key what-it-does [min-os]
	printf 'VERSION=%s\nVARIANT=release\n' "$1" > "$t/images/release"
	echo "model=${made_for:-$model}" > "$t/images/fliks-device"
	{ echo "$3 $1"; head -c 200000 /dev/urandom; } > "$t/images/server.squashfs"
	FLIKS_MIN_OS=${4:-} "$os/scripts/make-update.sh" "$t/images" "$1" "$t/$2/update.key" "$t/b.tar" https://example.org/b.tar
}
reset() { # a box on 1.0.0 whose server 7.0.0 runs
	[ ! -e "$t/box" ] || mv "$t/box" "$(mktemp -d "$t/old.XXXXXX")"
	mkdir -p "$t/box/etc/fliks" "$t/box/run/fliks" "$t/box/server/images" "$t/box/server/app/conf" "$t/box/server/app/data/backups/pre-migration"
	cp "$t/main/update.pub" "$t/box/etc/fliks/"; cp "$t/spare/update.pub" "$t/box/etc/fliks/update-spare.pub"
	printf 'VERSION=1.0.0\nVARIANT=release\n' > "$t/box/etc/fliks/release"
	echo "ok 7.0.0" > "$t/box/server/images/7.0.0.squashfs"; echo "ok 6.0.0" > "$t/box/server/images/6.0.0.squashfs"
	ln -s images/7.0.0.squashfs "$t/box/server/current.squashfs"
	touch "$t/box/server/on" "$t/box/run/fliks/idle" "$t/box/calls"; : > "$t/box/looks"; echo "50.00 0.00" > "$t/box/uptime"
	echo x > "$t/box/server/app/data/backups/pre-migration/one.dump"
	echo 100 > "$t/box/pid"; echo active > "$t/box/active"
}
at() { basename "$(readlink "$t/box/server/current.squashfs")" .squashfs; }
state() { tr '\n' ' ' < "$t/box/server/update/state" 2>/dev/null; }
images() { ls "$t/box/server/images" | tr '\n' ' '; }
fails=0
ok() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
refused() { # name, expected message
	want=$2; out=$(give) && code=0 || code=$?
	ok "$1" '[ $code != 0 ] && echo "$out" | grep -q "$want" && [ "$(at)" = 7.0.0 ] && [ ! -s "$t/box/calls" ] && [ "$(images)" = "6.0.0.squashfs 7.0.0.squashfs " ] && [ ! -e "$t/box/server/update/bundle.tar" ]'
}
forge() { # sed expression on the manifest, signed again
	rm -rf "$t/x"; mkdir "$t/x"; tar -C "$t/x" -xf "$t/b.tar"; sed -i "$1" "$t/x/manifest"
	openssl dgst -sha256 -sign "$t/main/update.key" -out "$t/x/manifest.sig" "$t/x/manifest"
	tar -C "$t/x" -cf "$t/b.tar" manifest manifest.sig server.squashfs
}

echo "--- refused"
reset; make 7.1.0 other ok; refused "wrong key" "bad signature"
make 7.1.0 main ok; forge 's/^kind=server/kind=os/'; refused "a system" "not a server update"
made_for=server-riscv; make 7.1.0 main ok; made_for=''; refused "another processor" "made for model"
make 7.0.0 main ok; refused "same version" "not newer"
make 7.1.0 main ok 1.0.1; refused "system too old" "needs the system 1.0.1"
make 7.1.0 main ok; forge 's/^\([0-9a-f]\)[0-9a-f]\(.*server.squashfs\)$/\1x\2/'; refused "no sum" "corrupted"
make 7.1.0 main ok; truncate -s 100000 "$t/b.tar"; refused "truncated" "truncated"
make 7.1.0 main ok; mv "$t/images/server.squashfs" "$t/aside"; ln -s "$t/aside" "$t/x/link"
rm -rf "$t/x"; mkdir "$t/x"; tar -C "$t/x" -xf "$t/b.tar"; rm "$t/x/server.squashfs"; ln -s "$t/aside" "$t/x/server.squashfs"
tar -C "$t/x" -cf "$t/b.tar" manifest manifest.sig server.squashfs; refused "a link instead of the file" "corrupted"
rm "$t/aside"
make 7.1.0 main ok; cp "$t/b.tar" "$t/drop.tar"; out=$(up install "$t/drop.tar") || true
ok "a server is not a system" 'echo "$out" | grep -qv REBOOT && [ "$(at)" = 7.0.0 ]'

echo "--- installed"
reset; make 7.1.0 main ok 1.0.0; out=$(give) || true
ok "new version kept" '[ "$(at)" = 7.1.0 ] && [ "$(state)" = "result=ok version=7.1.0 tries=0 " ] && [ ! -e "$t/box/server/update/trial" ]'
ok "stopped on the old, started on the new" '[ "$(cat "$t/box/calls")" = "stop run-hosting.mount [7.0.0.squashfs]
start --no-block fliks-server.service [7.1.0.squashfs]" ]'
ok "the trial is on the card before the change" '[ "$(head -1 "$t/box/flushed")" = images/7.0.0.squashfs ]'
ok "after a minute of answers" '[ "$(wc -l < "$t/box/looks")" -ge 12 ]'
ok "the previous one stays, older ones go" '[ "$(images)" = "7.0.0.squashfs 7.1.0.squashfs " ]'
ok "no longer installing" '[ ! -e "$t/box/run/fliks-server.installing" ]'
reset; make 7.1.0 spare slow; give >/dev/null
ok "a long migration is waited for" '[ "$(at)" = 7.1.0 ] && [ "$(wc -l < "$t/box/looks")" -gt 100 ]'
reset; mv "$t/box/server" "$t/box/gone"; make 7.1.0 main ok; give >/dev/null
ok "first install: in place, not started" '[ "$(at)" = 7.1.0 ] && [ ! -s "$t/box/calls" ]'
reset; rm "$t/box/server/on"; make 7.1.0 main ok; refused "turned off: stays as it is" "the server is off"

echo "--- the system is on trial"
waited() { echo "[ \$(wc -l < \"$t/box/looks\") != $1 ] || { [ \"\$(basename \"\$(readlink \"$t/box/server/current.squashfs\")\")\" != $2.squashfs ] || : > \"$t/box/waited\"; rm -f \"$t/box/trial-system\" \"$t/box/cannot-tell\"; }" > "$t/box/then"; }
reset; make 7.1.0 main ok; touch "$t/box/trial-system"; waited 40 7.0.0; give >/dev/null || true
ok "a new one waits for the system to be confirmed, then installs" '[ -e "$t/box/waited" ] && [ "$(at)" = 7.1.0 ]'
reset; echo "dead 7.1.0" > "$t/box/server/images/7.1.0.squashfs"; ln -sfn images/7.1.0.squashfs "$t/box/server/current.squashfs"
mkdir -p "$t/box/server/update"; printf 'version=7.1.0\nold=7.0.0\ntries=1\n' > "$t/box/server/update/trial"
touch "$t/box/trial-system"; waited 40 7.1.0; up server >/dev/null || true
ok "a trial taken up again is not judged by a system on trial" '[ -e "$t/box/waited" ] && [ "$(at)" = 7.0.0 ]'

reset; make 7.1.0 main ok; touch "$t/box/cannot-tell"; waited 40 7.0.0; give >/dev/null || true
ok "cannot tell if the system is on trial: it waits too" '[ -e "$t/box/waited" ] && [ "$(at)" = 7.1.0 ]'

echo "--- someone is watching"
reset; make 7.1.0 main ok; touch "$t/box/watched"
echo "[ \$(wc -l < \"$t/box/looks\") != 3 ] || { [ -s \"$t/box/calls\" ] || touch \"$t/box/waited\"; rm -f \"$t/box/watched\"; }" > "$t/box/then"
give >/dev/null; ok "on another device: waited for" '[ -e "$t/box/waited" ] && [ "$(at)" = 7.1.0 ]'
reset; touch "$t/box/watched"; FLIKS_DAY=20 give >/dev/null
ok "a server that always says so: a day" '[ "$(at)" = 7.1.0 ] && [ "$(wc -l < "$t/box/looks")" = 32 ]'
reset; rm "$t/box/run/fliks/idle"; echo "[ \$(wc -l < \"$t/box/looks\") != 3 ] || { [ -s \"$t/box/calls\" ] || touch \"$t/box/waited\"; touch \"$t/box/run/fliks/idle\"; }" > "$t/box/then"
give >/dev/null; ok "on the TV: waited for" '[ -e "$t/box/waited" ] && [ "$(at)" = 7.1.0 ]'

echo "--- a version that does not work"
reset; make 7.1.0 main dead; out=$(give) && code=0 || code=$?
ok "back to the old one" '[ $code != 0 ] && echo "$out" | grep -q "back to 7.0.0" && [ "$(at)" = 7.0.0 ] && [ "$(state)" = "result=returned version=7.1.0 tries=1 " ]'
ok "nothing to put back: its database did not change" '[ ! -e "$t/box/server/app/restore.dump" ]'
ok "the old one is started again" '[ "$(tail -1 "$t/box/calls")" = "start --no-block fliks-server.service [7.0.0.squashfs]" ]'
give >/dev/null 2>&1 || true
ok "in three minutes" '[ "$(wc -l < "$t/box/looks")" -lt 40 ]'
ok "tries are counted" 'state | grep -q "tries=2 "'
for state in activating failed; do
	reset; echo $state > "$t/box/active"; give >/dev/null 2>&1 || true
	ok "in three minutes, $state" '[ "$(at)" = 7.0.0 ] && [ "$(wc -l < "$t/box/looks")" -lt 40 ]'
done
reset; echo inactive > "$t/box/active"; touch "$t/box/unmountable"; give >/dev/null 2>&1 || true
ok "in three minutes, files that cannot be mounted" '[ "$(at)" = 7.0.0 ] && [ "$(wc -l < "$t/box/looks")" -lt 40 ]'
reset; make 7.1.0 main ok; echo "[ \$(wc -l < \"$t/box/looks\") != 3 ] || echo dead > \"$t/box/server/images/7.1.0.squashfs\"" > "$t/box/then"
give >/dev/null 2>&1 || true
ok "one that answers, then stops" '[ "$(at)" = 7.0.0 ] && state | grep -q result=returned'
reset; make 7.1.0 main hung; give >/dev/null 2>&1 || true
ok "an hour, whatever its answers take" '[ "$(at)" = 7.0.0 ] && [ "$(wc -l < "$t/box/looks")" -lt 250 ]'
reset; make 7.1.0 main dead; mkdir "$t/box/private"; echo secret > "$t/box/private/a.dump"
echo "[ \$(wc -l < \"$t/box/looks\") != 3 ] || { rm -r \"$t/box/server/app/data/backups/pre-migration\"; ln -s \"$t/box/private\" \"$t/box/server/app/data/backups/pre-migration\"; }" > "$t/box/then"
give >/dev/null 2>&1 || true
ok "a link in place of the folder is not followed" '[ "$(at)" = 7.0.0 ] && [ ! -e "$t/box/server/app/restore.dump" ]'
reset; touch "$t/box/changes"; mkdir "$t/box/private"; ln -s "$t/box/private" "$t/box/server/app/restore.dump"; give >/dev/null 2>&1 || true
ok "a planted link leads nowhere" '[ -z "$(ls "$t/box/private")" ] && [ "$(cat "$t/box/server/app/restore.dump")" = two ]'
reset; touch "$t/box/changes"; give >/dev/null 2>&1 || true
ok "the first dump it made is put back" '[ "$(cat "$t/box/server/app/restore.dump")" = two ]'
reset; touch "$t/box/changes"; cat > "$t/box/then" <<EOF
cd "$t/box/server/app/data/backups/pre-migration"; mkdir -p folder.dump
echo odd > "two
lines.dump"; touch -d 2026-01-01 folder.dump "two
lines.dump"
EOF
give >/dev/null 2>&1 || true
ok "odd names do not stop the return" '[ "$(at)" = 7.0.0 ] && [ "$(cat "$t/box/server/app/restore.dump")" = two ]'

reset; touch "$t/box/changes"; echo "[ \$(wc -l < \"$t/box/looks\") != 9 ] || rm \"$t/box/server/app/data/backups/pre-migration/two.dump\"" > "$t/box/then"
give >/dev/null 2>&1 || true
ok "even when the server deleted it since" '[ "$(cat "$t/box/server/app/restore.dump")" = two ] && [ ! -e "$t/box/server/update/before.dump" ]'

echo "--- power cuts"
cut() { cp "$t/b.tar" "$t/drop.tar"; : > "$t/box/looks"; echo "[ \$(wc -l < \"$t/box/looks\") != $1 ] || kill -9 \$PPID" > "$t/box/then"; up server "$t/drop.tar" >/dev/null 2>&1 || true; rm "$t/box/then"; : > "$t/box/looks"; }
reset; make 7.1.0 main slow; cut 5
ok "during the trial: it goes on" '[ -e "$t/box/server/update/trial" ] && up server >/dev/null && [ "$(at)" = 7.1.0 ] && state | grep -q result=ok'
reset; make 7.1.0 main dead; touch "$t/box/changes"; cut 5; up server >/dev/null 2>&1 || true
ok "during a bad trial: back, with the database" '[ "$(at)" = 7.0.0 ] && [ "$(cat "$t/box/server/app/restore.dump")" = two ] && [ ! -e "$t/box/server/update/trial" ]'
reset; make 7.1.0 main ok; touch "$t/box/watched"; cut 2; rm "$t/box/watched"
ok "a cut while it waits leaves a name the next start removes" '[ "$(images)" = "6.0.0.squashfs 7.0.0.squashfs 7.1.0.squashfs.new " ]'
up server >/dev/null
ok "before the change: still the old one, counted" '[ "$(at)" = 7.0.0 ] && [ "$(state)" = "result=failed version=7.1.0 tries=1 " ]'

reset; make 7.1.0 main ok; mkdir -p "$t/box/server/update"; printf 'version=7.1.0\nold=7.0.0\ntries=1\n' > "$t/box/server/update/trial"
echo "ok 7.1.0" > "$t/box/server/images/7.1.0.squashfs"; up server >/dev/null
ok "cut just before the change: the new image goes" '[ "$(at)" = 7.0.0 ] && [ "$(images)" = "6.0.0.squashfs 7.0.0.squashfs " ] && [ ! -e "$t/box/server/update/trial" ]'

echo "--- no longer answers"
watch() { : > "$t/box/looks"; FLIKS_ASK="$t/bin/ask" PATH="$t/bin:$PATH" timeout 5 "$os/package/fliks-storage/fliks-server-watch" >/dev/null || true; }
file=$t/box/server/images/7.0.0.squashfs
reset; echo "[ \$(wc -l < \"$t/box/looks\") != 5 ] || echo dead > \"$file\"" > "$t/box/then"; watch
ok "started again, after nine silences" 'grep -q "^restart .*fliks-server.service" "$t/box/calls" && [ "$(wc -l < "$t/box/looks")" = 13 ]'
every() { echo "n=\$(wc -l < \"$t/box/looks\"); [ \$n -lt 200 ] || kill \$PPID; [ \$((n % $1)) = 0 ] && echo dead > \"$file\" || echo ok > \"$file\"" > "$t/box/then"; }
reset; every 2; watch
ok "started again when it answers every other time" 'grep -q "^restart " "$t/box/calls" && [ "$(wc -l < "$t/box/looks")" -lt 45 ]'
reset; every 3; watch
ok "not for one silence in three" '[ ! -s "$t/box/calls" ]'
reset; echo dead > "$file"; echo "[ \$(wc -l < \"$t/box/looks\") != 50 ] || kill \$PPID" > "$t/box/then"; watch
ok "not while it starts" '[ ! -s "$t/box/calls" ]'
reset; touch "$t/box/run/fliks-server.installing"; echo "echo dead > \"$file\"; [ \$(wc -l < \"$t/box/looks\") != 50 ] || kill \$PPID" > "$t/box/then"; watch
ok "not during an update" '[ ! -s "$t/box/calls" ]'

[ $fails = 0 ] && echo "all passed" || { echo "$fails failed"; exit 1; }
