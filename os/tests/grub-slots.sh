#!/bin/sh
# The boot slots of a PC, on a file standing for the select partition. Needs coreutils and grep.
set -eu
os=$(cd "$(dirname "$0")/.." && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
fails=0
ok() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
printf '#!/bin/sh\necho "%s/select"\n' "$t" > "$t/part"; chmod +x "$t/part"
export FLIKS_PART="$t/part" FLIKS_CMDLINE="$t/cmdline" FLIKS_SYS="$t/sys" FLIKS_REBOOT="echo REBOOT"
boot() { sh "$os/board/x86/rootfs/usr/libexec/fliks-boot" "$@" 2>&1; }
started() { echo "root=PARTUUID=ab-1 fliks.slot=$1 fliks.trial=$2 quiet" > "$t/cmdline"; }
# The header is in GRUB's own program too, before the file.
{ head -c 4096 /dev/zero; printf '# GRUB Environment Block\n'; head -c 4096 /dev/zero
  printf '# GRUB Environment Block\nfliks_slot=a\nfliks_try=-\n###'; head -c 4096 /dev/zero; } > "$t/select"
# shellcheck disable=SC2034
size=$(wc -c < "$t/select")
says() { grep -a -A1 '^fliks_slot=' "$t/select" | tr '\n' ' ' | cut -c1-25; }

started a 0
ok "a fresh disk: slot a, no trial" '[ "$(boot booted)$(boot default)" = aa ] && ! boot on-trial'
ok "a trial is asked for, the default kept" '[ "$(boot try-once b)" = REBOOT ] && [ "$(says)" = "fliks_slot=a fliks_try=b " ]'
started b 1
ok "on trial" '[ "$(boot booted)" = b ] && boot on-trial'
boot set-default b
ok "kept: nothing left to try, no more on trial" '[ "$(says)" = "fliks_slot=b fliks_try=- " ] && ! boot on-trial'
ok "the partition keeps its size" '[ "$(wc -c < "$t/select")" = "$size" ]'
ok "no such slot" '! boot set-default c && ! boot try-once && [ "$(boot default)" = b ]'
mkdir -p "$t/sys/class/block/sda4" "$t/sys/class/block/sdb4"
echo PARTUUID=ab-1 > "$t/sys/class/block/sda4/uevent"
ok "one disk with this system" '[ "$(boot booted)" = b ]'
echo PARTUUID=ab-1 > "$t/sys/class/block/sdb4/uevent"
ok "two disks with this system: refused" '! boot booted'
head -c 4096 /dev/zero > "$t/select"
ok "no environment: nothing is written" '! boot set-default a && ! grep -qa fliks_slot "$t/select"'
[ $fails = 0 ] && echo "all passed" || { echo "$fails failed"; exit 1; }
