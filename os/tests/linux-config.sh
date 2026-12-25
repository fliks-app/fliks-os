#!/bin/sh
# The build refuses a kernel where something a fragment turns off is on: linux-config.sh
set -eu
check=$(cd "$(dirname "$0")/.." && pwd)/board/common/check-linux-config.sh
t=$(mktemp -d)
trap 'rm -rf "${t:?}"' EXIT
printf 'CONFIG_A=n\nCONFIG_B=y\n' > "$t/one"
printf '# CONFIG_C=n\nCONFIG_D=n\n' > "$t/two"
ok() { if "$check" "$t/config" "$t/one" "$t/two" 2> "$t/err"; then echo "ok: $1"; else echo "FAIL: $1"; exit 1; fi; }
refused() { if ! "$check" "$t/config" "$t/one" "$t/two" 2> "$t/err" && grep -q "$2" "$t/err"; then echo "ok: $1"; else echo "FAIL: $1"; exit 1; fi; }

printf '# CONFIG_A is not set\nCONFIG_B=y\nCONFIG_C=y\nCONFIG_AB=y\n' > "$t/config"
ok "off or absent"
echo CONFIG_D=m >> "$t/config"
refused "back on as a module" CONFIG_D
printf 'CONFIG_A=y\nCONFIG_D=y\n' > "$t/config"
refused "every one is named" "CONFIG_A CONFIG_D"
: > "$t/config"
if "$check" "$t/config" "$t/none" 2> /dev/null; then echo "FAIL: a missing fragment"; exit 1; fi
echo "ok: a missing fragment"
