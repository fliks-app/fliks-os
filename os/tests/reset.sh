#!/bin/sh
# The factory reset against a folder that stands for /data.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/fliks/config/fliks-tv" "$t/nm/connections" "$t/bluetooth/AA" "$t/update"
touch "$t/fliks/config/fliks-tv/session.json" "$t/nm/connections/home" "$t/update/state"
touch "$t/fliks/.asoundrc" "$t/fliks/config/.hidden"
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
[ -e "$t/update/state" ] && [ ! -e "$t/fliks/reset" ] || { echo "FAIL: update state or flag"; exit 1; }
echo "ok: factory reset"
