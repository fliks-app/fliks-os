#!/bin/sh
# The factory reset against a folder that stands for /data.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
trap 'chmod -R u+w "$t"; rm -rf "$t"' EXIT
mkdir -p "$t/fliks/config/fliks-tv" "$t/nm/connections" "$t/bluetooth/AA" "$t/server/shares" "$t/update"
touch "$t/fliks/config/fliks-tv/session.json" "$t/nm/connections/home" "$t/update/state"
touch "$t/server/shares/nas" "$t/fliks/.asoundrc" "$t/fliks/config/.hidden"
# The image's BusyBox has no `find -delete`.
mkdir "$t/bin"
printf '#!/bin/sh\nfor a in "$@"; do [ "$a" != -delete ] || exit 1; done\nexec %s "$@"\n' "$(command -v find)" > "$t/bin/find"
chmod +x "$t/bin/find"
reset() { PATH=$t/bin:$PATH FLIKS_DATA=$t sh "$here/../board/common/rootfs/usr/libexec/fliks-reset"; }
reset
[ -e "$t/nm/connections/home" ] || { echo "FAIL: erased without being asked"; exit 1; }
touch "$t/fliks/reset"
reset
[ -z "$(find "$t/fliks" "$t/nm/connections" "$t/bluetooth" -mindepth 1)" ] || { echo "FAIL: something is left"; exit 1; }
[ ! -e "$t/server" ] || { echo "FAIL: the server is left"; exit 1; }
[ -e "$t/update/state" ] && [ ! -e "$t/fliks/reset" ] || { echo "FAIL: update state or flag"; exit 1; }
[ ! -e "$t/fliks/reset-failed" ] || { echo "FAIL: said it failed"; exit 1; }

# One folder that cannot be erased: the others still go, and the app is told.
mkdir -p "$t/fliks/config" "$t/nm/connections/stuck" "$t/bluetooth"
touch "$t/fliks/reset" "$t/fliks/config/session.json" "$t/nm/connections/stuck/file" "$t/bluetooth/key"
chmod 500 "$t/nm/connections/stuck"
reset 2>/dev/null
[ ! -e "$t/fliks/config/session.json" ] && [ ! -e "$t/bluetooth/key" ] || { echo "FAIL: stopped at the first error"; exit 1; }
# Root erases it all the same.
[ "$(id -u)" = 0 ] || [ -e "$t/fliks/reset-failed" ] || { echo "FAIL: nothing said"; exit 1; }
[ ! -e "$t/fliks/reset" ] || { echo "FAIL: request left behind"; exit 1; }
echo "ok: factory reset"
