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
echo ok
