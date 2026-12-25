#!/bin/sh
# The factory reset against a folder that stands for /data.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
trap 'chmod -R u+w "$t"; rm -rf "$t"' EXIT
mkdir -p "$t/fliks/config/fliks-tv" "$t/nm/connections" "$t/bluetooth/AA" "$t/server/shares" "$t/server.deleted/shares" "$t/update" "$t/lost+found"
touch "$t/fliks/config/fliks-tv/session.json" "$t/nm/connections/home" "$t/update/state"
touch "$t/server/shares/nas" "$t/server.deleted/shares/nas" "$t/fliks/.asoundrc" "$t/fliks/config/.hidden"
# What a disk check recovered, and the dev image's logs: names and addresses.
touch "$t/lost+found/#12" "$t/boot.log" "$t/boot.1.log" "$t/update/journal.log"
# The image's BusyBox has no `find -delete`.
mkdir "$t/bin"
printf '#!/bin/sh\nfor a in "$@"; do [ "$a" != -delete ] || exit 1; done\nexec %s "$@"\n' "$(command -v find)" > "$t/bin/find"
# The trim counts only after a sync of the erasing, and with the request still there.
printf '#!/bin/sh\n[ -e "%s/nm/connections/home" ] || : >"%s/synced"\n' "$t" "$t" > "$t/bin/sync"
printf '#!/bin/sh\n[ -e "%s/synced" ] && [ -e "%s/fliks/reset" ] && echo "$@" >>"%s/trimmed"\n' "$t" "$t" "$t" > "$t/bin/fstrim"
# The helper's own test deletes what a broken server leaves.
printf '#!/bin/sh\n[ "$1" = reset ] && exec /bin/rm -rf "$2" "$2.deleted"\n' > "$t/bin/storage"
chmod +x "$t/bin/find" "$t/bin/sync" "$t/bin/fstrim" "$t/bin/storage"
reset() { PATH=$t/bin:$PATH FLIKS_DATA=$t FLIKS_STORAGE=$t/bin/storage sh "$here/../board/common/rootfs/usr/libexec/fliks-reset"; }
reset
[ -e "$t/nm/connections/home" ] || { echo "FAIL: erased without being asked"; exit 1; }
touch "$t/fliks/reset"
reset
[ -z "$(find "$t/fliks" "$t/nm/connections" "$t/bluetooth" "$t/lost+found" -mindepth 1)" ] || { echo "FAIL: something is left"; exit 1; }
[ ! -e "$t/server" ] && [ ! -e "$t/server.deleted" ] || { echo "FAIL: the server is left"; exit 1; }
[ -e "$t/update/state" ] && [ ! -e "$t/fliks/reset" ] || { echo "FAIL: update state or flag"; exit 1; }
[ ! -e "$t/fliks/reset-failed" ] || { echo "FAIL: said it failed"; exit 1; }
[ ! -e "$t/boot.log" ] && [ ! -e "$t/boot.1.log" ] && [ ! -e "$t/update/journal.log" ] || { echo "FAIL: logs left"; exit 1; }
[ "$(cat "$t/trimmed")" = "$t" ] || { echo "FAIL: freed blocks not given back to the card"; exit 1; }

# A stuck trim is given up (a second is shortened here) and the reset ends.
printf '#!/bin/sh\nexec /bin/sleep 30\n' > "$t/bin/fstrim"
printf '#!/bin/sh\nexec /bin/sleep 0.01\n' > "$t/bin/sleep"
chmod +x "$t/bin/sleep"
touch "$t/fliks/reset"
started=$(date +%s)
reset
[ $(($(date +%s) - started)) -lt 20 ] && [ ! -e "$t/fliks/reset" ] || { echo "FAIL: a stuck trim holds the start"; exit 1; }
rm "$t/bin/sleep" "$t/bin/fstrim"

# A power cut in the middle: the request is still there, and the next start finishes.
mkdir -p "$t/nm/connections"; touch "$t/fliks/reset" "$t/nm/connections/home" "$t/bluetooth/key"
printf '#!/bin/sh\nkill -9 "$PPID"\n' > "$t/bin/rm"; chmod +x "$t/bin/rm"
reset 2>/dev/null || true
[ -e "$t/fliks/reset" ] || { echo "FAIL: a cut loses the request"; exit 1; }
/bin/rm "$t/bin/rm"
reset
[ -z "$(find "$t/fliks" "$t/nm/connections" "$t/bluetooth" -mindepth 1)" ] || { echo "FAIL: left after a cut"; exit 1; }

# One folder that cannot be erased: the others still go, and the app is told.
mkdir -p "$t/fliks/config" "$t/nm/connections/stuck" "$t/bluetooth"
touch "$t/fliks/reset" "$t/fliks/config/session.json" "$t/nm/connections/stuck/file" "$t/bluetooth/key"
chmod 500 "$t/nm/connections/stuck"
reset 2>/dev/null
[ ! -e "$t/fliks/config/session.json" ] && [ ! -e "$t/bluetooth/key" ] || { echo "FAIL: stopped at the first error"; exit 1; }
# Root erases it all the same.
[ "$(id -u)" = 0 ] || [ -e "$t/fliks/reset-failed" ] || { echo "FAIL: nothing said"; exit 1; }
[ ! -e "$t/fliks/reset" ] || { echo "FAIL: request left behind"; exit 1; }

# A server that cannot be deleted: the rest goes, and the app is told.
mkdir -p "$t/server" "$t/fliks/config"; touch "$t/fliks/reset" "$t/fliks/config/session.json"
printf '#!/bin/sh\nexit 1\n' > "$t/bin/storage"
reset
[ -e "$t/fliks/reset-failed" ] && [ ! -e "$t/fliks/config/session.json" ] || { echo "FAIL: a server left in silence"; exit 1; }
echo "ok: factory reset"
