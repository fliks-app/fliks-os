#!/bin/sh
# The refusals and the reservation of scripts/box, against a fake ssh: no box is reached.
set -eu
box=$(cd "$(dirname "$0")/.." && pwd)/box
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
printf '#!/bin/sh\necho sent\n' >"$tmp/bin/ssh"
chmod +x "$tmp/bin/ssh"
export HOME="$tmp" PATH="$tmp/bin:$PATH" FLIKS_BOX=nowhere.invalid BOX_OWNER=me
fail() { echo "FAIL: $*" >&2; exit 1; }
sent() { [ "$("$box" "$@" 2>/dev/null)" = sent ]; }

sent sh uptime || fail "a plain command"
for c in reboot 'systemctl poweroff' 'echo b >/proc/sysrq-trigger'; do
    ! sent sh "$c" || fail "$c"
    sent sh --allow-restart "$c" || fail "$c, allowed"
done
for c in 'fliks-update install x' 'dd if=a of=b' 'mkfs.ext4 /dev/x' 'cat </dev/mmcblk0'; do
    ! sent sh "$c" || fail "$c"
    sent sh --allow-slot-write "$c" || fail "$c, allowed"
done

"$box" take measures 5 >/dev/null
sent sh uptime || fail "the owner of a reservation"
! BOX_OWNER=other sent sh uptime || fail "another one during a reservation"
"$box" release >/dev/null
BOX_OWNER=other sent sh uptime || fail "after release"
printf '%s\n' 1 me old >"$tmp/.cache/fliks-box.taken"
BOX_OWNER=other sent sh uptime || fail "an expired reservation"

# A caller that holds the lock does not wait for itself.
[ "$(timeout 5 flock "$tmp/.cache/fliks-box.lock" "$box" sh uptime)" = sent ] || fail "under flock"

# Every failing way out of `run` puts the app back, the log command failing included.
built=$(CROSS_CACHE="$tmp/cross" "${box%/box}/cross-cache.sh" target)/aarch64-unknown-linux-gnu/box
mkdir -p "$built"
: >"$built/fliks-tv"
printf '#!/bin/sh\n' >"$tmp/bin/docker"
printf '#!/bin/sh\n' >"$tmp/bin/fliks-heavy"
cat >"$tmp/bin/ssh" <<'SSH'
#!/bin/sh
echo "$*" >>"$HOME/sent"
case $* in *"seq 60"* | *journalctl*) exit 1 ;; esac
SSH
chmod +x "$tmp/bin/docker" "$tmp/bin/fliks-heavy"
! CROSS_CACHE="$tmp/cross" "$box" run >/dev/null 2>&1 || fail "a run without a first screen succeeds"
grep -q 'rm -rf /run/systemd/system/fliks-app.service.d/zzzz-box-tool.conf' "$tmp/sent" || fail "no restore after a failed run"
grep -q 'on-active=900 ' "$tmp/sent" || fail "a run without a reservation has no 15 minute timer"
"$box" take long 30 >/dev/null 2>&1
: >"$tmp/sent"
! CROSS_CACHE="$tmp/cross" "$box" run >/dev/null 2>&1 || fail "a run without a first screen succeeds"
grep -qE 'on-active=(1800|179[0-9]) ' "$tmp/sent" || fail "the timer is not the reservation's"

# A run left on the box goes with its reservation.
cat >"$tmp/bin/ssh" <<'SSH'
#!/bin/sh
echo "$*" >>"$HOME/sent"
case $* in
*systemd-run*"--on-active"*) ;;
*"cat /run/boxdev/before"*) echo /run/music/fliks-tv ;;
*"rm -rf /run/systemd"*) [ ! -e "$HOME/stuck" ] && rm -f "$HOME/run" ;;
*/proc/uptime*) echo 60; echo /run/boxdev/fliks-tv; echo "run:$(cat "$HOME/run")" ;;
*'echo "run:'*) [ ! -e "$HOME/run" ] || echo "run:$(cat "$HOME/run")" ;;
*readlink*) echo /run/music/fliks-tv ;;
esac
SSH
printf '#!/bin/sh\n' >"$tmp/bin/sleep"
chmod +x "$tmp/bin/sleep"
rm -f "$tmp/.cache/fliks-box.taken"

echo other >"$tmp/run"
"$box" state 2>/dev/null | head -n 1 | grep -q '^app /run/boxdev/fliks-tv, box run of other, since ' || fail "state's first line"
: >"$tmp/stuck"
! "$box" take mine 9 >/dev/null 2>&1 || fail "taken although the box was not put back"
[ ! -e "$tmp/.cache/fliks-box.taken" ] || fail "a reservation left by a refused take"
rm "$tmp/stuck"
"$box" take mine 9 | grep -q '^removed the run left by other: back to /run/music/fliks-tv' || fail "take does not restore"
[ ! -e "$tmp/run" ] || fail "the other run is still up"
echo me >"$tmp/run"
: >"$tmp/sent"
"$box" take mine 9 >/dev/null
[ -e "$tmp/run" ] || fail "take removes the taker's own run"
grep -q 'on-active=540 ' "$tmp/sent" || fail "take does not move the timer"
"$box" release | grep -q '^back to ' || fail "release does not restore"
[ ! -e "$tmp/run" ] || fail "the run survives its release"
"$box" frames 1 "$tmp/shot.png" 2>/dev/null | grep -q 'not a --release build' || fail "no word on a fast build"
"$box" take short 1 >/dev/null
"$box" drops 2>&1 | grep -q 'your reservation ends at' || fail "no warning near the end"
echo ok
